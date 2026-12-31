use rand::TryRngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::agent_writes::{AgentWrites, ChangeRequest, FactOutcome, FactRequest, FactTarget};
use crate::project::ProjectScope;
use crate::storage::{AppendNoteRequest, WriteNoteRequest};
use crate::workspace_project::{project_slug_from_name, with_project_slug};
use crate::{ListNotesQuery, SearchNotesQuery, SecondBrain, SecondBrainError};

pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_REQUEST_BODY_BYTES: usize = 4 * 1024 * 1024;
const HEADER_SESSION_ID: &str = "Mcp-Session-Id";

/// Bearer token protecting the local MCP HTTP server. Zeroized on drop and
/// redacted in `Debug` / `Display` so it is never leaked in logs.
#[derive(Clone)]
pub struct AuthToken {
    value: Zeroizing<String>,
}

impl AuthToken {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        if OsRng.try_fill_bytes(&mut bytes).is_err() {
            let first = Uuid::new_v4();
            let second = Uuid::new_v4();
            bytes[..16].copy_from_slice(first.as_bytes());
            bytes[16..].copy_from_slice(second.as_bytes());
        }
        Self {
            value: Zeroizing::new(hex::encode(bytes)),
        }
    }

    pub fn from_string(token: String) -> Result<Self, SecondBrainError> {
        let trimmed = token.trim().to_string();
        if trimmed.len() < 16 {
            return Err(SecondBrainError::InvalidConfig(
                "MCP auth token must be at least 16 characters".to_string(),
            ));
        }
        Ok(Self {
            value: Zeroizing::new(trimmed),
        })
    }

    pub fn load_or_create(path: &Path) -> Result<Self, SecondBrainError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
                    return Err(SecondBrainError::InvalidConfig(format!(
                        "Refusing to use non-regular or symlink MCP token file: {}",
                        path.display()
                    )));
                }
                if metadata.len() > 4096 {
                    return Err(SecondBrainError::InvalidConfig(
                        "MCP token file exceeds maximum supported size".to_string(),
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                    {
                        log::warn!(
                            "Failed to tighten permissions on MCP token file {}: {error}",
                            path.display()
                        );
                    }
                }
                let content = fs::read_to_string(path).map_err(|error| SecondBrainError::Io {
                    path: path.to_path_buf(),
                    source: error,
                })?;
                return Self::from_string(content);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(SecondBrainError::Io {
                    path: path.to_path_buf(),
                    source: error,
                });
            }
        }

        if let Some(parent) = path.parent() {
            crate::storage::create_private_dir_all(parent)?;
        }

        let token = Self::generate();
        let mut file = open_private_token_file(path)?;
        file.write_all(token.value.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|error| SecondBrainError::Io {
                path: path.to_path_buf(),
                source: error,
            })?;
        Ok(token)
    }

    pub fn expose(&self) -> &str {
        self.value.as_str()
    }

    pub fn verify(&self, candidate: &str) -> bool {
        constant_time_eq(self.value.as_bytes(), candidate.as_bytes())
    }
}

impl std::fmt::Debug for AuthToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AuthToken([REDACTED])")
    }
}

impl std::fmt::Display for AuthToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

fn open_private_token_file(path: &Path) -> Result<fs::File, SecondBrainError> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|error| SecondBrainError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|error| SecondBrainError::Io {
                path: path.to_path_buf(),
                source: error,
            })?;
    }
    Ok(file)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let max_len = left.len().max(right.len());
    let mut diff: usize = left.len() ^ right.len();
    for index in 0..max_len {
        let left_byte = left.get(index).copied().unwrap_or(0);
        let right_byte = right.get(index).copied().unwrap_or(0);
        diff |= usize::from(left_byte ^ right_byte);
    }
    diff == 0
}

#[derive(Debug, Clone)]
pub struct McpServerConfig {
    /// Port on `127.0.0.1` to bind. Pass `0` to let the OS choose an available port.
    pub port: u16,
    pub token: AuthToken,
    pub worker_threads: usize,
}

impl McpServerConfig {
    pub fn loopback(port: u16, token: AuthToken) -> Self {
        Self {
            port,
            token,
            worker_threads: 4,
        }
    }
}

