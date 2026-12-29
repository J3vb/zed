use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Shutdown, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use personal_transport::{Connection, Listener, MAX_FRAME_SIZE, ProtocolMismatch};
use uuid::Uuid;
mod client;
pub use client::{Client, ClientEvent};

use crate::{
    Admission, Command, Device, Event, Gate, Journal, Pending, Problem, Query, Registry, Request,
    Response, Rights, Session, SharedProject, VoiceInput,
};

const IO_TIMEOUT: Duration = Duration::from_secs(30);
const CONSENT_TIMEOUT: Duration = Duration::from_secs(65);

struct Socket(TcpStream);

impl Drop for Socket {
    fn drop(&mut self) {
        if let Err(error) = self.0.shutdown(Shutdown::Both)
            && !matches!(
                error.kind(),
                io::ErrorKind::NotConnected | io::ErrorKind::ConnectionReset
            )
        {
            log::warn!("Failed to disconnect personal network socket: {error}");
        }
    }
}

struct Peer {
    device: String,
    consent: Option<mpsc::SyncSender<(Session, Response)>>,
    _socket: Socket,
}

enum Message {
    Authenticate {
        id: Uuid,
        key: String,
        name: String,
        address: IpAddr,
        socket: Socket,
        consent: mpsc::SyncSender<(Session, Response)>,
    },
    Request(Session, Request, Reply),
    Lost(Uuid),
    AuthenticationError(Option<ProtocolMismatch>),
}

pub struct Reply(mpsc::SyncSender<Response>);

impl Reply {
    pub fn send(self, response: Response) {
        if self.0.send(response).is_err() {
            log::debug!("Desktop disconnected before the response was delivered");
        }
    }
}

pub enum Work {
    Submit {
        command: Command,
        rights: Rights,
        origin: Session,
    },
    Read {
        origin: Session,
        project: String,
        query: Query,
        reply: Reply,
    },
    Voice {
        origin: Session,
        input: VoiceInput,
        reply: Reply,
    },
}

pub struct Server {
    listener: Option<Listener>,
    hostname: String,
    incompatible: Option<ProtocolMismatch>,
    store: Registry,
    gate: Gate,
    peers: HashMap<Uuid, Peer>,
    sender: mpsc::SyncSender<Message>,
    receiver: mpsc::Receiver<Message>,
}

impl Server {
    pub fn new(
        listener: Listener,
        hostname: String,
        projects: Vec<SharedProject>,
        store: Registry,
    ) -> Self {
        let (sender, receiver) = mpsc::sync_channel(32);
        Self {
            listener: Some(listener),
            hostname,
            incompatible: None,
            store,
            gate: Gate::new(projects),
            peers: HashMap::new(),
            sender,
            receiver,
        }
    }

    pub fn take_protocol_error(&mut self) -> Option<ProtocolMismatch> {
        self.incompatible.take()
    }

    pub fn registry(&self) -> &Registry {
        &self.store
    }

    pub fn pending(&self) -> impl Iterator<Item = &Pending> {
        self.gate.pending()
    }

    pub fn shared(&self) -> &[SharedProject] {
        self.gate.shared()
    }

    pub fn configure(
        &mut self,
        request: Uuid,
        project_id: &str,
        rights: Option<Rights>,
    ) -> Result<()> {
        self.gate.configure(request, project_id, rights)
    }

    pub fn connected(&self, device: &str) -> bool {
        self.gate.connected(device)
    }

    pub fn connection_id(&self, device: &str) -> Option<Uuid> {
        self.gate.connection_id(device)
    }

    pub fn connection_count(&self) -> usize {
        self.gate.connection_count()
    }

    pub fn revoke(&mut self, device: &str, connection: Uuid, journal: &Journal) -> Result<()> {
        ensure!(
            self.connection_id(device) == Some(connection),
            "This session has already ended."
        );
        self.disconnect(connection);
        journal.record(Event::Revoked, Some(device), Some(connection))
    }

    pub fn online(&self) -> bool {
        self.listener.is_some()
    }

