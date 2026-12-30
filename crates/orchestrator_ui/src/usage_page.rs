//! What is left of the plans, and what the local model did.

use std::time::Duration;

use chrono::{DateTime, Datelike as _, Days, Local, TimeZone as _};
use gpui::{App, FocusHandle, Focusable, FontWeight, SharedString, Task, Window, prelude::*};
use orchestrator::{ApiPrice, Model, Tokens, UsageReport};
use ui::{ProgressBar, prelude::*};

use workspace::Workspace;

use crate::{
    board::{Plan, PlanLimit},
    manager::{Orchestrator, now},
    parts::{Choice, line, note, picker, side_button},
    words,
};

const READ_AGAIN: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq)]
enum Period {
    Today,
    Week,
    Month,
    Always,
}

impl Period {
    const ALL: [Self; 4] = [Self::Today, Self::Week, Self::Month, Self::Always];

    fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "This week",
            Self::Month => "This month",
            Self::Always => "Always",
        }
    }

    fn start(self, now: DateTime<Local>) -> i64 {
        let today = now.date_naive();
        let first = match self {
            Self::Today => Some(today),
            Self::Week => {
                today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into()))
            }
            Self::Month => today.with_day(1),
            Self::Always => None,
        };
        first
            .and_then(|day| day.and_hms_opt(0, 0, 0))
            .and_then(|start| Local.from_local_datetime(&start).earliest())
            .map_or(0, |start| start.timestamp_millis())
    }
}

pub struct UsagePage {
    focus_handle: FocusHandle,
    orchestrator: gpui::Entity<Orchestrator>,
    period: Period,
    compare_with: Option<Model>,
    usage: Option<UsageReport>,
    error: Option<SharedString>,
    _reading: Task<()>,
    _subscription: gpui::Subscription,
}

