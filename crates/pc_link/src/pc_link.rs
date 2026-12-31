//! Connects two PCs on the home network: a laptop and a desktop. The user picks
//! which one is the server, and can switch that later. They find each other, pair
//! once and stay connected. Other features send their data with
//! [`PcLink::request`] and [`PcLink::handle`].

mod connection;
mod discovery;
mod identity;
mod wire;

use std::{net::Ipv4Addr, rc::Rc, sync::Arc, time::Duration};

use anyhow::{Context as _, Result, anyhow, bail};
use collections::HashMap;
use credentials_provider::CredentialsProvider;
use db::kvp::KeyValueStore;
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Global, SharedString, Task};
use gpui_tokio::Tokio;
use parking_lot::Mutex;
use release_channel::AppVersion;
use semver::Version;
use serde::{Deserialize, Serialize};
use util::ResultExt as _;

use connection::{AboutThisPc, Client, Event, OtherPc, Server, Session};
use wire::{Frame, Header, MAX_BODY};

pub use connection::PairingCode;
pub use discovery::FoundPc;
pub use identity::{Identity, PcId};

/// Always the same, so a firewall rule keeps working.
const PORT: u16 = 47815;
const STORE_KEY: &str = "pc_link";
const IDENTITY_URL: &str = "zed-personal://my-pcs";
const SEARCH_TIME: Duration = Duration::from_secs(1);
const SEARCH_INTERVAL: Duration = Duration::from_secs(2);
const MAX_NAME: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PcKind {
    Laptop,
    Desktop,
}

impl PcKind {
    pub fn other(self) -> Self {
        match self {
            Self::Laptop => Self::Desktop,
            Self::Desktop => Self::Laptop,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Laptop => "Laptop",
            Self::Desktop => "Desktop",
        }
    }

    pub fn lowercase(self) -> &'static str {
        match self {
            Self::Laptop => "laptop",
            Self::Desktop => "desktop",
        }
    }

    /// A PC with a battery is a laptop.
    fn of_this_pc() -> Self {
        #[cfg(debug_assertions)]
        match std::env::var("ZED_PC_KIND").as_deref() {
            Ok("laptop") => return Self::Laptop,
            Ok("desktop") => return Self::Desktop,
            _ => {}
        }
        if has_battery() {
            Self::Laptop
        } else {
            Self::Desktop
        }
    }
}

/// The server waits until the client connects and keeps the main copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Server,
    Client,
}

impl Role {
    pub fn other(self) -> Self {
        match self {
            Self::Server => Self::Client,
            Self::Client => Self::Server,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Server => "Server",
            Self::Client => "Client",
        }
    }

    pub fn lowercase(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
        }
    }
}

#[cfg(windows)]
fn has_battery() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is valid for the whole call.
    let result = unsafe { GetSystemPowerStatus(&mut status) };
    result
        .context("could not read the power status")
        .log_err()
        .is_some()
        && status.BatteryFlag != UNKNOWN
        && status.BatteryFlag & NO_BATTERY == 0
}

#[cfg(not(windows))]
fn has_battery() -> bool {
    std::fs::read_dir("/sys/class/power_supply").is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("BAT"))
    })
}

/// The other PC picks its own name, so keep it short and free of tricks.
fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(character, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
        .take(MAX_NAME)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Unnamed PC".into()
    } else {
        name.into()
    }
}

/// The PC that this one is paired with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPc {
    pub id: PcId,
    pub name: String,
    pub kind: PcKind,
    /// Where it was the last time that the PCs were connected.
    pub last_address: Option<Ipv4Addr>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    role: Option<Role>,
    /// From before the user could choose a role.
    #[serde(skip_serializing)]
    is_server: bool,
    paired: Option<PairedPc>,
}

