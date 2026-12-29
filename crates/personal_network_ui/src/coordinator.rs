pub(super) mod remote;

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Context, Entity, Task, TaskExt as _};
use personal_network::{
    Phase, Problem, Progress, Response, Rights, SharedProject,
    coordinator::{Operation, Report, View},
};
use personal_orchestrator_host::{Host, Source};
use personal_project::PersonalProject;
use project::trusted_worktrees::{TrustedWorktrees, TrustedWorktreesEvent};
use second_brain_ui::SecondBrainStore;
use util::ResultExt as _;
use uuid::Uuid;
use workspace::Workspace;

use crate::{Controller, LocalProject, Mode, Network, open_projects};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub remote: bool,
    pub connected: bool,
    server: String,
    share: SharedProject,
}

fn scoped_id(share: &SharedProject, shared: bool) -> String {
    // Changing the sharing policy must never expose an earlier, more privileged chat.
    let rights = share.rights;
    let policy = u8::from(rights.notes)
        | (u8::from(rights.terminal) << 1)
        | (u8::from(rights.edit) << 2)
        | (u8::from(shared) << 3);
    format!("{}-{policy}", share.id)
}

pub(super) fn source(
    info: &SharedProject,
    local: &LocalProject,
    files: Entity<PersonalProject>,
    shared: bool,
    cx: &App,
) -> Option<Source> {
    if !info.rights.agent || local.roots.len() != 1 {
        return None;
    }
    let mut share = info.clone();
    share.id = scoped_id(info, shared);
    let notebook = if share.rights.notes {
        SecondBrainStore::global(cx)
            .read(cx)
            .folder()
            .map(ToOwned::to_owned)
    } else {
        None
    };
    Some(Source {
        share,
        project: local.entity.clone(),
        files,
        root: local.roots.first()?.clone(),
        notebook,
        shared,
    })
}

pub fn client_mode(cx: &App) -> bool {
    cx.try_global::<Network>()
        .is_some_and(|network| network.0.read(cx).preferences.mode == Mode::Client)
}

pub fn status(cx: &App) -> String {
    let Some(network) = cx.try_global::<Network>() else {
        return "Standalone".into();
    };
    let state = network.0.read(cx);
    match state.preferences.mode {
        Mode::Standalone => "On this computer".into(),
        Mode::Server
            if state
                .hosting
                .as_ref()
                .is_some_and(|host| host.server.online()) =>
        {
            "Laptop server online".into()
        }
        Mode::Server => "Sharing paused".into(),
        Mode::Client if state.desktop.connected => "Laptop connected".into(),
        Mode::Client => "Laptop disconnected".into(),
    }
}

pub fn projects(cx: &App) -> Vec<Entry> {
    let Some(network) = cx.try_global::<Network>() else {
        return Vec::new();
    };
    let state = network.0.read(cx);
    let remote = state.preferences.mode == Mode::Client;
    let mut entries = Vec::new();
    let mut add = |share: &SharedProject| {
        if share.rights.agent {
            entries.push(Entry {
                id: scoped_id(share, state.preferences.mode != Mode::Standalone),
                name: share.name.clone(),
                remote,
                connected: !remote || state.desktop.connected,
                server: if remote {
                    state.desktop.server.clone()
                } else {
                    String::new()
                },
                share: share.clone(),
            });
        }
    };
    match state.preferences.mode {
        Mode::Client => state.desktop.projects.iter().for_each(add),
        Mode::Server => {
            if let Some(host) = &state.hosting {
                for (share, _) in host.sources() {
                    add(share)
                }
            }
        }
        Mode::Standalone => {
            let notes = SecondBrainStore::global(cx).read(cx).folder().is_some();
            for (id, project) in open_projects(cx) {
                if project.roots.len() == 1 {
                    add(&SharedProject {
                        id,
                        name: project.name,
                        rights: Rights {
                            agent: true,
                            edit: true,
                            terminal: true,
                            notes,
                        },
                    });
                }
            }
        }
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    entries
}

impl Entry {
    pub fn open(&self, cx: &mut App) -> Task<Result<()>> {
        match self.prepare(cx) {
            Ok(Some(source)) => Host::bind(source, cx),
            Ok(None) => Task::ready(Ok(())),
            Err(error) => Task::ready(Err(error)),
        }
    }

    fn prepare(&self, cx: &mut App) -> Result<Option<Source>> {
        ensure!(
            projects(cx).contains(self),
            "Reopen the project or reconnect to the laptop"
        );
        if self.remote {
            return Ok(None);
        }
        let controller = Controller::global(cx);
        if let Some(host) = &controller.read(cx).hosting {
            return Ok(Some(
                host.source(&self.share.id)
                    .cloned()
                    .context("Review the shared project on the laptop")?,
            ));
        }
        let project = open_projects(cx)
            .remove(&self.share.id)
            .context("Open the folder in Zed first")?;
        let files = PersonalProject::new(project.entity.clone(), cx)?;
        let local = source(&self.share, &project, files, false, cx)
            .context("Open a single project folder")?;
        Ok(Some(local))
    }

    fn client<T: 'static>(
        &self,
        cx: &mut App,
        request: impl FnOnce(
            &mut remote::Requests,
            &personal_network::Client,
            String,
            &App,
        ) -> Result<Task<Result<T>>>,
    ) -> Task<Result<T>> {
        let result = Controller::global(cx).update(cx, |state, cx| {
            let desktop = &mut state.desktop;
            ensure!(
                state.preferences.mode == Mode::Client
                    && desktop.connected
                    && self.server == desktop.server
                    && desktop.projects.contains(&self.share),
                "Reconnect and check access to the project"
            );
            let client = desktop.connection.as_ref().context("Laptop disconnected")?;
            request(&mut desktop.coordinator, client, self.share.id.clone(), cx)
        });
        result.unwrap_or_else(|error| Task::ready(Err(error)))
    }

    pub fn read(&self, view: View, cx: &mut App) -> Task<Result<Report>> {
        if self.remote {
            return self.client(cx, |requests, client, id, cx| {
                requests.query(client, id, view, cx)
            });
        }
        if !projects(cx).contains(self) {
            return Task::ready(Err(anyhow::anyhow!("Check the project on the laptop")));
        }
        if view == View::Summary && !Host::connected(&self.id, cx) {
            return Task::ready(Ok(Report::Summary(Default::default())));
        }
        Host::report(Some(self.id.clone()), view, false, cx)
    }

    pub fn send(&self, command: Uuid, operation: Operation, cx: &mut App) -> Task<Result<()>> {
        if self.remote {
            return self.client(cx, |requests, client, id, cx| {
                requests.send(client, id, command, operation, cx)
            });
        }
        if !projects(cx).contains(self) {
            return Task::ready(Err(anyhow::anyhow!("Reopen the current project")));
        }
        Host::operate(&self.id, command, operation, false, cx)
    }
}

