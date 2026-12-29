use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

mod environment;
mod stop;
#[cfg(test)]
mod tests;
mod work;
use agent::personal_host::{HostStatus, PersonalHost};
use anyhow::Result;
use environment::{Environment, Laptop};
use gpui::{App, Context, Entity, SystemNotification, Task};
use personal_network::{
    Event, Journal, Phase, Progress, Registry, Response, Server, SharedProject, Work,
};
use personal_power::{PowerManager, PowerStatus, PrivateNetwork, SessionMonitor};
use personal_project::PersonalProject;
use personal_transport::Listener;
use util::ResultExt as _;
use uuid::Uuid;
use work::agent_progress;

use crate::{Controller, LocalProject, machine_name};

struct ProjectHost {
    files: Entity<PersonalProject>,
    source: Option<personal_orchestrator_host::Source>,
    agent: Option<Entity<PersonalHost>>,
    info: SharedProject,
}

pub(super) struct Job {
    project: String,
    pub name: String,
    pub origin: personal_network::Session,
    failure_event: Event,
    pub progress: Progress,
    thread_revision: Option<Uuid>,
    pub approval: Option<String>,
    terminal: bool,
    completion: Option<futures::future::Shared<Task<Progress>>>,
    recorded: bool,
}

pub(super) struct Hosting {
    pub server: Server,
    pub pin: String,
    projects: BTreeMap<String, ProjectHost>,
    pub jobs: BTreeMap<Uuid, Job>,
    completed: VecDeque<Uuid>,
    environment: Box<dyn Environment>,
    pub instance: Uuid,
    pub resume_on_unlock: bool,
    pub locked: bool,
    pub power_status: Option<PowerStatus>,
    last_check: Instant,
    checking: bool,
    pub notice: Option<String>,
    requests: Vec<Uuid>,
    last_refresh: Instant,
    last_cleanup: Option<Instant>,
}

impl Hosting {
    pub fn new(
        listener: Listener,
        registry: Registry,
        selected: Vec<(SharedProject, LocalProject)>,
        pin: String,
        network: PrivateNetwork,
        monitor: SessionMonitor,
        cx: &mut App,
    ) -> Result<Self> {
        let address = *listener.local_addr()?.ip();
        let laptop = Laptop {
            monitor,
            power: PowerManager::default(),
            address,
            network,
        };
        Self::with_environment(listener, registry, selected, pin, Box::new(laptop), cx)
    }

    fn with_environment(
        listener: Listener,
        registry: Registry,
        selected: Vec<(SharedProject, LocalProject)>,
        pin: String,
        environment: Box<dyn Environment>,
        cx: &mut App,
    ) -> Result<Self> {
        let mut projects = BTreeMap::new();
        for (info, local) in selected {
            let files = PersonalProject::new(local.entity.clone(), cx)?;
            let source = crate::coordinator::source(&info, &local, files.clone(), true, cx);
            let agent = info
                .rights
                .agent
                .then(|| PersonalHost::new(local.entity, cx))
                .transpose()?;
            projects.insert(
                info.id.clone(),
                ProjectHost {
                    files,
                    agent,
                    info,
                    source,
                },
            );
        }
        let shares = projects
            .values()
            .map(|project| project.info.clone())
            .collect();
        let server = Server::new(listener, machine_name(), shares, registry);
        Ok(Self {
            server,
            pin,
            projects,
            jobs: BTreeMap::new(),
            completed: VecDeque::new(),
            environment,
            instance: Uuid::new_v4(),
            resume_on_unlock: false,
            locked: false,
            power_status: None,
            last_check: Instant::now(),
            checking: false,
            notice: None,
            requests: Vec::new(),
            last_refresh: Instant::now(),
            last_cleanup: None,
        })
    }

