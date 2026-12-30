//! One PC can use the model of the other one, mostly the laptop, through the
//! llama.cpp provider. This keeps the address right, and asks before a chat goes
//! on with a model that is not local when that PC is off.

use std::{net::Ipv4Addr, time::Duration};

use acp_thread::{AcpThread, ThreadStatus};
use agent::{NativeAgentConnection, Thread, ThreadModel};
use agent_settings::{AgentSettings, language_model_to_selection};
use agent_ui::ConversationView;
use anyhow::{Context as _, Result};
use collections::HashSet;
use db::kvp::KeyValueStore;
use futures::{FutureExt as _, select_biased};
use gpui::{
    AnyElement, App, AsyncApp, Entity, Global, SharedString, Task, TaskExt as _, WeakEntity,
    prelude::*,
};
use http_client::{AsyncBody, Url};
use language_model::{LanguageModel, LanguageModelProviderId, LanguageModelRegistry};
use language_models::provider::llama_cpp::{
    LlamaCppLanguageModelProvider, PROVIDER_ID as LLAMA_CPP,
};
use pc_link::{PcKind, PcLink, PcLinkEvent};
use settings::Settings as _;
use ui::{Callout, Severity, prelude::*};
use util::ResultExt as _;

use crate::parts::{main_button, side_button, status_row};

const STORE_KEY: &str = "laptop_model_address";
/// The laptop may only be gone for a moment.
const PATIENCE: Duration = Duration::from_secs(8);
const LOOK_AGAIN: Duration = Duration::from_secs(20);
const ANSWER_TIME: Duration = Duration::from_secs(3);

/// Models that a subscription pays for, best choice first.
const SUBSCRIPTIONS: [(&str, &str); 4] = [
    ("openai-subscribed", "ChatGPT"),
    ("x_ai_subscribed", "Grok"),
    ("copilot_chat", "GitHub Copilot"),
    ("zed.dev", "Zed"),
];
const LOCAL: [&str; 3] = ["llama.cpp", "ollama", "lmstudio"];

struct LocalModel {
    /// The address of the laptop in the llama.cpp settings.
    address: Option<Ipv4Addr>,
    is_off: bool,
    /// Chats that wait until the laptop is back.
    waiting: HashSet<String>,
    look: Task<()>,
}

struct GlobalLocalModel(Entity<LocalModel>);

impl Global for GlobalLocalModel {}

pub(crate) fn init(link: &Entity<PcLink>, cx: &mut App) {
    let address = KeyValueStore::global(cx)
        .read_kvp(STORE_KEY)
        .log_err()
        .flatten()
        .and_then(|address| address.parse().ok());
    let model = cx.new(|cx: &mut Context<LocalModel>| {
        cx.subscribe(link, |this, _, event, cx| match event {
            PcLinkEvent::Connected => this.connected(cx),
            PcLinkEvent::Disconnected => this.disconnected(cx),
            PcLinkEvent::Asked | PcLinkEvent::RoleChanged => {}
        })
        .detach();
        let mut this = LocalModel {
            address,
            is_off: false,
            waiting: HashSet::default(),
            look: Task::ready(()),
        };
        this.disconnected(cx);
        this
    });
    cx.set_global(GlobalLocalModel(model));
    agent_ui::add_chat_banner(banner, cx);
    agent_ui::set_model_note(
        |model, cx| {
            let is_local = model.as_ref().split('/').next() == Some(LLAMA_CPP.0.as_ref());
            (is_local && is_off(cx)).then(|| format!("{} is off", model_pc(cx).label()).into())
        },
        cx,
    );
}

impl LocalModel {
    fn connected(&mut self, cx: &mut Context<Self>) {
        self.look = cx.spawn(async move |this, cx| {
            match find_laptop(cx).await {
                Ok(Some(address)) => {
                    this.update(cx, |this, cx| this.remember(address, cx)).ok();
                }
                Ok(None) => {}
                Err(error) => log::warn!("my pcs: could not update the model address: {error:#}"),
            }
            this.update(cx, |this, cx| this.set_is_off(false, cx)).ok();
        });
    }

    fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.look = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            loop {
                // The model can be on while Zed is closed on the laptop.
                let url = cx.update(|cx| LlamaCppLanguageModelProvider::api_url(cx));
                let is_off = !answers(&url, cx).await;
                if this
                    .update(cx, |this, cx| this.set_is_off(is_off, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(LOOK_AGAIN).await;
            }
        });
    }

    fn set_is_off(&mut self, is_off: bool, cx: &mut Context<Self>) {
        if !is_off {
            self.waiting.clear();
        }
        if self.is_off != is_off {
            self.is_off = is_off;
            cx.refresh_windows();
        }
        if !is_off
            && let Some(provider) = LanguageModelRegistry::read_global(cx).provider(&LLAMA_CPP)
            && !provider.is_authenticated(cx)
        {
            // Gets the list of models, which was not there while the laptop was off.
            provider.authenticate(cx).detach();
        }
    }

    fn remember(&mut self, address: Ipv4Addr, cx: &mut Context<Self>) {
        if self.address == Some(address) {
            return;
        }
        self.address = Some(address);
        cx.refresh_windows();
        let store = KeyValueStore::global(cx);
        cx.background_spawn(
            async move { store.write_kvp(STORE_KEY.into(), address.to_string()).await },
        )
        .detach_and_log_err(cx);
    }
}

/// Where the llama.cpp models are when they are not on this PC.
pub fn model_pc(cx: &App) -> PcKind {
    PcLink::global(cx)
        .and_then(|link| Some(link.read(cx).paired_pc()?.kind))
        .unwrap_or(PcKind::Laptop)
}

/// The llama.cpp models are on the other PC, and that one is off.
pub fn is_off(cx: &App) -> bool {
    cx.try_global::<GlobalLocalModel>().is_some_and(|model| {
        let model = model.0.read(cx);
        model.is_off && is_at(&LlamaCppLanguageModelProvider::api_url(cx), model.address)
    })
}

/// Where the llama.cpp models run.
pub fn local_model_runs_on(cx: &App) -> Option<PcKind> {
    let model = cx.try_global::<GlobalLocalModel>()?.0.read(cx);
    if is_at(&LlamaCppLanguageModelProvider::api_url(cx), model.address) {
        Some(model_pc(cx))
    } else {
        Some(PcLink::global(cx)?.read(cx).this_pc())
    }
}

fn is_at(url: &str, address: Option<Ipv4Addr>) -> bool {
    address.is_some() && host(url) == address
}

fn host(url: &str) -> Option<Ipv4Addr> {
    Url::parse(url).ok()?.host_str()?.parse().ok()
}

fn at_address(url: &str, address: Ipv4Addr) -> Result<String> {
    let mut url = Url::parse(url)?;
    url.set_host(Some(&address.to_string()))?;
    // An address without a path gets a slash that was not there before.
    Ok(url.as_str().trim_end_matches('/').to_string())
}

async fn answers(url: &str, cx: &AsyncApp) -> bool {
    let client = cx.update(|cx| cx.http_client());
    let answer = client.get(url, AsyncBody::empty(), false);
    let mut timeout = cx.background_executor().timer(ANSWER_TIME).fuse();
    select_biased! {
        answer = answer.fuse() => answer.is_ok(),
        _ = timeout => false,
    }
}

