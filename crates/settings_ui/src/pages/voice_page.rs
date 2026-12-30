use std::time::Duration;

use audio::AudioSettings;
use fs::Fs;
use gpui::{AnyElement, App, Context, PromptLevel, ScrollHandle, Window, prelude::*};
use itertools::Itertools as _;
use settings::{AudioInputDeviceName, Settings as _, SpokenVoice, VoiceChatSettingsContent};
use strum::{VariantArray, VariantNames};
use ui::{
    ButtonSize, ButtonStyle, ContextMenu, DropdownMenu, DropdownStyle, IconPosition, Switch,
    ToggleState, prelude::*,
};
use util::ResultExt as _;
use voice_chat::{VoiceChatSettings, VoiceModels, VoiceSample};

use crate::SettingsWindow;

use super::audio_input_output_setup::render_audio_device_dropdown;

const SILENCE_MINUTES: [u32; 5] = [1, 5, 15, 30, 0];

pub(crate) fn render_voice_page(
    settings_window: &SettingsWindow,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let settings = VoiceChatSettings::get_global(cx).clone();
    let models_installed = VoiceModels::in_data_dir().is_installed();
    let agents = agents(settings_window, cx);
    let rows = [
        (
            "Ask before starting a task",
            "Shows the task first. Say yes or no.",
            Switch::new(
                "voice-ask-first",
                ToggleState::from(settings.ask_before_starting_tasks),
            )
            .on_click(|state, _, cx| {
                let ask = Some(state.selected());
                update(cx, move |voice| voice.ask_before_starting_tasks = ask);
            })
            .into_any_element(),
        ),
        (
            "Agent for new tasks",
            "Used when you do not name one.",
            agent_picker(settings.agent_for_tasks, agents, window, cx),
        ),
        (
            "Tell me about tasks",
            "Says when a task is ready or needs you, while you are talking.",
            Switch::new(
                "voice-tell-about-tasks",
                ToggleState::from(settings.tell_about_tasks),
            )
            .on_click(|state, _, cx| {
                let tell = Some(state.selected());
                update(cx, move |voice| voice.tell_about_tasks = tell);
            })
            .into_any_element(),
        ),
        (
            "Spoken answers",
            "Reads answers aloud during a voice chat.",
            Switch::new(
                "voice-spoken-answers",
                ToggleState::from(settings.spoken_answers),
            )
            .on_click(|state, _, cx| {
                let spoken_answers = Some(state.selected());
                update(cx, move |voice| voice.spoken_answers = spoken_answers);
            })
            .into_any_element(),
        ),
        (
            "Voice",
            "Which voice you hear. Voices 6 to 10 sound lower.",
            voice_picker(settings.voice, models_installed, window, cx),
        ),
        (
            "Microphone",
            "Which microphone Zed uses.",
            microphone_picker(window, cx),
        ),
        (
            "Turn off after silence",
            "Also frees the memory.",
            silence_picker(settings.stop_after_silence, window, cx),
        ),
        (
            "Speech models",
            if models_installed {
                "617 MB on this PC."
            } else {
                "Not on this PC. Zed asks to download them when you want to talk."
            },
            if models_installed {
                side_button("voice-remove-models", "Remove")
                    .on_click(remove_models)
                    .into_any_element()
            } else {
                gpui::Empty.into_any_element()
            },
        ),
    ];
    v_flex()
        .id("voice-page")
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(Headline::new("Voice").size(HeadlineSize::Large))
        .children(rows.map(|(title, description, control)| {
            h_flex()
                .py_3()
                .gap_4()
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    v_flex().flex_1().min_w_0().child(Label::new(title)).child(
                        Label::new(description)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
                .child(control)
        }))
        .into_any_element()
}

fn update(cx: &App, change: impl FnOnce(&mut VoiceChatSettingsContent) + Send + 'static) {
    settings::update_settings_file(<dyn Fs>::global(cx), cx, move |content, _| {
        change(content.voice_chat.get_or_insert_default())
    });
}

fn side_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Outlined)
}

fn picker<T: Clone + PartialEq + 'static>(
    id: &'static str,
    label: &'static str,
    current: T,
    options: Vec<(T, SharedString)>,
    on_select: impl Fn(T, &mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) -> DropdownMenu {
    let current_label = options
        .iter()
        .find(|(option, _)| *option == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
        for (option, label) in options {
            let on_select = on_select.clone();
            let is_current = option == current;
            menu = menu.toggleable_entry(
                label,
                is_current,
                IconPosition::Start,
                None,
                move |_, cx| on_select(option.clone(), cx),
            );
        }
        menu
    });
    DropdownMenu::new(id, current_label, menu)
        .style(DropdownStyle::Outlined)
        .trigger_size(ButtonSize::Medium)
        .aria_label(label)
}

