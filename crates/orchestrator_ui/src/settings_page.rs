//! Settings > AI > Coordinator.

use agent::ZED_AGENT_ID;
use editor::{Editor, EditorEvent};
use gpui::{AnyElement, App, Entity, ScrollHandle, SharedString, Subscription, Window, prelude::*};
use orchestrator::{ApiPrice, Kind, Model, Permission, Protected, Settings, WhenBusy};
use pc_link::PcKind;
use ui::prelude::*;
use util::ResultExt as _;

use crate::{
    manager::Orchestrator,
    models,
    parts::{Choice, field, line, note, picker},
};

const SLOT_CHOICES: [u32; 6] = [1, 2, 3, 4, 6, 8];

type Change = Box<dyn Fn(&mut Settings)>;

struct Row {
    label: SharedString,
    value: SharedString,
    choices: Vec<(SharedString, bool, Change)>,
}

pub fn settings_page(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(orchestrator) = Orchestrator::global(cx) else {
        return note("The coordinator did not start. Restart Zed to try again.").into_any_element();
    };
    let this = orchestrator.read(cx);
    let settings = this.settings().clone();
    let models = this.models(this.this_pc(cx), cx);
    let local = this
        .local_model_name(cx)
        .unwrap_or_else(|| "Local model".into());
    let where_tasks_run = this.is_paired(cx).then(|| runs_on(&orchestrator, cx));
    let prices = window.use_keyed_state("coordinator-prices", cx, |window, cx| {
        PriceFields::new(orchestrator.clone(), window, cx)
    });

    let sections = [
        (
            "Local agents",
            vec![
                coordinator_model(&settings, &models, &local),
                slots(&settings),
                when_busy(&settings, &models),
            ],
        ),
        (
            "Model by task type",
            Kind::ALL
                .map(|kind| model_for(kind, &settings, &models, &local))
                .into(),
        ),
        (
            "Permissions",
            Protected::ALL
                .map(|action| permission(action, &settings))
                .into(),
        ),
    ];
    let sections = sections.map(|(title, rows)| {
        v_flex().gap_2().child(header(title, cx)).children(
            rows.into_iter()
                .map(|row| render_row(row, &orchestrator, cx))
                .collect::<Vec<_>>(),
        )
    });
    v_flex()
        .id("coordinator-settings")
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .gap_5()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(
            v_flex()
                .gap_1()
                .child(Headline::new("Coordinator").size(HeadlineSize::Large))
                .child(
                    Label::new("These settings count for tasks that run on this PC.")
                        .color(Color::Muted),
                ),
        )
        .children(where_tasks_run)
        .children(sections)
        .child(note(
            "What Tool Permissions always allows, tasks may do as well. Zed does not ask about that.",
        ))
        .child(prices)
        .into_any_element()
}

fn header(title: &'static str, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(Label::new(title).color(Color::Accent))
        .child(line(cx))
}

fn labeled(label: impl Into<SharedString>, control: AnyElement) -> Div {
    h_flex()
        .gap_4()
        .justify_between()
        .child(Label::new(label))
        .child(div().flex_none().w(rems(16.)).child(control))
}

fn render_row(row: Row, orchestrator: &Entity<Orchestrator>, _: &App) -> Div {
    let choices = row
        .choices
        .into_iter()
        .map(|(label, is_chosen, change)| {
            let orchestrator = orchestrator.clone();
            Choice::new(label, is_chosen, move |_, cx| {
                orchestrator
                    .update(cx, |orchestrator, cx| {
                        orchestrator.change_settings(|settings| change(settings), cx)
                    })
                    .log_err();
                cx.refresh_windows();
            })
        })
        .collect();
    let id = SharedString::from(format!("setting-{}", row.label));
    labeled(row.label, picker(id, row.value, choices))
}

fn runs_on(orchestrator: &Entity<Orchestrator>, cx: &App) -> Div {
    let chosen = orchestrator.read(cx).runs_on();
    let label = |pc: Option<PcKind>| pc.map_or("The PC where I start them", PcKind::label);
    let choices = [None, Some(PcKind::Desktop), Some(PcKind::Laptop)]
        .map(|pc| {
            let orchestrator = orchestrator.clone();
            Choice::new(label(pc), pc == chosen, move |_, cx| {
                orchestrator
                    .update(cx, |orchestrator, cx| orchestrator.set_runs_on(pc, cx))
                    .log_err();
                cx.refresh_windows();
            })
        })
        .into();
    v_flex()
        .gap_2()
        .child(header("Where tasks run", cx))
        .child(labeled(
            "New tasks run on",
            picker("setting-runs-on", label(chosen), choices),
        ))
}