pub(super) fn watch_workspaces(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, cx| {
        cx.defer(resume_open_projects);
        cx.subscribe(workspace.project(), |_, _, event: &project::Event, cx| {
            if matches!(event, project::Event::WorktreeAdded(_)) {
                cx.defer(resume_open_projects);
            }
        })
        .detach();
    })
    .detach();
    if let Some(trust) = TrustedWorktrees::try_get_global(cx) {
        cx.subscribe(&trust, |_, event, cx| {
            if matches!(event, TrustedWorktreesEvent::Trusted(..)) {
                cx.defer(resume_open_projects);
            }
        })
        .detach();
    }
    cx.defer(resume_open_projects);
}

fn resume_open_projects(cx: &mut App) {
    let controller = Controller::global(cx);
    if controller.read(cx).preferences.mode != Mode::Standalone {
        return;
    }
    let pending = Host::pending_projects(cx);
    cx.spawn(async move |cx| {
        let pending = pending.await?;
        if pending.is_empty() {
            return Ok(());
        }
        let entries = cx.update(|cx| projects(cx));
        for entry in entries {
            if !pending.contains(&entry.id) {
                continue;
            }
            let open = cx.update(|cx| {
                if controller.read(cx).preferences.mode != Mode::Standalone
                    || Host::connected(&entry.id, cx)
                {
                    return None;
                }
                Some(entry.open(cx))
            });
            if let Some(open) = open
                && let Err(error) = open.await
            {
                controller.update(cx, |state, cx| state.fail(error, cx));
            }
        }
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
}

pub(super) fn bind_shared(controller: &Controller, cx: &mut Context<Controller>) {
    if let Some(host) = &controller.hosting {
        for (_, source) in host.sources() {
            let source = source.clone();
            let bind = Host::bind(source, cx);
            cx.spawn(async move |state, cx| {
                if let Err(error) = bind.await {
                    state
                        .update(cx, |state, cx| state.fail(error, cx))
                        .log_err();
                }
            })
            .detach();
        }
    }
}

pub(super) fn read_host(source: Option<Source>, view: View, cx: &mut App) -> Task<Response> {
    let Some(source) = source else {
        return Task::ready(Response::Error(Problem::Denied));
    };
    if source.check(cx).is_err() {
        return Task::ready(Response::Error(Problem::Denied));
    }
    if !matches!(view, View::Summary) {
        personal_orchestrator_host::refresh_plans(cx).detach();
    }
    let id = source.share.id.clone();
    let bind = Host::bind(source, cx);
    cx.spawn(async move |cx| {
        if bind.await.is_err() {
            return Response::Error(Problem::Unavailable);
        }
        match cx.update(|cx| Host::report(Some(id), view, true, cx)).await {
            Ok(report) => Response::Coordinator(Box::new(report)),
            Err(_) => Response::Error(Problem::Unavailable),
        }
    })
}

pub(super) fn submit_host(
    source: Option<Source>,
    id: Uuid,
    operation: Operation,
    cx: &mut App,
) -> Task<Progress> {
    let Some(source) = source else {
        return Task::ready(Progress::new(Phase::Failed, Problem::Denied.message()));
    };
    let project = source.share.id.clone();
    let bind = Host::bind(source, cx);
    cx.spawn(async move |cx| {
        if bind.await.is_ok()
            && cx
                .update(|cx| Host::operate(&project, id, operation, true, cx))
                .await
                .is_ok()
        {
            Progress::new(Phase::Complete, "Coordinator request saved on the laptop.")
        } else {
            Progress::new(
                Phase::Failed,
                "Check the project and the current question on the laptop.",
            )
        }
    })
}