/// The ids and names of the agents a task can be started with.
fn agents(settings_window: &SettingsWindow, cx: &App) -> Vec<(String, SharedString)> {
    let zed_agent = (
        agent::ZED_AGENT_ID.0.to_string(),
        agent::ZED_AGENT_ID.0.clone(),
    );
    let Some(project) = settings_window.active_project(cx) else {
        return vec![zed_agent];
    };
    let store = project.read(cx).agent_server_store().read(cx);
    let external_agents = store
        .external_agents()
        .map(|id| {
            let name = store.agent_display_name(id).unwrap_or_else(|| id.0.clone());
            (id.0.to_string(), name)
        })
        .sorted_unstable_by_key(|(_, name)| name.to_lowercase());
    std::iter::once(zed_agent).chain(external_agents).collect()
}

fn agent_picker(
    current: Option<String>,
    agents: Vec<(String, SharedString)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let mut options = vec![(None, SharedString::from("Same as last time"))];
    options.extend(agents.into_iter().map(|(id, name)| (Some(id), name)));
    if !options.iter().any(|(option, _)| *option == current) {
        let name = current.clone().unwrap_or_default().into();
        options.push((current.clone(), name));
    }
    picker(
        "voice-agent-picker",
        "Agent for new tasks",
        current,
        options,
        |agent, cx| update(cx, move |settings| settings.agent_for_tasks = agent),
        window,
        cx,
    )
    .into_any_element()
}

fn voice_picker(
    current: SpokenVoice,
    models_installed: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let voices = <SpokenVoice as VariantArray>::VARIANTS
        .iter()
        .zip(<SpokenVoice as VariantNames>::VARIANTS)
        .map(|(voice, name)| (*voice, SharedString::new_static(name)))
        .collect();
    h_flex()
        .gap_2()
        .when(models_installed, |this| {
            this.child(
                side_button("voice-listen", "Listen").on_click(move |_, window, cx| {
                    if let Err(error) = VoiceSample::play(current, cx) {
                        show_error(error, window, cx);
                    }
                }),
            )
        })
        .child(picker(
            "voice-picker",
            "Voice",
            current,
            voices,
            |voice, cx| update(cx, move |settings| settings.voice = Some(voice)),
            window,
            cx,
        ))
        .into_any_element()
}

fn microphone_picker(window: &mut Window, cx: &mut App) -> AnyElement {
    let current = AudioSettings::get_global(cx).input_audio_device.clone();
    div()
        .w_64()
        .child(render_audio_device_dropdown(
            "voice-microphone",
            current,
            true,
            |device, _, cx| {
                let device = device.map(|id| AudioInputDeviceName(Some(id.to_string())));
                settings::update_settings_file(<dyn Fs>::global(cx), cx, move |content, _| {
                    content.audio.get_or_insert_default().input_audio_device = device;
                });
            },
            Some("Microphone".into()),
            None,
            window,
            cx,
        ))
        .into_any_element()
}

fn silence_picker(current: Option<Duration>, window: &mut Window, cx: &mut App) -> AnyElement {
    let name = |minutes: u32| match minutes {
        0 => "Never".into(),
        1 => "1 minute".into(),
        _ => format!("{minutes} minutes").into(),
    };
    let current = current.map_or(0, |silence| (silence.as_secs() / 60) as u32);
    let mut options = SILENCE_MINUTES
        .map(|minutes| (minutes, name(minutes)))
        .to_vec();
    if !SILENCE_MINUTES.contains(&current) {
        options.insert(0, (current, name(current)));
    }
    picker(
        "voice-silence",
        "Turn off after silence",
        current,
        options,
        |minutes, cx| {
            update(cx, move |settings| {
                settings.stop_after_silence_minutes = Some(minutes)
            })
        },
        window,
        cx,
    )
    .into_any_element()
}

fn remove_models(_: &gpui::ClickEvent, window: &mut Window, cx: &mut App) {
    let answer = window.prompt(
        PromptLevel::Warning,
        "Remove the speech models?",
        Some("Talking then needs a new download of 617 MB."),
        &["Remove", "Cancel"],
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            if answer.await != Ok(0) {
                return;
            }
            let removed = cx
                .background_executor()
                .spawn(async { VoiceModels::in_data_dir().remove() })
                .await;
            cx.update(|window, cx| {
                if let Err(error) = removed {
                    show_error(error, window, cx);
                }
                cx.refresh_windows();
            })
            .log_err();
        })
        .detach();
}

fn show_error(error: anyhow::Error, window: &mut Window, cx: &mut App) {
    log::error!("voice settings: {error:#}");
    let answer = window.prompt(
        PromptLevel::Warning,
        "That did not work",
        Some(&format!("{error:#}")),
        &["OK"],
        cx,
    );
    cx.background_spawn(async move {
        answer.await.log_err();
    })
    .detach();
}