    pub fn allow(&mut self, id: Uuid, unlocked: bool, journal: &Journal) -> Result<()> {
        let session = self.gate.allow(&self.store, id, Instant::now(), unlocked)?;
        self.peers
            .retain(|other, peer| *other == id || peer.device != session.device());
        let reply = Response::Connected {
            hostname: self.hostname.clone(),
            projects: self.gate.projects(&session)?.to_vec(),
        };
        let consent = self
            .peers
            .get_mut(&id)
            .and_then(|peer| peer.consent.take())
            .context("Request no longer available")?;
        if let Err(error) = journal.record(Event::Granted, Some(session.device()), Some(id)) {
            self.disconnect(id);
            return Err(error);
        }
        if consent.send((session, reply)).is_err() {
            self.disconnect(id);
            anyhow::bail!("The desktop disconnected. Ask it to reconnect.");
        }
        Ok(())
    }

    pub fn deny(&mut self, id: Uuid, journal: &Journal) -> Result<()> {
        let peer = self.peers.remove(&id);
        self.gate.disconnect(id);
        if let Some(peer) = peer {
            journal.record(Event::Denied, Some(&peer.device), Some(id))?;
        }
        Ok(())
    }

    pub fn block(&mut self, device: &Device, journal: &Journal) -> Result<()> {
        self.peers.retain(|_, peer| peer.device != device.id);
        self.gate.block(&self.store, device)?;
        journal.record(Event::Blocked, Some(&device.id), None)
    }

    pub fn unblock(&mut self, key: &str, journal: &Journal) -> Result<()> {
        self.gate.unblock(&self.store, key)?;
        journal.record(Event::Unblocked, Some(key), None)
    }

    pub fn forget(&mut self, key: &str, journal: &Journal) -> Result<()> {
        self.peers.retain(|_, peer| peer.device != key);
        self.gate.forget(&self.store, key)?;
        journal.record(Event::Forgotten, Some(key), None)
    }

    fn disconnect(&mut self, id: Uuid) {
        self.peers.remove(&id);
        self.gate.disconnect(id);
    }

    pub fn revoke_all(&mut self) {
        self.peers.clear();
        self.gate.revoke_all();
        // An authentication which began on the old network must never appear after wake.
        (self.sender, self.receiver) = mpsc::sync_channel(32);
    }

    pub fn suspend(&mut self) {
        self.listener = None;
        self.revoke_all();
    }

    pub fn resume(&mut self, listener: Listener) {
        self.revoke_all();
        self.listener = Some(listener);
    }

