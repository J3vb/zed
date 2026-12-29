use anyhow::{Context as _, Result, ensure};
use editor::Editor;
use gpui::{AnyElement, App, Entity, ScrollHandle, Window, prelude::*};
use personal_network_ui::coordinator::client_mode;
use personal_orchestrator::{Action, ApiPrice, Kind, Model, Permission, Settings, WhenBusy};
use personal_orchestrator_host::{Host, available_models};
use ui::{TintColor, prelude::*};
use util::ResultExt as _;

use crate::{caption, conversation::KINDS, dropdown, heading, tasks::busy_choices};

const ACTIONS: [(Action, &str); 9] = [
    (Action::CreateWorktree, "Create a branch and worktree"),
    (Action::ReadFile, "Read files"),
    (Action::WriteFile, "Edit files"),
    (Action::DeleteFile, "Delete files"),
    (Action::RunCommand, "Run commands"),
    (Action::PushToGitHub, "Push to GitHub"),
    (Action::Merge, "Merge"),
    (Action::UseCloud, "Use a cloud model"),
    (
        Action::Remember,
        "Save agreements and decisions in Second Brain",
    ),
];

fn permission(mode: Permission) -> &'static str {
    match mode {
        Permission::Allow => "Always allow",
        Permission::Confirm => "Ask first",
        Permission::Deny => "Never",
    }
}

pub fn settings(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    if client_mode(cx) {
        let message = "Open Settings → AI → Coordinator on the laptop to change model rules, permissions and API prices.";
        return div().p_6().child(Label::new(message)).into_any_element();
    }
    let page = window.use_keyed_state("coordinator-settings-page", cx, SettingsPanel::new);
    v_flex()
        .id("coordinator-settings-scroll")
        .size_full()
        .pt_2()
        .px_8()
        .pb_12()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(page)
        .into_any_element()
}

pub(crate) struct SettingsPanel {
    data: Settings,
    loaded: bool,
    saving: bool,
    feedback: Option<(String, Color)>,
    comparison: Model,
    prices: [Entity<Editor>; 4],
}

fn example_model(name: &str) -> Model {
    Model {
        provider: "comparison".to_owned().into(),
        model: name.to_owned().into(),
    }
}

pub(crate) fn comparison_label(model: &Model) -> String {
    if model.provider.0.as_ref() == "comparison" {
        model.model.0.to_string()
    } else {
        model.label()
    }
}

fn display(value: u32) -> String {
    let fraction = format!("{:06}", value % 1_000_000);
    let decimals = fraction.trim_end_matches('0');
    format!("{}.{decimals:0<2}", value / 1_000_000)
}

fn amount(text: &str) -> Result<u32> {
    let text = text.trim();
    let text = text.strip_prefix('$').unwrap_or(text);
    let (whole, decimal) = text.split_once('.').unwrap_or((text, ""));
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && decimal.len() <= 6
            && decimal.bytes().all(|byte| byte.is_ascii_digit()),
        "Enter a non-negative USD price with up to six decimal places."
    );
    format!("{whole}{decimal:0<6}")
        .parse::<u32>()
        .context("Enter a smaller API price.")
}