impl Stored {
    fn with_role(mut self) -> Self {
        if self.role.is_none() {
            if self.is_server {
                self.role = Some(Role::Server);
            } else if self.paired.is_some() {
                self.role = Some(Role::Client);
            }
        }
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotPaired,
    /// Not seen since Zed started.
    NotFound,
    /// Was connected before, since Zed started.
    Off,
    Connected,
    /// Connected, but nothing is sent until both have the same version.
    DifferentVersions {
        this_pc_is_older: bool,
    },
}

impl Status {
    pub fn is_connected(self) -> bool {
        matches!(self, Self::Connected | Self::DifferentVersions { .. })
    }
}

/// What the page for pairing shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// The other PC has not shown its code yet.
    Connecting { name: SharedString },
    /// This client waits for a click on the server.
    WaitingForAllow {
        name: SharedString,
        code: PairingCode,
    },
    /// Another PC wants to connect to this server.
    Asked {
        name: SharedString,
        kind: PcKind,
        code: PairingCode,
    },
}

type Handler = Rc<dyn Fn(Vec<u8>, &mut App) -> Task<Result<Vec<u8>>>>;

struct Connected {
    pc: OtherPc,
    outgoing: mpsc::UnboundedSender<Frame>,
    waiting: HashMap<u64, oneshot::Sender<Result<Vec<u8>>>>,
    switching: Option<Switching>,
    ended: Option<oneshot::Receiver<()>>,
    _task: Task<()>,
}

/// Switching roles ends the connection, so first both PCs have to know about it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switching {
    /// This PC asked, and switches when the other one answers.
    Asked,
    /// The other PC asked. It ends the connection when it has the answer, and
    /// then this one switches too.
    Answered,
}

struct Config {
    about: AboutThisPc,
    port: u16,
    store_key: String,
    credentials: Arc<dyn CredentialsProvider>,
}

pub struct PcLink {
    config: Config,
    stored: Stored,
    known: Arc<Mutex<Option<PcId>>>,
    connected: Option<Connected>,
    was_connected: bool,
    pairing: Option<Pairing>,
    answer: Option<oneshot::Sender<bool>>,
    problem: Option<SharedString>,
    handlers: HashMap<&'static str, Handler>,
    next_request: u64,
    /// The server, or the search for it. Replacing it stops what ran before.
    network_task: Task<()>,
    save_task: Task<()>,
}

struct GlobalPcLink(Entity<PcLink>);

impl Global for GlobalPcLink {}

pub enum PcLinkEvent {
    /// Sending can start, or start again.
    Connected,
    Disconnected,
    /// A new PC wants to connect and the user has to answer.
    Asked,
    /// Here, or on the other PC.
    RoleChanged,
}

impl gpui::EventEmitter<PcLinkEvent> for PcLink {}

pub fn init(cx: &mut App) {
    let config = Config {
        about: AboutThisPc {
            name: clean_name(&sysinfo::System::host_name().unwrap_or_default()),
            kind: PcKind::of_this_pc(),
            version: AppVersion::global(cx).to_string(),
        },
        port: PORT,
        store_key: STORE_KEY.into(),
        credentials: zed_credentials_provider::global(cx),
    };
    let link = cx.new(|cx| PcLink::new(config, cx));
    cx.set_global(GlobalPcLink(link));
}

