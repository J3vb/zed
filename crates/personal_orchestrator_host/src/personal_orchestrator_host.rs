mod attachment;
mod driver;
mod files;
mod plans;
mod tools;

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result, ensure};
use futures::{FutureExt as _, channel::mpsc, future::Shared};
use gpui::{App, AppContext as _, Entity, Global, Task};
use personal_network::coordinator::{Operation, Report, View};
use personal_orchestrator::{Active, Engine, Laptop, Model, Routing, Settings};
use uuid::Uuid;
use workspace::shutdown::ActiveThread;

pub use attachment::Source;
pub use plans::{available_models, refresh_plans};

struct Runtime(Entity<Host>);
impl Global for Runtime {}

type Opening = Shared<Task<Result<Laptop, Arc<String>>>>;

pub struct Host {
    directory: PathBuf,
    opening: Opening,
    sources: BTreeMap<String, Source>,
    active: Vec<Active>,
    pending: BTreeMap<Uuid, String>,
    terminals: driver::Terminals,
    driver: Option<Task<()>>,
    wake: Option<mpsc::Sender<()>>,
    epoch: u64,
    stopping: bool,
    pub error: Option<String>,
    refreshed: Option<std::time::Instant>,
}

async fn ready(opening: Opening) -> Result<Laptop> {
    opening
        .await
        .map_err(|message| anyhow::anyhow!("{message}"))
}

impl Host {
    pub fn install(directory: PathBuf, cx: &mut App) {
        if cx.has_global::<Runtime>() {
            return;
        }
        let location = directory.clone();
        let opening = cx
            .background_spawn(async move {
                Engine::open(&location, "Choose a local model".to_owned().into())
                    .map(Laptop::new)
                    .map_err(|error| Arc::new(error.to_string()))
            })
            .shared();
        let host = cx.new(|_| Host {
            directory,
            opening,
            sources: BTreeMap::new(),
            active: Vec::new(),
            pending: BTreeMap::new(),
            terminals: Default::default(),
            driver: None,
            wake: None,
            epoch: 0,
            stopping: false,
            error: None,
            refreshed: None,
        });
        cx.set_global(Runtime(host));
    }

    pub fn get(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<Runtime>().map(|runtime| runtime.0.clone())
    }

    pub fn settings(cx: &App) -> Task<Result<Settings>> {
        let Some(host) = Self::get(cx) else {
            return Task::ready(Err(anyhow::anyhow!("Coordinator unavailable")));
        };
        let opening = host.read(cx).opening.clone();
        cx.spawn(async move |cx| {
            ready(opening)
                .await?
                .access(cx, |engine| Ok(engine.settings().clone()))
                .await
        })
    }

    pub fn configure(settings: Settings, cx: &mut App) -> Task<Result<()>> {
        Self::change(None, move |engine| engine.configure(settings), cx)
    }

    pub fn coordinator_model(model: Option<Model>, cx: &mut App) -> Task<Result<()>> {
        Self::change(
            None,
            move |engine| {
                let mut settings = engine.settings().clone();
                if let Some(model) = model {
                    settings
                        .models
                        .insert(personal_orchestrator::Kind::Coordinator, model);
                } else {
                    settings
                        .models
                        .remove(&personal_orchestrator::Kind::Coordinator);
                }
                engine.configure(settings)
            },
            cx,
        )
    }

    pub fn set_route(
        id: &str,
        task: Uuid,
        model: Option<Model>,
        busy: Option<personal_orchestrator::WhenBusy>,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let project = id.to_owned();
        Self::change(
            Some(project.clone()),
            move |engine| {
                let mut routing: Routing = engine.task(&project, task)?.routing;
                if let Some(busy) = busy {
                    routing.when_busy = busy;
                } else {
                    routing.model = model;
                }
                engine.route(&project, task, routing)
            },
            cx,
        )
    }

    pub fn always(id: &str, task: Uuid, question: Uuid, cx: &mut App) -> Task<Result<()>> {
        let project = id.to_owned();
        Self::change(
            Some(project.clone()),
            move |engine| engine.allow_always(&project, task, question),
            cx,
        )
    }

    pub fn operate(
        id: &str,
        command: Uuid,
        operation: Operation,
        remote: bool,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let project = id.to_owned();
        Self::commit(
            Some(project.clone()),
            matches!(
                operation,
                Operation::Start { .. } | Operation::NewTask { .. }
            ),
            move |engine| engine.operate(&project, command, operation, remote),
            cx,
        )
    }

    fn change(
        project: Option<String>,
        operation: impl FnOnce(&mut Engine) -> Result<()> + Send + 'static,
        cx: &mut App,
    ) -> Task<Result<()>> {
        Self::commit(project, false, operation, cx)
    }

