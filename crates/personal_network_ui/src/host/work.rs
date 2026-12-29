use super::{Hosting, Job, notify};
use crate::Controller;
use agent::personal_host::{HostStatus, PersonalHost, ThreadSnapshot};
use agent_client_protocol::v2::schema::PermissionOptionKind;
use anyhow::{Context as _, Result, ensure};
use futures::FutureExt as _;
use gpui::{App, Context, Entity, Task};
use personal_network::{
    Action, Command, Journal, Phase, Problem, Progress, Query, Question, Response, Rights,
};
use second_brain_ui::SecondBrainStore;
use util::ResultExt as _;
use uuid::Uuid;

const FINISHED_JOBS: usize = 32;

impl super::ProjectHost {
    fn start_prompt(
        &self,
        id: Uuid,
        thread: Option<String>,
        text: String,
        cx: &mut Context<Controller>,
    ) -> Result<Task<Progress>> {
        let host = self.agent.clone().context("Agent disabled")?;
        let files = self.files.clone();
        let open = host.update(cx, |host, cx| host.open(thread, cx));
        Ok(cx.spawn(async move |state, cx| {
            let Ok(thread) = open.await else {
                return Progress::new(Phase::Failed, "Check the thread and project on the laptop.");
            };
            let allowed = state.read_with(cx, |state, cx| {
                let hosting = state.hosting.as_ref()?;
                hosting.jobs.get(&id)?;
                Some(
                    hosting
                        .environment
                        .model_allowed(host.read(cx), &thread, cx),
                )
            });
            match allowed {
                Ok(Some(true)) => {}
                Ok(Some(false)) => {
                    return Progress::new(
                        Phase::Failed,
                        "Choose local llama.cpp models for the agent and its summaries.",
                    );
                }
                _ => {
                    return Progress::new(
                        Phase::Interrupted,
                        "Sharing stopped before the agent could start.",
                    );
                }
            }
            if files
                .update(cx, |files, cx| files.require_trust(cx))
                .is_err()
            {
                return Progress::new(
                    Phase::Failed,
                    "Trust this project on the laptop before starting the agent.",
                );
            }
            let sent = host.update(cx, |host, cx| host.send(&thread, id, text, cx));
            match sent {
                Ok(()) => Progress {
                    thread: Some(thread),
                    ..Progress::new(Phase::Running, "")
                },
                Err(_) => Progress::new(
                    Phase::Failed,
                    "Check the local model and wait for the current agent turn to finish.",
                ),
            }
        }))
    }
}

impl Hosting {
    pub(super) fn read(
        &self,
        id: &str,
        query: Query,
        cx: &mut Context<Controller>,
    ) -> Task<Response> {
        let Some(project) = self.projects.get(id) else {
            return Task::ready(Response::Error(Problem::Denied));
        };
        match query {
            Query::Coordinator { view, .. } => {
                crate::coordinator::read_host(self.source(id).cloned(), view, cx)
            }
            Query::Files { .. } | Query::Document { .. } => {
                project.files.update(cx, |files, cx| files.query(query, cx))
            }
            Query::Threads | Query::Thread { .. } => {
                let Some(host) = project.agent.clone() else {
                    return Task::ready(Response::Error(Problem::Denied));
                };
                if let Query::Thread { id, known_version } = query {
                    let load = host.update(cx, |host, cx| host.open(Some(id), cx));
                    cx.spawn(async move |_, cx| {
                        let Ok(thread) = load.await else {
                            return Response::Error(Problem::Denied);
                        };
                        host.read_with(cx, |state, cx| {
                            match state.snapshot_if_changed(&thread, known_version, cx) {
                                Ok(Some(snapshot)) => Response::Thread {
                                    revision: snapshot.revision,
                                    progress: agent_progress(&host, snapshot, cx),
                                },
                                Ok(None) => Response::NotModified,
                                Err(_) => Response::Error(Problem::Denied),
                            }
                        })
                    })
                } else {
                    let list = host.update(cx, |host, cx| host.list_threads(cx));
                    cx.spawn(async move |_, _| {
                        list.await
                            .map(Response::Entries)
                            .unwrap_or(Response::Error(Problem::Unavailable))
                    })
                }
            }
            Query::Notes { search } => {
                let search = SecondBrainStore::global(cx)
                    .update(cx, |store, cx| store.server_search_notes(None, search, cx));
                cx.spawn(async move |_, _| match search.await {
                    Ok(notes) => Response::Entries(
                        notes
                            .into_iter()
                            .map(|note| (note.path, note.title))
                            .collect(),
                    ),
                    Err(_) => Response::Error(Problem::Unavailable),
                })
            }
            Query::Note { id } => {
                let note = SecondBrainStore::global(cx)
                    .update(cx, |store, cx| store.server_read_note(None, id.clone(), cx));
                cx.spawn(async move |_, _| match note.await {
                    Ok(note) => Response::Document {
                        path: id,
                        version: String::new(),
                        text: note.content,
                    },
                    Err(_) => Response::Error(Problem::Unavailable),
                })
            }
        }
    }

