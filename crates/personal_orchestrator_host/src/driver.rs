use std::{collections::BTreeMap, rc::Rc};

use anyhow::{Context as _, Result};
use futures::{FutureExt as _, StreamExt as _, channel::mpsc, stream::FuturesUnordered};
use gpui::{App, AsyncApp, Context, Entity, Task, WeakEntity};
use personal_orchestrator::{Completion, Engine, Job, Laptop, ToolExecutor};
use personal_project::PersonalProject;
use util::ResultExt as _;
use uuid::Uuid;

use crate::{Host, ready, tools::Executor};

impl Host {
    pub(crate) fn kick(&mut self, cx: &mut Context<Self>) {
        if self.stopping || self.sources.is_empty() {
            return;
        }
        if let Some(wake) = self.wake.as_mut() {
            match wake.try_send(()) {
                Ok(()) => return,
                Err(error) if error.is_full() => return,
                Err(_) => self.wake = None,
            }
        }
        let (sender, receiver) = mpsc::channel(1);
        self.wake = Some(sender);
        let epoch = self.epoch;
        let opening = self.opening.clone();
        self.driver = Some(cx.spawn(async move |host, cx| {
            let result = async {
                let laptop = ready(opening).await?;
                drive(&host, laptop, receiver, cx).await
            }
            .await;
            if let Err(error) = result {
                host.update(cx, |host, cx| {
                    if host.epoch == epoch {
                        host.error = Some(error.to_string());
                        host.wake = None;
                        cx.notify();
                    }
                })
                .log_err();
            }
        }));
    }

    pub fn running(cx: &App) -> bool {
        Self::get(cx).is_some_and(|host| {
            host.read(cx)
                .active
                .iter()
                .any(|job| job.status == "Running")
        })
    }

    pub fn stop(cx: &mut App) -> Task<Result<()>> {
        let Some(host) = Self::get(cx) else {
            return Task::ready(Ok(()));
        };
        let (terminals, opening) = host.update(cx, |host, cx| {
            host.stopping = true;
            host.epoch += 1;
            host.wake.take();
            host.driver.take();
            host.sources.clear();
            host.active.clear();
            host.pending.clear();
            cx.notify();
            (std::mem::take(&mut host.terminals), host.opening.clone())
        });
        let mut waits = Vec::new();
        for (id, files) in terminals {
            let result = files.update(cx, |files, cx| {
                files.stop_terminal(id, cx)?;
                Ok::<_, personal_network::Problem>(files.wait_terminal(id, cx))
            });
            waits.push(result);
        }
        cx.spawn(async move |cx| {
            let mut terminal_errors = Vec::new();
            for wait in waits {
                match wait {
                    Ok(wait) => {
                        wait.await;
                    }
                    Err(error) => terminal_errors.push(error.message()),
                }
            }
            // Even when a terminal cannot confirm cancellation, its request must
            // be marked uncertain before we let the next host claim any work.
            let result = async {
                ready(opening)
                    .await?
                    .access(cx, Engine::suspend_all)
                    .await?;
                anyhow::ensure!(terminal_errors.is_empty(), "{}", terminal_errors.join(" "));
                Ok::<_, anyhow::Error>(())
            }
            .await;
            host.update(cx, |host, cx| {
                host.stopping = false;
                host.error = result.as_ref().err().map(ToString::to_string);
                cx.notify();
            });
            result
        })
    }
}

async fn run_job(job: Job, executor: Rc<dyn ToolExecutor>, cx: AsyncApp) -> Completion {
    job.run(executor.as_ref(), &cx).await
}

async fn drive(
    host: &WeakEntity<Host>,
    laptop: Laptop,
    mut receiver: mpsc::Receiver<()>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let mut running = FuturesUnordered::new();
    loop {
        while running.len() < 64 {
            let (job, active) = laptop
                .access(cx, |engine| {
                    let job = engine.claim()?;
                    Ok((job, engine.active_tasks()?))
                })
                .await?;
            let executor = host.update(cx, |state, cx| {
                if state.active != active || job.is_none() {
                    state.active = active;
                    cx.notify();
                }
                job.as_ref().map(|job| {
                    let source = state.sources.get(&job.task().project).cloned();
                    Rc::new(Executor {
                        source,
                        host: host.clone(),
                    }) as Rc<dyn ToolExecutor>
                })
            })?;
            let Some(job) = job else { break };
            running.push(run_job(
                job,
                executor.context("Missing project executor")?,
                cx.clone(),
            ));
        }
        let completion = if running.is_empty() {
            if receiver.next().await.is_none() {
                return Ok(());
            }
            continue;
        } else {
            futures::select_biased! {
                completion = running.next().fuse() => completion.context("Missing task result")?,
                wake = receiver.next().fuse() => {
                    if wake.is_none() {
                        return Ok(());
                    }
                    continue;
                }
            }
        };
        laptop
            .access(cx, move |engine| engine.finish(completion))
            .await?;
    }
}

pub(super) type Terminals = BTreeMap<Uuid, Entity<PersonalProject>>;