    fn commit(
        project: Option<String>,
        new_request: bool,
        operation: impl FnOnce(&mut Engine) -> Result<()> + Send + 'static,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some(host) = Self::get(cx) else {
            return Task::ready(Err(anyhow::anyhow!("Coordinator unavailable")));
        };
        let id = Uuid::new_v4();
        let (opening, epoch) = host.update(cx, |host, _| {
            if let Some(project) = &project {
                host.pending.insert(id, project.clone());
            }
            (host.opening.clone(), host.epoch)
        });
        let guard = host.clone();
        let (sender, receiver) = futures::channel::oneshot::channel();
        // The laptop owns accepted work even if the submitting page disappears.
        cx.spawn(async move |cx| {
            let result = async {
                let laptop = ready(opening).await?;
                let validate = |cx: &mut App| {
                    let host = guard.read(cx);
                    ensure!(
                        epoch == host.epoch && !host.stopping,
                        "Coordinator is stopping"
                    );
                    if let Some(project) = &project {
                        let source = host
                            .sources
                            .get(project)
                            .cloned()
                            .context("Reopen the project first")?;
                        source.check(cx)?;
                    }
                    Ok::<_, anyhow::Error>(())
                };
                cx.update(validate)?;
                let revision = if let Some(project) = project.as_ref().filter(|_| new_request) {
                    // Pin the checkout only for a new plan, even if HEAD moves while its children run.
                    let revision = laptop.current_revision(project.clone(), cx).await?;
                    cx.update(validate)?;
                    revision
                } else {
                    None
                };
                let local = cx.update(|cx| plans::managed_model(cx));
                laptop
                    .access(cx, move |engine| {
                        if let Some(revision) = revision {
                            engine.select_revision(revision)?;
                        }
                        if let Some(local) = local {
                            engine.set_local_model(local)?;
                        }
                        operation(engine)?;
                        engine.active_tasks()
                    })
                    .await
            }
            .await;
            host.update(cx, |host, cx| {
                host.pending.remove(&id);
                if host.epoch == epoch
                    && let Ok(active) = &result
                {
                    host.active = active.clone();
                    host.error = None;
                    host.kick(cx);
                }
                cx.notify();
            });
            if sender.send(result.map(|_| ())).is_err() {
                log::debug!("Coordinator request finished after its view closed");
            }
        })
        .detach();
        cx.spawn(async move |_| receiver.await.context("Coordinator closed")?)
    }

    pub fn report(
        project: Option<String>,
        view: View,
        remote: bool,
        cx: &mut App,
    ) -> Task<Result<Report>> {
        let Some(host) = Self::get(cx) else {
            return Task::ready(Err(anyhow::anyhow!("Coordinator unavailable")));
        };
        let opening = host.read(cx).opening.clone();
        let epoch = host.read(cx).epoch;
        cx.spawn(async move |cx| {
            let laptop = ready(opening).await?;
            let mut report = laptop
                .access(cx, move |engine| match (&project, view) {
                    (Some(id), _) => engine.report(id, view, remote),
                    (None, View::Usage { from, until }) if !remote => {
                        Ok(Report::Usage(engine.meter(None, from, until)?))
                    }
                    _ => anyhow::bail!("Select a project"),
                })
                .await?;
            host.read_with(cx, |host, cx| {
                ensure!(
                    host.epoch == epoch && !host.stopping,
                    "This project is no longer available"
                );
                match &mut report {
                    Report::Chat(board) => board.plans = plans::snapshot(cx),
                    Report::Usage(usage) => usage.plans = plans::snapshot(cx),
                    _ => {}
                }
                Ok::<_, anyhow::Error>(())
            })?;
            Ok(report)
        })
    }

    pub fn active(cx: &App) -> Vec<ActiveThread> {
        let Some(host) = Self::get(cx) else {
            return Vec::new();
        };
        let host = host.read(cx);
        let name = |project: &str| {
            host.sources
                .get(project)
                .map(|source| source.share.name.clone())
                .unwrap_or_else(|| "Project".into())
        };
        host.active
            .iter()
            .map(|task| ActiveThread {
                project_id: task.project.clone(),
                project_name: name(&task.project),
                thread_id: task.chat.to_string(),
                command_id: task.id,
                thread_name: task.title.clone(),
                status: task.status.to_string(),
            })
            .chain(host.pending.iter().map(|(id, project)| ActiveThread {
                project_id: project.clone(),
                project_name: name(project),
                thread_id: id.to_string(),
                command_id: *id,
                thread_name: "Coordinator".into(),
                status: "Saving request".into(),
            }))
            .collect()
    }
}