/// What answers the requests that [`McpHttpServer`] lets through.
pub trait JsonRpcHandler: Send + Sync + 'static {
    fn session_id(&self) -> &str;
    /// `query` is what comes after the `?` in the address. Returns `None` for
    /// notifications.
    fn handle(&self, body: &str, query: &str) -> Option<String>;
}

impl JsonRpcHandler for McpHandler {
    fn session_id(&self) -> &str {
        self.session_id()
    }

    fn handle(&self, body: &str, _: &str) -> Option<String> {
        self.handle_json_rpc(body)
    }
}

/// Pure JSON-RPC 2.0 MCP handler exposing the second-brain tools.
pub struct McpHandler {
    brain: Arc<SecondBrain>,
    agent_writes: Option<Arc<AgentWrites>>,
    session_id: String,
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

impl McpHandler {
    pub fn new(brain: Arc<SecondBrain>) -> Self {
        Self {
            brain,
            agent_writes: None,
            session_id: Uuid::new_v4().to_string(),
        }
    }

    /// Agents can only add short facts and propose changes, so that everything
    /// they do is listed and can be undone. The free write tools are left out.
    pub fn with_agent_writes(brain: Arc<SecondBrain>, agent_writes: Arc<AgentWrites>) -> Self {
        Self {
            agent_writes: Some(agent_writes),
            ..Self::new(brain)
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Processes a single JSON-RPC 2.0 payload. Returns `None` for notifications
    /// (which expect HTTP 202 Accepted with no body).
    pub fn handle_json_rpc(&self, raw_body: &str) -> Option<String> {
        let request: JsonRpcRequest = match serde_json::from_str(raw_body) {
            Ok(request) => request,
            Err(error) => {
                return serialize_response(JsonRpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32700,
                        message: format!("Parse error: {error}"),
                    }),
                });
            }
        };