impl PcLink {
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalPcLink>().map(|link| link.0.clone())
    }

    fn new(config: Config, cx: &mut Context<Self>) -> Self {
        let stored: Stored = KeyValueStore::global(cx)
            .read_kvp(&config.store_key)
            .log_err()
            .flatten()
            .and_then(|text| serde_json::from_str::<Stored>(&text).log_err())
            .unwrap_or_default()
            .with_role();
        let mut this = Self {
            known: Arc::new(Mutex::new(stored.paired.as_ref().map(|pc| pc.id.clone()))),
            config,
            stored,
            connected: None,
            was_connected: false,
            pairing: None,
            answer: None,
            problem: None,
            handlers: HashMap::default(),
            next_request: 0,
            network_task: Task::ready(()),
            save_task: Task::ready(()),
        };
        this.start_network(cx);
        this
    }

    pub fn this_pc(&self) -> PcKind {
        self.config.about.kind
    }

    /// `None` until the user chose one.
    pub fn role(&self) -> Option<Role> {
        self.stored.role
    }

    pub fn is_server(&self) -> bool {
        self.stored.role == Some(Role::Server)
    }

    /// The kind of the PC that is the server, when there are two.
    pub fn server_pc(&self) -> Option<PcKind> {
        let other = self.stored.paired.as_ref()?;
        Some(if self.is_server() {
            self.this_pc()
        } else {
            other.kind
        })
    }

    pub fn paired_pc(&self) -> Option<&PairedPc> {
        self.stored.paired.as_ref()
    }

    pub fn pairing(&self) -> Option<&Pairing> {
        self.pairing.as_ref()
    }

    /// Why the last thing that was tried did not work.
    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    pub fn status(&self) -> Status {
        if self.stored.paired.is_none() {
            return Status::NotPaired;
        }
        match &self.connected {
            None if self.was_connected => Status::Off,
            None => Status::NotFound,
            Some(connected) if connected.pc.version == self.config.about.version => {
                Status::Connected
            }
            Some(connected) => {
                let parse = |version: &str| version.parse::<Version>().ok();
                Status::DifferentVersions {
                    this_pc_is_older: parse(&self.config.about.version)
                        < parse(&connected.pc.version),
                }
            }
        }
    }

    pub fn set_role(&mut self, role: Role, cx: &mut Context<Self>) {
        if self.stored.role == Some(role) {
            return;
        }
        self.stored.role = Some(role);
        self.problem = None;
        self.stop_pairing();
        self.disconnected(cx);
        self.save(cx);
        cx.emit(PcLinkEvent::RoleChanged);
        self.start_network(cx);
        cx.notify();
    }

    /// Makes the server the client and the other way around. When the other PC is
    /// not connected, the user has to do the same there.
    pub fn switch_roles(&mut self, cx: &mut Context<Self>) {
        let Some(role) = self.stored.role else {
            return;
        };
        if self.status() != Status::Connected {
            self.set_role(role.other(), cx);
            return;
        }
        self.problem = None;
        if self.send(Header::SwitchRoles.into()).log_err().is_some()
            && let Some(connected) = &mut self.connected
        {
            connected.switching = Some(Switching::Asked);
        }
        cx.notify();
    }

    /// Starts looking for the other PC now, instead of a little later.
    pub fn search_again(&mut self, cx: &mut Context<Self>) {
        if self.connected.is_none() && self.pairing.is_none() {
            self.start_network(cx);
        }
    }

    /// Servers in the home network that a client can pair with, looked up again
    /// and again until the receiver is dropped.
    pub fn search(&self, cx: &App) -> mpsc::UnboundedReceiver<Vec<FoundPc>> {
        let (sender, receiver) = mpsc::unbounded();
        let port = self.config.port;
        let also = self.search_addresses();
        Tokio::handle(cx).spawn(async move {
            while !sender.is_closed() {
                match discovery::find(port, &also, SEARCH_TIME, None).await {
                    Ok(found) => {
                        if sender.unbounded_send(found).is_err() {
                            return;
                        }
                    }
                    Err(error) => log::warn!("my pcs: could not search: {error:#}"),
                }
                tokio::time::sleep(SEARCH_INTERVAL).await;
            }
        });
        receiver
    }

    fn search_addresses(&self) -> Vec<Ipv4Addr> {
        if cfg!(test) {
            vec![Ipv4Addr::LOCALHOST]
        } else {
            Vec::new()
        }
    }

    /// Asks a server to be allowed.
    pub fn pair(&mut self, found: FoundPc, cx: &mut Context<Self>) {
        self.problem = None;
        self.pairing = Some(Pairing::Connecting {
            name: found.name.clone().into(),
        });
        self.run_network(cx, async move |identity, about, port, events| {
            let client = Client {
                identity,
                about,
                port,
                events: events.clone(),
            };
            if let Err(error) = client.pair(&found).await {
                events.unbounded_send(Event::Failed(error)).ok();
            }
        });
        cx.notify();
    }

    /// Stops asking the server.
    pub fn cancel_pairing(&mut self, cx: &mut Context<Self>) {
        self.stop_pairing();
        self.start_network(cx);
        cx.notify();
    }

    /// Answers the PC in [`Pairing::Asked`].
    pub fn answer_pairing(&mut self, is_allowed: bool, cx: &mut Context<Self>) {
        self.pairing = None;
        if let Some(answer) = self.answer.take()
            && answer.send(is_allowed).is_err()
        {
            self.problem = Some("The other PC stopped asking.".into());
        }
        cx.notify();
    }

    /// Forgets the other PC. When it is connected, it forgets this one too.
    pub fn remove_paired_pc(&mut self, cx: &mut Context<Self>) {
        self.send(Header::Removed.into()).log_err();
        let ended = self
            .connected
            .as_mut()
            .and_then(|connected| connected.ended.take());
        if let Some(ended) = ended
            && !self.is_server()
        {
            // The message still has to go out, and stopping the network would lose it.
            let network = std::mem::replace(&mut self.network_task, Task::ready(()));
            cx.spawn(async move |_, _| {
                ended.await.ok();
                drop(network);
            })
            .detach();
        }
        self.forget(cx);
    }

    fn forget(&mut self, cx: &mut Context<Self>) {
        self.disconnected(cx);
        self.was_connected = false;
        self.stored.paired = None;
        *self.known.lock() = None;
        self.save(cx);
        if !self.is_server() {
            self.start_network(cx);
        }
        cx.notify();
    }

    fn stop_pairing(&mut self) {
        self.pairing = None;
        self.answer = None;
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let store = KeyValueStore::global(cx);
        let key = self.config.store_key.clone();
        let stored = serde_json::to_string(&self.stored);
        let previous = std::mem::replace(&mut self.save_task, Task::ready(()));
        self.save_task = cx.background_spawn(async move {
            // In this order, or an older state could end up on disk.
            previous.await;
            if let Some(stored) = stored.log_err() {
                store.write_kvp(key, stored).await.log_err();
            }
        });
    }

    fn start_network(&mut self, cx: &mut Context<Self>) {
        if self.is_server() {
            let known = self.known.clone();
            self.run_network(cx, async move |identity, about, port, events| {
                Server {
                    identity,
                    about,
                    port,
                    known,
                    events,
                }
                .run()
                .await
            });
        } else if let (Some(Role::Client), Some(paired)) =
            (self.stored.role, self.stored.paired.clone())
        {
            self.run_network(cx, async move |identity, about, port, events| {
                Client {
                    identity,
                    about,
                    port,
                    events,
                }
                .keep_connected(paired.id, paired.last_address)
                .await
            });
        } else {
            self.network_task = Task::ready(());
        }
    }

    fn run_network<F>(
        &mut self,
        cx: &mut Context<Self>,
        run: impl FnOnce(Identity, AboutThisPc, u16, connection::Events) -> F + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        let about = self.config.about.clone();
        let port = self.config.port;
        let credentials = self.config.credentials.clone();
        self.network_task = cx.spawn(async move |this, cx| {
            let identity = match load_identity(&*credentials, cx).await {
                Ok(identity) => identity,
                Err(error) => {
                    let error = error.context("Windows could not open the key of this PC");
                    this.update(cx, |this, cx| this.on_event(Event::Failed(error), cx))
                        .ok();
                    return;
                }
            };
            let (sender, mut events) = mpsc::unbounded();
            let _network = Tokio::spawn(cx, run(identity, about, port, sender));
            while let Some(event) = events.next().await {
                if this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Started => self.problem = None,
            Event::Failed(error) => {
                log::warn!("my pcs: {error:#}");
                self.problem = Some(format!("{error:#}").into());
                if !self.is_server() {
                    self.stop_pairing();
                }
            }
            Event::Asked { pc, answer, .. } if pc.kind == self.this_pc() => {
                answer.send(false).ok();
                self.problem = Some(self.same_kind_problem(&pc.name));
            }
            Event::Asked { pc, code, answer } => {
                self.problem = None;
                self.pairing = Some(Pairing::Asked {
                    name: pc.name.into(),
                    kind: pc.kind,
                    code,
                });
                self.answer = Some(answer);
                cx.emit(PcLinkEvent::Asked);
            }
            Event::StoppedAsking => self.stop_pairing(),
            Event::ShowCode(code) => {
                if let Some(Pairing::Connecting { name }) = self.pairing.take() {
                    self.pairing = Some(Pairing::WaitingForAllow { name, code });
                }
            }
            Event::Forgotten => {
                self.problem = Some("The other PC removed this one. Connect it again.".into());
                self.forget(cx);
            }
            Event::Connected { session, is_new } => self.on_connected(session, is_new, cx),
        }
        cx.notify();
    }

    /// Chats remember whether they run on the laptop or on the desktop.
    pub fn same_kind_problem(&self, name: &str) -> SharedString {
        let kind = self.this_pc().lowercase();
        format!("{name} is a {kind} too. Zed can only connect a laptop with a desktop.").into()
    }

    fn on_connected(&mut self, session: Session, is_new: bool, cx: &mut Context<Self>) {
        let Session {
            pc,
            outgoing,
            mut incoming,
            ended,
        } = session;
        let is_known = self.known.lock().as_ref() == Some(&pc.id);
        if !is_new && !is_known {
            // Removed while it was connecting.
            return;
        }
        self.disconnected(cx);
        self.problem = None;
        if is_new {
            self.stop_pairing();
        }
        let paired = PairedPc {
            id: pc.id.clone(),
            name: pc.name.clone(),
            kind: pc.kind,
            last_address: Some(pc.address),
        };
        if self.stored.paired.as_ref() != Some(&paired) {
            *self.known.lock() = Some(pc.id.clone());
            self.stored.paired = Some(paired);
            self.save(cx);
        }
        let task = cx.spawn(async move |this, cx| {
            while let Some(frame) = incoming.next().await {
                if this
                    .update(cx, |this, cx| this.on_frame(frame, cx))
                    .is_err()
                {
                    return;
                }
            }
            this.update(cx, |this, cx| this.connection_ended(cx)).ok();
        });
        self.connected = Some(Connected {
            pc,
            outgoing,
            waiting: HashMap::default(),
            switching: None,
            ended: Some(ended),
            _task: task,
        });
        self.was_connected = true;
        cx.emit(PcLinkEvent::Connected);
    }

    fn connection_ended(&mut self, cx: &mut Context<Self>) {
        let switching = self
            .connected
            .as_ref()
            .and_then(|connected| connected.switching);
        self.disconnected(cx);
        match (switching, self.stored.role) {
            (Some(Switching::Answered), Some(role)) => {
                self.set_role(role.other(), cx);
                return;
            }
            (Some(Switching::Asked), _) => {
                self.problem =
                    Some("The connection was lost before the PCs could switch. Try again.".into());
            }
            _ => {}
        }
        if !self.is_server() {
            self.start_network(cx);
        }
    }

    fn disconnected(&mut self, cx: &mut Context<Self>) {
        if self.connected.take().is_some() {
            cx.emit(PcLinkEvent::Disconnected);
            cx.notify();
        }
    }

    fn send(&self, frame: Frame) -> Result<()> {
        self.connected
            .as_ref()
            .context("the other PC is not connected")?
            .outgoing
            .unbounded_send(frame)
            .map_err(|_| anyhow!("the other PC is not connected"))
    }

    /// Lets the other PC call `handler` with [`PcLink::request`].
    pub fn handle(
        &mut self,
        channel: &'static str,
        handler: impl Fn(Vec<u8>, &mut App) -> Task<Result<Vec<u8>>> + 'static,
    ) {
        self.handlers.insert(channel, Rc::new(handler));
    }

    /// Sends something to the other PC and returns its answer. An answer means
    /// that the other PC is done with it. After an error it may or may not have
    /// arrived, so sending the same thing twice must do no harm.
    pub fn request(
        &mut self,
        channel: &'static str,
        body: Vec<u8>,
        cx: &App,
    ) -> Task<Result<Vec<u8>>> {
        let answered = self.send_request(channel, body);
        cx.background_spawn(async move {
            answered?
                .await
                .context("the connection with the other PC was lost")?
        })
    }

    fn send_request(
        &mut self,
        channel: &'static str,
        body: Vec<u8>,
    ) -> Result<oneshot::Receiver<Result<Vec<u8>>>> {
        if let Status::DifferentVersions { .. } = self.status() {
            bail!("the PCs have different versions of Zed");
        }
        anyhow::ensure!(body.len() <= MAX_BODY, "too large to send to the other PC");
        let id = self.next_request;
        self.next_request += 1;
        let header = Header::Request {
            id,
            channel: channel.into(),
        };
        self.send(Frame { header, body })?;
        let (sender, answered) = oneshot::channel();
        if let Some(connected) = &mut self.connected {
            connected.waiting.insert(id, sender);
        }
        Ok(answered)
    }

    fn on_frame(&mut self, frame: Frame, cx: &mut Context<Self>) {
        match frame.header {
            Header::Request { id, channel } => self.on_request(id, &channel, frame.body, cx),
            Header::Response { id, error } => {
                let waiting = self
                    .connected
                    .as_mut()
                    .and_then(|connected| connected.waiting.remove(&id));
                if let Some(waiting) = waiting {
                    let answer = match error {
                        Some(error) => Err(anyhow!(error)),
                        None => Ok(frame.body),
                    };
                    // Nobody waits any more when the request was dropped.
                    waiting.send(answer).ok();
                }
            }
            Header::Removed => {
                self.problem = Some("The other PC removed this one. Connect it again.".into());
                self.forget(cx);
            }
            Header::SwitchRoles => {
                let Some(connected) = &mut self.connected else {
                    return;
                };
                if connected.switching == Some(Switching::Asked) {
                    if let Some(role) = self.stored.role {
                        self.set_role(role.other(), cx);
                    }
                } else {
                    connected.switching = Some(Switching::Answered);
                    self.send(Header::SwitchRoles.into()).log_err();
                }
            }
            Header::Ping | Header::Unknown => {}
        }
    }

    fn on_request(&mut self, id: u64, channel: &str, body: Vec<u8>, cx: &mut Context<Self>) {
        let handler = match self.status() {
            Status::Connected => self.handlers.get(channel).cloned(),
            _ => None,
        };
        let Some(outgoing) = self
            .connected
            .as_ref()
            .map(|connected| connected.outgoing.clone())
        else {
            return;
        };
        // The handler may use this entity, so it can not run inside its update.
        cx.spawn(async move |_, cx| {
            let result = match handler {
                Some(handler) => cx.update(|cx| handler(body, cx)).await,
                None => Err(anyhow!("this version of Zed can not do that")),
            };
            let result = result.and_then(|body| {
                anyhow::ensure!(body.len() <= MAX_BODY, "the answer is too large");
                Ok(body)
            });
            let (error, body) = match result {
                Ok(body) => (None, body),
                Err(error) => {
                    log::warn!("my pcs: a request failed: {error:#}");
                    let error = format!("{error:#}").chars().take(500).collect();
                    (Some(error), Vec::new())
                }
            };
            let header = Header::Response { id, error };
            // Without a connection the other PC already knows that it failed.
            outgoing.unbounded_send(Frame { header, body }).ok();
        })
        .detach();
    }
}

async fn load_identity(credentials: &dyn CredentialsProvider, cx: &AsyncApp) -> Result<Identity> {
    if let Some((_, secret)) = credentials.read_credentials(IDENTITY_URL, cx).await? {
        return Identity::from_secret(&secret);
    }
    let identity = Identity::generate()?;
    credentials
        .write_credentials(IDENTITY_URL, "this-pc", identity.secret(), cx)
        .await?;
    Ok(identity)
}

#[cfg(test)]
mod tests;