impl SettingsPanel {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let prices = std::array::from_fn(|_| {
            cx.new(|cx| {
                let mut field = Editor::single_line(window, cx);
                field.set_placeholder_text("Not set", window, cx);
                field
            })
        });
        let read = Host::settings(cx);
        cx.spawn_in(window, async move |page, cx| {
            let result = read.await;
            page.update_in(cx, |page, window, cx| {
                match result {
                    Ok(data) => {
                        page.data = data;
                        page.loaded = true;
                        let model = page
                            .data
                            .api_prices
                            .first()
                            .map(|price| price.model.clone())
                            .unwrap_or_else(|| example_model("Claude"));
                        page.load_prices(model, window, cx);
                    }
                    Err(error) => page.feedback = Some((error.to_string(), Color::Error)),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        Self {
            data: Settings::default(),
            loaded: false,
            saving: false,
            feedback: None,
            comparison: example_model("Claude"),
            prices,
        }
    }

    fn load_prices(&mut self, model: Model, window: &mut Window, cx: &mut Context<Self>) {
        self.comparison = model;
        let values = self
            .data
            .api_prices
            .iter()
            .find(|price| price.model == self.comparison)
            .map(|price| {
                [
                    price.input,
                    price.output,
                    price.cache_read,
                    price.cache_write,
                ]
                .map(display)
            })
            .unwrap_or_default();
        for (field, text) in self.prices.iter().zip(values) {
            field.update(cx, |field, cx| field.set_text(text, window, cx));
        }
        cx.notify();
    }

    fn collect_prices(&mut self, cx: &App) -> Result<()> {
        let [input, output, read, write] =
            self.prices.each_ref().map(|field| field.read(cx).text(cx));
        let price = if [&input, &output, &read, &write]
            .iter()
            .all(|s| s.trim().is_empty())
        {
            None
        } else {
            Some(ApiPrice {
                model: self.comparison.clone(),
                input: amount(&input)?,
                output: amount(&output)?,
                cache_read: amount(&read)?,
                cache_write: amount(&write)?,
            })
        };
        self.data
            .api_prices
            .retain(|entry| entry.model != self.comparison);
        self.data.api_prices.extend(price);
        Ok(())
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving || !self.loaded || client_mode(cx) {
            return;
        }
        if let Err(error) = self.collect_prices(cx).and_then(|_| self.data.validate()) {
            self.feedback = Some((error.to_string(), Color::Error));
            cx.notify();
            return;
        }
        self.saving = true;
        self.feedback = None;
        let save = Host::configure(self.data.clone(), cx);
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let result = save.await;
            entity
                .update(cx, |page, cx| {
                    page.saving = false;
                    page.feedback = Some(match result {
                        Ok(()) => ("Settings saved on the laptop.".to_owned(), Color::Success),
                        Err(error) => (error.to_string(), Color::Error),
                    });
                    cx.notify();
                })
                .log_err();
        })
        .detach();
    }

    fn choice<T: Clone + 'static>(
        &self,
        id: impl Into<SharedString>,
        label: &str,
        selected: String,
        values: Vec<(String, T)>,
        cx: &mut Context<Self>,
        window: &mut Window,
        change: impl Fn(&mut Settings, T) + 'static,
    ) -> Div {
        let page = cx.weak_entity();
        let control = dropdown(
            id.into(),
            selected,
            values,
            window,
            cx,
            move |value, _, cx| {
                page.update(cx, |page, cx| {
                    if !page.saving {
                        change(&mut page.data, value);
                        page.feedback = None;
                        cx.notify();
                    }
                })
                .log_err();
            },
        )
        .full_width(true);
        h_flex()
            .justify_between()
            .gap_3()
            .min_h_8()
            .child(Label::new(label.to_owned()))
            .child(div().w(rems(19.)).max_w(relative(0.55)).child(control))
    }

    fn slots(&self, cx: &Context<Self>) -> Div {
        let current = self.data.max_local_agents;
        let control = |id: &'static str, text: &'static str, value: u16| {
            div().debug_selector(move || id.into()).child(
                Button::new(id, text)
                    .style(ButtonStyle::Outlined)
                    .disabled(self.saving || !(1..=64).contains(&value))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.data.max_local_agents = value;
                        page.feedback = None;
                        cx.notify();
                    })),
            )
        };
        h_flex()
            .justify_between()
            .min_h_8()
            .child(Label::new("Local slots, including subagents"))
            .child(
                h_flex()
                    .child(control("fewer-local-slots", "−", current.saturating_sub(1)))
                    .child(
                        h_flex()
                            .w_16()
                            .justify_center()
                            .child(Label::new(current.to_string())),
                    )
                    .child(control("more-local-slots", "+", current.saturating_add(1))),
            )
    }

    fn model(
        &self,
        kind: Kind,
        title: &str,
        models: &[Model],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut options = vec![("Managed local model".to_owned(), None)];
        options.extend(
            models
                .iter()
                .map(|model| (model.label(), Some(model.clone()))),
        );
        let selected = self
            .data
            .models
            .get(&kind)
            .map(Model::label)
            .unwrap_or_else(|| "Managed local model".into());
        self.choice(
            format!("model-{kind:?}"),
            title,
            selected,
            options,
            cx,
            window,
            move |settings, selected| {
                if let Some(model) = selected {
                    settings.models.insert(kind, model);
                } else {
                    settings.models.remove(&kind);
                }
            },
        )
    }

    fn price_row(&self, models: &[Model], window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut options = vec![example_model("Claude"), example_model("ChatGPT")];
        for model in models
            .iter()
            .filter(|model| !model.is_local())
            .chain(self.data.api_prices.iter().map(|price| &price.model))
        {
            if !options.contains(model) {
                options.push(model.clone());
            }
        }
        let page = cx.weak_entity();
        let picker = dropdown(
            "price-model",
            comparison_label(&self.comparison),
            options
                .into_iter()
                .map(|model| (comparison_label(&model), model))
                .collect(),
            window,
            cx,
            move |model, window, cx| {
                page.update(cx, |page, cx| {
                    if let Err(error) = page.collect_prices(cx) {
                        page.feedback = Some((error.to_string(), Color::Error));
                        cx.notify();
                    } else {
                        page.load_prices(model, window, cx);
                    }
                })
                .log_err();
            },
        );
        h_flex()
            .gap_2()
            .items_end()
            .child(
                v_flex()
                    .w(rems(13.))
                    .max_w(relative(0.35))
                    .gap_1()
                    .child(caption("Model"))
                    .child(picker.full_width(true)),
            )
            .children(
                ["Input", "Output", "Cache read", "Cache write"]
                    .into_iter()
                    .zip(&self.prices)
                    .map(|(label, field)| {
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .gap_1()
                            .child(caption(label))
                            .child(
                                h_flex()
                                    .h_7()
                                    .px_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(cx.theme().colors().border)
                                    .child(caption("$"))
                                    .child(div().min_w_0().flex_1().child(field.clone())),
                            )
                    }),
            )
    }
}

