//! Keeps the server awake, so that the client can reach it.

use std::time::{Duration, SystemTime};

use acp_thread::MayStayAwake;
use db::kvp::KeyValueStore;
use gpui::{ActivityGuard, AnyElement, App, Entity, Global, Task, TaskExt as _, prelude::*};
use pc_link::{PcKind, PcLink};
use pc_sync::PcSync;
use serde::{Deserialize, Serialize};
use ui::{ToggleButtonGroup, ToggleButtonGroupStyle, ToggleButtonSimple, prelude::*};
use util::ResultExt as _;

use crate::{
    parts::{card, note, title_and_note},
    power::{self, Power},
};

const STORE_KEY: &str = "stay_awake";
const CHECK_INTERVAL: Duration = Duration::from_secs(20);
/// With less than this the laptop may sleep, or it would turn off in the middle of a task.
const LOW_BATTERY: u8 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum When {
    Always,
    DuringTasks,
    Never,
}

impl When {
    const ALL: [(Self, &'static str); 3] = [
        (Self::Always, "Always"),
        (Self::DuringTasks, "During tasks"),
        (Self::Never, "Never"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Choices {
    plugged_in: When,
    on_battery: When,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            plugged_in: When::Always,
            on_battery: When::DuringTasks,
        }
    }
}

impl Choices {
    fn now(self, power: Power) -> When {
        match power {
            Power::PluggedIn => self.plugged_in,
            Power::Battery { percent } if percent <= LOW_BATTERY => When::Never,
            Power::Battery { .. } => self.on_battery,
        }
    }
}

struct StayAwake {
    choices: Choices,
    guard: Option<ActivityGuard>,
    acquiring: Option<Task<()>>,
    checked_at: SystemTime,
    _check: Task<()>,
}

struct GlobalStayAwake(Entity<StayAwake>);

impl Global for GlobalStayAwake {}

pub(crate) fn init(link: &Entity<PcLink>, cx: &mut App) {
    let choices = KeyValueStore::global(cx)
        .read_kvp(STORE_KEY)
        .log_err()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).log_err())
        .unwrap_or_default();
    let stay_awake = cx.new(|cx: &mut Context<StayAwake>| {
        cx.observe(link, |this, _, cx| this.check(cx)).detach();
        StayAwake {
            choices,
            guard: None,
            acquiring: None,
            checked_at: SystemTime::now(),
            _check: cx.spawn(async move |this, cx| {
                while this.update(cx, |this, cx| this.check(cx)).is_ok() {
                    cx.background_executor().timer(CHECK_INTERVAL).await;
                }
            }),
        }
    });
    cx.set_global(GlobalStayAwake(stay_awake));
}

impl StayAwake {
    fn check(&mut self, cx: &mut Context<Self>) {
        let now = SystemTime::now();
        let slept = now
            .duration_since(self.checked_at)
            .is_ok_and(|time| time > 3 * CHECK_INTERVAL);
        self.checked_at = now;
        if slept {
            // Windows forgets what kept it awake when someone puts it to sleep.
            self.release();
            set_may_stay_awake(false, cx);
        }
        let Some(link) = PcLink::global(cx) else {
            return;
        };
        let link = link.read(cx);
        if !link.is_server() {
            self.release();
            cx.defer(|cx| set_may_stay_awake(true, cx));
            return;
        }
        let is_connected = link.status().is_connected();
        let when = self.choices.now(power::now());
        cx.defer(move |cx| set_may_stay_awake(when != When::Never, cx));
        // Chats that run here keep this PC awake by themselves.
        let is_needed = match when {
            When::Always => true,
            When::DuringTasks => {
                is_connected
                    && PcSync::global(cx).is_some_and(|sync| sync.read(cx).zed_agent_works_there())
            }
            When::Never => false,
        };
        self.keep_awake(is_needed, cx);
    }

