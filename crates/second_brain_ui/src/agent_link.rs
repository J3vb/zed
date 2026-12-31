use std::sync::Arc;

use anyhow::{Result, anyhow};
use collections::HashMap;
use gpui::{App, AppContext as _, AsyncApp, Entity, Task, WeakEntity};
use project::{
    context_server_store::registry::{
        ContextServerDescriptor, ContextServerDescriptorRegistry, ContextServerHttpEndpoint,
    },
    worktree_store::WorktreeStore,
};
use second_brain::{AuthToken, McpHandler, McpHttpServer, McpServerConfig};

use crate::store::{OpenedBrain, SecondBrainStore};

const SERVER_ID: &str = "second-brain";

/// Only reachable from this PC, and only with a key that is made at every start
/// and never stored.
pub(crate) struct AgentServer {
    server: McpHttpServer,
    token: AuthToken,
}

impl AgentServer {
    pub(crate) fn start(opened: &OpenedBrain) -> Result<Self> {
        let token = AuthToken::generate();
        let handler =
            McpHandler::with_agent_writes(opened.brain.clone(), opened.agent_writes.clone());
        let server = McpHttpServer::start_with_handler(
            handler,
            McpServerConfig {
                worker_threads: 4,
                ..McpServerConfig::loopback(0, token.clone())
            },
        )?;
        Ok(Self { server, token })
    }
}

struct SecondBrainServerDescriptor {
    store: WeakEntity<SecondBrainStore>,
}

/// Adds the second brain to the MCP servers that every agent in Zed gets.
pub(crate) fn register(store: &Entity<SecondBrainStore>, cx: &mut App) {
    let descriptor = Arc::new(SecondBrainServerDescriptor {
        store: store.downgrade(),
    });
    ContextServerDescriptorRegistry::default_global(cx).update(cx, |registry, cx| {
        registry.register_context_server_descriptor(SERVER_ID.into(), descriptor, cx);
    });
}

/// Not for the projects of others, and not for ones that the person does not trust.
pub fn can_give_to_agents(worktree_store: &Entity<WorktreeStore>, cx: &mut App) -> bool {
    if worktree_store.read(cx).is_via_collab() {
        return false;
    }
    let Some(trusted_worktrees) = project::trusted_worktrees::TrustedWorktrees::try_get_global(cx)
    else {
        return true;
    };
    let visible_ids: Vec<_> = worktree_store
        .read(cx)
        .visible_worktrees(cx)
        .map(|worktree| worktree.read(cx).id())
        .collect();
    trusted_worktrees.update(cx, |trusted_store, cx| {
        visible_ids
            .into_iter()
            .all(|worktree_id| trusted_store.can_trust(worktree_store, worktree_id, cx))
    })
}

impl ContextServerDescriptor for SecondBrainServerDescriptor {
    fn http_endpoint(
        &self,
        worktree_store: Entity<WorktreeStore>,
        cx: &AsyncApp,
    ) -> Option<Task<Result<Option<ContextServerHttpEndpoint>>>> {
        let store = self.store.clone();
        Some(cx.spawn(async move |cx| {
            let allowed = cx.update(|cx| can_give_to_agents(&worktree_store, cx));
            if !allowed {
                return Ok(None);
            }
            let server = store.update(cx, |store, cx| store.agent_server(cx))?;
            let server = server.await.map_err(|error| anyhow!("{error:#}"))?;
            let mut headers = HashMap::default();
            headers.insert(
                "Authorization".to_string(),
                format!("Bearer {}", server.token.expose()),
            );
            Ok(Some(ContextServerHttpEndpoint {
                url: url::Url::parse(&server.server.endpoint_url())?,
                headers,
            }))
        }))
    }

    fn command(
        &self,
        _: Entity<WorktreeStore>,
        cx: &AsyncApp,
    ) -> Task<Result<context_server::ContextServerCommand>> {
        cx.background_spawn(async { Err(anyhow!("the second brain runs inside Zed")) })
    }

    fn configuration(
        &self,
        _: Entity<WorktreeStore>,
        cx: &AsyncApp,
    ) -> Task<Result<Option<extension::ContextServerConfiguration>>> {
        cx.background_spawn(async { Ok(None) })
    }
}