    pub fn poll(&mut self, journal: &Journal) -> Result<Option<Work>> {
        let Some(listener) = self.listener.as_ref() else {
            return Ok(None);
        };
        if let Some(incoming) = listener.try_accept()? {
            let sender = self.sender.clone();
            thread::Builder::new()
                .name("personal-network-peer".into())
                .spawn(move || {
                    let connection = match incoming.authenticate() {
                        Ok(connection) => connection,
                        Err(error) => {
                            let mismatch = error.downcast_ref::<ProtocolMismatch>().copied();
                            notify(&sender, Message::AuthenticationError(mismatch));
                            return;
                        }
                    };
                    let Ok(id) = Uuid::parse_str(connection.connection_id()) else {
                        return;
                    };
                    if serve(connection, id, &sender).is_err() {
                        log::debug!("Personal network peer closed");
                    }
                    notify(&sender, Message::Lost(id));
                })?;
        }
        self.gate.expire(Instant::now());
        self.peers.retain(|id, peer| {
            peer.consent.is_none() || self.gate.pending().any(|request| request.id == *id)
        });
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Authenticate {
                    id,
                    key,
                    name,
                    address,
                    socket,
                    consent,
                } => {
                    if self
                        .gate
                        .request(&self.store, id, key.clone(), &name, address, Instant::now())
                        .is_err()
                    {
                        journal.record(Event::Denied, Some(&key), Some(id))?;
                        continue;
                    }
                    journal.record(Event::Requested, Some(&key), Some(id))?;
                    self.peers
                        .retain(|_, peer| peer.device != key || peer.consent.is_none());
                    self.peers.insert(
                        id,
                        Peer {
                            device: key,
                            _socket: socket,
                            consent: Some(consent),
                        },
                    );
                }
                Message::Lost(id) => {
                    let peer = self.peers.remove(&id);
                    self.gate.disconnect(id);
                    if let Some(peer) = peer {
                        journal.record(Event::Disconnected, Some(&peer.device), Some(id))?;
                    }
                }
                Message::AuthenticationError(Some(mismatch)) => {
                    self.incompatible = Some(mismatch);
                    journal.record(Event::Protocol, None, None)?;
                }
                Message::AuthenticationError(None) => {
                    journal.record(Event::Authentication, None, None)?
                }
                Message::Request(session, request, reply) => {
                    if !self.gate.valid(&session) {
                        continue;
                    }
                    match request {
                        Request::Submit(command) => {
                            match self.store.admit(&self.gate, &session, &command) {
                                Ok(Admission::Start(update)) => {
                                    let rights = self.gate.rights(&session, &command.project)?;
                                    reply.send(Response::Status(Some(update)));
                                    return Ok(Some(Work::Submit {
                                        command,
                                        rights,
                                        origin: session,
                                    }));
                                }
                                Ok(Admission::Existing(update)) => {
                                    reply.send(Response::Status(Some(update)))
                                }
                                Err(problem) => {
                                    reply.send(Response::Error(problem));
                                    if problem == Problem::Storage {
                                        journal.record(
                                            Event::Storage,
                                            Some(session.device()),
                                            Some(session.id()),
                                        )?;
                                    }
                                }
                            }
                        }
                        Request::Read { project, query } => {
                            let allowed = self.gate.rights(&session, &project).is_ok_and(
                                |rights| match &query {
                                    Query::Notes { .. } | Query::Note { .. } => rights.notes,
                                    Query::Thread { .. } | Query::Threads => rights.agent,
                                    Query::Files { .. } | Query::Document { .. } => true,
                                },
                            );
                            if allowed {
                                return Ok(Some(Work::Read {
                                    origin: session,
                                    project,
                                    query,
                                    reply,
                                }));
                            }
                            reply.send(Response::Error(Problem::Denied));
                        }
                        Request::Voice(input) => {
                            let allowed = self.gate.projects(&session).is_ok_and(|projects| {
                                projects.iter().any(|project| project.rights.agent)
                            });
                            if allowed {
                                return Ok(Some(Work::Voice {
                                    origin: session,
                                    input,
                                    reply,
                                }));
                            }
                            reply.send(Response::Error(Problem::Denied));
                        }
                        Request::Projects => {
                            reply.send(Response::Projects(self.gate.projects(&session)?.to_vec()))
                        }
                        Request::Status { project, id } => {
                            reply.send(
                                self.store
                                    .status(&self.gate, &session, &project, id)
                                    .map(Response::Status)
                                    .unwrap_or_else(Response::Error),
                            );
                        }
                        Request::Changes { project, after } => {
                            let changes = self.store.latest_sequence().and_then(|latest| {
                                let reset = after == 0 || after > latest;
                                let cursor = if reset { 0 } else { after };
                                self.store
                                    .changes(&self.gate, &session, &project, cursor)
                                    .map(|updates| Response::Changes { reset, updates })
                            });
                            reply.send(changes.unwrap_or_else(Response::Error));
                        }
                    }
                }
            }
        }
        Ok(None)
    }
}

fn notify(sender: &mpsc::SyncSender<Message>, message: Message) {
    if sender.send(message).is_err() {
        log::debug!("The laptop closed admission");
    }
}

fn send_response(connection: &mut Connection, response: Response) -> Result<()> {
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() > MAX_FRAME_SIZE {
        bytes = serde_json::to_vec(&Response::Error(Problem::TooLarge))?;
    }
    connection.write_frame(&bytes, IO_TIMEOUT)
}

fn serve(mut connection: Connection, id: Uuid, sender: &mpsc::SyncSender<Message>) -> Result<()> {
    let (consent, response) = mpsc::sync_channel(1);
    sender
        .send(Message::Authenticate {
            id,
            key: connection.device_id().to_owned(),
            name: connection.device_name().to_owned(),
            address: IpAddr::V4(*connection.peer_addr().ip()),
            socket: Socket(connection.shutdown_handle()?),
            consent,
        })
        .map_err(|_| anyhow::anyhow!("Server stopped"))?;
    let (session, welcome) = response.recv_timeout(CONSENT_TIMEOUT)?;
    send_response(&mut connection, welcome)?;
    loop {
        let bytes = connection.read_frame(IO_TIMEOUT)?;
        ensure!(bytes.len() <= 512 * 1024, "Request too large");
        let request = serde_json::from_slice::<Request>(&bytes)?;
        let (reply, response) = mpsc::sync_channel(1);
        sender
            .send(Message::Request(session.clone(), request, Reply(reply)))
            .map_err(|_| anyhow::anyhow!("Server stopped"))?;
        send_response(&mut connection, response.recv_timeout(IO_TIMEOUT)?)?;
    }
}
