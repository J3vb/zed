//! The model that looks back at chats.

use std::time::Duration;

use acp_thread::AcpThread;
use agent_client_protocol::v2::schema as acp;
use anyhow::{Context as _, Result, ensure};
use futures::{FutureExt as _, StreamExt as _};
use gpui::{App, AsyncApp, TaskExt as _};
use language_model::{
    LanguageModel, LanguageModelRegistry, LanguageModelRequest, LanguageModelRequestMessage, Role,
    SelectedModel,
};
use language_models::provider::llama_cpp::PROVIDER_ID as LLAMA_CPP;

/// A local model on a slow PC needs a while for a long chat.
const MAX_WAIT: Duration = Duration::from_secs(15 * 60);
const MAX_ANSWER: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelChoice {
    /// `provider/model`
    pub id: String,
    pub name: String,
}

impl ModelChoice {
    fn new(model: &LanguageModel) -> Self {
        Self {
            id: format!("{}/{}", model.provider_id().0, model.id().0),
            name: model.name().0.to_string(),
        }
    }

    pub fn label(&self, cx: &App) -> String {
        if !is_local(&self.id) {
            return self.name.clone();
        }
        match my_pcs_ui::local_model_runs_on(cx) {
            Some(pc) => format!("{} on the {}", self.name, pc.lowercase()),
            None => self.name.clone(),
        }
    }
}

/// This one costs nothing and counts for no plan.
pub(crate) fn is_local(id: &str) -> bool {
    id.split_once('/')
        .is_some_and(|(provider, _)| provider == LLAMA_CPP.0.as_ref())
}

pub(crate) fn local_model(cx: &App) -> Option<ModelChoice> {
    let registry = LanguageModelRegistry::read_global(cx);
    if let Some(model) = registry.default_model()
        && model.provider_id() == LLAMA_CPP
    {
        return Some(ModelChoice::new(&model));
    }
    let models = registry.provider(&LLAMA_CPP)?.provided_models(cx);
    models.first().map(ModelChoice::new)
}

/// What the person can pick next to the local model.
pub(crate) fn other_model(cx: &App) -> Option<ModelChoice> {
    my_pcs_ui::other_model(cx).map(|other| ModelChoice::new(&other.model))
}

/// Gets the list of local models, for when it was not there before.
pub(crate) fn look_for_local_model(cx: &mut App) {
    if let Some(provider) = LanguageModelRegistry::read_global(cx).provider(&LLAMA_CPP)
        && !provider.is_authenticated(cx)
    {
        provider.authenticate(cx).detach_and_log_err(cx);
    }
}

fn find(id: &str, cx: &App) -> Option<LanguageModel> {
    let selected: SelectedModel = id.parse().ok()?;
    let provider = LanguageModelRegistry::read_global(cx).provider(&selected.provider)?;
    if !provider.is_authenticated(cx) {
        return None;
    }
    provider
        .provided_models(cx)
        .into_iter()
        .find(|model| model.id() == selected.model)
}

pub(crate) fn is_available(id: &str, cx: &App) -> bool {
    !(is_local(id) && my_pcs_ui::is_laptop_model_off(cx)) && find(id, cx).is_some()
}

/// Whether this chat is waiting for an answer of that model.
pub(crate) fn is_needed_by(chat: &AcpThread, id: &str, cx: &App) -> bool {
    if chat.status() != acp_thread::ThreadStatus::Generating
        || chat.connection().agent_id() != *agent::ZED_AGENT_ID
    {
        return false;
    }
    let model = chat
        .connection()
        .clone()
        .downcast::<agent::NativeAgentConnection>();
    let model = model.and_then(|connection| {
        let session: &acp::SessionId = chat.session_id();
        let thread = connection.thread(session, cx)?;
        let model = thread.read(cx).model()?.clone();
        Some(model.provider_id())
    });
    match (model, id.split_once('/')) {
        (Some(provider), Some((wanted, _))) => provider.0.as_ref() == wanted,
        _ => true,
    }
}

pub(crate) async fn ask(id: String, prompt: String, cx: &mut AsyncApp) -> Result<String> {
    let (provider, model) = cx
        .update(|cx| {
            let model = find(&id, cx)?;
            let provider = LanguageModelRegistry::read_global(cx).provider(&model.provider_id())?;
            Some((provider, model))
        })
        .context("the model is not available")?;
    let request = LanguageModelRequest {
        messages: vec![LanguageModelRequestMessage {
            role: Role::User,
            content: vec![prompt.into()],
            cache: false,
            reasoning_details: None,
        }],
        temperature: Some(0.2),
        ..Default::default()
    };
    let answer = async {
        let mut answer = String::new();
        let mut stream = provider
            .stream_completion_text(&model, request, cx)
            .await?
            .stream;
        while let Some(text) = stream.next().await {
            answer.push_str(&text?);
            ensure!(answer.len() <= MAX_ANSWER, "the answer is too long");
        }
        anyhow::Ok(answer)
    };
    let timeout = cx.background_executor().timer(MAX_WAIT);
    futures::select_biased! {
        answer = answer.fuse() => answer,
        _ = timeout.fuse() => anyhow::bail!("the model took too long"),
    }
}
