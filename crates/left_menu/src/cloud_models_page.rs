use std::collections::HashMap;

use agent_servers::CLAUDE_AGENT_ID;
use agent_ui::cloud_models::Subscription;
use editor::{Editor, EditorEvent};
use fs::Fs;
use gpui::{
    Action as _, AnyElement, AnyView, App, Context, Entity, FocusHandle, Focusable, Render, Window,
    prelude::*,
};
use language_model::{LanguageModel, LanguageModelRegistry, ProviderSettingsView};
use orchestrator_ui::Orchestrator;
use project::agent_server_store::AllAgentServersSettings;
use settings::{Settings as _, SettingsStore, update_settings_file};
use ui::{Checkbox, Divider, Indicator, ToggleState, Tooltip, prelude::*};
use workspace::Workspace;

use crate::page::{PAGE_WIDTH, heading, page, search_field, section_label};

const LEARN_MORE_URL: &str = "https://zed.dev/docs/ai/use-an-existing-subscription";

/// Signs in to subscriptions, and chooses which of their models show in menus.
pub struct CloudModelsPage {
    focus_handle: FocusHandle,
    pub(crate) choosing: Option<Subscription>,
    search: Entity<Editor>,
    sign_in_views: HashMap<&'static str, AnyView>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl CloudModelsPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if let Some(page) = workspace.page::<Self>() {
            page.update(cx, |page, cx| page.choose(None, window, cx));
            return;
        }
        let page = cx.new(|cx| {
            let search = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text("Search models…", window, cx);
                editor
            });
            let mut subscriptions = vec![
                cx.subscribe(&search, |_: &mut Self, _, event, cx| {
                    if matches!(event, EditorEvent::BufferEdited) {
                        cx.notify();
                    }
                }),
                cx.observe(&LanguageModelRegistry::global(cx), |_, _, cx| cx.notify()),
                cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
            ];
            if let Some(orchestrator) = Orchestrator::global(cx) {
                subscriptions.push(cx.observe(&orchestrator, |_, _, cx| cx.notify()));
            }
            Self {
                focus_handle: cx.focus_handle(),
                choosing: None,
                search,
                sign_in_views: HashMap::default(),
                _subscriptions: subscriptions,
            }
        });
        workspace.show_page(page, window, cx);
    }

    pub(crate) fn choose(
        &mut self,
        subscription: Option<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choosing = subscription;
        self.search
            .update(cx, |search, cx| search.set_text("", window, cx));
        cx.notify();
    }

    /// The sign-in of the provider itself, as on the settings page.
    fn sign_in_view(
        &mut self,
        subscription: Subscription,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyView> {
        if let Some(view) = self.sign_in_views.get(subscription.name()) {
            return Some(view.clone());
        }
        let provider =
            LanguageModelRegistry::read_global(cx).provider(&subscription.provider_id())?;
        let ProviderSettingsView::Inline(settings) = provider.settings_view(cx)? else {
            return None;
        };
        let view = (settings.create_view)(window, cx);
        self.sign_in_views.insert(subscription.name(), view.clone());
        Some(view)
    }

    fn render_subscription(
        &mut self,
        subscription: Subscription,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let sign_in = self.sign_in_view(subscription, window, cx)?;
        let is_signed_in = subscription.is_signed_in(cx);
        let description = if is_signed_in {
            let count = subscription.chosen_models(cx).len();
            let models = match count {
                0 => "No models found yet.".to_string(),
                1 => "1 model in your menus.".to_string(),
                count => format!("{count} models in your menus."),
            };
            match weekly_left(subscription, cx) {
                Some(left) => format!("{models} {left:.0}% of this week left."),
                None => models,
            }
        } else {
            match subscription {
                Subscription::ChatGpt => {
                    "Plus or Pro. Also works for the Coordinator and its tasks."
                }
                Subscription::Copilot => "Also works for the Coordinator and its tasks.",
            }
            .to_string()
        };
        let choose = is_signed_in.then(|| {
            Button::new(
                format!("choose-models-{}", subscription.name()),
                "Choose Models",
            )
            .style(ButtonStyle::Outlined)
            .size(ButtonSize::Medium)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.choose(Some(subscription), window, cx);
            }))
        });
        let (action, below) = match choose {
            // Signed in, this view is a wide card with the account.
            Some(choose) => (
                choose.into_any_element(),
                Some(div().pb_3().pl_8().child(sign_in)),
            ),
            // The view also shows errors, which should wrap instead of pushing the name away.
            None => (
                div().max_w(rems(20.)).child(sign_in).into_any_element(),
                None,
            ),
        };
        Some(
            v_flex()
                .child(row(
                    Icon::new(subscription.icon()),
                    subscription.name(),
                    description,
                    action,
                ))
                .children(below),
        )
    }

    fn render_claude(&self, cx: &App) -> Div {
        let is_installed = AllAgentServersSettings::get_global(cx).contains_key(CLAUDE_AGENT_ID);
        let action = if is_installed {
            state("Installed").into_any_element()
        } else {
            Button::new("install-claude", "Install")
                .style(ButtonStyle::Outlined)
                .size(ButtonSize::Medium)
                .on_click(|_, _, cx| {
                    update_settings_file(<dyn Fs>::global(cx), cx, |settings, _| {
                        settings
                            .agent_servers
                            .get_or_insert_default()
                            .entry(CLAUDE_AGENT_ID.to_string())
                            .or_insert_with(agent_servers::default_registry_agent_settings);
                    });
                })
                .into_any_element()
        };
        row(
            Icon::new(IconName::AiClaude),
            "Claude",
            "Works through the Claude agent, for chats and tasks. Anthropic does not allow its \
             subscription in other agents, so the Coordinator itself can not run on it.",
            action,
        )
    }

    fn render_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let chatgpt = self.render_subscription(Subscription::ChatGpt, window, cx);
        let copilot = self.render_subscription(Subscription::Copilot, window, cx);
        v_flex()
            .gap_6()
            .child(
                h_flex()
                    .justify_between()
                    .child(heading("Cloud Models"))
                    .child(
                        Button::new("learn-more", "Learn More")
                            .style(ButtonStyle::Outlined)
                            .size(ButtonSize::Medium)
                            .end_icon(
                                Icon::new(IconName::ArrowUpRight)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .on_click(|_, _, cx| cx.open_url(LEARN_MORE_URL)),
                    ),
            )
            .child(
                v_flex()
                    .child(Label::new("With a subscription"))
                    .child(section_label(
                        "No extra costs. They count toward the limits of your plan.",
                    ))
                    .children(chatgpt)
                    .child(Divider::horizontal())
                    .child(self.render_claude(cx))
                    .children(
                        copilot.map(|copilot| v_flex().child(Divider::horizontal()).child(copilot)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(section_label("Models with an API key are in the settings."))
                    .child(
                        Button::new("open-llm-providers", "Open Settings")
                            .label_size(LabelSize::Small)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    zed_actions::OpenSettingsAt {
                                        path: "llm_providers".to_string(),
                                        target: None,
                                    }
                                    .boxed_clone(),
                                    cx,
                                );
                            }),
                    ),
            )
    }

    fn render_models(&self, subscription: Subscription, cx: &mut Context<Self>) -> Div {
        let chosen = subscription.chosen_models(cx);
        let query = self.search.read(cx).text(cx).trim().to_lowercase();
        let models: Vec<LanguageModel> = subscription
            .models(cx)
            .into_iter()
            .filter(|model| model.name.0.to_lowercase().contains(&query))
            .collect();
        let is_empty = models.is_empty();
        let rows = models.into_iter().enumerate().map(|(index, model)| {
            let is_chosen = chosen.iter().any(|chosen| chosen.id == model.id);
            let is_only_one = is_chosen && chosen.len() == 1;
            let mut details = vec![format!("{} context", context_size(model.max_token_count))];
            if !model.supports_tools {
                details.push("can not use tools, so only for chatting".to_string());
            }
            if let Some(cost) = &model.cost_info {
                details.push(format!("cost {}", cost.to_shared_string()));
            }
            let name = model.name.0.clone();
            h_flex()
                .py_2()
                .gap_3()
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    Checkbox::new(("cloud-model", index), ToggleState::from(is_chosen))
                        .disabled(is_only_one)
                        .when(is_only_one, |checkbox| {
                            checkbox.tooltip(Tooltip::text("Keep at least one model"))
                        })
                        .on_click(move |state, _, cx| {
                            subscription.set_chosen(&model, state.selected(), cx);
                        }),
                )
                .child(
                    v_flex()
                        .child(Label::new(name))
                        .child(section_label(details.join(", "))),
                )
        });
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        IconButton::new("back-to-cloud-models", IconName::ArrowLeft)
                            .tooltip(Tooltip::text("Back"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose(None, window, cx)),
                            ),
                    )
                    .child(heading(subscription.name())),
            )
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(Label::new("Choose the models for your menus"))
                            .child(section_label(
                                "They show up in New thread, in the plus menu, for the \
                                 Coordinator, and at the top of the model list in a chat.",
                            )),
                    )
                    .child(
                        Button::new("done-choosing", "Done")
                            .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                            .size(ButtonSize::Medium)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose(None, window, cx)),
                            ),
                    ),
            )
            .child(h_flex().child(search_field(&self.search, cx)))
            .child(v_flex().children(rows))
            .children(is_empty.then(|| {
                section_label(if query.is_empty() {
                    "No models found yet."
                } else {
                    "No models match your search."
                })
            }))
    }
}

