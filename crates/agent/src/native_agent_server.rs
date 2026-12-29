use std::{any::Any, rc::Rc, sync::Arc};

use agent_servers::{AgentServer, AgentServerDelegate};
use anyhow::Result;
use collections::HashMap;
use fs::Fs;
use gpui::{App, Entity, EntityId, Global, Task, WeakEntity};
use project::{AgentId, Project};

use crate::{NativeAgent, NativeAgentConnection, ThreadStore, templates::Templates};

#[derive(Clone)]
pub struct NativeAgentServer {
    fs: Arc<dyn Fs>,
    thread_store: Entity<ThreadStore>,
}

#[derive(Default)]
struct ProjectAgents(HashMap<EntityId, WeakEntity<NativeAgent>>);

impl Global for ProjectAgents {}

impl NativeAgentServer {
    pub(crate) fn agent_for_project(
        &self,
        project: &Entity<Project>,
        cx: &mut App,
    ) -> Entity<NativeAgent> {
        cx.default_global::<ProjectAgents>()
            .0
            .get(&project.entity_id())
            .and_then(WeakEntity::upgrade)
            .filter(|agent| agent.read(cx).thread_store == self.thread_store)
            .unwrap_or_else(|| self.create_agent(project, cx))
    }

    fn create_agent(&self, project: &Entity<Project>, cx: &mut App) -> Entity<NativeAgent> {
        let agent = NativeAgent::new(
            self.thread_store.clone(),
            Templates::new(),
            self.fs.clone(),
            cx,
        );
        if project.read(cx).is_local() {
            // A server can be enabled after the panel has already connected.
            let agents = &mut cx.default_global::<ProjectAgents>().0;
            agents.retain(|_, agent| agent.is_upgradable());
            agents.insert(project.entity_id(), agent.downgrade());
        }
        agent
    }

    pub fn new(fs: Arc<dyn Fs>, thread_store: Entity<ThreadStore>) -> Self {
        Self { fs, thread_store }
    }
}

impl AgentServer for NativeAgentServer {
    fn agent_id(&self) -> AgentId {
        crate::ZED_AGENT_ID.clone()
    }

    fn logo(&self) -> ui::IconName {
        ui::IconName::ZedAgent
    }

    fn connect(
        &self,
        _delegate: AgentServerDelegate,
        project: Entity<Project>,
        cx: &mut App,
    ) -> Task<Result<Rc<dyn acp_thread::AgentConnection>>> {
        let agent = crate::personal_host::PersonalHost::for_project(&project, cx)
            .map(|host| host.read(cx).agent().clone())
            .filter(|agent| agent.read(cx).thread_store == self.thread_store)
            .unwrap_or_else(|| self.create_agent(&project, cx));
        Task::ready(Ok(Rc::new(NativeAgentConnection(agent))))
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui::AppContext;

    agent_servers::e2e_tests::common_e2e_tests!(
        async |fs, cx| {
            let auth = cx.update(|cx| {
                let registry = language_model::LanguageModelRegistry::read_global(cx);
                let auth = registry
                    .provider(&language_model::ANTHROPIC_PROVIDER_ID)
                    .unwrap()
                    .authenticate(cx);

                cx.spawn(async move |_| auth.await)
            });

            auth.await.unwrap();

            cx.update(|cx| {
                let registry = language_model::LanguageModelRegistry::global(cx);

                registry.update(cx, |registry, cx| {
                    registry.select_default_model(
                        Some(&language_model::SelectedModel {
                            provider: language_model::ANTHROPIC_PROVIDER_ID,
                            model: language_model::LanguageModelId("claude-sonnet-4-latest".into()),
                        }),
                        cx,
                    );
                });
            });

            let thread_store = cx.update(|cx| cx.new(|cx| ThreadStore::new(cx)));

            NativeAgentServer::new(fs.clone(), thread_store)
        },
        allow_option_id = "allow"
    );
}