        if request.jsonrpc != "2.0" {
            let id = request.id.unwrap_or(Value::Null);
            return serialize_response(JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32600,
                    message: "Unsupported JSON-RPC version".to_string(),
                }),
            });
        }

        let Some(request_id) = request.id else {
            return None;
        };

        let response = match request.method.as_str() {
            "initialize" => self.handle_initialize(request_id, request.params),
            "ping" => JsonRpcResponse {
                jsonrpc: "2.0",
                id: request_id,
                result: Some(json!({})),
                error: None,
            },
            "tools/list" => JsonRpcResponse {
                jsonrpc: "2.0",
                id: request_id,
                result: Some(json!({ "tools": self.tool_definitions() })),
                error: None,
            },
            "tools/call" => self.handle_tool_call(request_id, request.params),
            other => JsonRpcResponse {
                jsonrpc: "2.0",
                id: request_id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("Method not found: {other}"),
                }),
            },
        };

        serialize_response(response)
    }

    fn handle_initialize(&self, id: Value, params: Option<Value>) -> JsonRpcResponse {
        let requested_version = params
            .as_ref()
            .and_then(|value| value.get("protocolVersion"))
            .and_then(Value::as_str);

        let negotiated_version = requested_version
            .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(version))
            .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);

        let mut result = json!({
            "protocolVersion": negotiated_version,
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": "zed-second-brain",
                "version": env!("CARGO_PKG_VERSION")
            }
        });
        if self.agent_writes.is_some() {
            result["instructions"] = json!(AGENT_INSTRUCTIONS);
        }

        JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn tool_definitions(&self) -> Vec<Value> {
        let mut tools = tool_definitions();
        if self.agent_writes.is_some() {
            tools.retain(|tool| tool["annotations"]["readOnlyHint"] == json!(true));
            tools.extend(agent_write_tool_definitions());
        }
        tools
    }

    fn handle_tool_call(&self, id: Value, params: Option<Value>) -> JsonRpcResponse {
        #[derive(Deserialize)]
        struct ToolCallParams {
            name: String,
            #[serde(default)]
            arguments: Value,
        }

        let parsed: ToolCallParams =
            match params.and_then(|value| serde_json::from_value(value).ok()) {
                Some(parsed) => parsed,
                None => {
                    return JsonRpcResponse {
                        jsonrpc: "2.0",
                        id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: "Invalid params for tools/call".to_string(),
                        }),
                    };
                }
            };

        let tool_result = match (parsed.name.as_str(), &self.agent_writes) {
            ("list_projects", _) => self.call_list_projects(),
            ("search_notes", _) => self.call_search_notes(parsed.arguments),
            ("list_notes", _) => self.call_list_notes(parsed.arguments),
            ("read_note", _) => self.call_read_note(parsed.arguments),
            ("write_note", None) => self.call_write_note(parsed.arguments),
            ("append_note", None) => self.call_append_note(parsed.arguments),
            ("add_fact", Some(agent_writes)) => self.call_add_fact(agent_writes, parsed.arguments),
            ("propose_change", Some(agent_writes)) => {
                call_propose_change(agent_writes, parsed.arguments)
            }
            (unknown, _) => {
                return JsonRpcResponse {
                    jsonrpc: "2.0",
                    id,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32602,
                        message: format!("Unknown tool: {unknown}"),
                    }),
                };
            }
        };

        let result_value = match tool_result {
            Ok(structured) => {
                let text =
                    serde_json::to_string_pretty(&structured).unwrap_or_else(|_| "{}".to_string());
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": structured,
                    "isError": false
                })
            }
            Err(error) => {
                // SecondBrainError::Display never contains secret values.
                json!({
                    "content": [{ "type": "text", "text": error.to_string() }],
                    "isError": true
                })
            }
        };

        JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(result_value),
            error: None,
        }
    }

    fn resolve_active_project(
        &self,
        cwd: Option<&str>,
    ) -> Result<Option<String>, SecondBrainError> {
        if let Some(cwd_str) = cwd.map(str::trim).filter(|value| !value.is_empty()) {
            let cwd_path = validate_local_cwd_path(cwd_str)?;
            let project = self.brain.workspace_project(cwd_path)?;
            return Ok(project
                .filter(|project| project.exists)
                .map(|project| project.slug));
        }
        if let Some(active_workspace) = self.brain.active_workspace() {
            let resolution = self.brain.resolve_project(&active_workspace)?;
            return Ok(resolution.project);
        }
        Ok(None)
    }

    fn call_list_projects(&self) -> Result<Value, SecondBrainError> {
        let projects = self.brain.list_projects()?;
        Ok(json!({ "projects": projects }))
    }

    fn call_search_notes(&self, arguments: Value) -> Result<Value, SecondBrainError> {
        #[derive(Deserialize)]
        struct Args {
            query: String,
            #[serde(default)]
            scope: Option<String>,
            #[serde(default)]
            tag: Option<String>,
            #[serde(default)]
            folder: Option<String>,
            #[serde(default)]
            limit: Option<usize>,
            #[serde(default)]
            cwd: Option<String>,
        }

        let args: Args = serde_json::from_value(arguments)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
        let scope = match args.scope.as_deref() {
            Some(raw) => Some(ProjectScope::parse(raw)?),
            None => Some(ProjectScope::Current),
        };
        let active_project = self.resolve_active_project(args.cwd.as_deref())?;
        let hits = self.brain.search_notes(SearchNotesQuery {
            query: args.query,
            scope,
            active_project: active_project.clone(),
            tag: args.tag,
            folder: args.folder,
            limit: args.limit,
        })?;
        Ok(json!({
            "active_project": active_project,
            "results": hits
        }))
    }

    fn call_list_notes(&self, arguments: Value) -> Result<Value, SecondBrainError> {
        #[derive(Deserialize, Default)]
        struct Args {
            #[serde(default)]
            scope: Option<String>,
            #[serde(default)]
            folder: Option<String>,
            #[serde(default)]
            tag: Option<String>,
            #[serde(default)]
            limit: Option<usize>,
            #[serde(default)]
            cwd: Option<String>,
        }

        let args: Args = if arguments.is_null() {
            Args::default()
        } else {
            serde_json::from_value(arguments)
                .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?
        };
        let scope = match args.scope.as_deref() {
            Some(raw) => Some(ProjectScope::parse(raw)?),
            None => Some(ProjectScope::Current),
        };
        let active_project = self.resolve_active_project(args.cwd.as_deref())?;
        let notes = self.brain.list_notes(ListNotesQuery {
            scope,
            active_project: active_project.clone(),
            folder: args.folder,
            tag: args.tag,
            limit: args.limit,
        })?;
        Ok(json!({
            "active_project": active_project,
            "notes": notes
        }))
    }

    fn call_read_note(&self, arguments: Value) -> Result<Value, SecondBrainError> {
        #[derive(Deserialize)]
        struct Args {
            path: String,
            #[serde(default)]
            max_chars: Option<usize>,
        }

        let args: Args = serde_json::from_value(arguments)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
        let document = self
            .brain
            .read_note(&with_project_slug(&args.path), args.max_chars)?;
        serde_json::to_value(document)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))
    }

    fn call_write_note(&self, arguments: Value) -> Result<Value, SecondBrainError> {
        #[derive(Deserialize)]
        struct Args {
            path: String,
            title: String,
            #[serde(default)]
            tags: Vec<String>,
            content: String,
            #[serde(default)]
            project: Option<String>,
            #[serde(default)]
            expected_revision: Option<String>,
            #[serde(default)]
            updated_by: Option<String>,
            #[serde(default)]
            cwd: Option<String>,
        }

        let args: Args = serde_json::from_value(arguments)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
        let active_project = self.resolve_active_project(args.cwd.as_deref())?;
        let outcome = self.brain.write_note(WriteNoteRequest {
            path: with_project_slug(&args.path),
            title: args.title,
            tags: args.tags,
            content: args.content,
            project: args
                .project
                .as_deref()
                .map(project_slug_from_name)
                .transpose()?,
            expected_revision: args.expected_revision,
            updated_by: args.updated_by,
            active_project,
        })?;
        serde_json::to_value(outcome)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))
    }

    fn call_append_note(&self, arguments: Value) -> Result<Value, SecondBrainError> {
        #[derive(Deserialize)]
        struct Args {
            path: String,
            content: String,
            #[serde(default)]
            heading: Option<String>,
            #[serde(default)]
            project: Option<String>,
            #[serde(default)]
            updated_by: Option<String>,
            #[serde(default)]
            cwd: Option<String>,
        }

        let args: Args = serde_json::from_value(arguments)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
        let active_project = self.resolve_active_project(args.cwd.as_deref())?;
        let outcome = self.brain.append_note(AppendNoteRequest {
            path: with_project_slug(&args.path),
            content: args.content,
            heading: args.heading,
            project: args
                .project
                .as_deref()
                .map(project_slug_from_name)
                .transpose()?,
            updated_by: args.updated_by,
            active_project,
        })?;
        serde_json::to_value(outcome)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))
    }

    fn call_add_fact(
        &self,
        agent_writes: &AgentWrites,
        arguments: Value,
    ) -> Result<Value, SecondBrainError> {
        #[derive(Deserialize)]
        struct Args {
            text: String,
            reason: String,
            agent: String,
            #[serde(default)]
            cwd: Option<String>,
            #[serde(default)]
            project: Option<String>,
            #[serde(default)]
            note: Option<String>,
        }

        let args: Args = serde_json::from_value(arguments)
            .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
        let project = args.project.as_deref().map(str::trim);
        let target = match (project.filter(|value| !value.is_empty()), args.cwd) {
            (Some(name), _) if name.eq_ignore_ascii_case("shared") => FactTarget::Shared,
            (Some(name), _) => {
                let slug = project_slug_from_name(name)?;
                let projects = self.brain.list_projects()?;
                if !projects.iter().any(|project| project.slug == slug) {
                    return Err(SecondBrainError::InvalidArguments(format!(
                        "There is no project `{slug}`; leave `project` out and pass `cwd` to use \
                         the project you are working in"
                    )));
                }
                FactTarget::Project(slug)
            }
            (None, Some(cwd)) => {
                let cwd_path = validate_local_cwd_path(cwd.trim())?;
                if !cwd_path.is_dir() {
                    return Err(SecondBrainError::InvalidArguments(
                        "`cwd` must point to an existing local project folder".to_string(),
                    ));
                }
                let project = self
                    .brain
                    .workspace_project(cwd_path)?
                    .ok_or(SecondBrainError::ProjectRequiredForWrite)?;
                if !agent_writes.ask_first() {
                    self.brain.connect_workspace_project(&project)?;
                }
                FactTarget::Project(project.slug)
            }
            (None, None) => {
                return Err(SecondBrainError::InvalidArguments(
                    "Pass `cwd`, the folder of the project you are working in, or `project`"
                        .to_string(),
                ));
            }
        };
        let outcome = agent_writes.add_fact(FactRequest {
            text: args.text,
            reason: args.reason,
            agent: args.agent,
            target,
            note: args.note.as_deref().map(with_project_slug),
        })?;
        Ok(match outcome {
            FactOutcome::Saved(entry) => json!({ "status": "saved", "path": entry.path }),
            FactOutcome::Waiting(entry) => json!({
                "status": "waiting_for_approval",
                "path": entry.path,
                "message": "The person approves this in Zed. Do not wait for it or send it again."
            }),
            FactOutcome::AlreadyThere { path } => {
                json!({ "status": "already_there", "path": path })
            }
        })
    }
}

