use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use futures::{FutureExt as _, channel::oneshot};
use gpui::{App, Task};
use personal_network::{
    Action, Client, Command, Phase, Query, Request, Response,
    coordinator::{Operation, Report, View},
};
use uuid::Uuid;

struct Pending {
    sender: oneshot::Sender<Result<()>>,
    project: String,
    check: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Requests {
    reads: BTreeMap<Uuid, oneshot::Sender<Result<Report>>>,
    writes: BTreeMap<Uuid, Pending>,
}

fn receive<T: 'static>(receiver: oneshot::Receiver<Result<T>>, cx: &App) -> Task<Result<T>> {
    cx.spawn(async move |cx| {
        let mut timeout = cx.background_executor().timer(Duration::from_secs(30)).fuse();
        futures::select! {
            result = receiver.fuse() => result.context("Disconnected. Check the task after reconnecting.")?,
            _ = timeout => anyhow::bail!("The laptop has not replied. Check the project before retrying."),
        }
    })
}

impl Requests {
    pub fn query(
        &mut self,
        client: &Client,
        project: String,
        view: View,
        cx: &App,
    ) -> Result<Task<Result<Report>>> {
        ensure!(self.reads.len() < 16, "Waiting for the laptop");
        let id = Uuid::new_v4();
        let (sender, receiver) = oneshot::channel();
        client.send(Request::Read {
            project,
            query: Query::Coordinator { id, view },
        })?;
        self.reads.insert(id, sender);
        Ok(receive(receiver, cx))
    }

    pub fn send(
        &mut self,
        client: &Client,
        project: String,
        id: Uuid,
        operation: Operation,
        cx: &App,
    ) -> Result<Task<Result<()>>> {
        ensure!(
            self.writes.len() < 16 && !self.writes.contains_key(&id),
            "Waiting for the previous request"
        );
        let (sender, receiver) = oneshot::channel();
        client.send(Request::Submit(Command {
            id,
            project: project.clone(),
            action: Action::Coordinate(operation),
        }))?;
        self.writes.insert(
            id,
            Pending {
                project,
                sender,
                check: None,
            },
        );
        Ok(receive(receiver, cx))
    }

    pub fn tick(&mut self, client: Option<&Client>) -> Result<()> {
        self.reads.retain(|_, sender| !sender.is_canceled());
        self.writes
            .retain(|_, pending| !pending.sender.is_canceled());
        let Some(client) = client else {
            return Ok(());
        };
        for (id, pending) in &mut self.writes {
            if pending
                .check
                .is_some_and(|time| time.elapsed() >= Duration::from_millis(250))
            {
                client.send(Request::Status {
                    project: pending.project.clone(),
                    id: *id,
                })?;
                pending.check = None;
                break;
            }
        }
        Ok(())
    }

    pub fn handles(&self, request: &Request) -> bool {
        match request {
            Request::Read {
                query: Query::Coordinator { .. },
                ..
            } => true,
            Request::Submit(command) => matches!(command.action, Action::Coordinate(_)),
            Request::Status { id, .. } => self.writes.contains_key(id),
            _ => false,
        }
    }

    pub fn received(&mut self, request: Request, response: Response) {
        let id = match request {
            Request::Read {
                query: Query::Coordinator { id, .. },
                ..
            } => {
                if let Some(sender) = self.reads.remove(&id) {
                    let result = match response {
                        Response::Coordinator(report) => Ok(*report),
                        Response::Error(problem) => Err(problem.into()),
                        _ => Err(anyhow::anyhow!(
                            "Check that both devices run the same Zed Personal version"
                        )),
                    };
                    if sender.send(result).is_err() {
                        log::debug!("Coordinator view closed before the read finished");
                    }
                }
                return;
            }
            Request::Submit(command) => command.id,
            Request::Status { id, .. } => id,
            _ => return,
        };
        let Some(mut pending) = self.writes.remove(&id) else {
            return;
        };
        let result = match response {
            Response::Status(Some(update)) if update.id == id => match update.progress.phase {
                Phase::Complete => Ok(()),
                phase if phase.active() => {
                    // Admission only means the registry saw the command. Wait for the engine commit.
                    pending.check = Some(Instant::now());
                    self.writes.insert(id, pending);
                    return;
                }
                _ => Err(anyhow::anyhow!(
                    "The laptop could not confirm this request. Check the project and its permissions."
                )),
            },
            Response::Error(problem) => Err(problem.into()),
            _ => Err(anyhow::anyhow!(
                "Check the last request on the laptop before retrying"
            )),
        };
        if pending.sender.send(result).is_err() {
            log::debug!("Coordinator view closed before the action finished");
        }
    }
}
