//! The models that come with a subscription, and which of them show in menus.

use agent_settings::{AgentSettings, language_model_to_selection};
use fs::Fs;
use gpui::{App, SharedString};
use language_model::{LanguageModel, LanguageModelProviderId, LanguageModelRegistry};
use settings::{Settings as _, update_settings_file};
use ui::IconName;

/// A subscription that the Zed Agent can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subscription {
    ChatGpt,
    Copilot,
}

impl Subscription {
    pub const ALL: [Self; 2] = [Self::ChatGpt, Self::Copilot];

    pub fn of(provider: &LanguageModelProviderId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|subscription| subscription.provider_id() == *provider)
    }

    pub fn provider_id(self) -> LanguageModelProviderId {
        LanguageModelProviderId::new(match self {
            Self::ChatGpt => "openai-subscribed",
            Self::Copilot => "copilot_chat",
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT",
            Self::Copilot => "GitHub Copilot",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::ChatGpt => IconName::AiOpenAiGptSub,
            Self::Copilot => IconName::Copilot,
        }
    }

    pub fn is_signed_in(self, cx: &App) -> bool {
        LanguageModelRegistry::read_global(cx)
            .provider(&self.provider_id())
            .is_some_and(|provider| provider.is_authenticated(cx))
    }

    pub fn models(self, cx: &App) -> Vec<LanguageModel> {
        LanguageModelRegistry::read_global(cx)
            .provider(&self.provider_id())
            .filter(|provider| provider.is_authenticated(cx))
            .map(|provider| provider.provided_models(cx))
            .unwrap_or_default()
            .into_iter()
            .filter(|model| model.disabled_reason.is_none())
            .collect()
    }

    /// The favorites of this subscription. Without favorites its default model,
    /// so that there is something to start with after signing in.
    pub fn chosen_models(self, cx: &App) -> Vec<LanguageModel> {
        let favorites = AgentSettings::get_global(cx).favorite_model_ids();
        let models = self.models(cx);
        let chosen: Vec<LanguageModel> = models
            .iter()
            .filter(|model| {
                let id = SharedString::from(format!("{}/{}", model.provider_id.0, model.id.0));
                favorites.contains(&id)
            })
            .cloned()
            .collect();
        if !chosen.is_empty() {
            return chosen;
        }
        let default = LanguageModelRegistry::read_global(cx)
            .provider(&self.provider_id())
            .and_then(|provider| provider.default_model(cx))
            .filter(|default| models.iter().any(|model| model.id == default.id));
        default
            .or_else(|| models.into_iter().next())
            .into_iter()
            .collect()
    }

    pub fn set_chosen(self, model: &LanguageModel, is_chosen: bool, cx: &App) {
        // The default model is only shown while there are no favorites. It has to
        // become one itself, or it would go away when another model is added.
        let add: Vec<_> = self
            .chosen_models(cx)
            .iter()
            .filter(|chosen| chosen.id != model.id)
            .chain(is_chosen.then_some(model))
            .map(|model| language_model_to_selection(model, None))
            .collect();
        let remove = (!is_chosen).then(|| language_model_to_selection(model, None));
        update_settings_file(<dyn Fs>::global(cx), cx, move |settings, _| {
            let agent = settings.agent.get_or_insert_default();
            for model in add {
                agent.add_favorite_model(model);
            }
            if let Some(model) = remove {
                agent.remove_favorite_model(&model);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_test;
    use fs::FakeFs;
    use gpui::TestAppContext;
    use language_model::{LanguageModelProviderName, fake_provider::FakeLanguageModelProvider};
    use settings::SettingsStore;
    use std::sync::Arc;

    #[gpui::test]
    async fn test_choosing_models(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.create_dir(paths::settings_file().parent().unwrap())
            .await
            .unwrap();
        // A favorite of another provider has to stay.
        fs.insert_file(
            paths::settings_file(),
            br#"{"agent": {"favorite_models": [{"provider": "ollama", "model": "own"}]}}"#.to_vec(),
        )
        .await;
        let provider = Arc::new(FakeLanguageModelProvider::new(
            Subscription::ChatGpt.provider_id(),
            LanguageModelProviderName::new("ChatGPT"),
        ));
        let second = provider.model("second");
        let first = provider.model("fake");
        cx.update(|cx| {
            <dyn Fs>::set_global(fs.clone(), cx);
            LanguageModelRegistry::test(cx);
            assert_eq!(chosen(cx), Vec::<String>::new());
            LanguageModelRegistry::global(cx)
                .update(cx, |registry, cx| registry.register_provider(provider, cx));
            assert_eq!(chosen(cx), ["fake"]);
            assert!(Subscription::Copilot.chosen_models(cx).is_empty());
            Subscription::ChatGpt.set_chosen(&second, true, cx);
        });
        reload_settings(&fs, cx).await;
        cx.update(|cx| {
            assert_eq!(chosen(cx), ["fake", "second"]);
            Subscription::ChatGpt.set_chosen(&first, false, cx);
        });
        reload_settings(&fs, cx).await;
        cx.update(|cx| {
            assert_eq!(chosen(cx), ["second"]);
            let favorites = AgentSettings::get_global(cx).favorite_model_ids();
            assert!(favorites.contains("ollama/own"));
            assert_eq!(favorites.len(), 2);
        });
    }

    fn chosen(cx: &App) -> Vec<String> {
        Subscription::ChatGpt
            .chosen_models(cx)
            .iter()
            .map(|model| model.id.0.to_string())
            .collect()
    }

    async fn reload_settings(fs: &Arc<FakeFs>, cx: &mut TestAppContext) {
        cx.run_until_parked();
        let text = fs.load(paths::settings_file()).await.unwrap();
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store.set_user_settings(&text, cx).unwrap();
        });
    }
}
