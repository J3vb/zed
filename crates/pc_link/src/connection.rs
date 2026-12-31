//! Both sides of a connection: the server listens, the client connects.

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use parking_lot::Mutex;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::Semaphore,
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::{
    Identity, PcId, PcKind, clean_name,
    discovery::{self, Answer, FoundPc},
    identity::peer_id,
    wire::{Frame, Header, read_frame, read_message, write_frame, write_message},
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(180);
const PING_INTERVAL: Duration = Duration::from_secs(5);
const MAX_SILENCE: Duration = Duration::from_secs(16);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(4);
const SEARCH_TIME: Duration = Duration::from_secs(1);
const MAX_CONNECTIONS: usize = 8;

/// What one PC tells the other about itself.
#[derive(Clone, Debug)]
pub(crate) struct AboutThisPc {
    pub name: String,
    pub kind: PcKind,
    pub version: String,
}

#[derive(Clone, Debug)]
pub(crate) struct OtherPc {
    pub id: PcId,
    pub name: String,
    pub kind: PcKind,
    pub version: String,
    pub address: Ipv4Addr,
}

pub(crate) struct Session {
    pub pc: OtherPc,
    /// Dropping this ends the connection.
    pub outgoing: mpsc::UnboundedSender<Frame>,
    /// Ends when the connection does.
    pub incoming: mpsc::UnboundedReceiver<Frame>,
    /// Is done when the connection has ended, and everything was sent before that.
    pub ended: oneshot::Receiver<()>,
}

pub(crate) enum Event {
    Started,
    Failed(anyhow::Error),
    /// A new PC wants to connect. Answer with whether that is allowed.
    Asked {
        pc: OtherPc,
        code: PairingCode,
        answer: oneshot::Sender<bool>,
    },
    /// The PC that asked went away before there was an answer.
    StoppedAsking,
    ShowCode(PairingCode),
    /// The server does not know this PC any more.
    Forgotten,
    Connected {
        session: Session,
        is_new: bool,
    },
}

pub(crate) type Events = mpsc::UnboundedSender<Event>;

#[derive(Serialize, Deserialize)]
struct Hello {
    name: String,
    kind: PcKind,
    version: String,
    /// Asks to be allowed, even when the server already knows this PC.
    wants_to_pair: bool,
}

#[derive(Serialize, Deserialize)]
struct Welcome {
    name: String,
    kind: PcKind,
    version: String,
    state: WelcomeState,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WelcomeState {
    Known,
    /// Goes on with [`pairing_code_for_client`].
    Pairing,
    NotKnown,
    /// Another PC is asking right now.
    Busy,
}

/// Six digits that are the same on both PCs only when nobody sits in between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingCode(String);

impl PairingCode {
    fn new(server: &PcId, client: &PcId, server_nonce: &str, client_nonce: &str) -> Self {
        let hash = hash("code", &[server, client, server_nonce, client_nonce]);
        let number = hash
            .iter()
            .take(8)
            .fold(0u64, |number, byte| number << 8 | u64::from(*byte));
        Self(format!("{:06}", number % 1_000_000))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn hash(purpose: &str, parts: &[&str]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in std::iter::once(&purpose).chain(parts) {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().into()
}

fn nonce() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes)?;
    Ok(hex::encode(bytes))
}

// The client commits to its number before it sees the server's. Someone in
// between would otherwise try numbers until both PCs show the same code.
fn commitment(server: &PcId, client: &PcId, client_nonce: &str) -> String {
    hex::encode(hash("commitment", &[server, client, client_nonce]))
}

async fn pairing_code_for_client(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    server: &PcId,
    client: &PcId,
) -> Result<PairingCode> {
    let client_nonce = nonce()?;
    let commitment = commitment(server, client, &client_nonce);
    write_message(stream, &commitment, HANDSHAKE_TIMEOUT).await?;
    let server_nonce: String = read_message(stream, HANDSHAKE_TIMEOUT).await?;
    write_message(stream, &client_nonce, HANDSHAKE_TIMEOUT).await?;
    Ok(PairingCode::new(
        server,
        client,
        &server_nonce,
        &client_nonce,
    ))
}

async fn pairing_code_for_server(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    server: &PcId,
    client: &PcId,
) -> Result<PairingCode> {
    let expected: String = read_message(stream, HANDSHAKE_TIMEOUT).await?;
    let server_nonce = nonce()?;
    write_message(stream, &server_nonce, HANDSHAKE_TIMEOUT).await?;
    let client_nonce: String = read_message(stream, HANDSHAKE_TIMEOUT).await?;
    if commitment(server, client, &client_nonce) != expected {
        bail!("the other PC changed its number");
    }
    Ok(PairingCode::new(
        server,
        client,
        &server_nonce,
        &client_nonce,
    ))
}

pub(crate) struct Server {
    pub identity: Identity,
    pub about: AboutThisPc,
    pub port: u16,
    /// The one PC that may connect without asking.
    pub known: Arc<Mutex<Option<PcId>>>,
    pub events: Events,
}

impl Server {
    /// Runs until it is dropped. Starts again by itself when the port is taken.
    pub async fn run(self) {
        let server = Arc::new(self);
        loop {
            if let Err(error) = server.clone().listen().await {
                server.send(Event::Failed(error));
            }
            sleep(RECONNECT_INTERVAL).await;
        }
    }

    fn send(&self, event: Event) {
        // Nobody is listening any more when Zed closes.
        self.events.unbounded_send(event).ok();
    }

    async fn listen(self: Arc<Self>) -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, self.port))
            .await
            .with_context(|| format!("port {} is in use", self.port))?;
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, self.port))
            .await
            .with_context(|| format!("port {} is in use", self.port))?;
        let answer = Answer {
            id: self.identity.id(),
            name: self.about.name.clone(),
            kind: self.about.kind,
            port: self.port,
        };
        let acceptor = TlsAcceptor::from(self.identity.server_config()?);
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let asking = Arc::new(Semaphore::new(1));
        self.send(Event::Started);

        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            if let Err(error) = discovery::answer_questions(socket, answer).await {
                log::error!("my pcs: this PC can not be found: {error:#}");
            }
        });
        loop {
            while tasks.try_join_next().is_some() {}
            let Ok((stream, SocketAddr::V4(address))) = listener.accept().await else {
                sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            if !discovery::is_home_address(*address.ip()) {
                continue;
            }
            tasks.spawn({
                let server = self.clone();
                let acceptor = acceptor.clone();
                let asking = asking.clone();
                async move {
                    let _slot = slot;
                    if let Err(error) = server.serve(stream, address, acceptor, asking).await {
                        log::info!("my pcs: connection from {address} ended: {error:#}");
                    }
                }
            });
        }
    }

    async fn serve(
        &self,
        stream: TcpStream,
        address: SocketAddrV4,
        acceptor: TlsAcceptor,
        asking: Arc<Semaphore>,
    ) -> Result<()> {
        stream.set_nodelay(true)?;
        let mut stream = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await??;
        let client = peer_id(stream.get_ref().1)?;
        let hello: Hello = read_message(&mut stream, HANDSHAKE_TIMEOUT).await?;
        let pc = OtherPc {
            id: client.clone(),
            name: clean_name(&hello.name),
            kind: hello.kind,
            version: hello.version,
            address: *address.ip(),
        };
        let mut turn = None;
        let state = if hello.wants_to_pair {
            turn = asking.try_acquire_owned().ok();
            if turn.is_some() {
                WelcomeState::Pairing
            } else {
                WelcomeState::Busy
            }
        } else if self.known.lock().as_ref() == Some(&client) {
            WelcomeState::Known
        } else {
            WelcomeState::NotKnown
        };
        let goes_on = matches!(state, WelcomeState::Known | WelcomeState::Pairing);
        let welcome = Welcome {
            name: self.about.name.clone(),
            kind: self.about.kind,
            version: self.about.version.clone(),
            state,
        };
        write_message(&mut stream, &welcome, HANDSHAKE_TIMEOUT).await?;
        if !goes_on {
            return Ok(());
        }

        if turn.is_some() {
            let code = pairing_code_for_server(&mut stream, &self.identity.id(), &client).await?;
            let (answer, answered) = oneshot::channel();
            self.send(Event::Asked {
                pc: pc.clone(),
                code,
                answer,
            });
            // The client sends nothing while it waits, so any read means that it left.
            let answered = tokio::select! {
                answered = timeout(ANSWER_TIMEOUT, answered) => answered,
                _ = read_message::<bool>(&mut stream, ANSWER_TIMEOUT * 2) => {
                    self.send(Event::StoppedAsking);
                    bail!("the other PC stopped asking");
                }
            };
            let is_allowed = match answered {
                Ok(answer) => answer.unwrap_or(false),
                Err(_) => {
                    self.send(Event::StoppedAsking);
                    false
                }
            };
            write_message(&mut stream, &is_allowed, HANDSHAKE_TIMEOUT).await?;
            if !is_allowed {
                return Ok(());
            }
        }

        let is_new = turn.is_some();
        drop(turn);
        let (session, connection) = session(stream, pc);
        self.send(Event::Connected { session, is_new });
        connection.await
    }
}

