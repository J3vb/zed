use std::time::Duration;

mod metrics;

use chrono::{Local, TimeZone};
use gpui::{App, FocusHandle, Focusable, FontWeight, Task, Window, prelude::*};
use personal_network::coordinator::{Limit, Metering, Plan, Report};
use personal_network_ui::coordinator::{self, Entry};
use personal_orchestrator_host::{Host, refresh_plans};
use personal_quota::UNAVAILABLE;
use ui::prelude::*;
use util::ResultExt as _;
use workspace::Workspace;

use crate::{caption, connection, dropdown, heading, open_settings};

pub(crate) use metrics::remaining;
use metrics::{PERIODS, Period, estimate, percent, tokens};

fn limit_cell(title: &'static str, limit: Limit, cx: &App) -> Div {
    let fraction = percent(limit);
    let reset = limit
        .resets_at
        .filter(|reset| *reset > Local::now().timestamp())
        .and_then(|seconds| Local.timestamp_opt(seconds, 0).single());
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1p5()
        .child(
            h_flex()
                .justify_between()
                .child(Label::new(title))
                .child(Label::new(remaining(limit)).weight(FontWeight::SEMIBOLD)),
        )
        .child(
            div()
                .w_full()
                .h_2()
                .rounded_full()
                .bg(cx.theme().colors().element_selected)
                .when_some(fraction, |bar, value| {
                    bar.child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(relative(value as f32 / 100.))
                            .bg(Color::Accent.color(cx)),
                    )
                }),
        )
        .child(caption(
            reset
                .map(|time| time.format("Resets %a, %b %-d at %H:%M").to_string())
                .unwrap_or_else(|| format!("Reset time · {UNAVAILABLE}")),
        ))
}

fn plan_row(name: &'static str, plan: Plan, cx: &App) -> Div {
    h_flex()
        .py_4()
        .gap_5()
        .border_b_1()
        .border_color(cx.theme().colors().border)
        .child(
            div()
                .w(rems(7.))
                .child(Label::new(name).weight(FontWeight::SEMIBOLD)),
        )
        .child(limit_cell("5-hour limit", plan.five_hours, cx))
        .child(limit_cell("Weekly limit", plan.weekly, cx))
}

pub struct UsagePage {
    focus: FocusHandle,
    entry: Option<Entry>,
    period: Period,
    comparison: Option<String>,
    pub(super) data: Option<Metering>,
    error: Option<String>,
    loading: bool,
    generation: u64,
    app_missing: bool,
}