fn section(name: &'static str, cx: &App) -> Div {
    h_flex()
        .mt_3()
        .pb_1()
        .border_b_1()
        .border_color(cx.theme().colors().border)
        .child(heading(name).color(Color::Accent))
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut content = v_flex()
            .debug_selector(|| "coordinator-settings".into())
            .gap_1()
            .w_full();
        if !self.loaded {
            return content.child(caption(
                self.feedback
                    .as_ref()
                    .map(|(text, _)| text.clone())
                    .unwrap_or_else(|| "Loading settings…".into()),
            ));
        }
        let models = available_models(cx);
        let busy = match &self.data.when_busy {
            WhenBusy::Wait => "Wait".to_owned(),
            WhenBusy::Cloud(model) => format!("Use {}", model.label()),
        };
        content = content
            .child(section("Local agents", cx))
            .child(self.model(Kind::Coordinator, "Coordinator model", &models, window, cx))
            .child(self.slots(cx))
            .child(self.choice(
                "busy-rule",
                "When local slots are full",
                busy,
                busy_choices(&models),
                cx,
                window,
                |data, value| data.when_busy = value,
            ))
            .child(section("Model by task type", cx));
        for (kind, title) in KINDS {
            content = content.child(self.model(kind.into(), title, &models, window, cx));
        }
        content = content
            .child(caption(
                "Choose a signed-in provider. API models can cost extra even if you have a subscription.",
            ))
            .child(section("Permissions", cx).gap_4().child(caption("Always allow   ·   Ask first   ·   Never")));
        for (action, title) in ACTIONS {
            let values = [Permission::Allow, Permission::Confirm, Permission::Deny]
                .into_iter()
                .map(|mode| (permission(mode).to_owned(), mode))
                .collect();
            content = content.child(self.choice(
                format!("permission-{action:?}"),
                title,
                permission(self.data.permission(action)).to_owned(),
                values,
                cx,
                window,
                move |data, value| {
                    data.permissions.insert(action, value);
                },
            ));
        }
        content
            .child(section("API prices", cx))
            .child(caption(
                "USD per million tokens. Leave all four fields blank to remove a comparison.",
            ))
            .child(self.price_row(&models, window, cx))
            .child(
                h_flex()
                    .mt_3()
                    .gap_3()
                    .justify_end()
                    .when_some(self.feedback.clone(), |row, (text, color)| {
                        row.child(Label::new(text).color(color))
                    })
                    .child(
                        Button::new("save-coordinator", "Save settings")
                            .disabled(self.saving)
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .on_click(cx.listener(|page, _, _, cx| page.save(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests;