    pub fn tick(
        &mut self,
        journal: &Journal,
        battery: bool,
        cx: &mut Context<Controller>,
    ) -> Result<()> {
        if self
            .last_cleanup
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(60))
        {
            self.last_cleanup = Some(Instant::now());
            self.server
                .registry()
                .expire_results(personal_network::timestamp().saturating_sub(14 * 86400))?;
        }
        if (self.server.online() || self.resume_on_unlock) && !self.projects_unchanged(cx) {
            self.pause_changed_project(journal)?;
            cx.notify();
        }
        if (self.server.online() || self.resume_on_unlock)
            && self.check_session(journal)?
            && self.server.online()
        {
            self.check_health(cx);
            let connections = self.server.connection_count();
            if let Some(work) = self
                .server
                .poll(journal)
                .inspect_err(|_| self.server.suspend())?
            {
                match work {
                    Work::Submit {
                        command,
                        rights,
                        origin,
                    } => {
                        if let Err(error) = self.submit(command, rights, origin.clone(), cx) {
                            self.server.suspend();
                            journal.record(
                                Event::Storage,
                                Some(origin.device()),
                                Some(origin.id()),
                            )?;
                            return Err(error);
                        }
                    }
                    Work::Read {
                        origin,
                        project,
                        query,
                        reply,
                    } => {
                        let event = match &query {
                            personal_network::Query::Note { .. }
                            | personal_network::Query::Notes { .. } => Event::Notes,
                            personal_network::Query::Thread { .. }
                            | personal_network::Query::Threads
                            | personal_network::Query::Coordinator { .. } => Event::Agent,
                            _ => Event::Project,
                        };
                        let response = self.read(&project, query, cx);
                        cx.spawn(async move |this, cx| {
                            let response = response.await;
                            if let Response::Error(problem) = response {
                                this.update(cx, |state, _| {
                                    if let Some(journal) = &state.journal {
                                        journal
                                            .record(event, Some(origin.device()), Some(origin.id()))
                                            .log_err();
                                    }
                                })
                                .log_err();
                                reply.send(Response::Error(problem));
                            } else {
                                reply.send(response);
                            }
                        })
                        .detach();
                    }
                }
            }
            if let Some(mismatch) = self.server.take_protocol_error() {
                self.notice = Some(mismatch.to_string());
                cx.notify();
            }
            if connections != self.server.connection_count() {
                cx.notify();
            }
        }
        let requests: Vec<_> = self.server.pending().map(|request| request.id).collect();
        if requests != self.requests {
            if requests.iter().any(|id| !self.requests.contains(id)) {
                notify(
                    "A device wants to connect",
                    "Compare the device ID in Settings → Network → Server & Client.",
                    cx,
                );
            }
            if requests.is_empty() {
                cx.dismiss_system_notification("personal-network").detach();
            }
            self.requests = requests;
            cx.notify();
        }
        if self.last_refresh.elapsed() >= Duration::from_millis(300) {
            self.last_refresh = Instant::now();
            let mut changed = Vec::new();
            for (&id, job) in &mut self.jobs {
                if !job.progress.phase.active() || job.approval.is_some() {
                    continue;
                }
                let Some(project) = self.projects.get(&job.project) else {
                    continue;
                };
                let mut revision = None;
                let progress = if job.terminal {
                    project.files.read(cx).terminal_progress(id, cx)
                } else if let (Some(thread), Some(host)) = (&job.progress.thread, &project.agent) {
                    let agent = host.read(cx);
                    match agent.snapshot_if_changed(thread, job.thread_revision, cx) {
                        Ok(None) => continue,
                        Ok(Some(snapshot)) if snapshot.command_id == Some(id) => {
                            revision = Some(snapshot.revision);
                            Some(agent_progress(host, snapshot, cx))
                        }
                        Err(_) if agent.active_turns(cx).iter().any(|turn| turn.id == id) => None,
                        _ => Some(Progress::new(
                            Phase::Unknown,
                            "The thread changed on the laptop. Check its history.",
                        )),
                    }
                } else {
                    None
                };
                if let Some(progress) = progress {
                    if progress == job.progress {
                        job.thread_revision = revision;
                    } else {
                        changed.push((id, progress, revision));
                    }
                }
            }
            for (id, progress, revision) in changed {
                self.publish(id, progress, journal, cx)?;
                if let Some(job) = self.jobs.get_mut(&id) {
                    job.thread_revision = revision;
                }
            }
        }
        let working = personal_orchestrator_host::Host::running(cx)
            || self
                .jobs
                .values()
                .any(|job| job.progress.phase == Phase::Running)
            || self
                .projects
                .values()
                .filter_map(|project| project.agent.as_ref())
                .any(|host| {
                    host.read(cx)
                        .active_turns(cx)
                        .iter()
                        .any(|snapshot| snapshot.status == HostStatus::Running)
                });
        let power = self.environment.power(working, battery)?;
        if self.power_status != Some(power) {
            self.power_status = Some(power);
            cx.notify();
        }
        Ok(())
    }
}

impl Hosting {
    pub(super) fn sources(
        &self,
    ) -> impl Iterator<Item = (&SharedProject, &personal_orchestrator_host::Source)> {
        self.projects
            .values()
            .filter_map(|project| Some((&project.info, project.source.as_ref()?)))
    }

    pub(super) fn source(&self, id: &str) -> Option<&personal_orchestrator_host::Source> {
        self.projects.get(id)?.source.as_ref()
    }
}

fn notify(title: &'static str, body: &'static str, cx: &App) {
    cx.show_system_notification(SystemNotification {
        tag: "personal-network".into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}