fn call_propose_change(
    agent_writes: &AgentWrites,
    arguments: Value,
) -> Result<Value, SecondBrainError> {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        old_text: String,
        new_text: String,
        reason: String,
        agent: String,
    }

    let args: Args = serde_json::from_value(arguments)
        .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
    let entry = agent_writes.propose_change(ChangeRequest {
        path: with_project_slug(&args.path),
        old_text: args.old_text,
        new_text: args.new_text,
        reason: args.reason,
        agent: args.agent,
    })?;
    Ok(json!({
        "status": "waiting_for_approval",
        "path": entry.path,
        "message": "The person approves this in Zed. Do not wait for it or send it again."
    }))
}

fn serialize_response(response: JsonRpcResponse) -> Option<String> {
    match serde_json::to_string(&response) {
        Ok(text) => Some(text),
        Err(error) => {
            log::error!("Failed to serialize MCP JSON-RPC response: {error}");
            None
        }
    }
}

/// Loopback-only (`127.0.0.1`) Streamable HTTP MCP server protected by a Bearer token.
pub struct McpHttpServer {
    address: SocketAddr,
    server: Arc<Server>,
    stop_flag: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl McpHttpServer {
    pub fn start(
        brain: Arc<SecondBrain>,
        config: McpServerConfig,
    ) -> Result<Self, SecondBrainError> {
        Self::start_with_handler(McpHandler::new(brain), config)
    }

    pub fn start_with_handler(
        handler: impl JsonRpcHandler,
        config: McpServerConfig,
    ) -> Result<Self, SecondBrainError> {
        // Hard-coded loopback IPv4 address so the server is never reachable from other hosts.
        let bind_address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.port);
        let server = Server::http(bind_address)
            .map_err(|error| SecondBrainError::McpServer(error.to_string()))?;

        let actual_address = match server.server_addr() {
            tiny_http::ListenAddr::IP(socket_addr) => socket_addr,
            #[cfg(unix)]
            tiny_http::ListenAddr::Unix(_) => {
                return Err(SecondBrainError::McpServer(
                    "Unexpected Unix socket address for loopback HTTP server".to_string(),
                ));
            }
        };

        if !actual_address.ip().is_loopback() {
            return Err(SecondBrainError::McpServer(
                "Refusing to expose MCP server on non-loopback interface".to_string(),
            ));
        }

        let server = Arc::new(server);
        let handler = Arc::new(handler);
        let token = Arc::new(config.token);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_count = config.worker_threads.clamp(1, 16);
        let mut workers = Vec::with_capacity(worker_count);

        for worker_index in 0..worker_count {
            let server = server.clone();
            let handler = handler.clone();
            let token = token.clone();
            let stop_flag = stop_flag.clone();

            let handle = thread::Builder::new()
                .name(format!("second-brain-mcp-{worker_index}"))
                .spawn(move || {
                    while !stop_flag.load(Ordering::Relaxed) {
                        match server.recv() {
                            Ok(request) => {
                                handle_http_request(request, handler.as_ref(), &token);
                            }
                            Err(_) => {
                                if stop_flag.load(Ordering::Relaxed) {
                                    break;
                                }
                            }
                        }
                    }
                })
                .map_err(|error| SecondBrainError::McpServer(error.to_string()))?;
            workers.push(handle);
        }

        Ok(Self {
            address: actual_address,
            server,
            stop_flag,
            workers,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    pub fn endpoint_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.address.port())
    }

    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stop_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        // Unblock each worker waiting on `server.recv()`.
        for _ in 0..self.workers.len() {
            self.server.unblock();
        }
        for handle in self.workers.drain(..) {
            if let Err(error) = handle.join() {
                log::warn!("MCP HTTP worker thread panicked during shutdown: {error:?}");
            }
        }
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn handle_http_request(mut request: Request, handler: &impl JsonRpcHandler, token: &AuthToken) {
    let (url_path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
    let query = query.to_string();
    if url_path != "/mcp" {
        respond_plain(request, 404, "Not Found");
        return;
    }

    if let Some(host) = header_value(&request, "Host")
        && !is_loopback_host(host)
    {
        respond_plain(request, 403, "Forbidden host");
        return;
    }

    if let Some(origin) = header_value(&request, "Origin")
        && !is_loopback_origin(origin)
    {
        respond_plain(request, 403, "Forbidden origin");
        return;
    }

    let authorized = header_value(&request, "Authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|candidate| token.verify(candidate.trim()));

    if !authorized {
        let mut response = Response::from_string("Unauthorized").with_status_code(StatusCode(401));
        if let Ok(header) = Header::from_bytes(&b"WWW-Authenticate"[..], &b"Bearer"[..]) {
            response.add_header(header);
        }
        if let Err(error) = request.respond(response) {
            log::debug!("Failed to send 401 response: {error}");
        }
        return;
    }

    match *request.method() {
        Method::Delete => {
            let response = Response::empty(StatusCode(204));
            if let Err(error) = request.respond(response) {
                log::debug!("Failed to send 204 response: {error}");
            }
        }
        Method::Post => {
            if let Some(content_length) = header_value(&request, "Content-Length")
                && content_length
                    .trim()
                    .parse::<u64>()
                    .is_ok_and(|length| length > MAX_REQUEST_BODY_BYTES as u64)
            {
                respond_plain(request, 413, "Request body too large");
                return;
            }

            let mut body_bytes = Vec::new();
            let mut limited_reader = request
                .as_reader()
                .take((MAX_REQUEST_BODY_BYTES + 1) as u64);
            if let Err(error) = limited_reader.read_to_end(&mut body_bytes) {
                log::debug!("Failed to read MCP HTTP request body: {error}");
                respond_plain(request, 400, "Failed to read request body");
                return;
            }
            if body_bytes.len() > MAX_REQUEST_BODY_BYTES {
                respond_plain(request, 413, "Request body too large");
                return;
            }
            let body_text = match String::from_utf8(body_bytes) {
                Ok(text) => text,
                Err(_) => {
                    respond_plain(request, 400, "Request body must be valid UTF-8");
                    return;
                }
            };

            match handler.handle(&body_text, &query) {
                Some(json_body) => {
                    let mut response =
                        Response::from_string(json_body).with_status_code(StatusCode(200));
                    if let Ok(content_type) =
                        Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
                    {
                        response.add_header(content_type);
                    }
                    if let Ok(session_header) = Header::from_bytes(
                        HEADER_SESSION_ID.as_bytes(),
                        handler.session_id().as_bytes(),
                    ) {
                        response.add_header(session_header);
                    }
                    if let Err(error) = request.respond(response) {
                        log::debug!("Failed to send MCP JSON response: {error}");
                    }
                }
                None => {
                    let mut response = Response::empty(StatusCode(202));
                    if let Ok(session_header) = Header::from_bytes(
                        HEADER_SESSION_ID.as_bytes(),
                        handler.session_id().as_bytes(),
                    ) {
                        response.add_header(session_header);
                    }
                    if let Err(error) = request.respond(response) {
                        log::debug!("Failed to send MCP 202 response: {error}");
                    }
                }
            }
        }
        _ => {
            respond_plain(request, 405, "Method Not Allowed");
        }
    }
}

fn validate_local_cwd_path(raw_cwd: &str) -> Result<&Path, SecondBrainError> {
    if raw_cwd.is_empty() || raw_cwd.chars().any(|character| character.is_control()) {
        return Err(SecondBrainError::InvalidArguments(
            "Invalid `cwd` path".to_string(),
        ));
    }
    let cwd_path = Path::new(raw_cwd);
    if crate::project::is_unc_path(cwd_path) {
        return Err(SecondBrainError::InvalidArguments(
            "Refusing network UNC `cwd` path".to_string(),
        ));
    }
    Ok(cwd_path)
}

fn header_value<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|header| header.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|header| header.value.as_str())
}

fn is_loopback_host(raw_host: &str) -> bool {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|port| port.parse::<u16>().is_ok());
    }
    if trimmed == "::1" {
        return true;
    }
    let host_only = match trimmed.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            if port.parse::<u16>().is_err() {
                return false;
            }
            host
        }
        _ => trimmed,
    };
    host_only == "127.0.0.1" || host_only.eq_ignore_ascii_case("localhost")
}

