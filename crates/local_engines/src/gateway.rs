//! One address for all engines. It sends each request to the engine that was chosen
//! for its model, and keeps only one engine in memory.

use std::{
    net::SocketAddr,
    path::PathBuf,
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, ensure};
use collections::{BTreeMap, HashMap};
use futures::{
    AsyncReadExt as _, AsyncWriteExt as _, FutureExt as _, StreamExt as _,
    channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded},
    select_biased,
    stream::FuturesUnordered,
};
use http_client::{AsyncBody, CustomHeaders, HttpClient, Method, Request, Response, StatusCode};
use llama_cpp::{ModelAction, get_models, run_model_action};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use smol::net::{TcpListener, TcpStream};
use url::Url;
use util::ResultExt as _;

use crate::{Endpoint, OtherEngine, RunningEngine, StartEngine, model_files::model_file, wait};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 128;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

pub struct GatewayConfig {
    /// What other programs must send along to get an answer.
    pub api_key: Arc<str>,
    /// The llama.cpp server behind this gateway.
    pub llama_url: String,
    /// The models that don't run on llama.cpp.
    pub engines: BTreeMap<String, OtherEngine>,
    /// Stops an engine that was not used for this long.
    pub stop_after: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Llama,
    Other(OtherEngine, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OtherModelState {
    Loading,
    Loaded,
}

struct Active {
    /// Absent while switching.
    target: Option<Target>,
    running: Option<Arc<RunningEngine>>,
    loading: Option<String>,
    in_use: usize,
    last_used: Instant,
}

pub struct Gateway {
    config: GatewayConfig,
    http_client: Arc<dyn HttpClient>,
    starter: Arc<dyn StartEngine>,
    /// Held while waiting for a switch, so that requests get their turn in order.
    turn: smol::lock::Mutex<()>,
    active: Mutex<Active>,
    listeners: Mutex<Vec<UnboundedSender<Value>>>,
}

/// Keeps the engine in memory while a request uses it.
struct Use {
    gateway: Arc<Gateway>,
    endpoint: Endpoint,
    running: Option<Arc<RunningEngine>>,
}

impl Drop for Use {
    fn drop(&mut self) {
        // First, so that whoever sees that nothing uses the engine can also stop it.
        self.running.take();
        let mut active = self.gateway.active.lock();
        active.in_use -= 1;
        active.last_used = Instant::now();
    }
}

struct Incoming {
    method: Method,
    path: String,
    query: Option<String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Incoming {
    fn query_value(&self, name: &str) -> Option<String> {
        url::form_urlencoded::parse(self.query.as_deref()?.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }
}

/// Opens the port. Another server that just stopped may still hold it for a moment.
pub async fn listen(address: SocketAddr) -> Result<TcpListener> {
    let mut tries = 0;
    loop {
        match TcpListener::bind(address).await {
            Ok(listener) => return Ok(listener),
            Err(_) if tries < 20 => {
                tries += 1;
                wait(POLL_INTERVAL).await;
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Couldn't open port {}", address.port()));
            }
        }
    }
}

impl Gateway {
    pub fn new(
        config: GatewayConfig,
        http_client: Arc<dyn HttpClient>,
        starter: Arc<dyn StartEngine>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            http_client,
            starter,
            turn: smol::lock::Mutex::new(()),
            active: Mutex::new(Active {
                target: Some(Target::Llama),
                running: None,
                loading: None,
                in_use: 0,
                last_used: Instant::now(),
            }),
            listeners: Mutex::default(),
        })
    }

    /// What happens with a model that does not run on llama.cpp.
    pub fn state_of(&self, model: &str) -> Option<OtherModelState> {
        let active = self.active.lock();
        if active.loading.as_deref() == Some(model) {
            return Some(OtherModelState::Loading);
        }
        match &active.target {
            Some(Target::Other(_, loaded)) if loaded == model => Some(OtherModelState::Loaded),
            _ => None,
        }
    }

    /// Answers requests until this future is dropped, which also stops the engine.
    pub async fn serve(self: Arc<Self>, listener: TcpListener) {
        let mut connections = FuturesUnordered::new();
        let mut watch = pin!(self.watch_engine().fuse());
        loop {
            let is_full = connections.len() >= MAX_CONNECTIONS;
            let accept = async {
                if is_full {
                    return futures::future::pending().await;
                }
                listener.accept().await
            };
            let accepted = select_biased! {
                _ = watch => return,
                _ = connections.select_next_some() => continue,
                accepted = pin!(accept.fuse()) => accepted,
            };
            match accepted {
                Ok((stream, _)) => connections.push(self.clone().handle(stream)),
                Err(error) => {
                    log::warn!("local engines: could not accept a connection: {error}");
                    wait(POLL_INTERVAL).await;
                }
            }
        }
    }

    /// Notices an engine that stopped by itself, and frees the memory of an idle one.
    async fn watch_engine(&self) {
        loop {
            wait(Duration::from_secs(5)).await;
            let Some(_turn) = self.turn.try_lock() else {
                continue;
            };
            let stopped = {
                let mut active = self.active.lock();
                let is_idle = active.in_use == 0
                    && self
                        .config
                        .stop_after
                        .is_some_and(|after| active.last_used.elapsed() >= after);
                let has_ended = active.in_use == 0
                    && active
                        .running
                        .as_mut()
                        .and_then(Arc::get_mut)
                        .and_then(|running| running.process.as_mut())
                        .and_then(|process| process.stopped())
                        .is_some();
                if active.running.is_none() || !(is_idle || has_ended) {
                    continue;
                }
                take_running(&mut active)
            };
            self.finish_stop(stopped).await;
        }
    }

    async fn finish_stop(&self, stopped: Option<(String, Arc<RunningEngine>)>) {
        let Some((model, running)) = stopped else {
            return;
        };
        if let Some(process) = Arc::into_inner(running).and_then(|running| running.process) {
            process.stop().await;
        }
        self.tell(&model, "unloaded");
    }

    fn tell(&self, model: &str, status: &str) {
        let event =
            json!({ "model": model, "event": "status_change", "data": { "status": status } });
        self.listeners
            .lock()
            .retain(|listener| listener.unbounded_send(event.clone()).is_ok());
    }

    /// Reports when a model of another engine was loaded or unloaded.
    pub fn events(&self) -> UnboundedReceiver<Value> {
        let (sender, receiver) = unbounded();
        self.listeners.lock().push(sender);
        receiver
    }

    /// How many answers are being written by an engine other than llama.cpp.
    pub fn answers_in_progress(&self) -> usize {
        let active = self.active.lock();
        if active.running.is_some() {
            active.in_use
        } else {
            0
        }
    }

    /// Stops the other engine and frees its memory, after `serve` has ended.
    pub async fn stop(&self) {
        let stopped = take_running(&mut self.active.lock());
        self.finish_stop(stopped).await;
    }

    fn target_of(&self, model: &str) -> Target {
        match self.config.engines.get(model) {
            Some(engine) => Target::Other(*engine, model.to_string()),
            None => Target::Llama,
        }
    }

    fn llama(&self) -> Endpoint {
        Endpoint {
            api_url: self.config.llama_url.clone(),
            api_key: Some(self.config.api_key.clone()),
            model: String::new(),
        }
    }

    /// Waits until the engine for this model is in memory. Chats with another engine
    /// finish their answer first.
    async fn acquire(self: &Arc<Self>, target: Target) -> Result<Use> {
        let _turn = self.turn.lock().await;
        if let Some(in_use) = self.try_use(&target) {
            return Ok(in_use);
        }
        while self.active.lock().in_use > 0 {
            wait(POLL_INTERVAL).await;
        }
        let stopped = {
            let mut active = self.active.lock();
            let stopped = take_running(&mut active);
            active.target = None;
            stopped
        };
        self.finish_stop(stopped).await;
        match &target {
            Target::Llama => self.active.lock().target = Some(Target::Llama),
            Target::Other(engine, model) => {
                let loading = LoadingModel::new(self, model);
                let model_file = self.unload_llama_models(model).await?;
                let running = self
                    .starter
                    .start(*engine, model, model_file)
                    .await
                    .with_context(|| format!("{} failed to start", engine.name()))?;
                let mut active = self.active.lock();
                active.running = Some(Arc::new(running));
                active.target = Some(target.clone());
                active.last_used = Instant::now();
                drop(active);
                drop(loading);
                self.tell(model, "loaded");
            }
        }
        self.try_use(&target)
            .context("The engine stopped right after it started")
    }

    fn try_use(self: &Arc<Self>, target: &Target) -> Option<Use> {
        let mut active = self.active.lock();
        if active.target.as_ref() != Some(target) {
            return None;
        }
        if active.in_use == 0
            && let Some(process) = active
                .running
                .as_mut()
                .and_then(Arc::get_mut)
                .and_then(|running| running.process.as_mut())
            && process.stopped().is_some()
        {
            return None;
        }
        active.in_use += 1;
        let running = active.running.clone();
        Some(Use {
            gateway: self.clone(),
            endpoint: match &running {
                Some(running) => running.endpoint.clone(),
                None => self.llama(),
            },
            running,
        })
    }

    /// Returns where llama.cpp has the file of the model that comes next.
    async fn unload_llama_models(&self, next: &str) -> Result<Option<PathBuf>> {
        let started = Instant::now();
        let mut asked = Vec::new();
        loop {
            let entries = get_models(
                self.http_client.as_ref(),
                &self.config.llama_url,
                Some(&self.config.api_key),
                &CustomHeaders::default(),
            )
            .await
            .context("Couldn't ask llama.cpp which models are in memory")?;
            let in_memory = entries
                .iter()
                .filter(|entry| {
                    entry.status.as_ref().is_some_and(|status| {
                        matches!(status.value.as_str(), "loaded" | "loading" | "sleeping")
                    })
                })
                .map(|entry| entry.id.clone())
                .collect::<Vec<_>>();
            if in_memory.is_empty() {
                return Ok(entries
                    .iter()
                    .find(|entry| entry.id == next)
                    .and_then(model_file));
            }
            ensure!(
                started.elapsed() < UNLOAD_TIMEOUT,
                "llama.cpp kept {} in memory",
                in_memory.join(", ")
            );
            for model in in_memory {
                if !asked.contains(&model) {
                    run_model_action(
                        self.http_client.as_ref(),
                        &self.config.llama_url,
                        Some(&self.config.api_key),
                        ModelAction::Unload,
                        &model,
                        &CustomHeaders::default(),
                    )
                    .await
                    .log_err();
                    asked.push(model);
                }
            }
            wait(POLL_INTERVAL).await;
        }
    }

    async fn handle(self: Arc<Self>, mut stream: TcpStream) {
        let incoming = async {
            let mut read = pin!(self.read_request(&mut stream).fuse());
            select_biased! {
                incoming = read => incoming,
                _ = pin!(wait(REQUEST_TIMEOUT).fuse()) => Ok(None),
            }
        }
        .await;
        let incoming = match incoming {
            Ok(Some(incoming)) => incoming,
            Ok(None) => return,
            Err(error) => {
                send_error(&mut stream, StatusCode::BAD_REQUEST, &format!("{error:#}"))
                    .await
                    .ok();
                return;
            }
        };
        let mut left = stream.clone();
        let hung_up = async move {
            let mut buffer = [0; 1024];
            while left.read(&mut buffer).await.is_ok_and(|count| count > 0) {}
        };
        let answer = async {
            let mut headers_sent = false;
            if let Err(error) = self.answer(incoming, &mut stream, &mut headers_sent).await
                && !headers_sent
            {
                send_error(&mut stream, StatusCode::BAD_GATEWAY, &format!("{error:#}"))
                    .await
                    .ok();
            }
        };
        // Stops the engine from writing an answer that nobody reads.
        select_biased! {
            _ = pin!(answer.fuse()) => {}
            _ = pin!(hung_up.fuse()) => {}
        }
    }

    async fn read_request(&self, stream: &mut TcpStream) -> Result<Option<Incoming>> {
        let mut buffer = Vec::new();
        let mut chunk = [0; 8 * 1024];
        let (mut incoming, head_length) = loop {
            let count = stream.read(&mut chunk).await?;
            if count == 0 {
                return Ok(None);
            }
            buffer.extend_from_slice(chunk.get(..count).unwrap_or_default());
            if let Some(parsed) = parse_head(&buffer)? {
                break parsed;
            }
            ensure!(buffer.len() < MAX_HEAD_BYTES, "The request is too long");
        };
        // Before the body, so that a stranger can't fill the memory.
        let is_public = incoming.method == Method::GET && incoming.path == "/health";
        if !is_public && !self.is_allowed(&incoming) {
            send_error(stream, StatusCode::UNAUTHORIZED, "Invalid API key").await?;
            return Ok(None);
        }
        ensure!(
            !incoming.headers.contains_key("transfer-encoding"),
            "Send the length of the request"
        );
        let length = match incoming.headers.get("content-length") {
            Some(length) => length.parse::<usize>().context("Invalid length")?,
            None => 0,
        };
        ensure!(length <= MAX_BODY_BYTES, "The request is too long");
        if incoming
            .headers
            .get("expect")
            .is_some_and(|expect| expect.eq_ignore_ascii_case("100-continue"))
        {
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
        }
        incoming.body = buffer.split_off(head_length.min(buffer.len()));
        incoming.body.truncate(length);
        while incoming.body.len() < length {
            let wanted = (length - incoming.body.len()).min(chunk.len());
            let count = stream
                .read(chunk.get_mut(..wanted).unwrap_or_default())
                .await?;
            if count == 0 {
                return Ok(None);
            }
            incoming
                .body
                .extend_from_slice(chunk.get(..count).unwrap_or_default());
        }
        Ok(Some(incoming))
    }

    fn is_allowed(&self, incoming: &Incoming) -> bool {
        let sent = incoming
            .headers
            .get("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .or_else(|| incoming.headers.get("x-api-key").map(String::as_str));
        // Comparing digests takes the same time wherever the keys differ.
        sent.is_some_and(|sent| {
            Sha256::digest(sent.trim()) == Sha256::digest(self.config.api_key.as_bytes())
        })
    }

    async fn answer(
        self: &Arc<Self>,
        incoming: Incoming,
        stream: &mut TcpStream,
        headers_sent: &mut bool,
    ) -> Result<()> {
        let body = (incoming.method == Method::POST)
            .then(|| serde_json::from_slice::<Value>(&incoming.body).ok())
            .flatten();
        let model = body
            .as_ref()
            .and_then(|body| Some(body.get("model")?.as_str()?.to_string()))
            .or_else(|| incoming.query_value("model"));
        let target = model.as_deref().map(|model| self.target_of(model));

        match (&incoming.method, incoming.path.as_str(), &target) {
            (&Method::GET, "/v1/models" | "/models", _) => {
                let models = self.models().await?;
                *headers_sent = true;
                send_json(stream, StatusCode::OK, &models).await
            }
            (&Method::GET, "/models/sse", _) => self.send_events(stream, headers_sent).await,
            (&Method::GET, "/props", Some(Target::Other(..))) => {
                let props = {
                    let active = self.active.lock();
                    (active.target == target)
                        .then(|| active.running.as_ref().map(|running| running.props.clone()))
                        .flatten()
                };
                let props = props.context("The model is not in memory")?;
                *headers_sent = true;
                send_json(stream, StatusCode::OK, &props).await
            }
            (&Method::POST, "/models/load", Some(target @ Target::Other(..))) => {
                drop(self.acquire(target.clone()).await?);
                *headers_sent = true;
                send_json(stream, StatusCode::OK, &json!({ "success": true })).await
            }
            (&Method::POST, "/models/unload", Some(target @ Target::Other(..))) => {
                self.unload(target).await?;
                *headers_sent = true;
                send_json(stream, StatusCode::OK, &json!({ "success": true })).await
            }
            (&Method::POST, path, Some(target))
                if !matches!(path, "/models" | "/models/unload") =>
            {
                // Ollama has commands that change its models, which are not for other computers.
                ensure!(
                    *target == Target::Llama || path.starts_with("/v1/"),
                    "This engine can only chat"
                );
                let in_use = self.acquire(target.clone()).await?;
                let body = match (target, body) {
                    (Target::Other(engine, _), Some(body)) => {
                        serde_json::to_vec(&body_for(*engine, body, &in_use.endpoint.model))?
                    }
                    _ => incoming.body.clone(),
                };
                self.forward(&incoming, body, &in_use.endpoint, stream, headers_sent)
                    .await
            }
            _ => {
                let body = incoming.body.clone();
                self.forward(&incoming, body, &self.llama(), stream, headers_sent)
                    .await
            }
        }
    }

    async fn unload(&self, target: &Target) -> Result<()> {
        let _turn = self.turn.lock().await;
        let stopped = {
            let mut active = self.active.lock();
            if active.target.as_ref() != Some(target) {
                return Ok(());
            }
            ensure!(active.in_use == 0, "A chat still uses this model");
            take_running(&mut active)
        };
        self.finish_stop(stopped).await;
        Ok(())
    }

    /// The list of llama.cpp, with the state of the models that run somewhere else.
    async fn models(&self) -> Result<Value> {
        let llama = self.llama();
        let mut response = self
            .http_client
            .send(request(
                &llama,
                Method::GET,
                "/v1/models",
                AsyncBody::empty(),
            )?)
            .await?;
        let mut text = String::new();
        response.body_mut().read_to_string(&mut text).await?;
        ensure!(
            response.status().is_success(),
            "llama.cpp answered {}",
            response.status()
        );
        let mut models: Value = serde_json::from_str(&text)?;
        for entry in models
            .get_mut("data")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let Some(model) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !self.config.engines.contains_key(model) {
                continue;
            }
            let state = match self.state_of(model) {
                Some(OtherModelState::Loaded) => "loaded",
                Some(OtherModelState::Loading) => "loading",
                None => "unloaded",
            };
            if let Some(status) = entry.get_mut("status").and_then(Value::as_object_mut) {
                status.insert("value".into(), state.into());
                status.remove("failed");
            }
        }
        Ok(models)
    }

    /// The events of llama.cpp together with those of the other engines.
    async fn send_events(&self, stream: &mut TcpStream, headers_sent: &mut bool) -> Result<()> {
        let mut events = self.events();
        let response = self
            .http_client
            .send(request(
                &self.llama(),
                Method::GET,
                "/models/sse",
                AsyncBody::empty(),
            )?)
            .await?;
        *headers_sent = true;
        send_head(stream, &response).await?;
        if !response.status().is_success() {
            return Ok(());
        }
        let mut body = response.into_body();
        let mut buffer = [0; 8 * 1024];
        let mut at_line_start = true;
        let mut waiting = Vec::new();
        loop {
            select_biased! {
                count = body.read(&mut buffer).fuse() => {
                    let count = count?;
                    if count == 0 {
                        return Ok(());
                    }
                    let bytes = buffer.get(..count).unwrap_or_default();
                    stream.write_all(bytes).await?;
                    at_line_start = bytes.ends_with(b"\n\n");
                }
                event = events.select_next_some() => waiting.push(event),
            }
            // In between two events of llama.cpp, never inside one.
            if at_line_start {
                for event in waiting.drain(..) {
                    stream
                        .write_all(format!("data: {event}\n\n").as_bytes())
                        .await?;
                }
            }
        }
    }

    async fn forward(
        &self,
        incoming: &Incoming,
        body: Vec<u8>,
        endpoint: &Endpoint,
        stream: &mut TcpStream,
        headers_sent: &mut bool,
    ) -> Result<()> {
        let mut path = incoming.path.clone();
        if let Some(query) = &incoming.query {
            path = format!("{path}?{query}");
        }
        let mut forwarded = request(
            endpoint,
            incoming.method.clone(),
            &path,
            AsyncBody::from(body),
        )?;
        for name in ["content-type", "accept"] {
            if let Some(value) = incoming.headers.get(name) {
                forwarded.headers_mut().insert(name, value.parse()?);
            }
        }
        let response = self
            .http_client
            .send(forwarded)
            .await
            .map_err(|error| anyhow!("The engine doesn't answer: {error:#}"))?;
        *headers_sent = true;
        send_head(stream, &response).await?;
        let mut body = response.into_body();
        let mut buffer = vec![0; 16 * 1024];
        loop {
            let count = body.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            stream
                .write_all(buffer.get(..count).unwrap_or_default())
                .await?;
        }
        stream.flush().await?;
        stream.close().await?;
        Ok(())
    }
}

/// Shows a model as loading until this value is dropped.
struct LoadingModel<'a>(&'a Gateway);

impl<'a> LoadingModel<'a> {
    fn new(gateway: &'a Gateway, model: &str) -> Self {
        gateway.active.lock().loading = Some(model.to_string());
        gateway.tell(model, "loading");
        Self(gateway)
    }
}

impl Drop for LoadingModel<'_> {
    fn drop(&mut self) {
        let mut active = self.0.active.lock();
        let model = active.loading.take();
        if active.target.is_none() {
            active.target = Some(Target::Llama);
            drop(active);
            if let Some(model) = model {
                self.0.tell(&model, "unloaded");
            }
        }
    }
}

