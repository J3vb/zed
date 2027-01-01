//! Gives the skills to Claude and ChatGPT, in their chats in Zed. The Zed Agent
//! gets them with the other skills, see [`agent_skills::LearnedSkills`].

use std::{path::PathBuf, sync::Arc};

use agent::LEARNED_SKILLS_SERVER;
use anyhow::{Result, anyhow};
use collections::{HashMap, HashSet};
use futures::channel::mpsc::UnboundedSender;
use gpui::{App, AppContext as _, AsyncApp, Entity, Task, WeakEntity};
use parking_lot::RwLock;
use pc_sync::ProjectFolder;
use project::{
    context_server_store::registry::{
        ContextServerDescriptor, ContextServerDescriptorRegistry, ContextServerHttpEndpoint,
    },
    worktree_store::WorktreeStore,
};
use second_brain::{AuthToken, JsonRpcHandler, McpHttpServer, McpServerConfig};
use serde_json::{Value, json};

use crate::{skills::Skills, store::SkillProject};

pub(crate) const SERVER_ID: &str = LEARNED_SKILLS_SERVER;
pub(crate) const TOOL: &str = "use_skill";

const PROTOCOL_VERSIONS: &[&str] = second_brain::mcp::SUPPORTED_PROTOCOL_VERSIONS;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SharedText {
    Steps(String),
    /// Read when it is used, because the person can change it outside Zed.
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SharedSkill {
    /// What the use is counted for.
    pub key: String,
    pub name: String,
    pub summary: String,
    pub project: Option<SkillProject>,
    pub text: SharedText,
}

#[derive(Default)]
pub(crate) struct Shelf {
    pub skills: Vec<SharedSkill>,
    /// The projects that asked for skills. Their place in this list is in the address.
    projects: Vec<(Vec<PathBuf>, Vec<ProjectFolder>)>,
}

impl Shelf {
    pub fn place_of(&mut self, paths: Vec<PathBuf>, folders: Vec<ProjectFolder>) -> usize {
        match self.projects.iter().position(|(known, _)| *known == paths) {
            Some(index) => {
                if let Some(project) = self.projects.get_mut(index) {
                    project.1 = folders;
                }
                index
            }
            None => {
                self.projects.push((paths, folders));
                self.projects.len() - 1
            }
        }
    }

    fn skills_for(&self, query: &str) -> Vec<&SharedSkill> {
        let folders = query
            .strip_prefix("project=")
            .and_then(|index| self.projects.get(index.parse::<usize>().ok()?))
            .map(|(_, folders)| folders.as_slice());
        // An agent asks for a skill by its name, so only the first one can be given.
        let mut names = HashSet::default();
        self.skills
            .iter()
            .filter(|skill| match (&skill.project, folders) {
                (None, _) => true,
                (Some(project), Some(folders)) => project.is_open_in(folders),
                (Some(_), None) => false,
            })
            .filter(|skill| names.insert(skill.name.as_str()))
            .collect()
    }
}

pub(crate) struct Handler {
    shelf: Arc<RwLock<Shelf>>,
    used: UnboundedSender<String>,
    session_id: String,
}

impl Handler {
    pub fn new(shelf: Arc<RwLock<Shelf>>, used: UnboundedSender<String>) -> Self {
        Self {
            shelf,
            used,
            session_id: crate::store::new_id(),
        }
    }

    fn answer(&self, method: &str, params: &Value, query: &str) -> Result<Value, (i32, String)> {
        match method {
            "initialize" => {
                let version = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .filter(|version| PROTOCOL_VERSIONS.contains(version))
                    .or(PROTOCOL_VERSIONS.first().copied());
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_ID, "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Skills say how this person wants some kinds of work to be done. Before you start on work that a skill is for, get that skill with use_skill and follow its steps.",
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools(query) })),
            "tools/call" => self.call(params, query),
            other => Err((-32601, format!("Method not found: {other}"))),
        }
    }

    fn tools(&self, query: &str) -> Vec<Value> {
        let shelf = self.shelf.read();
        let skills = shelf.skills_for(query);
        if skills.is_empty() {
            return Vec::new();
        }
        let list: String = skills
            .iter()
            .map(|skill| format!("\n- {}: {}", skill.name, skill.summary))
            .collect();
        let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        vec![json!({
            "name": TOOL,
            "description": format!("Gets the steps of a skill: how this person wants a kind of work to be done. Use it before you start on work that one of these skills is for.\n\nSkills:{list}"),
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "enum": names } },
                "required": ["name"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        })]
    }

    fn call(&self, params: &Value, query: &str) -> Result<Value, (i32, String)> {
        if params.get("name").and_then(Value::as_str) != Some(TOOL) {
            return Err((-32602, "Unknown tool".into()));
        }
        let name = params
            .pointer("/arguments/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let skill = self
            .shelf
            .read()
            .skills_for(query)
            .into_iter()
            .find(|skill| skill.name == name)
            .cloned();
        let text = match skill {
            None => Err(anyhow!("There is no skill \"{name}\" for this project.")),
            Some(skill) => match skill.text {
                SharedText::Steps(steps) => Ok(steps),
                SharedText::File(path) => std::fs::read_to_string(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|text| Ok(agent_skills::read_skill_body_from_content(&path, &text)?)),
            }
            .inspect(|_| {
                if self.used.unbounded_send(skill.key).is_err() {
                    log::debug!("skills: a use was not counted, because Zed is closing");
                }
            }),
        };
        let (text, is_error) = match text {
            Ok(text) => (text, false),
            Err(error) => (format!("{error:#}"), true),
        };
        Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
    }
}

