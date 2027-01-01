//! What the person can choose in a chat of the Zed Agent, for the other PC.
//!
//! Zed has its own buttons for these, which only work on the PC where the chat
//! runs. Here they get the form that other agents use for their options.

use agent::Thread;
use agent_settings::{AgentProfile, AgentProfileId};
use language_model::{LanguageModelRegistry, Speed};

use super::*;

const PROFILE: &str = "zed-profile";
const THINKING: &str = "zed-thinking";
const SPEED: &str = "zed-speed";

const THINKING_OFF: &str = "off";
const THINKING_ON: &str = "on";
/// An effort can have any name, also "off".
const EFFORT_PREFIX: &str = "effort:";

const SPEEDS: [(Speed, &str, &str, &str); 3] = [
    (
        Speed::Standard,
        "standard",
        "Standard",
        "Default speed and usage",
    ),
    (
        Speed::Fast,
        "fast",
        "Fast",
        "Faster responses, higher usage",
    ),
    (
        Speed::Ultrafast,
        "ultrafast",
        "Ultrafast",
        "Fastest responses, highest usage",
    ),
];

pub(super) fn options(thread: &Thread, cx: &App) -> Vec<acp::SessionConfigOption> {
    [profile(thread, cx), speed(thread, cx), thinking(thread)]
        .into_iter()
        .flatten()
        .collect()
}

fn profile(thread: &Thread, cx: &App) -> Option<acp::SessionConfigOption> {
    // What a scheduled task may do was chosen in that task.
    if !thread.model()?.supports_tools() || thread.may().is_some() {
        return None;
    }
    let choices: Vec<_> = AgentProfile::available_profiles(cx)
        .iter()
        .map(|(id, name)| {
            acp::SessionConfigSelectOption::new(id.as_str().to_string(), name.to_string())
        })
        .collect();
    Some(
        acp::SessionConfigOption::select(
            PROFILE,
            "Profile",
            thread.profile().as_str().to_string(),
            choices,
        )
        .category(acp::SessionConfigOptionCategory::Mode),
    )
}

fn thinking(thread: &Thread) -> Option<acp::SessionConfigOption> {
    let model = thread.model()?;
    if !model.supports_thinking() {
        return None;
    }
    let selected = thread.thinking_effort().map(String::as_str);
    let can_be_off = model.supports_disabling_thinking_at_effort(selected);
    let levels = model.supported_effort_levels();
    let mut choices = Vec::new();
    if can_be_off {
        choices.push(acp::SessionConfigSelectOption::new(THINKING_OFF, "Off"));
    }
    if levels.is_empty() {
        if !can_be_off {
            return None;
        }
        choices.push(acp::SessionConfigSelectOption::new(THINKING_ON, "On"));
    }
    choices.extend(levels.iter().map(|level| {
        acp::SessionConfigSelectOption::new(
            format!("{EFFORT_PREFIX}{}", level.value),
            level.name.to_string(),
        )
    }));
    let current = if can_be_off && !thread.thinking_enabled() {
        THINKING_OFF.to_string()
    } else if levels.is_empty() {
        THINKING_ON.to_string()
    } else {
        levels
            .iter()
            .find(|level| Some(level.value.as_ref()) == selected)
            .or_else(|| levels.iter().find(|level| level.is_default))
            .map(|level| format!("{EFFORT_PREFIX}{}", level.value))
            .unwrap_or_default()
    };
    Some(
        acp::SessionConfigOption::select(THINKING, "Thinking Effort", current, choices)
            .category(acp::SessionConfigOptionCategory::ThoughtLevel),
    )
}

fn speed(thread: &Thread, cx: &App) -> Option<acp::SessionConfigOption> {
    let model = thread.model()?;
    let current = thread
        .speed()
        .filter(|speed| model.supports_speed(*speed))
        .unwrap_or_default();
    let option = if model.supports_speed(Speed::Ultrafast) {
        let choices: Vec<_> = SPEEDS
            .iter()
            .filter(|(speed, ..)| model.supports_speed(*speed))
            .map(|(_, id, name, description)| {
                acp::SessionConfigSelectOption::new(*id, *name).description(description.to_string())
            })
            .collect();
        let current = SPEEDS.iter().find(|(speed, ..)| *speed == current)?.1;
        acp::SessionConfigOption::select(SPEED, "Response Speed", current, choices)
    } else if model.supports_speed(Speed::Fast) {
        // On the PC where the chat runs, Zed asks about this first.
        let costs = LanguageModelRegistry::read_global(cx)
            .provider(&model.provider_id())
            .and_then(|provider| provider.fast_mode_confirmation(cx))
            .map(|confirmation| confirmation.message.to_string());
        acp::SessionConfigOption::boolean(SPEED, "Fast Mode", current == Speed::Fast)
            .description(costs)
    } else {
        return None;
    };
    Some(option.category(acp::SessionConfigOptionCategory::Speed))
}