/// Takes the engine out, after which llama.cpp may use the memory.
fn take_running(active: &mut Active) -> Option<(String, Arc<RunningEngine>)> {
    let running = active.running.take()?;
    match active.target.replace(Target::Llama) {
        Some(Target::Other(_, model)) => Some((model, running)),
        _ => None,
    }
}

/// What Zed asks llama.cpp, in the words of another engine.
fn body_for(engine: OtherEngine, mut body: Value, model: &str) -> Value {
    let Some(fields) = body.as_object_mut() else {
        return body;
    };
    fields.insert("model".into(), model.into());
    if engine == OtherEngine::Ollama {
        let thinks = fields
            .remove("chat_template_kwargs")
            .and_then(|options| options.get("enable_thinking")?.as_bool());
        if thinks == Some(false) {
            fields.insert("reasoning_effort".into(), "none".into());
        }
    }
    body
}

fn request(
    endpoint: &Endpoint,
    method: Method,
    path: &str,
    body: AsyncBody,
) -> Result<Request<AsyncBody>> {
    let url = Url::parse(&endpoint.api_url)?;
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{}{path}", url.origin().ascii_serialization()));
    if let Some(api_key) = &endpoint.api_key {
        builder = builder.header("Authorization", format!("Bearer {api_key}"));
    }
    Ok(builder.body(body)?)
}

