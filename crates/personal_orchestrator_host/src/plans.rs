use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use agent_servers::{AcpConnection, AcpV2Connection, CLAUDE_AGENT_ID, CODEX_ID};
use agent_ui::{ActiveAcpConnection, AgentPanel};
use futures::{FutureExt as _, future::join_all};
use gpui::{App, Task};
use language_model::LanguageModelRegistry;
use personal_network::coordinator::{Limit, Plan, Plans};
use personal_orchestrator::{LOCAL_PROVIDER, Model};
use workspace::AppState;

use crate::Host;

pub fn available_models(cx: &App) -> Vec<Model> {
    let registry = LanguageModelRegistry::read_global(cx);
    let mut models = registry
        .providers()
        .into_iter()
        .filter(|provider| provider.id() == LOCAL_PROVIDER || provider.is_authenticated(cx))
        .flat_map(|provider| provider.provided_models(cx))
        .filter(|model| model.disabled_reason.is_none() && !model.requires_data_retention)
        .map(|model| Model {
            provider: model.provider_id,
            model: model.id,
        })
        .collect::<Vec<_>>();
    models.sort_by(|left, right| {
        right
            .is_local()
            .cmp(&left.is_local())
            .then_with(|| left.provider.0.cmp(&right.provider.0))
            .then_with(|| left.model.0.cmp(&right.model.0))
    });
    models.dedup();
    models
}

pub(super) fn managed_model(cx: &App) -> Option<Model> {
    let registry = LanguageModelRegistry::read_global(cx);
    if let Some(model) = registry.default_model()
        && model.provider_id == LOCAL_PROVIDER
    {
        return Some(Model::local(model.id));
    }
    let models = registry.provider(&LOCAL_PROVIDER)?.provided_models(cx);
    // A provider can expose multiple unloaded models. Never load an arbitrary one.
    if models.len() == 1 {
        models.first().map(|model| Model::local(model.id.clone()))
    } else {
        None
    }
}

fn connections(cx: &App) -> Vec<ActiveAcpConnection> {
    let Some(app) = AppState::try_global(cx) else {
        return Vec::new();
    };
    let mut connections: Vec<ActiveAcpConnection> = Vec::new();
    for workspace in app
        .workspace_store
        .read(cx)
        .workspaces()
        .filter_map(|workspace| workspace.upgrade())
    {
        let Some(panel) = workspace.read(cx).panel::<AgentPanel>(cx) else {
            continue;
        };
        let store = panel.read(cx).connection_store().read(cx);
        for agent in store.active_acp_connections(cx) {
            if matches!(agent.agent_id.0.as_ref(), CLAUDE_AGENT_ID | CODEX_ID)
                && !connections
                    .iter()
                    .any(|existing| Rc::ptr_eq(&existing.connection, &agent.connection))
            {
                connections.push(agent);
            }
        }
    }
    connections
}

fn limit(value: personal_quota::Limit) -> Limit {
    Limit {
        percent: value.percent_left,
        resets_at: value.resets_at,
    }
}

pub(super) fn snapshot(cx: &App) -> Plans {
    let mut claude = None;
    let mut chatgpt = None;
    for agent in connections(cx) {
        let now = chrono::Utc::now().timestamp();
        let connection = agent.connection.into_any();
        let status = if let Some(v1) = connection.downcast_ref::<AcpConnection>() {
            v1.quota(now)
        } else if let Some(v2) = connection.downcast_ref::<AcpV2Connection>() {
            v2.quota(now)
        } else {
            continue;
        };
        let plan = Plan {
            five_hours: limit(status.five_hours),
            weekly: limit(status.weekly),
        };
        let target = if agent.agent_id.0.as_ref() == CLAUDE_AGENT_ID {
            &mut claude
        } else {
            &mut chatgpt
        };
        // Two workspaces can use different accounts. Never combine conflicting readings.
        match target {
            None => *target = Some(plan),
            Some(previous) if previous != &plan => *target = Some(Plan::default()),
            _ => {}
        }
    }
    Plans {
        claude: claude.unwrap_or_default(),
        chatgpt: chatgpt.unwrap_or_default(),
    }
}

pub fn refresh_plans(cx: &mut App) -> Task<()> {
    let Some(host) = Host::get(cx) else {
        return Task::ready(());
    };
    let now = Instant::now();
    if host
        .read(cx)
        .refreshed
        .is_some_and(|last| now.duration_since(last) < Duration::from_secs(30))
    {
        return Task::ready(());
    }
    let connections = connections(cx);
    if connections.is_empty() {
        return Task::ready(());
    }
    host.update(cx, |host, _| host.refreshed = Some(now));
    cx.spawn(async move |cx| {
        let requests = connections.into_iter().map(|agent| async move {
            let connection = agent.connection.into_any();
            if let Some(v1) = connection.downcast_ref::<AcpConnection>() {
                v1.refresh_quota().await;
            } else if let Some(v2) = connection.downcast_ref::<AcpV2Connection>() {
                v2.refresh_quota().await;
            }
        });
        let mut timeout = cx
            .background_executor()
            .timer(Duration::from_secs(8))
            .fuse();
        futures::select! {
            _ = join_all(requests).fuse() => {},
            _ = timeout => {},
        }
        host.update(cx, |_, cx| cx.notify());
    })
}
