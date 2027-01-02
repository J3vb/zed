use gpui::{App, SharedString};
use itertools::Itertools as _;
use language_model::LanguageModelRegistry;
use project::AgentRegistryStore;
use ui::{Icon, IconName};
use workspace::Workspace;

use crate::{Agent, cloud_models::Subscription};

const LOCAL_PROVIDERS: [&str; 3] = ["llama.cpp", "ollama", "lmstudio"];

pub(crate) fn is_local_provider(provider_id: &str) -> bool {
    LOCAL_PROVIDERS.contains(&provider_id)
}

/// Who a new thread can be started with: an agent, or the Zed Agent with a
/// local model.
#[derive(Clone)]
pub struct ThreadTarget {
    pub agent: Agent,
    /// `provider/model-id`, for threads that run on a local model.
    pub model: Option<String>,
    pub name: SharedString,
    pub icon: ThreadTargetIcon,
}

#[derive(Clone)]
pub enum ThreadTargetIcon {
    Named(IconName),
    Svg(SharedString),
}

impl ThreadTarget {
    pub fn is_same(&self, other: &Self) -> bool {
        self.agent == other.agent && self.model == other.model
    }

    pub fn icon(&self) -> Icon {
        match &self.icon {
            ThreadTargetIcon::Named(name) => Icon::new(*name),
            ThreadTargetIcon::Svg(path) => Icon::from_external_svg(path.clone()),
        }
    }

    pub fn zed_agent() -> Self {
        Self {
            agent: Agent::NativeAgent,
            model: None,
            name: Agent::NativeAgent.label(),
            icon: ThreadTargetIcon::Named(IconName::ZedAgent),
        }
    }

    pub fn agents(workspace: &Workspace, cx: &App) -> Vec<Self> {
        let project = workspace.project().read(cx);
        if project.is_via_collab() {
            return vec![Self::zed_agent()];
        }

        let store = project.agent_server_store().read(cx);
        let registry = AgentRegistryStore::try_global(cx);
        let registry = registry.as_ref().map(|registry| registry.read(cx));
        let external_agents = store
            .external_agents()
            .map(|id| {
                let registry_agent = registry.and_then(|registry| registry.agent(id));
                let name = store
                    .agent_display_name(id)
                    .or_else(|| registry_agent.map(|agent| agent.name().clone()))
                    .unwrap_or_else(|| id.0.clone());
                let icon = store
                    .agent_icon(id)
                    .or_else(|| registry_agent.and_then(|agent| agent.icon_path().cloned()))
                    .map_or(
                        ThreadTargetIcon::Named(IconName::Sparkle),
                        ThreadTargetIcon::Svg,
                    );
                Self {
                    agent: Agent::from(id.clone()),
                    model: None,
                    name,
                    icon,
                }
            })
            .sorted_unstable_by_key(|target| target.name.to_lowercase());
        std::iter::once(Self::zed_agent())
            .chain(external_agents)
            .collect()
    }

    pub fn local_models(cx: &App) -> Vec<Self> {
        LanguageModelRegistry::read_global(cx)
            .available_models(cx)
            .filter(|model| is_local_provider(model.provider_id.0.as_ref()))
            .map(|model| Self {
                agent: Agent::NativeAgent,
                model: Some(format!("{}/{}", model.provider_id.0, model.id.0)),
                name: model.name.0.clone(),
                icon: ThreadTargetIcon::Named(match model.provider_id.0.as_ref() {
                    "ollama" => IconName::AiOllama,
                    "lmstudio" => IconName::AiLmStudio,
                    _ => IconName::AiLlamaCpp,
                }),
            })
            .sorted_unstable_by_key(|target| target.name.to_lowercase())
            .collect()
    }

    /// The chosen models of each subscription, with the name of the subscription.
    pub fn cloud_models(cx: &App) -> Vec<(Subscription, Self)> {
        Subscription::ALL
            .into_iter()
            .flat_map(|subscription| {
                let icon = subscription.icon();
                subscription
                    .chosen_models(cx)
                    .into_iter()
                    .map(move |model| {
                        let target = Self {
                            agent: Agent::NativeAgent,
                            model: Some(format!("{}/{}", model.provider_id.0, model.id.0)),
                            name: model.name.0,
                            icon: ThreadTargetIcon::Named(icon),
                        };
                        (subscription, target)
                    })
            })
            .collect()
    }
}