fn is_loopback_origin(origin: &str) -> bool {
    let Ok(parsed) = url::Url::parse(origin) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1") | Some("localhost") | Some("[::1]") | Some("::1")
        )
}

fn respond_plain(request: Request, status: u16, body: &str) {
    let mut response = Response::from_string(body).with_status_code(StatusCode(status));
    if let Ok(header) = Header::from_bytes(&b"Content-Type"[..], &b"text/plain"[..]) {
        response.add_header(header);
    }
    if let Err(error) = request.respond(response) {
        log::debug!("Failed to send HTTP {status} response: {error}");
    }
}

fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_projects",
            "description": "List all known projects in the second brain with their summaries, git remotes, and note counts.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        }),
        json!({
            "name": "search_notes",
            "description": "Full-text search across notes using SQLite FTS5 with BM25 ranking and optional scope, tag, and folder filters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query text." },
                    "scope": { "type": "string", "description": "Scope: 'current' (default), 'shared', 'project:<slug>', or 'all'." },
                    "tag": { "type": "string", "description": "Optional exact tag filter." },
                    "folder": { "type": "string", "description": "Optional folder filter (e.g. 'memory', 'notes', 'journal', 'inbox')." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum number of search hits." },
                    "cwd": { "type": "string", "description": "Optional working directory for git-remote project detection." }
                },
                "required": ["query"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        }),
        json!({
            "name": "list_notes",
            "description": "List notes in the selected scope, optionally filtered by folder or tag.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "description": "Scope: 'current' (default), 'shared', 'project:<slug>', or 'all'." },
                    "folder": { "type": "string", "description": "Optional folder filter." },
                    "tag": { "type": "string", "description": "Optional exact tag filter." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum number of notes to return." },
                    "cwd": { "type": "string", "description": "Optional working directory for git-remote project detection." }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        }),
        json!({
            "name": "read_note",
            "description": "Read a Markdown note by its relative path inside notes/, returning metadata, content, and revision hash.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path inside notes/ (e.g. 'shared/notes/guide.md' or 'projects/my-app/project.md')." },
                    "max_chars": { "type": "integer", "minimum": 1, "description": "Optional maximum characters of body content to return." }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        }),
        json!({
            "name": "write_note",
            "description": "Create or update a Markdown note with frontmatter. Enforces secret scanning, per-file locking, and optimistic concurrency via expected_revision.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path inside notes/ (or inside the active/specified project)." },
                    "title": { "type": "string", "description": "Note title stored in frontmatter." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional tags." },
                    "content": { "type": "string", "description": "Markdown body content." },
                    "project": { "type": "string", "description": "Explicit project slug (required when writing to another project)." },
                    "expected_revision": { "type": "string", "description": "SHA-256 revision returned by read_note to prevent overwriting concurrent edits." },
                    "updated_by": { "type": "string", "description": "Identifier of the agent or user writing the note." },
                    "cwd": { "type": "string", "description": "Optional working directory for git-remote project detection." }
                },
                "required": ["path", "title", "content"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false
            }
        }),
        json!({
            "name": "append_note",
            "description": "Safely append Markdown content to a note (optionally under a heading) with per-file locking and secret scanning so concurrent appends never lose text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path inside notes/ (or inside the active/specified project)." },
                    "content": { "type": "string", "description": "Markdown text to append." },
                    "heading": { "type": "string", "description": "Optional section heading to append under." },
                    "project": { "type": "string", "description": "Explicit project slug (required when appending to another project)." },
                    "updated_by": { "type": "string", "description": "Identifier of the agent or user appending to the note." },
                    "cwd": { "type": "string", "description": "Optional working directory for git-remote project detection." }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false
            }
        }),
    ]
}

