mod protocol;
mod tls;

#[cfg(test)]
mod tests;

use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{ParamsString, SaltString},
};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use parking_lot::Mutex;
use rustls::{ServerConfig, ServerConnection, Stream};
use zeroize::Zeroizing;

use protocol::{CURRENT, Protocol};
pub use protocol::{PROTOCOL_VERSION, ProtocolMismatch};
pub use tls::Identity;

pub const MAX_FRAME_SIZE: usize = 8 * 1024 * 1024;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PASSWORD_BYTES: usize = 1024;
const MAX_NAME_BYTES: usize = 255;
const MAX_CONNECTIONS: usize = 8;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_ATTEMPTS: usize = 32;
const MAX_ATTEMPTS_PER_ADDRESS: usize = 6;

#[derive(Clone)]
pub struct Password(Arc<Zeroizing<String>>);

impl Password {
    pub fn new(password: &str) -> Result<Self> {
        validate_password(password)?;
        let mut salt = [0; 16];
        SystemRandom::new().fill(&mut salt)?;
        let salt = SaltString::encode_b64(&salt)?;
        let hash = Argon2::default().hash_password(password.as_bytes(), &salt)?;
        Ok(Self(Arc::new(Zeroizing::new(hash.to_string()))))
    }

    pub fn from_secret(secret: &[u8]) -> Result<Self> {
        let encoded = std::str::from_utf8(secret)?;
        let hash = PasswordHash::new(encoded)?;
        let salt = hash.salt.context("Missing password salt")?;
        ensure!(
            hash.algorithm.as_str() == "argon2id"
                && hash.version == Some(19)
                && hash.params == ParamsString::try_from(argon2::Params::default())?
                && hash.hash.is_some_and(|value| value.len() == 32)
                && salt.decode_b64(&mut [0; 16])?.len() == 16,
            "Unsupported server password hash"
        );
        Ok(Self(Arc::new(Zeroizing::new(encoded.to_owned()))))
    }

    pub fn secret_bytes(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }

    fn verify(&self, password: &[u8]) -> Result<()> {
        let hash = PasswordHash::new(&self.0)?;
        Argon2::default()
            .verify_password(password, &hash)
            .map_err(|_| anyhow::anyhow!("Authentication failed"))
    }
}

fn validate_password(password: &str) -> Result<()> {
    ensure!(
        password.len() <= MAX_PASSWORD_BYTES && !password.trim().is_empty(),
        "Enter a non-empty server password of at most {MAX_PASSWORD_BYTES} bytes"
    );
    Ok(())
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        name.len() <= MAX_NAME_BYTES
            && !name.chars().any(|character| character.is_control()
                || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')),
        "Invalid device name"
    );
    Ok(())
}

fn allowed_address(address: Ipv4Addr) -> bool {
    address.is_private()
        || (cfg!(any(test, feature = "test-support")) && address == Ipv4Addr::LOCALHOST)
}

fn ipv4(address: SocketAddr) -> Result<SocketAddrV4> {
    match address {
        SocketAddr::V4(address) if allowed_address(*address.ip()) => Ok(address),
        _ => bail!("Choose a private IPv4 address on the local network"),
    }
}

#[derive(Default)]
struct Admission {
    active: usize,
    attempts: VecDeque<(Instant, Ipv4Addr)>,
}

struct Permit(Arc<Mutex<Admission>>);

impl Permit {
    fn acquire(admission: &Arc<Mutex<Admission>>, address: Ipv4Addr, now: Instant) -> Option<Self> {
        let mut state = admission.lock();
        state
            .attempts
            .retain(|(time, _)| now.duration_since(*time) < RATE_WINDOW);
        if state.active >= MAX_CONNECTIONS
            || state.attempts.len() >= MAX_ATTEMPTS
            || state
                .attempts
                .iter()
                .filter(|(_, peer)| *peer == address)
                .count()
                >= MAX_ATTEMPTS_PER_ADDRESS
        {
            return None;
        }
        state.attempts.push_back((now, address));
        state.active += 1;
        Some(Self(admission.clone()))
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.lock().active -= 1;
    }
}