pub(crate) struct Client {
    pub identity: Identity,
    pub about: AboutThisPc,
    pub port: u16,
    pub events: Events,
}

impl Client {
    fn send(&self, event: Event) {
        self.events.unbounded_send(event).ok();
    }

    /// Asks the server to be allowed, then stays connected until that ends.
    pub async fn pair(&self, found: &FoundPc) -> Result<()> {
        let (mut stream, welcome) = self.connect(&found.id, found.address, true).await?;
        match welcome.state {
            WelcomeState::Pairing => {}
            WelcomeState::Busy => bail!("Another PC is asking right now. Try again in a minute."),
            state => bail!("unexpected answer from the other PC: {state:?}"),
        }
        let code = pairing_code_for_client(&mut stream, &found.id, &self.identity.id()).await?;
        self.send(Event::ShowCode(code));
        let is_allowed: bool = read_message(&mut stream, ANSWER_TIMEOUT * 2).await?;
        if !is_allowed {
            bail!("{} did not allow it.", clean_name(&welcome.name));
        }
        self.stay(stream, found, welcome, true).await
    }

    /// Looks for the server and connects, again and again. Ends only when the
    /// server does not know this PC any more.
    pub async fn keep_connected(&self, server: PcId, mut address: Option<Ipv4Addr>) {
        loop {
            match self.find_and_connect(&server, &mut address).await {
                Ok(true) => {}
                Ok(false) => {
                    self.send(Event::Forgotten);
                    return;
                }
                Err(error) => log::debug!("my pcs: not connected: {error:#}"),
            }
            sleep(RECONNECT_INTERVAL).await;
        }
    }