const AGENT_INSTRUCTIONS: &str = "The second brain holds the notes of the person you work for, \
about all their projects. Search it before you ask them something they may have decided earlier, \
and at the start of work where earlier decisions matter. Save what a later agent would otherwise \
have to ask again, with add_fact.";

fn agent_write_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "add_fact",
            "description": "Save one short fact to the second brain, so that it is known in later threads and to other agents. Save by yourself: decisions, preferences of the person, solutions that took effort to find, and anything the person asks to remember. Do not save: guesses, things that only matter now, what the code or its history already says, and never passwords, keys or other secrets. Search first with search_notes, to avoid saving something twice. The person sees every addition and can undo it. To correct existing text, use propose_change.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "One fact that makes sense on its own, in one or two sentences." },
                    "reason": { "type": "string", "description": "Why this is worth keeping, in a few words. Shown to the person." },
                    "agent": { "type": "string", "description": "Your name, such as 'Claude' or 'Codex'. Shown to the person." },
                    "cwd": { "type": "string", "description": "Absolute path of the folder you are working in. Decides which project the fact belongs to." },
                    "project": { "type": "string", "description": "Only for a fact about something else than the project in cwd: 'shared' for what holds for all projects, or the name of a project from list_projects." },
                    "note": { "type": "string", "description": "Optional note inside the project, such as 'memory/decisions.md'. Default: memory/facts.md." }
                },
                "required": ["text", "reason", "agent"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false
            }
        }),
        json!({
            "name": "propose_change",
            "description": "Propose to change or remove text that is already in a note, for example because it is out of date. Nothing changes until the person approves it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path of the note, as returned by search_notes or list_notes." },
                    "old_text": { "type": "string", "description": "The exact text to replace. Must be in the note exactly once." },
                    "new_text": { "type": "string", "description": "The new text. Leave empty to remove the old text." },
                    "reason": { "type": "string", "description": "Why the text should change, in a few words. Shown to the person." },
                    "agent": { "type": "string", "description": "Your name, such as 'Claude' or 'Codex'. Shown to the person." }
                },
                "required": ["path", "old_text", "new_text", "reason", "agent"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false
            }
        }),
    ]
}

