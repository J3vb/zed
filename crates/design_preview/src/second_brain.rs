use gpui::{AnyElement, App, SharedString, prelude::*};
use ui::{ButtonLike, Callout, Indicator, Severity, prelude::*};

use crate::{
    Connection, Pc, SETTINGS_PATH,
    my_pcs::folder_field,
    names,
    parts::{buttons, card, main_button, note, side_button, status_row},
    preview,
};

struct SampleNote {
    title: &'static str,
    group: &'static str,
    changed_on: &'static str,
    time: &'static str,
}

const NOTES: [SampleNote; 6] = [
    SampleNote {
        title: "Release steps",
        group: "zed",
        changed_on: "laptop",
        time: "today 14:10",
    },
    SampleNote {
        title: "Release steps (laptop)",
        group: "zed",
        changed_on: "laptop",
        time: "today 14:10",
    },
    SampleNote {
        title: "Release steps (desktop)",
        group: "zed",
        changed_on: "desktop",
        time: "today 14:25",
    },
    SampleNote {
        title: "Voice chat ideas",
        group: "zed",
        changed_on: "desktop",
        time: "today 11:32",
    },
    SampleNote {
        title: "Test server",
        group: names::GAME_PROJECT,
        changed_on: "desktop",
        time: "yesterday",
    },
    SampleNote {
        title: "How I like answers",
        group: "Shared",
        changed_on: "laptop",
        time: "Sunday",
    },
];

fn sample(title: &str) -> Option<&'static SampleNote> {
    NOTES.iter().find(|note| note.title == title)
}

/// Takes the place of the Git sync status in the header.
pub fn second_brain_status(cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    let other = preview.pc.other().lowercase();
    let (color, label) = match (preview.second_brain.as_str(), preview.connection) {
        ("move_laptop" | "move_laptop_no_github" | "move_desktop", _) => {
            (Color::Muted, "Not set up on this PC yet".to_string())
        }
        ("syncing", _) => (Color::Accent, "Syncing…".to_string()),
        ("conflict", _) => (Color::Warning, "1 note changed on both PCs".to_string()),
        ("password", _) => (Color::Error, "1 note not synced".to_string()),
        (_, Connection::Connected) => (Color::Success, "On both PCs".to_string()),
        _ => (Color::Warning, format!("1 change waiting for the {other}")),
    };
    Some(
        ButtonLike::new("second-brain-status")
            .child(
                h_flex()
                    .gap_1p5()
                    .child(Indicator::dot().color(color))
                    .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
            )
            .on_click(|_, window, cx| {
                let action = zed_actions::OpenSettingsAt {
                    path: SETTINGS_PATH.to_string(),
                    target: None,
                };
                window.dispatch_action(Box::new(action), cx);
            })
            .into_any_element(),
    )
}

pub fn note_group(name: SharedString, cx: &App) -> SharedString {
    if preview(cx).is_some() && name == "Shared by all projects" {
        "Shared".into()
    } else {
        name
    }
}

/// The line below a note in the list.
pub fn note_line(title: &str, cx: &App) -> Option<(SharedString, Color)> {
    let preview = preview(cx)?;
    let state = match (preview.second_brain.as_str(), title) {
        ("conflict", "Release steps") => Some("Changed on both PCs"),
        ("password", "Test server") => Some("Not synced"),
        (_, "Voice chat ideas") if preview.connection != Connection::Connected => {
            Some("Waiting to sync")
        }
        _ => None,
    };
    if let Some(state) = state {
        return Some((state.into(), Color::Warning));
    }
    let note = sample(title)?;
    let place = if note.changed_on == "laptop" {
        "Laptop"
    } else {
        "Desktop"
    };
    Some((format!("{place}, {}", note.time).into(), Color::Muted))
}

pub fn note_subtitle(title: &str, cx: &App) -> Option<SharedString> {
    preview(cx)?;
    let note = sample(title)?;
    Some(
        format!(
            "{}, last changed on the {}, {}",
            note.group, note.changed_on, note.time
        )
        .into(),
    )
}

/// Between the header and the notes.
pub fn second_brain_banner(selected_title: Option<&str>, cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    let other = preview.pc.other();
    let callout = Callout::new().severity(Severity::Warning);
    let callout = match (preview.second_brain.as_str(), preview.connection) {
        ("password", _) if selected_title == Some("Test server") => callout
            .icon(IconName::Warning)
            .title("This note is not synced")
            .description(
                "Line 2 looks like a password or key, and agents can read your notes. This note \
                 stays on this PC.",
            )
            .actions_slot(
                h_flex()
                    .gap_1()
                    .child(side_button("no-secret", "It is not a secret"))
                    .child(side_button("remove-line", "Remove line 2")),
            ),
        ("kept_both" | "chosen", _) => Callout::new()
            .severity(Severity::Success)
            .icon(IconName::Check)
            .title("Your choice is saved on both PCs")
            .description(if preview.second_brain == "kept_both" {
                "Both versions are now separate notes."
            } else {
                "The other version stays available for 30 days."
            })
            .actions_slot(side_button("undo", "Undo")),
        (_, Connection::Off) => callout
            .icon(IconName::LaptopOff)
            .title(format!("{} is off", other.label()))
            .description(format!(
                "You can keep writing. Your changes go to the {} when it is on again.",
                other.lowercase()
            )),
        (_, Connection::NotFound) => callout
            .icon(IconName::LaptopOff)
            .title(format!("Can not find the {}", other.lowercase()))
            .description(
                "Your notes are saved on this PC. Check that both PCs are on the same network.",
            )
            .actions_slot(side_button("try-again", "Try again")),
        _ => return None,
    };
    Some(callout.into_any_element())
}

