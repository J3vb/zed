use gpui::{AnyElement, App, ScrollHandle, Window, prelude::*};
use ui::{
    Callout, Severity, Switch, ToggleButtonGroup, ToggleButtonGroupStyle, ToggleButtonSimple,
    ToggleState, prelude::*,
};

use crate::{
    Connection, Pc, Preview, names,
    parts::{
        buttons, card, field, inset, labeled_field, line, main_button, note, side_button,
        status_row, title_and_note,
    },
    preview, text_or,
};

pub const SETTINGS_PATH: &str = "my_pcs";
pub const VOICE_SETTINGS_PATH: &str = "voice";

pub fn settings_page(scroll: &ScrollHandle, _: &mut Window, cx: &mut App) -> AnyElement {
    let Some(preview) = preview(cx).cloned() else {
        return div().into_any_element();
    };
    let (heading, content) = match preview.settings.as_str() {
        "setup" => ("My PCs", setup(&preview, cx)),
        "allow" => ("My PCs", allow(&preview, cx)),
        "first_connect" => ("Your projects", first_connect(cx)),
        "backups" | "backups_chat" | "backups_nas_folder" | "backups_nas_off" => {
            ("Backups", backups(&preview, cx))
        }
        _ => ("My PCs", my_pcs(&preview, cx)),
    };
    page(heading, content, scroll)
}

pub fn voice_settings_page(scroll: &ScrollHandle, _: &mut Window, cx: &mut App) -> AnyElement {
    page("Voice", voice(cx), scroll)
}

fn page(heading: &'static str, content: Vec<AnyElement>, scroll: &ScrollHandle) -> AnyElement {
    v_flex()
        .id("design-preview-settings")
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .gap_4()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(Headline::new(heading).size(HeadlineSize::Large))
        .children(content)
        .into_any_element()
}

fn setup(preview: &Preview, cx: &App) -> Vec<AnyElement> {
    let content = match preview.pc {
        Pc::Laptop => card(cx)
            .child(
                h_flex()
                    .child(title_and_note(
                        "Use this PC as the server",
                        "It keeps all projects, threads and notes.",
                    ))
                    .child(Switch::new("server", ToggleState::Selected)),
            )
            .child(labeled_field("Projects folder", "D:\\Repos", cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Check)
                            .size(IconSize::Small)
                            .color(Color::Success),
                    )
                    .child(
                        Label::new("Your other PC can find this laptop now.")
                            .size(LabelSize::Small)
                            .color(Color::Success),
                    ),
            ),
        Pc::Desktop => card(cx)
            .child(title_and_note(
                "Found on your home network",
                "You only connect once.",
            ))
            .child(
                h_flex()
                    .p_3()
                    .gap_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().colors().border)
                    .bg(cx.theme().colors().editor_background)
                    .child(Icon::new(IconName::Laptop))
                    .child(title_and_note(
                        Pc::Laptop.device_name(),
                        "Laptop, ready to connect",
                    ))
                    .child(main_button("connect", "Connect")),
            )
            .child(labeled_field(
                "Projects folder on this PC",
                names::DESKTOP_FOLDER,
                cx,
            )),
    };
    vec![content.into_any_element()]
}

fn allow(preview: &Preview, cx: &App) -> Vec<AnyElement> {
    let code = inset(cx)
        .py_4()
        .items_center()
        .child(div().text_size(rems(2.)).font_buffer(cx).child("482 157"));
    let content = match preview.pc {
        Pc::Laptop => card(cx)
            .child(title_and_note(
                format!("{} wants to connect", Pc::Desktop.device_name()),
                "Is this the same code as on your desktop?",
            ))
            .child(code)
            .child(buttons([
                main_button("allow", "Allow"),
                side_button("deny", "Do not allow"),
            ]))
            .child(note("Zed asks this only once.")),
        Pc::Desktop => card(cx)
            .child(title_and_note(
                "Click Allow on your laptop",
                "Check that the laptop shows this code.",
            ))
            .child(code)
            .child(buttons([side_button("cancel", "Cancel")]))
            .child(note(
                "After this it connects by itself, also after a restart.",
            )),
    };
    vec![content.into_any_element()]
}

