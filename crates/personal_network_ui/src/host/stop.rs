use super::{Controller, Hosting};
use agent::personal_host::HostStatus;
use anyhow::{Context as _, Result};
use gpui::{App, Context, Task};
use personal_network::Phase;
use workspace::shutdown::{ActiveThread, Reason};

impl Hosting {
    pub fn active(&self, reason: Reason, cx: &App) -> Vec<ActiveThread> {
        let closing_app = matches!(reason, Reason::Quit | Reason::Restart);
        let mut active = Vec::new();
        for (project_id, project) in &self.projects {
            let Some(agent) = &project.agent else {
                continue;
            };
            for turn in agent.read(cx).active_turns(cx) {
                if !closing_app && !self.jobs.contains_key(&turn.id) {
                    continue;
                }
                active.push(ActiveThread {
                    project_id: project_id.clone(),
                    project_name: project.info.name.clone(),
                    thread_id: turn.thread_id,
                    thread_name: turn.title,
                    command_id: turn.id,
                    status: match turn.status {
                        HostStatus::WaitingForPermission => "Waiting for permission",
                        _ => "Running",
                    }
                    .into(),
                });
            }
        }
        for (&id, job) in &self.jobs {
            if !job.progress.phase.active() || active.iter().any(|entry| entry.command_id == id) {
                continue;
            }
            active.push(ActiveThread {
                project_id: job.project.clone(),
                project_name: job.name.clone(),
                thread_id: job
                    .progress
                    .thread
                    .clone()
                    .unwrap_or_else(|| id.to_string()),
                thread_name: if job.terminal {
                    "Terminal task"
                } else {
                    "Shared work"
                }
                .into(),
                command_id: id,
                status: format!("{:?}", job.progress.phase),
            });
        }
        active
    }

    pub fn stop(
        mut self,
        reason: Reason,
        cx: &mut Context<Controller>,
    ) -> Task<(Self, Result<()>)> {
        let mut agents = Vec::new();
        let mut completions = Vec::new();
        let mut failures = Vec::new();
        let closing_app = matches!(reason, Reason::Quit | Reason::Restart);
        for project in self.projects.values() {
            if let Some(agent) = &project.agent {
                for turn in agent.read(cx).active_turns(cx) {
                    if closing_app || self.jobs.contains_key(&turn.id) {
                        agents.push(agent.update(cx, |host, cx| host.stop(&turn.thread_id, cx)));
                    }
                }
            }
        }
        for (&id, job) in &mut self.jobs {
            if !job.progress.phase.active() {
                continue;
            }
            if let Some(completion) = job.completion.take() {
                completions.push((id, completion));
            } else if job.terminal && job.approval.is_none() {
                let wait = self
                    .projects
                    .get(&job.project)
                    .context("Project closed")
                    .and_then(|project| {
                        project.files.update(cx, |files, cx| {
                            files.stop_terminal(id, cx)?;
                            Ok(files.wait_terminal(id, cx))
                        })
                    });
                match wait {
                    Ok(task) => completions.push((id, futures::FutureExt::shared(task))),
                    Err(error) => failures.push(error),
                }
            }
        }
        cx.spawn(async move |_, _| {
            for result in futures::future::join_all(agents).await {
                if let Err(error) = result {
                    failures.push(error);
                }
            }
            for (id, completion) in completions {
                let progress = completion.await;
                if let Some(job) = self.jobs.get_mut(&id) {
                    job.progress = progress;
                }
            }
            if let Some(error) = failures.into_iter().next() {
                return (self, Err(error));
            }
            let saved = self.save_stopped();
            (self, saved)
        })
    }

    fn save_stopped(&mut self) -> Result<()> {
        for (&id, job) in &mut self.jobs {
            if job.recorded {
                continue;
            }
            let mut progress = job.progress.clone();
            if progress.phase.active() {
                progress.phase = if job.approval.is_some() || progress.thread.is_some() {
                    Phase::Interrupted
                } else {
                    Phase::Unknown
                };
                progress.question = None;
            }
            self.server.registry().publish(id, progress.clone())?;
            job.recorded = true;
            job.progress = progress;
            job.approval = None;
        }
        Ok(())
    }
}