impl UsagePage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if let Some(orchestrator) = Orchestrator::global(cx) {
            let page = cx.new(|cx| Self::new(orchestrator, cx));
            workspace.show_page(page, window, cx);
        }
    }

    pub fn new(orchestrator: gpui::Entity<Orchestrator>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            _subscription: cx.observe(&orchestrator, |_, _, cx| cx.notify()),
            orchestrator,
            period: Period::Week,
            compare_with: None,
            usage: None,
            error: None,
            _reading: Task::ready(()),
        };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self._reading = cx.spawn(async move |this, cx| {
            loop {
                let reading = this.update(cx, |this, cx| {
                    let from = this.period.start(Local::now());
                    this.orchestrator.update(cx, |orchestrator, cx| {
                        orchestrator.usage(from, i64::MAX, cx)
                    })
                });
                let Ok(reading) = reading else {
                    return;
                };
                let usage = reading.await;
                let shown = this.update(cx, |this, cx| {
                    match usage {
                        Ok(usage) => {
                            this.usage = Some(usage);
                            this.error = None;
                        }
                        Err(error) => this.error = Some(format!("{error:#}").into()),
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
                cx.background_executor().timer(READ_AGAIN).await;
            }
        });
    }

    fn price(&self, cx: &App) -> Option<ApiPrice> {
        let prices = &self.orchestrator.read(cx).settings().api_prices;
        prices
            .iter()
            .find(|price| Some(&price.model) == self.compare_with.as_ref())
            .or_else(|| prices.first())
            .cloned()
    }
}

impl Focusable for UsagePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// As "18.4M".
pub(crate) fn short_number(number: u64) -> String {
    let shorten = |size: f64, unit: &str| {
        let text = format!("{:.1}", number as f64 / size);
        format!("{}{unit}", text.trim_end_matches(".0"))
    };
    match number {
        0..1_000 => number.to_string(),
        1_000..999_950 => shorten(1e3, "K"),
        999_950..999_950_000 => shorten(1e6, "M"),
        _ => shorten(1e9, "B"),
    }
}

fn dollars(cents: u64) -> String {
    if cents < 1_000 {
        format!("About ${}.{:02}", cents / 100, cents % 100)
    } else {
        format!("About ${}", (cents + 50) / 100)
    }
}

fn resets(limit: &PlanLimit) -> SharedString {
    let time = limit
        .resets_at
        .and_then(|time| DateTime::from_timestamp(time, 0))
        .map(|time| time.with_timezone(&Local));
    match time {
        Some(time) if time.date_naive() == Local::now().date_naive() => {
            format!("Resets today at {}", time.format("%H:%M")).into()
        }
        Some(time) => format!("Resets {}", time.format("%A at %H:%M")).into(),
        None => "Not known when it resets".into(),
    }
}

fn limit(id: &'static str, label: &'static str, limit: &PlanLimit, cx: &App) -> Div {
    let Some(left) = limit.left else {
        return v_flex()
            .flex_1()
            .gap_1p5()
            .child(Label::new(label))
            .child(note("Not available yet"));
    };
    v_flex()
        .flex_1()
        .gap_1p5()
        .child(
            h_flex()
                .justify_between()
                .child(Label::new(label))
                .child(Label::new(format!("{left:.0}% left")).weight(FontWeight::SEMIBOLD)),
        )
        .child(ProgressBar::new(id, left as f32, 100., cx))
        .child(note(resets(limit)))
}

fn plan(
    name: &'static str,
    [five_hours, weekly]: [&'static str; 2],
    plan: Option<Plan>,
    cx: &App,
) -> Div {
    let row = h_flex().gap_6().child(plan_name(name));
    match plan {
        Some(plan) => row
            .child(limit(five_hours, "5-hour limit", &plan.five_hours, cx))
            .child(limit(weekly, "Weekly limit", &plan.weekly, cx)),
        None => {
            row.child(div().flex_1().child(
                Label::new(format!("Shown when you use {name} in Zed.")).color(Color::Muted),
            ))
        }
    }
}

fn plan_name(name: &'static str) -> Div {
    div()
        .w(rems(7.))
        .flex_none()
        .child(Label::new(name).weight(FontWeight::SEMIBOLD))
}

fn section(title: &'static str) -> Label {
    Label::new(title)
        .size(LabelSize::Large)
        .weight(FontWeight::SEMIBOLD)
}

fn number(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Div {
    v_flex()
        .flex_1()
        .child(Headline::new(value).size(HeadlineSize::Medium))
        .child(note(label))
}

fn model_row(
    name: impl Into<SharedString>,
    tasks: impl Into<SharedString>,
    tokens: impl Into<SharedString>,
    color: Color,
) -> Div {
    let cell = |text: SharedString| {
        h_flex()
            .w(rems(8.))
            .justify_end()
            .child(Label::new(text).color(color))
    };
    h_flex()
        .py_1p5()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Label::new(name).color(color).truncate()),
        )
        .child(cell(tasks.into()))
        .child(cell(tokens.into()))
}

fn tokens_line(tokens: &Tokens) -> String {
    format!(
        "Input {}  ·  Output {}  ·  Cache reads {}  ·  Cache writes {}",
        short_number(tokens.input),
        short_number(tokens.output),
        short_number(tokens.cache_read),
        short_number(tokens.cache_write)
    )
}

impl Render for UsagePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let orchestrator = self.orchestrator.read(cx);
        let (plans, read_at) = orchestrator.plans();
        let local_name = orchestrator.local_model_name(cx);
        let prices = orchestrator.settings().api_prices.clone();
        let updated = read_at.map(|time| match words::how_long(time, now()).as_str() {
            "now" => "Updated now".to_string(),
            time => format!("Updated {time} ago"),
        });
        let usage = self.usage.clone().unwrap_or_default();
        let local = usage.local();
        let name = if local.model.name.is_empty() {
            local_name.unwrap_or_else(|| "your local model".into())
        } else {
            local.model.name.clone()
        };
        let price = self.price(cx);
        let value = match &price {
            Some(price) => dollars(price.cost(&local.tokens)),
            None => "No prices yet".into(),
        };
        let this = cx.weak_entity();
        let period = picker(
            "period",
            self.period.label(),
            Period::ALL
                .map(|period| {
                    let this = this.clone();
                    Choice::new(period.label(), period == self.period, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.period = period;
                            this.read(cx);
                        })
                        .ok();
                    })
                })
                .into(),
        );
        let compare = price.as_ref().map(|price| {
            picker(
                "compare-with",
                price.model.name.clone(),
                prices
                    .iter()
                    .map(|other| {
                        let (this, model) = (this.clone(), other.model.clone());
                        Choice::new(
                            other.model.name.clone(),
                            other.model == price.model,
                            move |_, cx| {
                                this.update(cx, |this, cx| {
                                    this.compare_with = Some(model.clone());
                                    cx.notify();
                                })
                                .ok();
                            },
                        )
                    })
                    .collect(),
            )
        });
        let rows = usage.models.iter().flat_map(|usage| {
            let name = if usage.model.is_local() {
                format!("{} (local)", usage.model.name)
            } else {
                usage.model.name.clone()
            };
            [
                line(cx),
                model_row(
                    name,
                    usage.tasks.to_string(),
                    short_number(usage.tokens.total()),
                    Color::Default,
                ),
            ]
        });
        div()
            .id("usage")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(52.))
                    .mx_auto()
                    .px_6()
                    .py_8()
                    .gap_4()
                    .child(Headline::new("Usage").size(HeadlineSize::Large))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(section("Left on your plans"))
                            .children(updated.map(note)),
                    )
                    .child(plan(
                        "Claude",
                        ["claude-5h", "claude-week"],
                        plans.claude,
                        cx,
                    ))
                    .child(line(cx))
                    .child(plan(
                        "ChatGPT",
                        ["chatgpt-5h", "chatgpt-week"],
                        plans.chatgpt,
                        cx,
                    ))
                    .child(line(cx))
                    .child(
                        h_flex().gap_6().child(plan_name("Antigravity")).child(
                            div().flex_1().child(
                                Label::new(
                                    "Antigravity does not share its limits with other apps.",
                                )
                                .color(Color::Muted),
                            ),
                        ),
                    )
                    .child(line(cx))
                    .child(
                        h_flex()
                            .pt_3()
                            .justify_between()
                            .child(section("Done by your local model"))
                            .child(div().w(rems(9.)).child(period)),
                    )
                    .children(
                        self.error.clone().map(|error| {
                            Label::new(error).color(Color::Error).size(LabelSize::Small)
                        }),
                    )
                    .child(
                        h_flex()
                            .items_start()
                            .child(number(
                                format!("{} of {}", local.tasks, usage.tasks()),
                                format!("tasks done by {name}"),
                            ))
                            .child(number(
                                short_number(local.tokens.total()),
                                "tokens on your own PC",
                            ))
                            .child(number(value, "Estimated API value")),
                    )
                    .child(note(tokens_line(&local.tokens)))
                    .child(
                        h_flex()
                            .gap_2()
                            .children(compare.map(|compare| {
                                h_flex()
                                    .gap_2()
                                    .child(Label::new("Compare with").color(Color::Muted))
                                    .child(div().w(rems(12.)).child(compare))
                            }))
                            .child(
                                side_button("edit-prices", "Edit prices in Settings").on_click(
                                    |_, window, cx| {
                                        window.dispatch_action(
                                            Box::new(zed_actions::OpenSettingsAt {
                                                path: crate::SETTINGS_PATH.into(),
                                                target: None,
                                            }),
                                            cx,
                                        )
                                    },
                                ),
                            ),
                    )
                    .child(note(
                        "This estimate uses API prices. Your subscription bill stays the same.",
                    ))
                    .child(
                        v_flex()
                            .pt_3()
                            .child(section("By model"))
                            .child(model_row("Model", "Tasks", "Tokens", Color::Muted))
                            .children(rows),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_numbers() {
        for (number, expected) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1K"),
            (12_340, "12.3K"),
            (999_949, "999.9K"),
            (999_950, "1M"),
            (18_400_000, "18.4M"),
            (2_000_000_000, "2B"),
        ] {
            assert_eq!(short_number(number), expected);
        }
        assert_eq!(dollars(5), "About $0.05");
        assert_eq!(dollars(4_649), "About $46");
    }

    #[test]
    fn test_a_period_starts_at_midnight() {
        // A Wednesday.
        let now = Local.with_ymd_and_hms(2026, 12, 30, 15, 23, 0).unwrap();
        let day = |day| {
            let start = Local.with_ymd_and_hms(2026, 12, day, 0, 0, 0).unwrap();
            start.timestamp_millis()
        };
        assert_eq!(Period::Today.start(now), day(30));
        assert_eq!(Period::Week.start(now), day(28));
        assert_eq!(Period::Month.start(now), day(1));
        assert_eq!(Period::Always.start(now), 0);
    }
}