    pub(super) fn submit(
        &mut self,
        command: Command,
        rights: Rights,
        origin: personal_network::Session,
        cx: &mut Context<Controller>,
    ) -> Result<()> {
        let Command {
            id,
            project,
            action,
        } = command;
        let local = self
            .projects
            .get(&project)
            .context("Project is no longer shared")?;
        let mut job = Job {
            project,
            name: local.info.name.clone(),
            origin,
            failure_event: match &action {
                Action::CreateNote { .. } => personal_network::Event::Notes,
                Action::Prompt { .. } | Action::Decision { .. } | Action::Coordinate(_) => {
                    personal_network::Event::Agent
                }
                _ => personal_network::Event::Project,
            },
            progress: Progress::new(Phase::Running, ""),
            thread_revision: None,
            approval: None,
            terminal: false,
            completion: None,
            recorded: false,
        };
        if let Action::Terminal { command } = action {
            job.approval = Some(command);
            job.terminal = true;
            job.progress = Progress::new(
                Phase::Waiting,
                "Waiting for terminal approval on the laptop.",
            );
            self.server.registry().publish(id, job.progress.clone())?;
            self.jobs.insert(id, job);
            notify(
                "Terminal approval requested",
                "Review the command on the laptop in Server & Client.",
                cx,
            );
            cx.notify();
            return Ok(());
        }
        // A crash beyond this point may leave real effects, even before a result is available.
        self.server.registry().publish(id, job.progress.clone())?;
        let task = match action {
            Action::Coordinate(operation) => {
                crate::coordinator::submit_host(local.source.clone(), id, operation, cx)
            }
            Action::Prompt { thread, text } => local.start_prompt(id, thread, text, cx)?,
            Action::Decision {
                thread,
                question,
                option,
            } => {
                let result = local
                    .files
                    .update(cx, |files, cx| files.require_trust(cx))
                    .is_ok()
                    && local
                        .agent
                        .as_ref()
                        .is_some_and(|host| resolve(host, &thread, &question, &option, cx));
                Task::ready(if result {
                    Progress::new(Phase::Complete, "Decision recorded.")
                } else {
                    Progress::new(
                        Phase::Failed,
                        "This request has expired or was already answered.",
                    )
                })
            }
            Action::Edit {
                path,
                version,
                text,
            } => local.files.update(cx, |files, cx| {
                files.edit(id, path, version, text, rights, cx)
            }),
            Action::CreateNote { title, text } => {
                let create = SecondBrainStore::global(cx).update(cx, |store, cx| {
                    store.server_create_note(None, title, text, cx)
                });
                cx.spawn(async move |_, _| match create.await {
                    Ok(_) => Progress::new(Phase::Complete, "Note created in Second Brain."),
                    Err(_) => Progress::new(
                        Phase::Failed,
                        "Check the shared notebook, note title and contents on the laptop.",
                    ),
                })
            }
            Action::Terminal { .. } => return Err(Problem::Invalid.into()),
        };
        let task = task.shared();
        job.completion = Some(task.clone());
        cx.spawn(async move |state, cx| {
            let progress = task.await;
            state
                .update(cx, |state, cx| {
                    if let (Some(host), Some(journal)) =
                        (state.hosting.as_mut(), state.journal.as_ref())
                        && host.jobs.contains_key(&id)
                        && let Err(error) = host.publish(id, progress, journal, cx)
                    {
                        host.server.suspend();
                        state.fail(error, cx);
                    }
                })
                .log_err();
        })
        .detach();
        self.jobs.insert(id, job);
        cx.notify();
        Ok(())
    }