impl JsonRpcHandler for Handler {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn handle(&self, body: &str, query: &str) -> Option<String> {
        let (id, answer) = match serde_json::from_str::<Value>(body) {
            Err(error) => (Value::Null, Err((-32700, format!("Parse error: {error}")))),
            Ok(request) => {
                let id = request.get("id")?.clone();
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let params = request.get("params").unwrap_or(&Value::Null);
                (id, self.answer(method, params, query))
            }
        };
        let answer = match answer {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        };
        Some(answer.to_string())
    }
}

/// Only reachable from this PC, and only with a key that is made at every start
/// and never stored.
pub(crate) struct Server {
    server: McpHttpServer,
    token: AuthToken,
}

impl Server {
    pub fn start(handler: Handler) -> Result<Self> {
        let token = AuthToken::generate();
        let server = McpHttpServer::start_with_handler(
            handler,
            McpServerConfig {
                worker_threads: 2,
                ..McpServerConfig::loopback(0, token.clone())
            },
        )?;
        Ok(Self { server, token })
    }
}

struct Descriptor {
    skills: WeakEntity<Skills>,
}

pub(crate) fn set_shared(skills: &Entity<Skills>, is_shared: bool, cx: &mut App) {
    let registry = ContextServerDescriptorRegistry::default_global(cx);
    if registry
        .read(cx)
        .context_server_descriptor(SERVER_ID)
        .is_some()
        == is_shared
    {
        return;
    }
    let skills = skills.downgrade();
    registry.update(cx, |registry, cx| {
        if is_shared {
            registry.register_context_server_descriptor(
                SERVER_ID.into(),
                Arc::new(Descriptor { skills }),
                cx,
            );
        } else {
            registry.unregister_context_server_descriptor_by_id(SERVER_ID, cx);
        }
    });
}

impl ContextServerDescriptor for Descriptor {
    fn http_endpoint(
        &self,
        worktree_store: Entity<WorktreeStore>,
        cx: &AsyncApp,
    ) -> Option<Task<Result<Option<ContextServerHttpEndpoint>>>> {
        let skills = self.skills.clone();
        Some(cx.spawn(async move |cx| {
            let paths = cx.update(|cx| {
                second_brain_ui::can_give_to_agents(&worktree_store, cx).then(|| {
                    worktree_store
                        .read(cx)
                        .visible_worktrees(cx)
                        .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
                        .collect::<Vec<PathBuf>>()
                })
            });
            let Some(paths) = paths else {
                return Ok(None);
            };
            let describing =
                skills.update(cx, |_, cx| crate::skills::describe(paths.clone(), cx))?;
            let folders = describing.await;
            let (server, place) = skills.update(cx, |skills, cx| {
                let place = skills.shelf().write().place_of(paths, folders);
                anyhow::Ok((skills.agent_server(cx)?, place))
            })??;
            let mut headers = HashMap::default();
            headers.insert(
                "Authorization".to_string(),
                format!("Bearer {}", server.token.expose()),
            );
            let address = format!("{}?project={place}", server.server.endpoint_url());
            Ok(Some(ContextServerHttpEndpoint {
                url: url::Url::parse(&address)?,
                headers,
            }))
        }))
    }

    fn command(
        &self,
        _: Entity<WorktreeStore>,
        cx: &AsyncApp,
    ) -> Task<Result<context_server::ContextServerCommand>> {
        cx.background_spawn(async { Err(anyhow!("the skills are inside Zed")) })
    }

    fn configuration(
        &self,
        _: Entity<WorktreeStore>,
        cx: &AsyncApp,
    ) -> Task<Result<Option<extension::ContextServerConfiguration>>> {
        cx.background_spawn(async { Ok(None) })
    }
}