    fn keep_awake(&mut self, is_needed: bool, cx: &mut Context<Self>) {
        if !is_needed {
            self.release();
        } else if self.guard.is_none() && self.acquiring.is_none() {
            let guard = cx.prevent_idle_sleep("The other PC uses this one");
            self.acquiring = Some(cx.spawn(async move |this, cx| {
                let guard = guard.await.log_err();
                this.update(cx, |this, _| {
                    this.guard = guard;
                    this.acquiring = None;
                })
                .ok();
            }));
        }
    }

    fn release(&mut self) {
        self.guard = None;
        self.acquiring = None;
    }

    fn choose(&mut self, choices: Choices, cx: &mut Context<Self>) {
        self.choices = choices;
        self.check(cx);
        cx.notify();
        cx.refresh_windows();
        let store = KeyValueStore::global(cx);
        cx.background_spawn(async move {
            store
                .write_kvp(STORE_KEY.into(), serde_json::to_string(&choices)?)
                .await
        })
        .detach_and_log_err(cx);
    }
}

fn set_may_stay_awake(may: bool, cx: &mut App) {
    if cx.try_global::<MayStayAwake>().is_none_or(|now| now.0) != may {
        cx.set_global(MayStayAwake(may));
    }
}

pub(crate) fn stay_awake_card(cx: &App) -> Option<AnyElement> {
    let stay_awake = &cx.try_global::<GlobalStayAwake>()?.0;
    let has_battery = PcLink::global(cx)?.read(cx).this_pc() == PcKind::Laptop;
    let choices = stay_awake.read(cx).choices;
    let row = |title: &'static str, selected: When, with: fn(Choices, When) -> Choices| {
        let buttons = When::ALL.map(|(when, label)| {
            let stay_awake = stay_awake.clone();
            ToggleButtonSimple::new(label, move |_, _, cx| {
                stay_awake.update(cx, |this, cx| this.choose(with(this.choices, when), cx));
            })
        });
        let selected = When::ALL
            .iter()
            .position(|(when, _)| *when == selected)
            .unwrap_or_default();
        h_flex()
            .child(div().w(rems(8.)).child(Label::new(title)))
            .child(
                ToggleButtonGroup::single_row(title, buttons)
                    .selected_index(selected)
                    .style(ToggleButtonGroupStyle::Outlined)
                    .auto_width(),
            )
    };
    Some(
        card(cx)
            .child(title_and_note(
                "Stay awake",
                "A server that sleeps is off for your other PC.",
            ))
            .child(row("Plugged in", choices.plugged_in, |choices, when| {
                Choices {
                    plugged_in: when,
                    ..choices
                }
            }))
            .when(has_battery, |this| {
                this.child(row("On battery", choices.on_battery, |choices, when| {
                    Choices {
                        on_battery: when,
                        ..choices
                    }
                }))
                .child(note(format!(
                    "With {LOW_BATTERY}% battery left, the laptop may always sleep."
                )))
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn test_holds_one_guard_while_it_is_needed(cx: &mut gpui::TestAppContext) {
        let stay_awake = cx.new(|_| StayAwake {
            choices: Choices::default(),
            guard: None,
            acquiring: None,
            checked_at: SystemTime::now(),
            _check: Task::ready(()),
        });
        for (is_needed, guards) in [(true, 1), (true, 1), (false, 0), (true, 1)] {
            stay_awake.update(cx, |this, cx| this.keep_awake(is_needed, cx));
            cx.run_until_parked();
            assert_eq!(cx.active_idle_sleep_preventions(), guards);
        }
    }

    #[test]
    fn test_a_low_battery_goes_before_the_choice() {
        let choices = Choices {
            plugged_in: When::DuringTasks,
            on_battery: When::Always,
        };
        assert_eq!(choices.now(Power::PluggedIn), When::DuringTasks);
        assert_eq!(choices.now(Power::Battery { percent: 16 }), When::Always);
        assert_eq!(choices.now(Power::Battery { percent: 15 }), When::Never);
    }
}