/// Does the same as choosing it on this PC.
pub(super) fn set(
    thread: &mut Thread,
    id: &acp::SessionConfigId,
    value: &acp::SessionConfigOptionValue,
    cx: &mut Context<Thread>,
) -> Result<()> {
    let option = options(thread, cx)
        .into_iter()
        .find(|option| option.config_id == *id)
        .context("this can not be chosen in this chat any more")?;
    if let acp::SessionConfigKind::Boolean(_) = option.kind {
        let is_fast = value.as_bool().context("this is on or off")?;
        set_speed(
            thread,
            if is_fast {
                Speed::Fast
            } else {
                Speed::Standard
            },
            cx,
        );
        return Ok(());
    }
    let chosen = value.as_id().context("this is not on or off")?;
    let acp::SessionConfigKind::Select(select) = &option.kind else {
        anyhow::bail!("this can not be chosen");
    };
    let acp::SessionConfigSelectOptions::Ungrouped(choices) = &select.options else {
        anyhow::bail!("this can not be chosen");
    };
    anyhow::ensure!(
        choices.iter().any(|choice| choice.value == *chosen),
        "this is not one of the choices any more"
    );
    let chosen = chosen.0.as_ref();
    match id.0.as_ref() {
        PROFILE => {
            thread.set_profile(AgentProfileId(chosen.into()), cx);
            thread.save_default_profile(cx);
            // Choosing one does not always change something else.
            cx.notify();
        }
        THINKING => {
            let effort = chosen.strip_prefix(EFFORT_PREFIX).map(ToString::to_string);
            let is_on = chosen != THINKING_OFF;
            if effort.is_some() {
                thread.set_thinking_effort(effort.clone(), cx);
            }
            thread.set_thinking_enabled(is_on, cx);
            thread.save_model_options(cx, move |model| {
                model.enable_thinking = is_on;
                if effort.is_some() {
                    model.effort = effort.clone();
                }
            });
        }
        SPEED => {
            let (speed, ..) = SPEEDS
                .iter()
                .find(|(_, id, ..)| *id == chosen)
                .context("there is no such speed")?;
            set_speed(thread, *speed, cx);
        }
        _ => anyhow::bail!("there is no such option"),
    }
    Ok(())
}