impl UsagePage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        Self::open_for(workspace, None, window, cx);
    }

    pub(crate) fn open_for(
        workspace: &mut Workspace,
        entry: Option<Entry>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let page = cx.new(|cx| {
            cx.defer_in(window, |page: &mut Self, _, cx| page.refresh(cx));
            cx.spawn(async move |entity, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(5)).await;
                    if entity.update(cx, |page, cx| page.refresh(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
            Self {
                focus: cx.focus_handle(),
                entry,
                period: Period::Week,
                comparison: None,
                data: None,
                error: None,
                loading: false,
                generation: 0,
                app_missing: false,
            }
        });
        workspace.show_page(page, window, cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.data = None;
        self.error = None;
        self.refresh(cx);
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        let view = self.period.view(Local::now());
        let client = coordinator::client_mode(cx);
        let request = if client {
            if self.entry.is_none() {
                self.entry = coordinator::projects(cx).first().cloned();
            }
            match &self.entry {
                Some(entry) => entry.read(view, cx),
                None => Task::ready(Err(anyhow::anyhow!(
                    "Connect to a shared project on the laptop."
                ))),
            }
        } else {
            self.entry = None;
            let quota = refresh_plans(cx);
            cx.spawn(async move |_, cx| {
                quota.await;
                cx.update(|cx| Host::report(None, view, false, cx)).await
            })
        };
        let generation = self.generation;
        cx.spawn(async move |page, cx| {
            let result = request.await;
            page.update(cx, |page, cx| {
                page.loading = false;
                if generation != page.generation || client != coordinator::client_mode(cx) {
                    page.reload(cx);
                    return;
                }
                page.data = None;
                page.error = match result {
                    Ok(Report::Usage(usage)) => {
                        page.data = Some(usage);
                        None
                    }
                    Ok(_) => Some("Unexpected usage reply".into()),
                    Err(error) => Some(error.to_string()),
                };
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn open_antigravity(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        {
            let installed = [("LOCALAPPDATA", "Programs"), ("ProgramFiles", "")]
                .into_iter()
                .filter_map(|(base, folder)| {
                    std::env::var_os(base).map(|path| {
                        std::path::PathBuf::from(path)
                            .join(folder)
                            .join("Antigravity")
                            .join("Antigravity.exe")
                    })
                })
                .find(|app| app.is_file());
            self.app_missing = installed.is_none();
            if let Some(app) = installed {
                cx.open_with_system(&app);
            }
            cx.notify();
        }
        #[cfg(target_os = "macos")]
        cx.open_with_system(std::path::Path::new("/Applications/Antigravity.app"));
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        cx.open_url("antigravity://");
    }

    fn local_section(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let handle = cx.weak_entity();
        let selection = PERIODS
            .iter()
            .find(|(period, _)| *period == self.period)
            .map(|(_, label)| *label)
            .unwrap_or("This week");
        let period = dropdown(
            "usage-period",
            selection,
            PERIODS
                .into_iter()
                .map(|(period, label)| (label.to_owned(), period))
                .collect(),
            window,
            cx,
            move |period, _, cx| {
                handle
                    .update(cx, |page, cx| {
                        page.period = period;
                        page.reload(cx)
                    })
                    .log_err();
            },
        );
        let data = self.data.as_ref();
        let local = data.map(|usage| usage.local).unwrap_or_default();
        let estimates = data
            .map(|usage| usage.estimates.as_slice())
            .unwrap_or_default();
        let selected = estimates
            .iter()
            .find(|(name, _)| self.comparison.as_ref() == Some(name))
            .or_else(|| estimates.first());
        let amount = estimate(selected.and_then(|(_, amount)| *amount));
        let tasks = data
            .map(|usage| format!("{} of {}", local.tasks, usage.completed))
            .unwrap_or_else(|| UNAVAILABLE.into());
        let metric = |value: String, title: &'static str| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(heading(value))
                .child(caption(title))
        };
        let handle = cx.weak_entity();
        let choices = estimates
            .iter()
            .map(|(name, _)| (name.clone(), name.clone()))
            .collect();
        let compare = h_flex()
            .gap_2()
            .mt_2()
            .child(Label::new("Compared with the API price of"))
            .when_some(selected, |row, (name, _)| {
                row.child(dropdown(
                    "usage-compare",
                    name.clone(),
                    choices,
                    window,
                    cx,
                    move |name, _, cx| {
                        handle
                            .update(cx, |page, cx| {
                                page.comparison = Some(name);
                                cx.notify()
                            })
                            .log_err();
                    },
                ))
            })
            .when(selected.is_none(), |row| row.child(caption(UNAVAILABLE)))
            .when(!coordinator::client_mode(cx), |row| {
                row.child(
                    Button::new("edit-api-prices", "Edit prices")
                        .on_click(|_, window, cx| open_settings(window, cx)),
                )
            });
        let breakdown = format!(
            "Input {}    ·    Output {}    ·    Cache reads {}    ·    Cache writes {}",
            local.input, local.output, local.cache_read, local.cache_write,
        );
        v_flex()
            .gap_3()
            .py_5()
            .child(
                h_flex()
                    .justify_between()
                    .child(heading("Done by your local model"))
                    .child(period),
            )
            .child(
                h_flex()
                    .gap_4()
                    .mt_1()
                    .child(metric(tasks, "Tasks completed locally"))
                    .child(metric(tokens(local), "Tokens on your laptop"))
                    .child(metric(amount, "Estimated API value")),
            )
            .when(local.calls > 0 && local.missing == 0, |column| {
                column.child(caption(breakdown))
            })
            .when(local.missing > 0, |column| {
                column.child(caption("Some calls did not report complete token counts."))
            })
            .child(compare)
            .child(caption(
                "This estimate uses your API prices for input, output and cache. It does not reduce your bill.",
            ))
    }

    fn model_table(&self, cx: &App) -> Div {
        let table_row = |name: String, tasks: String, count: String| {
            h_flex()
                .py_2()
                .gap_4()
                .border_b_1()
                .border_color(cx.theme().colors().border)
                .child(div().min_w_0().flex_1().child(Label::new(name).truncate()))
                .child(h_flex().w_16().justify_end().child(Label::new(tasks)))
                .child(h_flex().w(rems(11.)).justify_end().child(Label::new(count)))
        };
        let rows = self.data.iter().flat_map(|data| data.by_model.iter());
        v_flex()
            .gap_1()
            .child(heading("By model"))
            .child(table_row("Model".into(), "Tasks".into(), "Tokens".into()))
            .when(rows.clone().next().is_none(), |column| {
                column.child(caption(if self.data.is_some() {
                    "No model calls in this period."
                } else {
                    UNAVAILABLE
                }))
            })
            .children(rows.map(|(name, totals)| {
                table_row(name.clone(), totals.tasks.to_string(), tokens(*totals))
            }))
    }
}

impl Focusable for UsagePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for UsagePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plans = self
            .data
            .as_ref()
            .map(|usage| usage.plans)
            .unwrap_or_default();
        let mut header = h_flex()
            .h_12()
            .px_6()
            .gap_4()
            .flex_none()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(heading("Usage"));
        if coordinator::client_mode(cx) {
            let handle = cx.weak_entity();
            let choices = coordinator::projects(cx)
                .into_iter()
                .map(|entry| (entry.name.clone(), entry))
                .collect();
            let name = self
                .entry
                .as_ref()
                .map(|entry| entry.name.as_str())
                .unwrap_or("Shared project");
            header = header.child(dropdown(
                "shared-project",
                name.to_owned(),
                choices,
                window,
                cx,
                move |entry, _, cx| {
                    handle
                        .update(cx, |page, cx| {
                            page.entry = Some(entry);
                            page.reload(cx)
                        })
                        .log_err();
                },
            ));
        }
        let card = v_flex()
            .p_6()
            .w_full()
            .max_w(px(1250.))
            .min_w(px(740.))
            .flex_none()
            .when_some(self.error.clone(), |column, error| {
                column.child(Label::new(error).color(Color::Error))
            })
            .child(heading("Left on your plans"))
            .child(plan_row("Claude", plans.claude, cx))
            .child(plan_row("ChatGPT", plans.chatgpt, cx))
            .child(
                h_flex()
                    .gap_5()
                    .py_3()
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    .child(
                        div()
                            .w(rems(7.))
                            .child(Label::new("Antigravity").weight(FontWeight::SEMIBOLD)),
                    )
                    .child(div().flex_1().min_w_0().child(caption(
                        "Antigravity does not share its limits with other apps.",
                    )))
                    .child(
                        Button::new("open-antigravity", "Open Antigravity")
                            .style(ButtonStyle::Outlined)
                            .on_click(cx.listener(|page, _, _, cx| page.open_antigravity(cx))),
                    ),
            )
            .when(self.app_missing, |column| {
                column.child(caption(
                    "Antigravity was not found in the default install folders.",
                ))
            })
            .child(self.local_section(window, cx))
            .child(self.model_table(cx));
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .debug_selector(|| "coordinator-usage".into())
            .bg(cx.theme().colors().editor_background)
            .child(header.child(div().flex_1()).child(connection(cx)))
            .child(
                div()
                    .id("usage-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .child(card),
            )
    }
}