/// Moves the llama.cpp settings along when the laptop has a new address.
/// Returns that address when the settings are about the laptop.
async fn find_laptop(cx: &mut AsyncApp) -> Result<Option<Ipv4Addr>> {
    let (url, known, now) = cx.update(|cx| {
        let known = cx
            .try_global::<GlobalLocalModel>()
            .and_then(|model| model.0.read(cx).address);
        let now = PcLink::global(cx).and_then(|link| link.read(cx).paired_pc()?.last_address);
        (LlamaCppLanguageModelProvider::api_url(cx), known, now)
    });
    let now = now.context("the address of the laptop is not known")?;
    if is_at(&url, Some(now)) {
        return Ok(Some(now));
    }
    let is_known = is_at(&url, known);
    if !is_known && !host(&url).is_some_and(|host| host.is_private()) {
        return Ok(None);
    }
    // With a cable and Wi-Fi the laptop has two addresses that both work.
    if answers(&url, cx).await {
        return Ok(known.filter(|_| is_known));
    }
    let new_url = at_address(&url, now)?;
    // The laptop may have moved before the PCs were connected for the first time.
    if !is_known && !answers(&new_url, cx).await {
        return Ok(None);
    }
    cx.update(|cx| LlamaCppLanguageModelProvider::move_to_url(new_url, cx))
        .await?;
    Ok(Some(now))
}

/// Only shown when the llama.cpp settings are about the laptop.
pub(crate) fn status(is_connected: bool, cx: &App) -> Option<Div> {
    let model = cx.try_global::<GlobalLocalModel>()?.0.read(cx);
    if !is_at(&LlamaCppLanguageModelProvider::api_url(cx), model.address) {
        return None;
    }
    let pc = model_pc(cx).lowercase();
    let (icon, color, text) = if is_connected || !model.is_off {
        (
            IconName::Check,
            Color::Success,
            format!("Zed updates the address when the {pc} gets a new one"),
        )
    } else {
        (
            IconName::Clock,
            Color::Warning,
            format!("Works again when the {pc} is on"),
        )
    };
    Some(status_row(icon, color, "Local model (llama.cpp)", text))
}

fn zed_agent_thread(chat: &AcpThread, cx: &App) -> Option<Entity<Thread>> {
    chat.connection()
        .clone()
        .downcast::<NativeAgentConnection>()?
        .thread(chat.session_id(), cx)
}

/// The name of the local model that a chat uses.
fn local_model(thread: &Thread, cx: &App) -> Option<SharedString> {
    match thread.thread_model() {
        ThreadModel::Ready(model) => (model.provider_id() == LLAMA_CPP).then(|| model.name().0),
        ThreadModel::Unresolved(model) => {
            (model.provider == LLAMA_CPP).then(|| short_name(&model.model.0))
        }
        ThreadModel::Unset => {
            let model = AgentSettings::get_global(cx).default_model.as_ref()?;
            (model.provider.0 == LLAMA_CPP.0.as_ref()).then(|| short_name(&model.model))
        }
    }
}

/// Without the folder and the end of a model file.
pub fn short_name(model: &str) -> SharedString {
    let name = model.rsplit(['/', '\\']).next().unwrap_or(model);
    SharedString::from(name.trim_end_matches(".gguf").to_string())
}

/// A model that is not local.
pub struct OtherModel {
    pub model: LanguageModel,
    /// Such as "ChatGPT". Nothing when each use can cost money.
    pub subscription: Option<&'static str>,
}

impl OtherModel {
    fn question(&self) -> String {
        match self.subscription {
            Some(name) => format!("Continue this chat with your {name} subscription?"),
            None => format!(
                "Continue this chat with {}? It can cost money.",
                self.model.provider_name.0
            ),
        }
    }
}

pub fn subscription_name(provider: &LanguageModelProviderId) -> Option<&'static str> {
    SUBSCRIPTIONS
        .iter()
        .find(|(id, _)| *id == provider.0.as_ref())
        .map(|(_, name)| *name)
}