fn first_connect(cx: &App) -> Vec<AnyElement> {
    let both = "One project, threads from both PCs";
    let rows = [
        ("zed", "On both PCs", both, false),
        (names::CHAT_PROJECT, "On both PCs", both, false),
        (
            names::GAME_PROJECT,
            "Only on the desktop",
            "The laptop gets it from Git",
            false,
        ),
        (
            "Test project",
            "Only on the desktop",
            "No Git remote yet. Threads sync, files do not.",
            true,
        ),
    ];
    vec![
        note(
            "The same project becomes one item in your list. Files and branches stay as they are \
             on each PC.",
        )
        .into_any_element(),
        v_flex()
            .children(rows.map(|(name, place, text, no_git)| {
                h_flex()
                    .min_h_12()
                    .gap_3()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        Icon::new(IconName::Folder)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(div().w(rems(8.)).child(Label::new(name)))
                    .child(
                        div()
                            .w(rems(9.))
                            .child(Label::new(place).size(LabelSize::Small)),
                    )
                    .child(div().flex_1().min_w_0().child(note(text).color(if no_git {
                        Color::Warning
                    } else {
                        Color::Muted
                    })))
                    .when(no_git, |this| {
                        this.child(side_button("set-up-git", "Set up Git"))
                    })
            }))
            .into_any_element(),
        buttons([main_button("done", "Done")]).into_any_element(),
    ]
}

fn my_pcs(preview: &Preview, cx: &App) -> Vec<AnyElement> {
    let pc = preview.pc;
    let other = pc.other();
    let connected = preview.connection == Connection::Connected;
    let needs_update = preview.settings == "update";
    let synced = connected && !needs_update;
    let is_laptop = pc == Pc::Laptop;
    let mut content = Vec::new();

    if needs_update {
        content.push(match pc {
            Pc::Desktop => Callout::new()
                .severity(Severity::Warning)
                .icon(IconName::Download)
                .title("Update Zed on this PC")
                .description("The laptop has a newer version. Syncing goes on after the update.")
                .actions_slot(main_button("update", "Update now"))
                .into_any_element(),
            Pc::Laptop => Callout::new()
                .severity(Severity::Warning)
                .icon(IconName::Warning)
                .title("The desktop has an older version")
                .description("Update Zed on the desktop. Syncing goes on after the update.")
                .into_any_element(),
        });
    }

    let waiting = if needs_update {
        "Waiting for the update".to_string()
    } else {
        format!("Waiting for the {}", other.lowercase())
    };
    let state = match preview.connection {
        Connection::Connected => "Connected. Reconnects by itself.",
        Connection::NotFound => "Not found. Zed keeps looking.",
        _ => "Off. Reconnects by itself.",
    };
    let state_color = if connected {
        Color::Success
    } else {
        Color::Warning
    };
    let icon_for = |is_good: bool| {
        if is_good {
            (IconName::Check, Color::Success)
        } else {
            (IconName::Clock, Color::Warning)
        }
    };
    let (sync_icon, sync_color) = icon_for(synced);
    let (model_icon, model_color) = icon_for(connected);
    let projects = if synced {
        "Up to date".to_string()
    } else {
        waiting.clone()
    };
    let notes = if synced {
        "4 notes, up to date".to_string()
    } else if needs_update {
        waiting
    } else {
        format!("1 change waiting for the {}", other.lowercase())
    };
    content.push(
        card(cx)
            .child(
                h_flex()
                    .gap_3()
                    .child(Icon::new(other.icon()).color(state_color))
                    .child(
                        v_flex()
                            .flex_1()
                            .child(Label::new(other.device_name()))
                            .child(Label::new(state).size(LabelSize::Small).color(state_color)),
                    )
                    .child(side_button("remove", "Remove")),
            )
            .child(line(cx))
            .child(status_row(
                sync_icon,
                sync_color,
                "Projects and threads",
                projects,
            ))
            .child(
                status_row(sync_icon, sync_color, "Second Brain", notes)
                    .child(side_button("open-notes", "Open notes")),
            )
            .child(if is_laptop {
                status_row(
                    IconName::Lock,
                    Color::Muted,
                    "Home network only",
                    "Encrypted. Away from home it waits.",
                )
            } else {
                status_row(
                    model_icon,
                    model_color,
                    "Local model (llama.cpp)",
                    text_or(
                        connected,
                        "Zed updates the address when the laptop gets a new one",
                        "Works again when the laptop is on",
                    ),
                )
            })
            .child(
                v_flex()
                    .child(note("Code goes through Git: push here, pull there."))
                    .child(note(if is_laptop {
                        "Starts with Zed. No approval needed for this PC."
                    } else {
                        "Starts with Zed. Finds the laptop by itself."
                    })),
            )
            .into_any_element(),
    );

    let (laptop_copy, desktop_copy) = match (preview.connection, pc) {
        (Connection::Connected, _) if needs_update => (
            "Main copy. Waiting for the update",
            "Copy. Waiting for the update",
        ),
        (Connection::Connected, _) => (
            "Main copy. 4 notes, up to date",
            "Copy. 4 notes, up to date",
        ),
        (Connection::NotFound, Pc::Desktop) => (
            "Main copy. Not found. Gets 1 change later",
            "Copy. 1 change waiting",
        ),
        (_, Pc::Desktop) => (
            "Main copy. Off. Gets 1 change when it is on again",
            "Copy. 1 change waiting",
        ),
        (_, Pc::Laptop) => (
            "Main copy. 1 change waiting",
            "Copy. Off. Gets 1 change when it is on again",
        ),
    };
    content.push(
        card(cx)
            .child(Label::new("Where your notes are"))
            .child(status_row(
                IconName::Laptop,
                sync_color,
                "Laptop",
                laptop_copy,
            ))
            .child(status_row(
                IconName::Screen,
                sync_color,
                "Desktop",
                desktop_copy,
            ))
            .child(
                status_row(
                    IconName::Archive,
                    Color::Success,
                    "Backups",
                    "Both PCs and your NAS. Last one: today, 09:00",
                )
                .child(side_button("open-backups", "Open backups")),
            )
            .into_any_element(),
    );

    if is_laptop {
        content.push(stay_awake(cx));
        content.push(
            card(cx)
                .child(
                    h_flex()
                        .child(title_and_note(
                            "Open Zed when Windows starts",
                            "So your desktop finds the laptop after a restart.",
                        ))
                        .child(Switch::new("open-with-windows", ToggleState::Selected)),
                )
                .into_any_element(),
        );
    }
    content
}

