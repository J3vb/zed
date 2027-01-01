//! The models that a task can use.

use gpui::{App, SharedString, TaskExt as _};
use language_model::{
    LanguageModel, LanguageModelProviderId, LanguageModelRegistry, SelectedModel,
};
use language_models::provider::llama_cpp::PROVIDER_ID as LLAMA_CPP;
use project::AgentId;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelChoice {
    /// `provider/model`
    pub id: String,
    pub name: SharedString,
}

/// Claude is an agent of its own, so it has no provider in front of its name.
pub(crate) const CLAUDE: &str = agent_servers::CLAUDE_AGENT_ID;

impl ModelChoice {
    fn claude() -> Self {
        Self {
            id: CLAUDE.into(),
            name: "Claude".into(),
        }
    }

    fn new(model: &LanguageModel) -> Self {
        Self {
            id: format!("{}/{}", model.provider_id().0, model.id().0),
            name: model.name().0,
        }
    }
}

/// The agent of a choice, and the model that it has to use.
pub(crate) fn agent_and_model(id: &str) -> (AgentId, Option<String>) {
    if id == CLAUDE {
        (AgentId::new(CLAUDE), None)
    } else {
        (agent::ZED_AGENT_ID.clone(), Some(id.to_string()))
    }
}

pub(crate) fn is_local(id: &str) -> bool {
    id.split_once('/')
        .is_some_and(|(provider, _)| provider == LLAMA_CPP.0.as_ref())
}

pub(crate) fn subscription(id: &str) -> Option<&'static str> {
    if id == CLAUDE {
        return Some("Claude");
    }
    let (provider, _) = id.split_once('/')?;
    my_pcs_ui::subscription_name(&LanguageModelProviderId::from(provider.to_string()))
}

pub(crate) fn needs_laptop_that_is_off(id: &str, cx: &App) -> bool {
    is_local(id) && my_pcs_ui::is_laptop_model_off(cx)
}

/// Without trying to get the list of models.
pub(crate) fn is_available_now(id: &str, cx: &App) -> bool {
    // Only starting Claude tells whether it works.
    id == CLAUDE || (!needs_laptop_that_is_off(id, cx) && find(id, cx).is_some())
}

pub(crate) fn is_available(id: &str, cx: &mut App) -> bool {
    if id == CLAUDE {
        return true;
    }
    // The list of models stays there when the laptop goes off.
    if needs_laptop_that_is_off(id, cx) {
        return false;
    }
    let Ok(selected) = id.parse::<SelectedModel>() else {
        return false;
    };
    let Some(provider) = LanguageModelRegistry::read_global(cx).provider(&selected.provider) else {
        return false;
    };
    if !provider.is_authenticated(cx) {
        // Gets the list of models, for when it was not there before.
        provider.authenticate(cx).detach_and_log_err(cx);
        return false;
    }
    provider
        .provided_models(cx)
        .iter()
        .any(|model| model.id() == selected.model)
}

fn local_model(cx: &App) -> Option<ModelChoice> {
    let registry = LanguageModelRegistry::read_global(cx);
    if let Some(model) = registry.default_model()
        && model.provider_id() == LLAMA_CPP
    {
        return Some(ModelChoice::new(&model));
    }
    let models = registry.provider(&LLAMA_CPP)?.provided_models(cx);
    models.first().map(ModelChoice::new)
}

/// The local model first, because that one costs nothing.
pub(crate) fn choices(current: Option<ModelChoice>, cx: &App) -> Vec<ModelChoice> {
    let mut choices: Vec<ModelChoice> = local_model(cx).into_iter().collect();
    choices.extend(my_pcs_ui::other_model(cx).map(|other| ModelChoice::new(&other.model)));
    choices.push(ModelChoice::claude());
    if let Some(current) = current
        && !choices.iter().any(|choice| choice.id == current.id)
    {
        let index = if is_local(&current.id) {
            0
        } else {
            choices.len()
        };
        choices.insert(index, current);
    }
    choices
}

/// What to use while the laptop with the local model is off.
pub(crate) fn in_place_of(id: &str, cx: &App) -> Option<ModelChoice> {
    if is_local(id) {
        return my_pcs_ui::other_model(cx).map(|other| ModelChoice::new(&other.model));
    }
    find(id, cx)
}

fn find(id: &str, cx: &App) -> Option<ModelChoice> {
    if id == CLAUDE {
        return Some(ModelChoice::claude());
    }
    let selected: SelectedModel = id.parse().ok()?;
    LanguageModelRegistry::read_global(cx)
        .provider(&selected.provider)?
        .provided_models(cx)
        .iter()
        .find(|model| model.id() == selected.model)
        .map(ModelChoice::new)
}