fn coordinator_model(settings: &Settings, models: &[Model], local: &str) -> Row {
    let chosen = settings.coordinator_model.clone();
    let mut choices: Vec<(SharedString, bool, Change)> = vec![(
        local.to_string().into(),
        chosen.is_none(),
        Box::new(|settings| settings.coordinator_model = None),
    )];
    // Only the Zed Agent can get the tools of a coordinator.
    choices.extend(
        models
            .iter()
            .filter(|model| model.agent == ZED_AGENT_ID.as_ref() && !model.is_local())
            .map(|model| {
                let model = model.clone();
                (
                    models::full_name(&model).into(),
                    chosen.as_ref() == Some(&model),
                    Box::new(move |settings: &mut Settings| {
                        settings.coordinator_model = Some(model.clone());
                    }) as Change,
                )
            }),
    );
    Row {
        label: "Coordinator model".into(),
        value: chosen
            .as_ref()
            .map_or_else(|| local.to_string(), models::full_name)
            .into(),
        choices,
    }
}

fn slots(settings: &Settings) -> Row {
    Row {
        label: "Local slots".into(),
        value: settings.local_slots.to_string().into(),
        choices: SLOT_CHOICES
            .map(|slots| {
                (
                    slots.to_string().into(),
                    slots == settings.local_slots,
                    Box::new(move |settings: &mut Settings| settings.local_slots = slots) as Change,
                )
            })
            .into(),
    }
}

fn when_busy(settings: &Settings, models: &[Model]) -> Row {
    let mut choices: Vec<(SharedString, bool, Change)> = vec![(
        "Wait".into(),
        settings.when_busy == WhenBusy::Wait,
        Box::new(|settings| settings.when_busy = WhenBusy::Wait),
    )];
    choices.extend(
        models
            .iter()
            .filter(|model| !model.is_local())
            .map(|model| {
                let choice = WhenBusy::Use(model.clone());
                (
                    format!("Use {}", models::full_name(model)).into(),
                    settings.when_busy == choice,
                    Box::new(move |settings: &mut Settings| settings.when_busy = choice.clone())
                        as Change,
                )
            }),
    );
    Row {
        label: "When local slots are full".into(),
        value: match &settings.when_busy {
            WhenBusy::Wait => "Wait".into(),
            WhenBusy::Use(model) => format!("Use {}", models::full_name(model)).into(),
        },
        choices,
    }
}

fn model_for(kind: Kind, settings: &Settings, models: &[Model], local: &str) -> Row {
    let chosen = settings.models.get(&kind);
    let mut choices: Vec<(SharedString, bool, Change)> = vec![(
        local.to_string().into(),
        chosen.is_none(),
        Box::new(move |settings| {
            settings.models.remove(&kind);
        }),
    )];
    choices.extend(
        models
            .iter()
            .filter(|model| !model.is_local())
            .map(|model| {
                let model = model.clone();
                (
                    models::full_name(&model).into(),
                    chosen == Some(&model),
                    Box::new(move |settings: &mut Settings| {
                        settings.models.insert(kind, model.clone());
                    }) as Change,
                )
            }),
    );
    Row {
        label: kind.label().into(),
        value: chosen
            .map_or_else(|| local.to_string(), models::full_name)
            .into(),
        choices,
    }
}

fn permission(action: Protected, settings: &Settings) -> Row {
    let label = |permission| match permission {
        Permission::Allow => "Always allow",
        Permission::Ask => "Ask first",
        Permission::Deny => "Never",
    };
    let chosen = settings.permission(action);
    Row {
        label: action.label().into(),
        value: label(chosen).into(),
        choices: [Permission::Allow, Permission::Ask, Permission::Deny]
            .map(|permission| {
                (
                    label(permission).into(),
                    permission == chosen,
                    Box::new(move |settings: &mut Settings| {
                        settings.permissions.insert(action, permission);
                    }) as Change,
                )
            })
            .into(),
    }
}

const PRICE_LABELS: [&str; 4] = ["Input", "Output", "Cache read", "Cache write"];

/// The prices of one model at a time.
struct PriceFields {
    orchestrator: Entity<Orchestrator>,
    model: Option<Model>,
    fields: [Entity<Editor>; 4],
    _subscriptions: Vec<Subscription>,
}

