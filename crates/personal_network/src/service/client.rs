use std::{
    net::SocketAddrV4,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use anyhow::{Context as _, Result};
use parking_lot::Mutex;
use personal_transport::{Identity, connect};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{CONSENT_TIMEOUT, IO_TIMEOUT, Socket};
use crate::{Request, Response, SharedProject};

pub enum ClientEvent {
    Waiting {
        id: Uuid,
        server: String,
    },
    Connected {
        hostname: String,
        projects: Vec<SharedProject>,
    },
    Received(Request, Response),
    Closed(anyhow::Error),
}

pub struct Client {
    requests: mpsc::SyncSender<Request>,
    events: mpsc::Receiver<ClientEvent>,
    socket: Arc<Mutex<Option<Socket>>>,
}

impl Client {
    pub fn connect(
        address: SocketAddrV4,
        pin: String,
        identity: Identity,
        password: Zeroizing<String>,
        name: String,
    ) -> Result<Self> {
        let (requests, receiver) = mpsc::sync_channel(8);
        let (sender, events) = mpsc::sync_channel(16);
        let socket = Arc::new(Mutex::new(None));
        let client = Self {
            requests,
            events,
            socket: socket.clone(),
        };
        thread::Builder::new()
            .name("personal-network-client".into())
            .spawn(move || {
                let result = (|| -> Result<()> {
                    let mut connection = connect(address, &pin, &identity, &password, &name)?;
                    drop(password);
                    let id = Uuid::parse_str(connection.connection_id())?;
                    *socket.lock() = Some(Socket(connection.shutdown_handle()?));
                    sender
                        .send(ClientEvent::Waiting {
                            id,
                            server: connection.device_id().to_owned(),
                        })
                        .map_err(|_| anyhow::anyhow!("Client closed"))?;
                    let welcome =
                        serde_json::from_slice(&connection.read_frame(CONSENT_TIMEOUT).context(
                            "Access not granted. Request a new session on the laptop.",
                        )?)?;
                    let Response::Connected { hostname, projects } = welcome else {
                        anyhow::bail!("Invalid welcome")
                    };
                    sender
                        .send(ClientEvent::Connected { hostname, projects })
                        .map_err(|_| anyhow::anyhow!("Client closed"))?;
                    loop {
                        let (request, heartbeat) =
                            match receiver.recv_timeout(Duration::from_secs(5)) {
                                Ok(request) => (request, false),
                                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                                Err(mpsc::RecvTimeoutError::Timeout) => (Request::Projects, true),
                            };
                        connection.write_frame(&serde_json::to_vec(&request)?, IO_TIMEOUT)?;
                        let response = serde_json::from_slice(&connection.read_frame(IO_TIMEOUT)?)?;
                        if !heartbeat {
                            sender
                                .send(ClientEvent::Received(request, response))
                                .map_err(|_| anyhow::anyhow!("Client closed"))?;
                        }
                    }
                })();
                socket.lock().take();
                if let Err(error) = result
                    && sender.send(ClientEvent::Closed(error)).is_err()
                {
                    log::debug!("Desktop closed the connection");
                }
            })?;
        Ok(client)
    }

    pub fn send(&self, request: Request) -> Result<()> {
        self.requests.try_send(request).map_err(|_| {
            anyhow::anyhow!("Connection busy or unavailable. Your draft is still here.")
        })
    }

    pub fn poll(&self) -> Option<ClientEvent> {
        self.events.try_recv().ok()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.socket.lock().take();
    }
}