    async fn find_and_connect(
        &self,
        server: &PcId,
        address: &mut Option<Ipv4Addr>,
    ) -> Result<bool> {
        let found = discovery::find(self.port, address.as_slice(), SEARCH_TIME, Some(server))
            .await?
            .pop()
            .context("not found")?;
        let (stream, welcome) = self.connect(server, found.address, false).await?;
        match welcome.state {
            WelcomeState::Known => {}
            WelcomeState::NotKnown => return Ok(false),
            state => bail!("unexpected answer from the other PC: {state:?}"),
        }
        *address = Some(*found.address.ip());
        self.stay(stream, &found, welcome, false).await?;
        Ok(true)
    }

    async fn connect(
        &self,
        server: &PcId,
        address: SocketAddrV4,
        wants_to_pair: bool,
    ) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, Welcome)> {
        let connector = TlsConnector::from(self.identity.client_config(server)?);
        let stream = timeout(HANDSHAKE_TIMEOUT, TcpStream::connect(address)).await??;
        stream.set_nodelay(true)?;
        let name = ServerName::from(std::net::IpAddr::V4(*address.ip()));
        let mut stream = timeout(HANDSHAKE_TIMEOUT, connector.connect(name, stream)).await??;
        peer_id(stream.get_ref().1)?;
        let hello = Hello {
            name: self.about.name.clone(),
            kind: self.about.kind,
            version: self.about.version.clone(),
            wants_to_pair,
        };
        write_message(&mut stream, &hello, HANDSHAKE_TIMEOUT).await?;
        let welcome = read_message(&mut stream, HANDSHAKE_TIMEOUT).await?;
        Ok((stream, welcome))
    }

    async fn stay(
        &self,
        stream: impl AsyncRead + AsyncWrite,
        found: &FoundPc,
        welcome: Welcome,
        is_new: bool,
    ) -> Result<()> {
        let pc = OtherPc {
            id: found.id.clone(),
            name: clean_name(&welcome.name),
            kind: welcome.kind,
            version: welcome.version,
            address: *found.address.ip(),
        };
        let (session, connection) = session(stream, pc);
        self.send(Event::Connected { session, is_new });
        if let Err(error) = connection.await {
            log::info!("my pcs: connection ended: {error:#}");
        }
        Ok(())
    }
}