    pub(super) fn publish(
        &mut self,
        id: Uuid,
        progress: Progress,
        journal: &Journal,
        cx: &mut Context<Controller>,
    ) -> Result<()> {
        let job = self.jobs.get_mut(&id).context("Unknown job")?;
        self.server.registry().publish(id, progress.clone())?;
        job.completion = None;
        job.approval = None;
        job.recorded = !progress.phase.active();
        job.progress = progress;
        if job.recorded {
            self.completed.push_back(id);
        }
        if job.progress.phase == Phase::Failed {
            journal.record(
                job.failure_event,
                Some(job.origin.device()),
                Some(job.origin.id()),
            )?;
        }
        // The durable result remains available after releasing terminals and conflict buffers.
        while self.completed.len() > FINISHED_JOBS {
            if let Some(old) = self.completed.pop_front()
                && let Some(finished) = self.jobs.remove(&old)
                && let Some(project) = self.projects.get(&finished.project)
            {
                project
                    .files
                    .update(cx, |files, _| files.release_finished(old));
            }
        }
        cx.notify();
        Ok(())
    }

    pub fn terminal(
        &mut self,
        id: Uuid,
        allow: bool,
        journal: &Journal,
        cx: &mut Context<Controller>,
    ) -> Result<()> {
        ensure!(self.check_session(journal)?, "Unlock this laptop first.");
        let job = self.jobs.get(&id).context("No such task")?;
        let command = job.approval.as_ref().context("Already answered")?;
        if !allow {
            return self.publish(
                id,
                Progress::new(Phase::Interrupted, "Terminal request declined."),
                journal,
                cx,
            );
        }
        let command = command.clone();
        let project = self.projects.get(&job.project).context("Project closed")?;
        let files = project.files.clone();
        let rights = project.info.rights;
        self.publish(
            id,
            Progress::new(Phase::Running, "Starting terminal…"),
            journal,
            cx,
        )?;
        if let Err(problem) = files.update(cx, |files, cx| {
            files.start_terminal(id, command, rights, true, cx)
        }) {
            self.publish(
                id,
                Progress::new(Phase::Failed, problem.message()),
                journal,
                cx,
            )?;
        }
        Ok(())
    }
}

pub(super) fn agent_progress(
    host: &Entity<PersonalHost>,
    snapshot: ThreadSnapshot,
    cx: &App,
) -> Progress {
    let phase = match snapshot.status {
        HostStatus::Running => Phase::Running,
        HostStatus::WaitingForPermission => Phase::Waiting,
        HostStatus::Completed | HostStatus::Idle => Phase::Complete,
        HostStatus::Cancelled => Phase::Interrupted,
        HostStatus::Failed => Phase::Failed,
    };
    let question = snapshot.permissions.into_iter().next().map(|permission| {
        let mut options = Vec::new();
        if let Some(thread) = host.read(cx).thread(&snapshot.thread_id)
            && let Some(request) = thread
                .read(cx)
                .pending_permission_requests()
                .find(|request| request.id.to_string() == permission.id)
            && let Some(choices) = request.legacy_options()
        {
            for (kind, label) in [
                (PermissionOptionKind::RejectOnce, "Decline"),
                (PermissionOptionKind::AllowOnce, "Allow once"),
            ] {
                if let Some(option) = choices.first_option_of_kind(kind) {
                    options.push((option.option_id.0.to_string(), label.to_owned()));
                }
            }
        }
        Question {
            id: permission.id,
            title: permission.title,
            options,
        }
    });
    Progress {
        phase,
        thread: Some(snapshot.thread_id),
        text: snapshot.text,
        question,
    }
}

fn resolve(
    host: &Entity<PersonalHost>,
    thread: &str,
    question: &str,
    option: &str,
    cx: &mut App,
) -> bool {
    let Some(thread) = host.read(cx).thread(thread) else {
        return false;
    };
    thread.update(cx, |thread, cx| {
        let Some(request) = thread
            .pending_permission_requests()
            .find(|request| request.id.to_string() == question)
        else {
            return false;
        };
        let Some(choices) = request.legacy_options() else {
            return false;
        };
        let Some(choice) = [
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::AllowOnce,
        ]
        .into_iter()
        .filter_map(|kind| choices.first_option_of_kind(kind))
        .find(|choice| choice.option_id.0.as_ref() == option) else {
            return false;
        };
        thread.authorize_permission_request(
            request.id,
            acp_thread::SelectedPermissionOutcome::new(
                choice.option_id.clone(),
                choice.kind.clone(),
            ),
            cx,
        );
        true
    })
}
