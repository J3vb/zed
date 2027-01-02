//! The models that a task can use on this PC.

use agent::ZED_AGENT_ID;
use agent_servers::{CLAUDE_AGENT_ID, CODEX_ID};
use agent_ui::cloud_models::Subscription;
use gpui::App;
use language_model::LanguageModelRegistry;
use language_models::provider::llama_cpp::PROVIDER_ID as LLAMA_CPP;
use orchestrator::Model;
use workspace::AppState;

/// Agents with an own subscription, by the name that the person knows.
const SUBSCRIPTIONS: [(&str, &str); 2] = [(CLAUDE_AGENT_ID, "Claude"), (CODEX_ID, "ChatGPT")];

pub(crate) fn zed_model(model: &language_model::LanguageModel) -> Model {
    Model {
        agent: ZED_AGENT_ID.to_string(),
        model: Some(format!("{}/{}", model.provider_id().0, model.id().0)),
        name: model.name().0.to_string(),
    }
}

/// Local models first, then the subscriptions, then everything else.
pub(crate) fn available(cx: &App) -> Vec<Model> {
    let registry = LanguageModelRegistry::read_global(cx);
    let mut models: Vec<Model> = registry
        .providers()
        .into_iter()
        .filter(|provider| provider.id() == LLAMA_CPP || provider.is_authenticated(cx))
        .flat_map(|provider| match Subscription::of(&provider.id()) {
            Some(subscription) => subscription.chosen_models(cx),
            None => provider.provided_models(cx),
        })
        .filter(|model| model.disabled_reason.is_none())
        .map(|model| zed_model(&model))
        .collect();
    let installed = installed_agents(cx);
    models.extend(
        SUBSCRIPTIONS
            .iter()
            .filter(|(agent, _)| installed.iter().any(|installed| installed == agent))
            .map(|(agent, name)| Model {
                agent: (*agent).into(),
                model: None,
                name: (*name).into(),
            }),
    );
    models.sort_by_key(|model| (!model.is_local(), model.model.is_some(), model.name.clone()));
    models.dedup();
    models
}

fn installed_agents(cx: &App) -> Vec<String> {
    let Some(app) = AppState::try_global(cx) else {
        return Vec::new();
    };
    let mut agents: Vec<String> = app
        .workspace_store
        .read(cx)
        .workspaces()
        .filter_map(|workspace| workspace.upgrade())
        .flat_map(|workspace| {
            let project = workspace.read(cx).project().read(cx);
            let store = project.agent_server_store().read(cx);
            store
                .external_agents()
                .map(|agent| agent.to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    agents.sort();
    agents.dedup();
    agents
}

/// The local model, and whether it can be used now.
pub(crate) fn local(cx: &App) -> (Option<Model>, bool) {
    let registry = LanguageModelRegistry::read_global(cx);
    let Some(provider) = registry.provider(&LLAMA_CPP) else {
        return (None, false);
    };
    let models = provider.provided_models(cx);
    let default = registry
        .default_model()
        .filter(|model| model.provider_id() == LLAMA_CPP);
    // With several models, starting any of them could push out the one in use.
    let model = default.or_else(|| match models.as_slice() {
        [model] => Some(model.clone()),
        _ => None,
    });
    let works = model.is_some() && !my_pcs_ui::is_laptop_model_off(cx);
    (model.map(|model| zed_model(&model)), works)
}

/// With "(cloud)" for models that are not on an own PC, where that matters.
pub(crate) fn full_name(model: &Model) -> String {
    if model.is_local() {
        model.name.clone()
    } else {
        format!("{} (cloud)", model.name)
    }
}