fn session(
    stream: impl AsyncRead + AsyncWrite,
    pc: OtherPc,
) -> (Session, impl Future<Output = Result<()>>) {
    let (outgoing, mut to_send) = mpsc::unbounded::<Frame>();
    let (received, incoming) = mpsc::unbounded();
    let (is_open, ended) = oneshot::channel::<()>();
    let connection = async move {
        let _is_open = is_open;
        let (mut reader, mut writer) = tokio::io::split(stream);
        let read = async {
            loop {
                let frame = read_frame(&mut reader, MAX_SILENCE).await?;
                if !matches!(frame.header, Header::Ping | Header::Unknown)
                    && received.unbounded_send(frame).is_err()
                {
                    return anyhow::Ok(());
                }
            }
        };
        let write = async {
            loop {
                let frame = match timeout(PING_INTERVAL, to_send.next()).await {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return anyhow::Ok(()),
                    Err(_) => Header::Ping.into(),
                };
                write_frame(&mut writer, &frame, MAX_SILENCE).await?;
            }
        };
        tokio::select! {
            result = read => result,
            result = write => result,
        }
    };
    let session = Session {
        pc,
        outgoing,
        incoming,
        ended,
    };
    (session, connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn codes(tamper: bool) -> (Result<PairingCode>, Result<PairingCode>) {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let (server_id, client_id) = ("aa".to_string(), "bb".to_string());
        let seen_by_server = if tamper {
            "cc".into()
        } else {
            client_id.clone()
        };
        tokio::join!(
            pairing_code_for_client(&mut client, &server_id, &client_id),
            pairing_code_for_server(&mut server, &server_id, &seen_by_server),
        )
    }

    #[tokio::test]
    async fn both_pcs_show_the_same_new_code() -> Result<()> {
        let (client, server) = codes(false).await;
        let code = client?;
        assert_eq!(code, server?);
        assert_eq!(code.as_str().len(), 6);
        assert_ne!(code, codes(false).await.0?);
        Ok(())
    }

    #[tokio::test]
    async fn a_pc_in_between_is_noticed() {
        assert!(codes(true).await.1.is_err());
    }

    #[test]
    fn the_code_depends_on_both_keys_and_numbers() {
        let code = |parts: [&str; 4]| {
            PairingCode::new(
                &parts[0].to_string(),
                &parts[1].to_string(),
                parts[2],
                parts[3],
            )
        };
        let expected = code(["a", "b", "c", "d"]);
        for other in [
            ["x", "b", "c", "d"],
            ["a", "x", "c", "d"],
            ["a", "b", "x", "d"],
            ["a", "b", "c", "x"],
            ["ab", "", "c", "d"],
        ] {
            assert_ne!(expected, code(other));
        }
    }
}
