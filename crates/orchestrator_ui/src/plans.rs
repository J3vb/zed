//! What is left of the subscriptions, as far as their agents tell it.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use agent_servers::{AcpConnection, AcpV2Connection, CLAUDE_AGENT_ID, CODEX_ID};
use agent_ui::{ActiveAcpConnection, AgentPanel};
use futures::{FutureExt as _, future::join_all};
use gpui::{App, Context, Task};
use workspace::AppState;

use crate::{
    board::{Plan, PlanLimit, Plans},
    manager::{Orchestrator, now},
};

const BETWEEN_READINGS: Duration = Duration::from_secs(120);
const ANSWER_TIME: Duration = Duration::from_secs(8);

#[derive(Default)]
pub(crate) struct PlanReader {
    plans: Plans,
    read_at: Option<i64>,
    asked: Option<Instant>,
    task: Option<Task<()>>,
}

impl PlanReader {
    pub fn plans(&self) -> Plans {
        self.plans
    }

    pub fn read_at(&self) -> Option<i64> {
        self.read_at
    }

    pub fn refresh(&mut self, cx: &mut Context<Orchestrator>) {
        let is_recent = self
            .asked
            .is_some_and(|asked| asked.elapsed() < BETWEEN_READINGS);
        if is_recent {
            return;
        }
        let connections = connections(cx);
        if connections.is_empty() {
            return;
        }
        self.asked = Some(Instant::now());
        self.task = Some(cx.spawn(async move |this, cx| {
            let asking = join_all(connections.iter().map(|agent| async move {
                let connection = agent.connection.clone().into_any();
                if let Some(connection) = connection.downcast_ref::<AcpConnection>() {
                    connection.refresh_quota().await;
                } else if let Some(connection) = connection.downcast_ref::<AcpV2Connection>() {
                    connection.refresh_quota().await;
                }
            }));
            let mut timeout = cx.background_executor().timer(ANSWER_TIME).fuse();
            futures::select_biased! {
                _ = asking.fuse() => {}
                _ = timeout => {}
            }
            this.update(cx, |this, cx| {
                let plans = read(&connections);
                // An agent that closed says nothing, but the last numbers still help.
                let known = &mut this.plans.plans;
                known.claude = plans.claude.or(known.claude);
                known.chatgpt = plans.chatgpt.or(known.chatgpt);
                if plans != Plans::default() {
                    this.plans.read_at = Some(now());
                }
                cx.notify();
            })
            .ok();
        }));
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
                    .any(|known| Rc::ptr_eq(&known.connection, &agent.connection))
            {
                connections.push(agent);
            }
        }
    }
    connections
}

fn read(connections: &[ActiveAcpConnection]) -> Plans {
    let limit = |limit: personal_quota::Limit| PlanLimit {
        left: limit.percent_left,
        resets_at: limit.resets_at,
    };
    let mut plans = Plans::default();
    for agent in connections {
        let now = chrono::Utc::now().timestamp();
        let connection = agent.connection.clone().into_any();
        let quota = if let Some(connection) = connection.downcast_ref::<AcpConnection>() {
            connection.quota(now)
        } else if let Some(connection) = connection.downcast_ref::<AcpV2Connection>() {
            connection.quota(now)
        } else {
            continue;
        };
        if quota == personal_quota::Snapshot::default() {
            continue;
        }
        let plan = Plan {
            five_hours: limit(quota.five_hours),
            weekly: limit(quota.weekly),
        };
        if agent.agent_id.0.as_ref() == CLAUDE_AGENT_ID {
            plans.claude = Some(plan);
        } else {
            plans.chatgpt = Some(plan);
        }
    }
    plans
}