pub fn default_token_path() -> PathBuf {
    let base_dir = dirs::config_dir()
        .or_else(dirs::data_local_dir)
        .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
        .unwrap_or_else(crate::index::private_fallback_temp_dir);
    base_dir.join("Zed").join("second_brain.token")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_token_redacts_in_display_and_debug_and_verifies() {
        let token = AuthToken::generate();
        let raw = token.expose().to_string();
        assert_eq!(raw.len(), 64);
        assert!(token.verify(&raw));
        assert!(!token.verify("wrong-token-value-123456"));
        assert!(!format!("{token}").contains(&raw));
        assert!(!format!("{token:?}").contains(&raw));
    }

    #[test]
    fn loopback_origin_validation_blocks_remote_sites() {
        assert!(is_loopback_origin("http://127.0.0.1:4312"));
        assert!(is_loopback_origin("http://localhost:8080"));
        assert!(is_loopback_origin("http://[::1]:8080"));
        assert!(!is_loopback_origin("https://evil.example.com"));
        assert!(!is_loopback_origin("http://192.168.1.50:8080"));
    }

    #[test]
    fn constant_time_eq_rejects_modulo_256_padded_inputs() {
        let base = b"0123456789abcdef0123456789abcdef";
        let mut padded = base.to_vec();
        padded.extend(std::iter::repeat_n(0u8, 256));
        assert!(!constant_time_eq(base, &padded));
        assert!(!constant_time_eq(&padded, base));
    }

    #[test]
    fn loopback_host_and_local_cwd_validation_reject_rebinding_and_unc() {
        assert!(is_loopback_host("127.0.0.1:4312"));
        assert!(is_loopback_host("localhost:8080"));
        assert!(is_loopback_host("[::1]:8080"));
        assert!(!is_loopback_host("evil.example.com:8080"));
        assert!(!is_loopback_host("127.0.0.1.evil.example:8080"));
        assert!(!is_loopback_host("192.168.1.20:8080"));

        assert!(validate_local_cwd_path("/tmp/project").is_ok());
        assert!(validate_local_cwd_path(r"\\?\C:\projects\example").is_ok());
        assert!(validate_local_cwd_path(r"\\?\c:\projects\long-path").is_ok());
        assert!(validate_local_cwd_path(r"\\attacker.example\share\repo").is_err());
        assert!(validate_local_cwd_path(r"\\?\UNC\attacker.example\share\repo").is_err());
        assert!(validate_local_cwd_path(r"\\.\UNC\attacker.example\share\repo").is_err());
        assert!(validate_local_cwd_path("//attacker.example/share/repo").is_err());
    }
}