/// Dollars as cents. Empty is nothing.
fn read_price(text: &str) -> Option<u32> {
    let text = text.trim().trim_start_matches('$').replace(',', ".");
    if text.is_empty() {
        return Some(0);
    }
    let dollars: f64 = text.parse().ok()?;
    (dollars.is_finite() && (0.0..=100_000.0).contains(&dollars))
        .then(|| (dollars * 100.0).round() as u32)
}

fn price_text(cents: u32) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

impl PriceFields {
    fn new(
        orchestrator: Entity<Orchestrator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields = std::array::from_fn(|_| {
            cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text("0.00", window, cx);
                editor
            })
        });
        let subscriptions = fields
            .iter()
            .map(|field| {
                cx.subscribe(field, |this: &mut Self, _, event, cx| {
                    if matches!(event, EditorEvent::Blurred) {
                        this.save(cx);
                    }
                })
            })
            .collect();
        let model = orchestrator
            .read(cx)
            .settings()
            .api_prices
            .first()
            .map(|price| price.model.clone());
        let mut this = Self {
            orchestrator,
            model: None,
            fields,
            _subscriptions: subscriptions,
        };
        if let Some(model) = model {
            this.show(model, window, cx);
        }
        this
    }

    fn show(&mut self, model: Model, window: &mut Window, cx: &mut Context<Self>) {
        let price = self
            .orchestrator
            .read(cx)
            .settings()
            .api_prices
            .iter()
            .find(|price| price.model == model)
            .cloned();
        let prices = price.map(|price| {
            [
                price.input,
                price.output,
                price.cache_read,
                price.cache_write,
            ]
        });
        for (index, field) in self.fields.iter().enumerate() {
            let text = prices
                .and_then(|prices| prices.get(index).copied())
                .map(price_text)
                .unwrap_or_default();
            field.update(cx, |field, cx| field.set_text(text, window, cx));
        }
        self.model = Some(model);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.model.clone() else {
            return;
        };
        let values = self
            .fields
            .each_ref()
            .map(|field| read_price(&field.read(cx).text(cx)));
        cx.notify();
        let [
            Some(input),
            Some(output),
            Some(cache_read),
            Some(cache_write),
        ] = values
        else {
            return;
        };
        let price = ApiPrice {
            model,
            input,
            output,
            cache_read,
            cache_write,
        };
        let is_empty = [input, output, cache_read, cache_write] == [0; 4];
        self.orchestrator
            .update(cx, |orchestrator, cx| {
                orchestrator.change_settings(
                    |settings| {
                        settings
                            .api_prices
                            .retain(|known| known.model != price.model);
                        if !is_empty {
                            settings.api_prices.push(price);
                        }
                    },
                    cx,
                )
            })
            .log_err();
    }
}

impl Render for PriceFields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let orchestrator = self.orchestrator.read(cx);
        let choices = orchestrator
            .models(orchestrator.this_pc(cx), cx)
            .into_iter()
            .filter(|model| !model.is_local())
            .map(|model| {
                let this = this.clone();
                Choice::new(
                    model.name.clone(),
                    self.model.as_ref() == Some(&model),
                    move |window, cx| {
                        this.update(cx, |this, cx| {
                            this.save(cx);
                            this.show(model.clone(), window, cx);
                        })
                        .ok();
                    },
                )
            })
            .collect();
        let model = self
            .model
            .as_ref()
            .map_or_else(|| "Choose a model".to_string(), |model| model.name.clone());
        let has_model = self.model.is_some();
        let fields = self.fields.iter().zip(PRICE_LABELS).map(|(editor, label)| {
            let is_wrong = read_price(&editor.read(cx).text(cx)).is_none();
            v_flex().flex_1().gap_1().child(note(label)).child(
                field(cx)
                    .when(is_wrong, |this| {
                        this.border_color(cx.theme().status().error_border)
                    })
                    .child(editor.clone()),
            )
        });
        v_flex()
            .gap_2()
            .child(header("API prices", cx))
            .child(note(
                "USD per million tokens. Used for the estimate on the Usage page.",
            ))
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(note("Model"))
                            .child(picker("price-model", model, choices)),
                    )
                    .when(has_model, |this| this.children(fields)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prices() {
        assert_eq!(read_price("$2.20"), Some(220));
        assert_eq!(read_price(" 0,2 "), Some(20));
        assert_eq!(read_price(""), Some(0));
        assert_eq!(read_price("two"), None);
        assert_eq!(read_price("-1"), None);
        assert_eq!(price_text(205), "2.05");
    }
}