fn row(
    icon: Icon,
    name: &'static str,
    description: impl Into<SharedString>,
    action: impl IntoElement,
) -> Div {
    h_flex()
        .py_3()
        .gap_3()
        .child(icon.color(Color::Muted))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(name))
                .child(section_label(description)),
        )
        .child(action)
}

fn state(label: &'static str) -> Div {
    h_flex()
        .flex_none()
        .gap_1p5()
        .child(Indicator::dot().color(Color::Success))
        .child(Label::new(label).size(LabelSize::Small))
}

fn weekly_left(subscription: Subscription, cx: &App) -> Option<f64> {
    if subscription != Subscription::ChatGpt {
        return None;
    }
    let orchestrator = Orchestrator::global(cx)?;
    let (plans, _) = orchestrator.read(cx).plans();
    plans.chatgpt?.weekly.left
}

/// As "400K" or "1M".
fn context_size(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let millions = format!("{:.1}", tokens as f64 / 1e6);
        format!("{}M", millions.trim_end_matches(".0"))
    } else {
        format!("{}K", tokens / 1_000)
    }
}

impl Focusable for CloudModelsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CloudModelsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choosing = self
            .choosing
            .filter(|subscription| subscription.is_signed_in(cx));
        let content: AnyElement = match choosing {
            Some(subscription) => self.render_models(subscription, cx).into_any_element(),
            None => self.render_overview(window, cx).into_any_element(),
        };
        page("cloud-models-page", PAGE_WIDTH, content).track_focus(&self.focus_handle)
    }
}