fn stay_awake(cx: &App) -> AnyElement {
    let choice = |id: &'static str, selected: usize| {
        ToggleButtonGroup::single_row(
            id,
            ["Always", "During tasks", "Never"]
                .map(|label| ToggleButtonSimple::new(label, |_, _, _| {})),
        )
        .selected_index(selected)
        .style(ToggleButtonGroupStyle::Outlined)
        .auto_width()
    };
    card(cx)
        .child(title_and_note(
            "Stay awake",
            "A sleeping laptop is off for your desktop.",
        ))
        .child(
            h_flex()
                .child(div().w(rems(8.)).child(Label::new("Plugged in")))
                .child(choice("plugged-in", 0)),
        )
        .child(
            h_flex()
                .child(div().w(rems(8.)).child(Label::new("On battery")))
                .child(choice("on-battery", 1)),
        )
        .child(note("With 15% battery left, the laptop may always sleep."))
        .into_any_element()
}

fn backups(preview: &Preview, cx: &App) -> Vec<AnyElement> {
    let nas = match preview.settings.as_str() {
        "backups_nas_folder" => card(cx)
            .child(status_row(
                IconName::Warning,
                Color::Warning,
                "No folder on your NAS yet",
                "Backups are only on your two PCs now.",
            ))
            .child(labeled_field(
                "Folder on the NAS",
                "\\\\NAS\\Backup\\Zed",
                cx,
            ))
            .child(note(
                "Zed uses the sign-in Windows has for your NAS and never keeps that password. \
                 Everyone who can open this folder can read the backups.",
            ))
            .child(buttons([
                main_button("use-folder", "Use this folder"),
                side_button("cancel", "Cancel"),
            ])),
        "backups_nas_off" => card(cx).child(
            status_row(
                IconName::Warning,
                Color::Warning,
                "Can not reach the NAS",
                "Last backup there: yesterday, 09:00. Zed tries again every hour.",
            )
            .child(buttons([
                side_button("try-again", "Try again"),
                side_button("choose-folder", "Choose folder"),
            ])),
        ),
        _ => card(cx).child(
            status_row(
                IconName::Check,
                Color::Success,
                "Your NAS",
                "\\\\NAS\\Backup\\Zed. Last backup: today, 09:00",
            )
            .child(side_button("choose-folder", "Choose folder")),
        ),
    };
    let is_chat = preview.settings == "backups_chat";
    let selected = if is_chat { 3 } else { 0 };
    let rows = [
        ("Release steps", "Note. Today, 09:00"),
        ("Test server", "Note. Yesterday, 09:00"),
        ("Old map ideas", "Note. Sunday, 09:00. Deleted on Monday"),
        ("Simple greeting", "Chat in zed. Sunday, 09:00"),
    ];
    let colors = cx.theme().colors();
    let list = v_flex()
        .w(rems(17.))
        .flex_none()
        .p_2()
        .gap_0p5()
        .border_r_1()
        .border_color(colors.border)
        .children(rows.into_iter().enumerate().map(|(index, (name, time))| {
            v_flex()
                .px_2()
                .py_1()
                .rounded_md()
                .when(index == selected, |this| this.bg(colors.element_selected))
                .child(Label::new(name))
                .child(note(time))
        }));
    let (title, time, old_text) = if is_chat {
        (
            "Simple greeting",
            "Chat in zed. Sunday, 09:00",
            ["You: Hello", "Zed Agent: Hello. What shall we work on?"],
        )
    } else {
        (
            "Release steps",
            "Note. Today, 09:00",
            ["Merge dev into release.", "Install on the desktop first."],
        )
    };
    let old = v_flex()
        .flex_1()
        .min_w_0()
        .p_4()
        .gap_4()
        .child(
            v_flex()
                .child(Headline::new(title).size(HeadlineSize::Small))
                .child(note(time)),
        )
        .child(v_flex().gap_1().children(old_text.map(Label::new)))
        .child(buttons([main_button(
            "restore",
            if is_chat {
                "Restore as new chat"
            } else {
                "Restore"
            },
        )]))
        .when(is_chat, |this| {
            this.child(note(
                "The chat you have now stays as it is. Claude and Codex chats may only come back \
                 as text you can read.",
            ))
        });
    vec![
        v_flex()
            .child(note(
                "Zed backs up your notes, chats and project list every day, on both PCs and on \
                 your NAS. Backups are kept for 30 days.",
            ))
            .child(note(
                "Project code is not in here. It goes through Git, so push what you want to keep.",
            ))
            .into_any_element(),
        nas.into_any_element(),
        h_flex()
            .w_full()
            .items_start()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .child(list)
            .child(old)
            .into_any_element(),
    ]
}