pub struct Listener {
    socket: TcpListener,
    config: Arc<ServerConfig>,
    password: Password,
    admission: Arc<Mutex<Admission>>,
}

impl Listener {
    pub fn bind(address: SocketAddrV4, identity: &Identity, password: &Password) -> Result<Self> {
        ipv4(address.into())?;
        let config = identity.server_config()?;
        let socket = TcpListener::bind(address)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            config,
            password: password.clone(),
            admission: Arc::default(),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddrV4> {
        ipv4(self.socket.local_addr()?)
    }

    pub fn try_accept(&self) -> Result<Option<Incoming>> {
        let (socket, address) = match self.socket.accept() {
            Ok(accepted) => accepted,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Ok(peer) = ipv4(address) else {
            return Ok(None);
        };
        let now = Instant::now();
        let Some(permit) = Permit::acquire(&self.admission, *peer.ip(), now) else {
            return Ok(None);
        };
        socket.set_nonblocking(false)?;
        socket.set_nodelay(true)?;
        Ok(Some(Incoming {
            socket: TimedSocket {
                socket,
                deadline: now + AUTH_TIMEOUT,
            },
            peer,
            config: self.config.clone(),
            password: self.password.clone(),
            permit,
        }))
    }
}

pub struct Incoming {
    socket: TimedSocket,
    peer: SocketAddrV4,
    config: Arc<ServerConfig>,
    password: Password,
    permit: Permit,
}

impl Incoming {
    pub fn peer_addr(&self) -> SocketAddrV4 {
        self.peer
    }

    pub fn shutdown_handle(&self) -> Result<TcpStream> {
        Ok(self.socket.socket.try_clone()?)
    }

    pub fn authenticate(self) -> Result<Connection> {
        let server = ServerConnection::new(self.config)?;
        let mut channel = Channel::handshake(server.into(), self.socket)?;
        let device_id = tls::peer_id(&channel.tls)?;
        channel.negotiate(CURRENT)?;
        let name = String::from_utf8(channel.receive(MAX_NAME_BYTES)?)
            .map_err(|_| anyhow::anyhow!("Invalid device name"))?;
        validate_name(&name)?;
        let password = Zeroizing::new(channel.receive(MAX_PASSWORD_BYTES)?);
        let verification = self.password.verify(&password);
        drop(password);
        if let Err(error) = verification {
            channel.send(&[0])?;
            return Err(error);
        }
        let mut identifier = [0; 16];
        SystemRandom::new().fill(&mut identifier)?;
        channel.send(&identifier)?;
        Ok(Connection {
            channel,
            peer: self.peer,
            device_id,
            device_name: name.trim().to_owned(),
            connection_id: hex::encode(identifier),
            _permit: Some(self.permit),
        })
    }
}

pub fn connect(
    address: SocketAddrV4,
    pin: &str,
    identity: &Identity,
    password: &str,
    device_name: &str,
) -> Result<Connection> {
    validate_password(password)?;
    validate_name(device_name)?;
    let mut channel = client_channel(address, pin, identity)?;
    let device_id = tls::peer_id(&channel.tls)?;
    channel.negotiate(CURRENT)?;
    channel.send(device_name.as_bytes())?;
    channel.send(password.as_bytes())?;
    let identifier = channel.receive(16)?;
    ensure!(identifier.len() == 16, "Authentication failed");
    Ok(Connection {
        channel,
        peer: address,
        device_id,
        device_name: String::new(),
        connection_id: hex::encode(identifier),
        _permit: None,
    })
}

fn client_channel(address: SocketAddrV4, pin: &str, identity: &Identity) -> Result<Channel> {
    ipv4(address.into())?;
    let client = identity.client(*address.ip(), pin)?;
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let socket = TcpStream::connect_timeout(&address.into(), AUTH_TIMEOUT)?;
    socket.set_nodelay(true)?;
    Channel::handshake(client.into(), TimedSocket { socket, deadline })
}

/// The peer has authenticated. Project access still requires fresh local consent.
pub struct Connection {
    channel: Channel,
    peer: SocketAddrV4,
    device_id: String,
    device_name: String,
    connection_id: String,
    _permit: Option<Permit>,
}

impl Connection {
    pub fn peer_addr(&self) -> SocketAddrV4 {
        self.peer
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn shutdown_handle(&self) -> Result<TcpStream> {
        Ok(self.channel.socket.socket.try_clone()?)
    }

    pub fn read_frame(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.channel.set_timeout(timeout)?;
        self.channel.receive(MAX_FRAME_SIZE)
    }

    pub fn write_frame(&mut self, bytes: &[u8], timeout: Duration) -> Result<()> {
        self.channel.set_timeout(timeout)?;
        self.channel.send(bytes)
    }
}

struct TimedSocket {
    socket: TcpStream,
    deadline: Instant,
}

impl TimedSocket {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for TimedSocket {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(bytes)
    }
}

impl Write for TimedSocket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

struct Channel {
    tls: rustls::Connection,
    socket: TimedSocket,
    // A timeout may leave part of the frame consumed. Retrying could interpret
    // payload bytes as the length of the next message.
    failed: bool,
}

impl Channel {
    fn handshake(mut tls: rustls::Connection, mut socket: TimedSocket) -> Result<Self> {
        tls.complete_io(&mut socket)?;
        ensure!(
            !tls.is_handshaking() && tls.alpn_protocol() == Some(tls::PROTOCOL),
            "Expected a Zed-Personal TLS connection"
        );
        Ok(Self {
            tls,
            socket,
            failed: false,
        })
    }

    fn negotiate(&mut self, local: Protocol) -> Result<()> {
        let hello = local.encode();
        self.send(&hello)?;
        let peer = self.receive(hello.len())?;
        local.check(Protocol::decode(&peer)?)
    }

    fn set_timeout(&mut self, timeout: Duration) -> Result<()> {
        self.socket.deadline = Instant::now()
            .checked_add(timeout)
            .context("Invalid timeout")?;
        Ok(())
    }

    fn receive(&mut self, maximum: usize) -> Result<Vec<u8>> {
        ensure!(!self.failed, "Connection closed after a frame error");
        self.socket.remaining()?;
        let result = match &mut self.tls {
            rustls::Connection::Client(client) => {
                receive(&mut Stream::new(client, &mut self.socket), maximum)
            }
            rustls::Connection::Server(server) => {
                receive(&mut Stream::new(server, &mut self.socket), maximum)
            }
        };
        self.failed = result.is_err();
        result
    }

    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(!self.failed, "Connection closed after a frame error");
        ensure!(bytes.len() <= MAX_FRAME_SIZE, "Frame too large");
        self.socket.remaining()?;
        let result = match &mut self.tls {
            rustls::Connection::Client(client) => {
                send(&mut Stream::new(client, &mut self.socket), bytes)
            }
            rustls::Connection::Server(server) => {
                send(&mut Stream::new(server, &mut self.socket), bytes)
            }
        };
        self.failed = result.is_err();
        result
    }
}

fn receive(stream: &mut impl Read, maximum: usize) -> Result<Vec<u8>> {
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let length = usize::try_from(u32::from_be_bytes(header))?;
    ensure!(length <= maximum, "Frame too large");
    // Clear partial credentials even when the peer disconnects mid-frame.
    let mut bytes = Zeroizing::new(vec![0; length]);
    stream.read_exact(&mut bytes)?;
    Ok(std::mem::take(&mut *bytes))
}

fn send(stream: &mut impl Write, bytes: &[u8]) -> Result<()> {
    stream.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
    stream.write_all(bytes)?;
    stream.flush()?;
    Ok(())
}