fn parse_head(buffer: &[u8]) -> Result<Option<(Incoming, usize)>> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    let httparse::Status::Complete(length) = parsed.parse(buffer)? else {
        return Ok(None);
    };
    let target = parsed.path.context("The request has no address")?;
    ensure!(target.starts_with('/'), "The request has a strange address");
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query.to_string())),
        None => (target, None),
    };
    let mut known = HashMap::default();
    for header in parsed.headers.iter() {
        let value = String::from_utf8_lossy(header.value).into_owned();
        let name = header.name.to_ascii_lowercase();
        ensure!(
            known.insert(name.clone(), value).is_none() || name != "content-length",
            "The request has two lengths"
        );
    }
    Ok(Some((
        Incoming {
            method: parsed
                .method
                .context("The request has no method")?
                .parse()?,
            path: path.to_string(),
            query,
            headers: known,
            body: Vec::new(),
        },
        length,
    )))
}

async fn send_head(stream: &mut TcpStream, response: &Response<AsyncBody>) -> Result<()> {
    let mut head = format!("HTTP/1.1 {}\r\nConnection: close\r\n", response.status());
    for name in ["content-type", "cache-control"] {
        if let Some(value) = response.headers().get(name) {
            head.push_str(&format!("{name}: {}\r\n", value.to_str()?));
        }
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    Ok(())
}

async fn send_json(stream: &mut TcpStream, status: StatusCode, body: &Value) -> Result<()> {
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await?;
    stream.close().await?;
    Ok(())
}

async fn send_error(stream: &mut TcpStream, status: StatusCode, message: &str) -> Result<()> {
    let body = json!({ "error": { "message": message, "code": status.as_u16() } });
    send_json(stream, status, &body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::BoxFuture;
    use http_client::FakeHttpClient;

    const KEY: &str = "test-key";

    #[derive(Default)]
    struct Servers {
        llama_model_loaded: bool,
        requests: Vec<(String, String)>,
    }

    struct FakeStarter {
        works: bool,
    }

    impl StartEngine for FakeStarter {
        fn start(
            &self,
            _: OtherEngine,
            _: &str,
            _: Option<std::path::PathBuf>,
        ) -> BoxFuture<'static, anyhow::Result<RunningEngine>> {
            let works = self.works;
            async move {
                wait(Duration::from_millis(50)).await;
                ensure!(works, "no memory left");
                Ok(RunningEngine {
                    endpoint: Endpoint {
                        api_url: "http://other".into(),
                        api_key: None,
                        model: "its-own-name".into(),
                    },
                    props: json!({ "default_generation_settings": { "n_ctx": 4096 } }),
                    process: None,
                })
            }
            .boxed()
        }
    }

    struct Setup {
        address: std::net::SocketAddr,
        servers: Arc<Mutex<Servers>>,
        gateway: Arc<Gateway>,
        _server: smol::Task<()>,
    }

    async fn start(works: bool) -> Setup {
        let servers = Arc::new(Mutex::new(Servers {
            llama_model_loaded: true,
            requests: Vec::new(),
        }));
        let http_client = FakeHttpClient::create({
            let servers = servers.clone();
            move |request| {
                let servers = servers.clone();
                async move {
                    let uri = request.uri().to_string();
                    let mut body = String::new();
                    request.into_body().read_to_string(&mut body).await?;
                    if uri.ends_with("/chat/completions") {
                        wait(Duration::from_millis(100)).await;
                    }
                    let mut servers = servers.lock();
                    servers.requests.push((uri.clone(), body));
                    let answer = match uri.as_str() {
                        "http://llama/v1/models" => {
                            let state = |loaded| if loaded { "loaded" } else { "unloaded" };
                            json!({ "data": [
                                { "id": "small", "status": {
                                    "value": state(servers.llama_model_loaded)
                                } },
                                { "id": "big", "status": { "value": "unloaded" } },
                            ] })
                        }
                        "http://llama/models/unload" => {
                            servers.llama_model_loaded = false;
                            json!({ "success": true })
                        }
                        _ => json!({ "from": uri }),
                    };
                    Ok(Response::new(answer.to_string().into()))
                }
            }
        });
        let gateway = Gateway::new(
            GatewayConfig {
                api_key: KEY.into(),
                llama_url: "http://llama".into(),
                engines: [("big".to_string(), OtherEngine::Ollama)]
                    .into_iter()
                    .collect(),
                stop_after: None,
            },
            http_client,
            Arc::new(FakeStarter { works }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Setup {
            address: listener.local_addr().unwrap(),
            servers,
            gateway: gateway.clone(),
            _server: smol::spawn(gateway.serve(listener)),
        }
    }

    impl Setup {
        async fn send(&self, line: &str, key: &str, body: &str) -> (u16, Value) {
            let mut stream = TcpStream::connect(self.address).await.unwrap();
            let request = format!(
                "{line} HTTP/1.1\r\nHost: pc\r\nAuthorization: Bearer {key}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            let (head, body) = answer.split_once("\r\n\r\n").unwrap();
            let status = head.split(' ').nth(1).unwrap().parse().unwrap();
            (status, serde_json::from_str(body).unwrap_or_default())
        }

        async fn chat(&self, model: &str) -> (u16, Value) {
            let body = json!({
                "model": model,
                "chat_template_kwargs": { "enable_thinking": false }
            });
            self.send("POST /v1/chat/completions", KEY, &body.to_string())
                .await
        }

        fn asked(&self, uri: &str) -> Vec<String> {
            self.servers
                .lock()
                .requests
                .iter()
                .filter(|(asked, _)| asked == uri)
                .map(|(_, body)| body.clone())
                .collect()
        }
    }

    #[test]
    fn a_wrong_key_gets_nothing() {
        smol::block_on(async {
            let setup = start(true).await;
            for line in ["GET /v1/models", "POST /v1/chat/completions"] {
                let (status, _) = setup.send(line, "wrong", "{}").await;
                assert_eq!(status, 401);
            }
            assert!(setup.servers.lock().requests.is_empty());
            assert_eq!(setup.send("GET /health", "wrong", "").await.0, 200);
        });
    }

    #[test]
    fn each_model_goes_to_its_engine() {
        smol::block_on(async {
            let setup = start(true).await;
            let mut events = setup.gateway.events();
            let (_, answer) = setup.chat("small").await;
            assert_eq!(answer["from"], "http://llama/v1/chat/completions");

            let (_, answer) = setup.chat("big").await;
            assert_eq!(answer["from"], "http://other/v1/chat/completions");
            let sent: Value =
                serde_json::from_str(&setup.asked("http://other/v1/chat/completions")[0]).unwrap();
            assert_eq!(
                sent,
                json!({ "model": "its-own-name", "reasoning_effort": "none" })
            );
            assert!(
                !setup.servers.lock().llama_model_loaded,
                "only one engine may be in memory"
            );

            let (_, models) = setup.send("GET /v1/models", KEY, "").await;
            assert_eq!(models["data"][0]["status"]["value"], "unloaded");
            assert_eq!(models["data"][1]["status"]["value"], "loaded");
            let (_, props) = setup.send("GET /props?model=big", KEY, "").await;
            assert_eq!(props["default_generation_settings"]["n_ctx"], 4096);

            let (status, _) = setup
                .send("POST /api/create", KEY, r#"{ "model": "big" }"#)
                .await;
            assert_eq!(status, 502);
            assert!(setup.asked("http://other/api/create").is_empty());

            setup.chat("small").await;
            let (status, _) = setup.send("GET /props?model=big", KEY, "").await;
            assert_eq!(status, 502, "the other engine must be gone");
            let mut told = Vec::new();
            while let Ok(event) = events.try_recv() {
                told.push(event["data"]["status"].as_str().unwrap().to_string());
            }
            assert_eq!(told, ["loading", "loaded", "unloaded"]);
        });
    }

    #[test]
    fn a_switch_waits_for_running_answers() {
        smol::block_on(async {
            let setup = start(true).await;
            let (first, second, third) = futures::join!(
                setup.chat("small"),
                async {
                    wait(Duration::from_millis(20)).await;
                    setup.chat("big").await
                },
                async {
                    wait(Duration::from_millis(40)).await;
                    setup.chat("small").await
                },
            );
            assert_eq!([first.0, second.0, third.0], [200, 200, 200]);
            let order = setup
                .servers
                .lock()
                .requests
                .iter()
                .filter(|(uri, _)| uri.ends_with("/chat/completions") || uri.ends_with("/unload"))
                .map(|(uri, _)| uri.clone())
                .collect::<Vec<_>>();
            assert_eq!(
                order,
                [
                    "http://llama/v1/chat/completions",
                    "http://llama/models/unload",
                    "http://other/v1/chat/completions",
                    "http://llama/v1/chat/completions",
                ]
            );
        });
    }

    #[test]
    fn llama_works_on_after_another_engine_failed() {
        smol::block_on(async {
            let setup = start(false).await;
            let (status, answer) = setup.chat("big").await;
            assert_eq!(status, 502);
            assert_eq!(
                answer["error"]["message"],
                "Ollama failed to start: no memory left"
            );
            assert_eq!(setup.chat("small").await.0, 200);
            assert_eq!(setup.gateway.state_of("big"), None);
        });
    }
}