fn voice(cx: &App) -> Vec<AnyElement> {
    let picker = |id: &'static str, value: &'static str| {
        side_button(id, value)
            .end_icon(
                Icon::new(IconName::ChevronDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .into_any_element()
    };
    let switch = |id: &'static str| Switch::new(id, ToggleState::Selected).into_any_element();
    let rows = [
        (
            "Ask before starting a task",
            "Shows the task first. Say yes or no.",
            switch("ask"),
        ),
        (
            "Agent for new tasks",
            "Used when you do not name one.",
            picker("agent", "Same as last time"),
        ),
        (
            "Tell me about tasks",
            "Says when a task is ready or needs you, while you are talking.",
            switch("tell"),
        ),
        ("Spoken answers", "Reads answers aloud.", switch("spoken")),
        (
            "Voice",
            "Which voice you hear.",
            h_flex()
                .gap_2()
                .child(side_button("listen", "Listen"))
                .child(picker("voice", "Voice 7"))
                .into_any_element(),
        ),
        (
            "Microphone",
            "Which microphone Zed uses.",
            picker("microphone", "Windows default"),
        ),
        (
            "Turn off after silence",
            "Also frees the memory.",
            picker("silence", "5 minutes"),
        ),
        (
            "Speech models",
            "617 MB on this PC.",
            side_button("remove-models", "Remove").into_any_element(),
        ),
    ];
    vec![
        v_flex()
            .children(rows.map(|(title, description, control)| {
                h_flex()
                    .py_3()
                    .gap_4()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(title_and_note(title, description))
                    .child(control)
            }))
            .into_any_element(),
    ]
}

pub(crate) fn folder_field(cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(note("Folder on this desktop"))
        .child(field("Documents\\SecondBrain", cx))
}