/// Another model than the local one: one that a subscription pays for if there is
/// one.
pub fn other_model(cx: &App) -> Option<OtherModel> {
    let registry = LanguageModelRegistry::read_global(cx);
    let mut providers: Vec<_> = registry
        .providers()
        .into_iter()
        .filter(|provider| {
            provider.is_authenticated(cx) && !LOCAL.contains(&provider.id().0.as_ref())
        })
        .collect();
    let subscription = |id: &LanguageModelProviderId| {
        SUBSCRIPTIONS
            .iter()
            .position(|(subscription, _)| *subscription == id.0.as_ref())
    };
    providers.sort_by_key(|provider| subscription(&provider.id()).unwrap_or(usize::MAX));
    let favorites = &AgentSettings::get_global(cx).favorite_models;
    providers.into_iter().find_map(|provider| {
        let id = provider.id();
        let models = provider.provided_models(cx);
        let model = models
            .iter()
            .find(|model| {
                favorites.iter().any(|favorite| {
                    favorite.provider.0 == id.0.as_ref() && favorite.model == model.id().0.as_ref()
                })
            })
            .cloned()
            .or_else(|| provider.default_model(cx))
            .or_else(|| provider.recommended_models(cx).first().cloned())
            .or_else(|| models.first().cloned())?;
        Some(OtherModel {
            model,
            subscription: subscription_name(&id),
        })
    })
}

fn banner(
    _: &WeakEntity<ConversationView>,
    chat: &Entity<AcpThread>,
    cx: &App,
) -> Option<AnyElement> {
    if !is_off(cx) {
        return None;
    }
    let state = cx.try_global::<GlobalLocalModel>()?.0.clone();
    let chat = chat.read(cx);
    let session = chat.session_id().0.to_string();
    if chat.status() != ThreadStatus::Idle || state.read(cx).waiting.contains(&session) {
        return None;
    }
    let thread = zed_agent_thread(chat, cx)?;
    let name = local_model(thread.read(cx), cx)?;
    let other = other_model(cx);
    let pc = model_pc(cx).lowercase();
    let question = other.as_ref().map_or_else(
        || format!("This chat goes on when the {pc} is on again."),
        OtherModel::question,
    );
    Some(
        Callout::new()
            .severity(Severity::Warning)
            .icon(IconName::Warning)
            .title(format!("{name} is not available while the {pc} is off."))
            .description(question)
            .actions_slot(
                h_flex()
                    .gap_1()
                    .child(
                        side_button("wait-for-pc", format!("Wait for the {pc}")).on_click(
                            move |_, _, cx| {
                                state.update(cx, |state, _| {
                                    state.waiting.insert(session.clone());
                                });
                                cx.refresh_windows();
                            },
                        ),
                    )
                    .children(other.map(|other| {
                        let model = other.model;
                        main_button("use-other-model", format!("Use {}", model.name().0))
                            .on_click(move |_, _, cx| use_model(&thread, &model, cx))
                    })),
            )
            .into_any_element(),
    )
}

/// Only for this chat: new chats keep the model from the settings.
fn use_model(thread: &Entity<Thread>, model: &LanguageModel, cx: &mut App) {
    let favorite = AgentSettings::get_global(cx)
        .favorite_models
        .iter()
        .find(|favorite| {
            favorite.provider.0 == model.provider_id().0.as_ref()
                && favorite.model == model.id().0.as_ref()
        });
    let selection = language_model_to_selection(model, favorite);
    thread.update(cx, |thread, cx| {
        thread.set_model(model.clone(), cx);
        thread.set_thinking_effort(selection.effort, cx);
        thread.set_thinking_enabled(selection.enable_thinking, cx);
        thread.set_speed(selection.speed, cx);
    });
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_the_address_changes() -> Result<()> {
        let new = Ipv4Addr::new(192, 168, 1, 30);
        for (url, expected) in [
            ("http://192.168.1.20:18080", "http://192.168.1.30:18080"),
            (
                "http://192.168.1.20:18080/v1",
                "http://192.168.1.30:18080/v1",
            ),
        ] {
            assert!(is_at(url, Some(Ipv4Addr::new(192, 168, 1, 20))));
            assert_eq!(at_address(url, new)?, expected);
        }
        assert!(!is_at("http://localhost:8080", None));
        assert!(!is_at("not a url", Some(new)));
        Ok(())
    }

    #[test]
    fn test_short_name() {
        assert_eq!(short_name("models/Qwen4-35B.gguf").as_ref(), "Qwen4-35B");
        assert_eq!(short_name("Qwen4-35B").as_ref(), "Qwen4-35B");
    }
}