/// Takes the place of the selected note.
pub fn second_brain_note(selected_title: Option<&str>, cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    if preview.second_brain != "conflict" || selected_title != Some("Release steps") {
        return None;
    }
    let version = |pc: Pc, time: &'static str, last_line: &'static str| {
        card(cx)
            .flex_1()
            .min_w_0()
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(pc.icon()).size(IconSize::Small))
                    .child(div().flex_1().child(Label::new(pc.label())))
                    .child(note(time)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(Label::new("Merge dev into release."))
                    .child(Label::new("Wait until the tests are green."))
                    .child(
                        div()
                            .mx_neg_1()
                            .px_1()
                            .rounded_sm()
                            .bg(cx.theme().status().warning.opacity(0.15))
                            .child(Label::new(last_line)),
                    ),
            )
            .child(h_flex().child(main_button(
                pc.label(),
                format!("Use {} version", pc.lowercase()),
            )))
    };
    Some(
        v_flex()
            .w_full()
            .max_w(rems(48.))
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Headline::new("Release steps changed on both PCs")
                            .size(HeadlineSize::Large),
                    )
                    .child(note(
                        "Nothing is lost. Choose what to use. The other version stays available \
                         for 30 days.",
                    )),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(version(
                        Pc::Laptop,
                        "Today, 14:10",
                        "Install on the laptop first.",
                    ))
                    .child(version(
                        Pc::Desktop,
                        "Today, 14:25",
                        "Install on the desktop first.",
                    )),
            )
            .child(buttons([
                side_button("compare", "Compare and combine"),
                side_button("keep-both", "Keep both"),
            ]))
            .into_any_element(),
    )
}

/// Moving the notes over, once per PC. Takes the place of the whole page.
pub fn second_brain_page(cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    let row =
        |icon, color, title: &'static str, text: &'static str| status_row(icon, color, title, text);
    let settings = row(
        IconName::Settings,
        Color::Muted,
        "Settings are not synced",
        "Each PC keeps the settings it has now.",
    );
    let on_laptop = row(
        IconName::Laptop,
        Color::Muted,
        "4 notes on this laptop",
        "They stay in Documents\\SecondBrain. A backup is made first.",
    );
    let nothing_deleted = note("Nothing on GitHub is deleted. Your old copy stays there.");
    let laptop_title = "Your laptop keeps your Second Brain";
    let laptop_text =
        "From now on your notes go directly between your PCs. They no longer go through GitHub.";
    let (title, text, content) = match preview.second_brain.as_str() {
        "move_laptop" => (
            laptop_title,
            laptop_text,
            v_flex()
                .gap_6()
                .child(
                    card(cx)
                        .child(on_laptop)
                        .child(row(
                            IconName::Github,
                            Color::Muted,
                            "Last check on GitHub",
                            "Notes that are only there are added. After that, Zed stops using \
                             GitHub.",
                        ))
                        .child(settings),
                )
                .child(nothing_deleted)
                .child(buttons([main_button("start", "Start")])),
        ),
        "move_laptop_no_github" => (
            laptop_title,
            laptop_text,
            v_flex()
                .gap_6()
                .child(
                    card(cx)
                        .child(on_laptop)
                        .child(row(
                            IconName::Warning,
                            Color::Warning,
                            "Can not reach GitHub",
                            "Notes that are only there would be missing. Your notes on this \
                             laptop are safe.",
                        ))
                        .child(settings),
                )
                .child(nothing_deleted)
                .child(buttons([
                    main_button("try-again", "Try again"),
                    side_button("without", "Continue without GitHub"),
                ])),
        ),
        "move_desktop" => (
            "Get your Second Brain on this desktop",
            "The notes come directly from {laptop}. This desktop keeps a copy, so you can \
             work when the laptop is off.",
            v_flex()
                .gap_6()
                .child(folder_field(cx))
                .child(
                    card(cx)
                        .child(row(
                            IconName::Laptop,
                            Color::Muted,
                            "4 notes on the laptop",
                            "They are copied to this desktop.",
                        ))
                        .child(row(
                            IconName::Screen,
                            Color::Muted,
                            "1 note only on this desktop",
                            "It is added to the laptop. Nothing is overwritten.",
                        )),
                )
                .child(buttons([main_button("get-notes", "Get my notes")])),
        ),
        _ => return None,
    };
    Some(
        v_flex()
            .w_full()
            .max_w(rems(42.))
            .px_8()
            .py_8()
            .gap_6()
            .child(
                v_flex()
                    .gap_1()
                    .child(Headline::new(title).size(HeadlineSize::Large))
                    .child(Label::new(text.replace("{laptop}", names::LAPTOP)).color(Color::Muted)),
            )
            .child(content)
            .into_any_element(),
    )
}