fn set_speed(thread: &mut Thread, speed: Speed, cx: &mut Context<Thread>) {
    thread.set_speed(Some(speed), cx);
    thread.save_model_options(cx, move |model| model.speed = Some(speed));
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use agent::{ContextServerRegistry, Templates};
    use gpui::{Entity, TestAppContext};
    use language_model::{LanguageModel, LanguageModelEffortLevel};
    use project::{FakeFs, Project};

    use super::*;

    async fn thread(model: LanguageModel, cx: &mut TestAppContext) -> Entity<Thread> {
        let project = Project::test(FakeFs::new(cx.executor()), [] as [&Path; 0], cx).await;
        let registry =
            cx.new(|cx| ContextServerRegistry::new(project.read(cx).context_server_store(), cx));
        cx.new(|cx| {
            Thread::new(
                project,
                cx.new(|_| Default::default()),
                registry,
                Templates::new(),
                Some(model),
                cx,
            )
        })
    }

    fn model(change: impl FnOnce(&mut LanguageModel), cx: &mut TestAppContext) -> LanguageModel {
        agent_ui::test_support::init_test(cx);
        cx.update(|cx| LanguageModelRegistry::test(cx).update_model("fake", change))
    }

    fn with_efforts(model: &mut LanguageModel) {
        model.supports_tools = true;
        model.supports_thinking = true;
        model.supports_fast_mode = true;
        model.supported_effort_levels = ["low", "medium", "off"]
            .map(|effort| LanguageModelEffortLevel {
                name: effort.to_uppercase().into(),
                value: effort.into(),
                is_default: effort == "medium",
                supports_disabling_thinking: None,
            })
            .into();
    }

    fn current(
        thread: &Entity<Thread>,
        id: &str,
        cx: &TestAppContext,
    ) -> Option<(String, Vec<String>)> {
        let options = thread.read_with(cx, |thread, cx| options(thread, cx));
        let option = options
            .into_iter()
            .find(|option| option.config_id.0.as_ref() == id)?;
        match option.kind {
            acp::SessionConfigKind::Boolean(boolean) => {
                Some((boolean.current_value.to_string(), Vec::new()))
            }
            acp::SessionConfigKind::Select(acp::SessionConfigSelect {
                current_value,
                options: acp::SessionConfigSelectOptions::Ungrouped(choices),
                ..
            }) => Some((
                current_value.0.to_string(),
                choices.into_iter().map(|choice| choice.name).collect(),
            )),
            _ => None,
        }
    }

    fn choose(
        thread: &Entity<Thread>,
        id: &str,
        value: &str,
        cx: &mut TestAppContext,
    ) -> Result<()> {
        let value = acp::SessionConfigOptionValue::id(value.to_string());
        thread.update(cx, |thread, cx| set(thread, &id.into(), &value, cx))
    }

    #[gpui::test]
    async fn the_other_pc_chooses_the_same_as_this_one(cx: &mut TestAppContext) {
        let model = model(with_efforts, cx);
        let thread = thread(model, cx).await;

        thread.update(cx, |thread, cx| thread.set_thinking_enabled(true, cx));
        let (effort, choices) = current(&thread, THINKING, cx).expect("efforts");
        assert_eq!(effort, "effort:medium");
        assert_eq!(choices, ["Off", "LOW", "MEDIUM", "OFF"]);

        choose(&thread, THINKING, "effort:low", cx).expect("an effort");
        assert_eq!(current(&thread, THINKING, cx).unwrap().0, "effort:low");
        choose(&thread, THINKING, THINKING_OFF, cx).expect("off");
        thread.read_with(cx, |thread, _| {
            assert!(!thread.thinking_enabled());
            assert_eq!(thread.thinking_effort().map(String::as_str), Some("low"));
        });
        choose(&thread, THINKING, "effort:off", cx).expect("an effort named off");
        thread.read_with(cx, |thread, _| {
            assert!(thread.thinking_enabled());
            assert_eq!(thread.thinking_effort().map(String::as_str), Some("off"));
        });
        assert!(choose(&thread, THINKING, "effort:huge", cx).is_err());

        let (_, profiles) = current(&thread, PROFILE, cx).expect("profiles");
        assert!(profiles.contains(&"Ask".to_string()), "{profiles:?}");
        choose(&thread, PROFILE, "ask", cx).expect("a profile");
        assert_eq!(current(&thread, PROFILE, cx).unwrap().0, "ask");

        assert_eq!(current(&thread, SPEED, cx).unwrap().0, "false");
        thread
            .update(cx, |thread, cx| {
                let on = acp::SessionConfigOptionValue::boolean(true);
                set(thread, &SPEED.into(), &on, cx)
            })
            .expect("fast mode");
        assert_eq!(
            thread.read_with(cx, |thread, _| thread.speed()),
            Some(Speed::Fast)
        );
    }

    #[gpui::test]
    async fn only_what_the_model_can_do(cx: &mut TestAppContext) {
        let model = model(|_| {}, cx);
        let thread = thread(model, cx).await;
        assert!(
            thread
                .read_with(cx, |thread, cx| options(thread, cx))
                .is_empty()
        );
        assert!(choose(&thread, THINKING, THINKING_ON, cx).is_err());
    }

    #[gpui::test]
    async fn thinking_without_efforts_is_on_or_off(cx: &mut TestAppContext) {
        let model = model(|model| model.supports_thinking = true, cx);
        let thread = thread(model, cx).await;
        choose(&thread, THINKING, THINKING_ON, cx).expect("on");
        assert_eq!(
            current(&thread, THINKING, cx),
            Some((THINKING_ON.into(), vec!["Off".into(), "On".into()]))
        );
    }
}
