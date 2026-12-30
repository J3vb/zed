//! The "My PCs" settings page and the icon of the other PC in the title bar.

mod backups;
mod local_model;
mod parts;
mod power;
pub mod question;
mod runs_on;
mod start_with_windows;
mod stay_awake;

pub use local_model::{
    OtherModel, is_off as is_laptop_model_off, local_model_runs_on, model_pc, other_model,
    short_name, subscription_name,
};
pub use parts::{buttons, card, line, main_button, note, side_button, working_color};
pub use runs_on::{confirm_closing, project_badge, when_off};

use agent_ui::thread_metadata_store::ThreadMetadata;
use futures::StreamExt as _;
use gpui::{
    AnyElement, App, Entity, PathPromptOptions, ScrollHandle, SharedString, Task, TaskExt as _,
    Window, prelude::*,
};
use pc_backup::PcBackup;
use pc_link::{FoundPc, Pairing, PairingCode, PcKind, PcLink, PcLinkEvent, Role, Status};
use pc_sync::{PcSync, ProjectState, SyncStatus};
use ui::{Callout, Severity, Switch, ToggleState, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::MultiWorkspace;

use backups::BackupsView;
use parts::{inset, status_row, title_and_note};

/// For `zed_actions::OpenSettingsAt`.
pub const SETTINGS_PATH: &str = "my_pcs";

pub fn init(cx: &mut App) {
    let Some(link) = PcLink::global(cx) else {
        return;
    };
    cx.observe(&link, |_, cx| cx.refresh_windows()).detach();
    runs_on::init(cx);
    stay_awake::init(&link, cx);
    local_model::init(&link, cx);
    if let Some(sync) = PcSync::global(cx) {
        cx.observe(&sync, |_, cx| cx.refresh_windows()).detach();
    }
    if let Some(backup) = PcBackup::global(cx) {
        cx.observe(&backup, |_, cx| cx.refresh_windows()).detach();
    }
    cx.subscribe(&link, |link, event, cx| match event {
        // Only pop up for the first PC, so nobody else in the network can keep
        // opening windows here.
        PcLinkEvent::Asked if link.read(cx).paired_pc().is_none() => open_my_pcs(cx),
        // After a restart the client can only find the server when Zed is open there.
        PcLinkEvent::RoleChanged => {
            start_with_windows::set(link.read(cx).is_server()).log_err();
        }
        _ => {}
    })
    .detach();
}

fn open_my_pcs(cx: &mut App) {
    open_in_main_window(open_action(), cx);
}

fn open_in_main_window(action: Box<dyn gpui::Action>, cx: &mut App) {
    let Some(window) = cx
        .active_window()
        .into_iter()
        .chain(cx.windows())
        .find_map(|window| window.downcast::<MultiWorkspace>())
    else {
        return;
    };
    window
        .update(cx, |_, window, cx| {
            window.activate_window();
            window.dispatch_action(action, cx);
        })
        .log_err();
}

fn open_action() -> Box<dyn gpui::Action> {
    Box::new(zed_actions::OpenSettingsAt {
        path: SETTINGS_PATH.to_string(),
        target: None,
    })
}

fn icon(kind: PcKind) -> IconName {
    match kind {
        PcKind::Laptop => IconName::Laptop,
        PcKind::Desktop => IconName::Screen,
    }
}

/// The other PC, at the far right of the title bar.
pub fn title_bar_button(cx: &App) -> Option<impl IntoElement> {
    let link = PcLink::global(cx)?.read(cx);
    let other = link.paired_pc()?.kind;
    let (icon, color, state, meta) = match link.status() {
        Status::NotPaired => return None,
        Status::Connected => {
            let icon = match other {
                PcKind::Laptop => IconName::LaptopCheck,
                PcKind::Desktop => IconName::ScreenCheck,
            };
            let meta = match sync_status(cx) {
                SyncStatus::Syncing { left: 1 } => "1 thing to sync".into(),
                SyncStatus::Syncing { left } => format!("{left} things to sync").into(),
                SyncStatus::Problems => "Some things did not sync. Click to see them".into(),
                SyncStatus::Waiting | SyncStatus::UpToDate => {
                    SharedString::from("Everything synced. Home network, encrypted")
                }
            };
            (icon, Color::Success, "connected", meta)
        }
        Status::DifferentVersions { .. } => (
            icon(other),
            Color::Warning,
            "connected",
            "Waiting for the update".into(),
        ),
        status => {
            let (icon, color) = match other {
                PcKind::Laptop => (IconName::LaptopOff, Color::Warning),
                PcKind::Desktop => (IconName::ScreenOff, Color::Muted),
            };
            let state = if status == Status::Off {
                "off"
            } else {
                "not found"
            };
            let meta = match PcSync::global(cx).map_or(0, |sync| sync.read(cx).chats_to_sync()) {
                0 => "Connects by itself when it is on".into(),
                1 => "1 chat to sync when it is on".into(),
                count => format!("{count} chats to sync when it is on").into(),
            };
            (icon, color, state, meta)
        }
    };
    let title = SharedString::from(format!("{} {state}", other.label()));
    Some(
        IconButton::new("other-pc", icon)
            .icon_size(IconSize::Medium)
            .icon_color(color)
            .tooltip(move |_, cx| Tooltip::with_meta(title.clone(), None, meta.clone(), cx))
            .on_click(|_, window, cx| window.dispatch_action(open_action(), cx)),
    )
}

fn sync_status(cx: &App) -> SyncStatus {
    PcSync::global(cx).map_or(SyncStatus::Waiting, |sync| sync.read(cx).status(cx))
}

/// Whether the agent of a chat is busy on the other PC.
pub fn works_there(chat: &ThreadMetadata, cx: &App) -> bool {
    let (Some(sync), Some(session)) = (PcSync::global(cx), &chat.session_id) else {
        return false;
    };
    sync.read(cx).works_there(chat.agent_id.as_ref(), session)
}

/// Where a chat runs, for in the list of chats. `None` without another PC.
pub fn thread_line(
    chat: &ThreadMetadata,
    is_running: bool,
    time: &str,
    cx: &App,
) -> Option<(SharedString, Color)> {
    let sync = PcSync::global(cx)?.read(cx);
    let link = PcLink::global(cx)?.read(cx);
    link.paired_pc()?;
    let place = sync.place(chat.agent_id.as_ref(), chat.session_id.as_ref()?)?;
    if is_running && link.status().is_connected() {
        let line = format!("Working on the {}", place.lowercase());
        return Some((line.into(), working_color(cx)));
    }
    let place = place.label();
    let is_synced = sync.is_synced(chat.agent_id.as_ref(), chat.session_id.as_ref()?);
    // While they are connected it only takes a few seconds.
    Some(if is_synced || link.status().is_connected() {
        (format!("{place}, {time}").into(), Color::Muted)
    } else {
        (format!("{place}, not synced yet").into(), Color::Warning)
    })
}

pub fn settings_page(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let backups: OpenBackups = window.use_keyed_state("my-pcs-backups", cx, |_, _| None);
    let link = PcLink::global(cx);
    let is_paired = link
        .as_ref()
        .is_some_and(|link| link.read(cx).paired_pc().is_some());
    let open = backups.read(cx).clone().filter(|_| is_paired);
    let (heading, content) = match (open, link) {
        (Some(view), _) => {
            let scroll = scroll.clone();
            let heading = h_flex()
                .gap_2()
                .child(
                    IconButton::new("close-backups", IconName::ArrowLeft)
                        .tooltip(Tooltip::text("Back to My PCs"))
                        .on_click(move |_, _, cx| {
                            scroll.set_offset(Default::default());
                            backups.update(cx, |open, cx| {
                                *open = None;
                                cx.notify();
                            });
                        }),
                )
                .child(Headline::new("Backups").size(HeadlineSize::Large));
            (heading, vec![view.into_any_element()])
        }
        (None, link) => (
            h_flex().child(Headline::new("My PCs").size(HeadlineSize::Large)),
            link.map(|link| content(&link, &backups, scroll, window, cx))
                .unwrap_or_default(),
        ),
    };
    v_flex()
        .id("my-pcs-page")
        // Takes the focus when the page opens. Without it the focus can go on to the
        // editor behind the settings, which closes them.
        .tab_index(0)
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .gap_4()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(heading)
        .children(content)
        .into_any_element()
}

type OpenBackups = Entity<Option<Entity<BackupsView>>>;

fn content(
    link_entity: &Entity<PcLink>,
    backups: &OpenBackups,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let link = link_entity.read(cx);
    let pairing = link.pairing().cloned();
    let is_paired = link.paired_pc().is_some();
    let role = link.role();
    let mut content = Vec::new();
    if let Some(problem) = link.problem() {
        content.push(
            Callout::new()
                .severity(Severity::Warning)
                .icon(IconName::Warning)
                .title("That did not work")
                .description(problem.clone())
                .into_any_element(),
        );
    }
    let has_question = pairing.is_some();
    if let Some(pairing) = pairing {
        content.push(pairing_card(link_entity, pairing, cx));
    }
    if is_paired {
        content.extend(paired(link_entity, backups, scroll, window, cx));
    } else if !has_question {
        content.push(choose_role_card(link_entity, role, cx));
        content.extend(match role {
            Some(Role::Server) => waiting_card(link_entity, cx),
            Some(Role::Client) => Some(search_card(link_entity, window, cx)),
            None => None,
        });
    }
    content
}

fn role_icon(role: Role) -> IconName {
    match role {
        Role::Server => IconName::Server,
        Role::Client => IconName::Link,
    }
}

fn choose_role_card(link: &Entity<PcLink>, selected: Option<Role>, cx: &App) -> AnyElement {
    let choice = |role: Role, description: &'static str| {
        let is_selected = selected == Some(role);
        let link = link.clone();
        let colors = cx.theme().colors();
        h_flex()
            .id(role.label())
            .w_full()
            .px_2()
            .py_1p5()
            .gap_3()
            .rounded_md()
            .border_1()
            .map(|this| {
                if is_selected {
                    this.border_color(colors.border_focused)
                        .bg(colors.element_selected)
                } else {
                    this.border_color(colors.border)
                        .hover(|style| style.bg(colors.element_hover))
                }
            })
            .cursor_pointer()
            .child(Icon::new(role_icon(role)))
            .child(title_and_note(role.label(), description))
            .when(is_selected, |this| {
                this.child(
                    Icon::new(IconName::Check)
                        .size(IconSize::Small)
                        .color(Color::Accent),
                )
            })
            .on_click(move |_, _, cx| link.update(cx, |link, cx| link.set_role(role, cx)))
    };
    card(cx)
        .child(title_and_note(
            "What is this PC?",
            "One PC is the server, the other one the client. You can switch them later.",
        ))
        .child(
            v_flex()
                .gap_2()
                .child(choice(
                    Role::Server,
                    "Keeps the main copy of your projects, threads and notes. Best for the PC \
                     that is on the most.",
                ))
                .child(choice(
                    Role::Client,
                    "Connects to the server. Has a copy too, so it works on when the server is \
                     off.",
                )),
        )
        .into_any_element()
}

fn waiting_card(link: &Entity<PcLink>, cx: &App) -> Option<AnyElement> {
    if link.read(cx).problem().is_some() {
        return None;
    }
    Some(
        card(cx)
            .child(status_row(
                IconName::Check,
                Color::Success,
                "Your other PC can find this one now",
                "On the other PC, open Settings, Network, My PCs and choose Client.",
            ))
            .child(note(
                "Windows may ask once if Zed may use your network. Allow it for private networks.",
            ))
            .into_any_element(),
    )
}

/// Only searches while the page shows it.
struct Search {
    found: Option<Vec<FoundPc>>,
    _task: Task<()>,
}

impl Search {
    fn new(link: &Entity<PcLink>, cx: &mut Context<Self>) -> Self {
        let mut results = link.read(cx).search(cx);
        Self {
            found: None,
            _task: cx.spawn(async move |this, cx| {
                while let Some(found) = results.next().await {
                    let result = this.update(cx, |this, cx| {
                        if this.found.as_ref() != Some(&found) {
                            this.found = Some(found);
                            cx.notify();
                        }
                    });
                    if result.is_err() {
                        return;
                    }
                }
            }),
        }
    }
}

fn search_card(link: &Entity<PcLink>, window: &mut Window, cx: &mut App) -> AnyElement {
    let search = window.use_keyed_state("my-pcs-search", cx, |_, cx| Search::new(link, cx));
    let found = search.read(cx).found.clone();
    let is_searching = found.is_none();
    let found = found.unwrap_or_default();
    let (title, description) = if is_searching {
        ("Looking for the server", "This takes a few seconds.")
    } else if found.is_empty() {
        (
            "No server found yet",
            "On the other PC, open Settings, Network, My PCs and choose Server. Zed keeps looking.",
        )
    } else {
        ("Found on your home network", "You only connect once.")
    };
    card(cx)
        .child(title_and_note(title, description))
        .children(found.into_iter().map(|pc| {
            let problem = {
                let link = link.read(cx);
                (link.this_pc() == pc.kind).then(|| link.same_kind_problem(&pc.name))
            };
            h_flex()
                .p_3()
                .gap_3()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().colors().border)
                .bg(cx.theme().colors().editor_background)
                .child(Icon::new(icon(pc.kind)))
                .child(title_and_note(
                    pc.name.clone(),
                    problem
                        .clone()
                        .unwrap_or_else(|| format!("{}, ready to connect", pc.kind.label()).into()),
                ))
                .child(
                    main_button(SharedString::from(format!("connect-{}", pc.id)), "Connect")
                        .disabled(problem.is_some())
                        .on_click({
                            let link = link.clone();
                            move |_, _, cx| {
                                link.update(cx, |link, cx| link.pair(pc.clone(), cx));
                            }
                        }),
                )
        }))
        .into_any_element()
}

fn pairing_card(link: &Entity<PcLink>, pairing: Pairing, cx: &App) -> AnyElement {
    let answer = |id, label, is_allowed| {
        let button = if is_allowed {
            main_button(id, label)
        } else {
            side_button(id, label)
        };
        let link = link.clone();
        button.on_click(move |_, _, cx| {
            link.update(cx, |link, cx| link.answer_pairing(is_allowed, cx));
        })
    };
    let cancel = side_button("cancel", "Cancel").on_click({
        let link = link.clone();
        move |_, _, cx| link.update(cx, |link, cx| link.cancel_pairing(cx))
    });
    match pairing {
        Pairing::Connecting { name } => card(cx)
            .child(title_and_note(
                format!("Connecting to {name}"),
                "This takes a few seconds.",
            ))
            .child(buttons([cancel])),
        Pairing::WaitingForAllow { name, code } => card(cx)
            .child(title_and_note(
                format!("Click Allow on {name}"),
                "Check that it shows the same code.",
            ))
            .child(code_field(&code, cx))
            .child(buttons([cancel]))
            .child(note(
                "After this it connects by itself, also after a restart.",
            )),
        Pairing::Asked { name, kind, code } => {
            let replaced = link.read(cx).paired_pc().map(|pc| pc.name.clone());
            card(cx)
                .child(title_and_note(
                    format!("{name} wants to connect"),
                    format!("Is this the same code as on your {}?", kind.lowercase()),
                ))
                .child(code_field(&code, cx))
                .child(buttons([
                    answer("allow", "Allow", true),
                    answer("deny", "Do not allow", false),
                ]))
                .child(note(match replaced {
                    Some(replaced) if replaced != name.as_ref() => {
                        format!("It takes the place of {replaced}.")
                    }
                    _ => "Zed asks this only once.".into(),
                }))
        }
    }
    .into_any_element()
}

fn code_field(code: &PairingCode, cx: &App) -> Div {
    let code = code.as_str();
    let code = match code.split_at_checked(3) {
        Some((left, right)) => format!("{left} {right}"),
        None => code.to_string(),
    };
    inset(cx)
        .py_4()
        .items_center()
        .child(div().text_size(rems(2.)).font_buffer(cx).child(code))
}

fn paired(
    link_entity: &Entity<PcLink>,
    backups: &OpenBackups,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let roles = roles_card(link_entity, window, cx);
    let link = link_entity.read(cx);
    let Some(other) = link.paired_pc() else {
        return Vec::new();
    };
    let status = link.status();
    let mut content = Vec::new();
    if let Status::DifferentVersions { this_pc_is_older } = status {
        let callout = Callout::new().severity(Severity::Warning);
        content.push(
            if this_pc_is_older {
                callout
                    .icon(IconName::Download)
                    .title("Update Zed on this PC")
                    .description(format!(
                        "The {} has a newer version. Syncing goes on after the update.",
                        other.kind.lowercase()
                    ))
                    .actions_slot(
                        main_button("update", "Update now").on_click(|_, window, cx| {
                            auto_update::check(&auto_update::Check, window, cx)
                        }),
                    )
            } else {
                callout
                    .icon(IconName::Warning)
                    .title(format!(
                        "The {} has an older version",
                        other.kind.lowercase()
                    ))
                    .description(format!(
                        "Update Zed on the {}. Syncing goes on after the update.",
                        other.kind.lowercase()
                    ))
            }
            .into_any_element(),
        );
    }

    let (state, state_color) = match status {
        Status::NotPaired | Status::NotFound => ("Not found. Zed keeps looking.", Color::Warning),
        Status::Off => ("Off. Reconnects by itself.", Color::Warning),
        Status::Connected | Status::DifferentVersions { .. } => {
            ("Connected. Reconnects by itself.", Color::Success)
        }
    };
    content.push(
        card(cx)
            .child(
                h_flex()
                    .gap_3()
                    .child(Icon::new(icon(other.kind)).color(state_color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(other.name.clone()))
                            .child(Label::new(state).size(LabelSize::Small).color(state_color)),
                    )
                    .child(side_button("remove", "Remove").on_click({
                        let link = link_entity.clone();
                        move |_, _, cx| link.update(cx, |link, cx| link.remove_paired_pc(cx))
                    })),
            )
            .child(line(cx))
            .child(sync_row(other.kind, status, cx))
            .children(local_model::status(status.is_connected(), cx))
            .children(notes_row(cx))
            .child(status_row(
                IconName::Lock,
                Color::Muted,
                "Home network only",
                "Encrypted. Away from home it waits.",
            ))
            .child(note(if link.is_server() {
                "Starts with Zed. No approval needed for this PC."
            } else {
                "Starts with Zed. Finds the server by itself."
            }))
            .child(note("Code goes through Git: push here, pull there."))
            .into_any_element(),
    );
    content.extend(roles);
    content.extend(problems_card(cx));
    content.extend(notes_card(backups, scroll, cx));
    content.extend(projects_card(cx));
    if link_entity.read(cx).is_server() {
        content.extend(stay_awake::stay_awake_card(cx));
        content.extend(start_card(cx));
    }
    content
}

/// Which PC is the server, and the question before that changes.
fn roles_card(link: &Entity<PcLink>, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let is_asking = window.use_keyed_state("my-pcs-switch-roles", cx, |_, _| false);
    let (role, this_pc, other, status) = {
        let link = link.read(cx);
        (
            link.role()?,
            link.this_pc(),
            link.paired_pc()?.clone(),
            link.status(),
        )
    };
    let describe = |role| match role {
        Role::Server => "Server. Keeps the main copy.",
        Role::Client => "Client. Has a copy, and connects to the server.",
    };
    let set_asking = |asking: bool| {
        let is_asking = is_asking.clone();
        move |cx: &mut App| {
            is_asking.update(cx, |is_asking, cx| {
                *is_asking = asking;
                cx.notify();
            })
        }
    };
    let must_update = matches!(status, Status::DifferentVersions { .. });
    let content = card(cx)
        .child(status_row(
            icon(this_pc),
            Color::Muted,
            "This PC",
            describe(role),
        ))
        .child(status_row(
            icon(other.kind),
            Color::Muted,
            other.name.clone(),
            describe(role.other()),
        ))
        .when(status != Status::Connected && !must_update, |this| {
            this.child(note(format!(
                "Is {} on, but does it not connect? Check there that it is the {}.",
                other.name,
                role.other().lowercase()
            )))
        })
        .child(line(cx));
    if !*is_asking.read(cx) || must_update {
        let ask = set_asking(true);
        return Some(
            content
                .child(
                    h_flex()
                        .child(title_and_note(
                            format!("Make this PC the {}", role.other().lowercase()),
                            if must_update {
                                "First update Zed, so both PCs have the same version."
                            } else {
                                "The PCs switch roles. Nothing is lost."
                            },
                        ))
                        .child(
                            side_button("switch-roles", "Switch")
                                .disabled(must_update)
                                .on_click(move |_, _, cx| ask(cx)),
                        ),
                )
                .into_any_element(),
        );
    }
    let (stop, cancel) = (set_asking(false), set_asking(false));
    let link = link.clone();
    let explanation = if status == Status::Connected {
        format!(
            "{} becomes the {}. Both PCs keep everything they have, and connect again in a few \
             seconds.",
            other.name,
            role.lowercase()
        )
    } else {
        format!(
            "{} is not connected, so it does not switch by itself. Do this there too, or the PCs \
             can not find each other.",
            other.name
        )
    };
    Some(
        content
            .child(title_and_note(
                format!("Make this PC the {}?", role.other().lowercase()),
                explanation,
            ))
            .child(buttons([
                main_button("switch-roles-now", "Switch now").on_click(move |_, _, cx| {
                    stop(cx);
                    link.update(cx, |link, cx| link.switch_roles(cx));
                }),
                side_button("cancel-switch", "Cancel").on_click(move |_, _, cx| cancel(cx)),
            ]))
            .child(note(
                "Windows may ask on the new server if Zed may use your network. Allow it for \
                 private networks.",
            ))
            .into_any_element(),
    )
}

fn start_card(cx: &App) -> Option<AnyElement> {
    if !start_with_windows::IS_SUPPORTED {
        return None;
    }
    let state = ToggleState::from(start_with_windows::is_on());
    Some(
        card(cx)
            .child(
                h_flex()
                    .child(title_and_note(
                        "Open Zed when Windows starts",
                        "So your other PC finds this one after a restart.",
                    ))
                    .child(
                        Switch::new("open-with-windows", state).on_click(|state, _, cx| {
                            start_with_windows::set(*state == ToggleState::Selected).log_err();
                            cx.refresh_windows();
                        }),
                    ),
            )
            .into_any_element(),
    )
}

fn notes_icon(is_good: bool) -> (IconName, Color) {
    if is_good {
        (IconName::Check, Color::Success)
    } else {
        (IconName::Clock, Color::Warning)
    }
}

fn notes_row(cx: &App) -> Option<Div> {
    let notes = second_brain_ui::notes_on_pcs(cx)?;
    let (icon, color) = notes_icon(notes.is_good);
    Some(
        status_row(icon, color, "Second Brain", notes.summary).child(
            side_button("open-notes", "Open notes").on_click(|_, _, cx| {
                open_in_main_window(Box::new(second_brain_ui::OpenSecondBrain), cx);
            }),
        ),
    )
}

fn backups_row(backups: &OpenBackups, scroll: &ScrollHandle, cx: &App) -> Option<Div> {
    let (text, is_good) = backups::summary(cx)?;
    let color = if is_good {
        Color::Success
    } else {
        Color::Warning
    };
    let (backups, scroll) = (backups.clone(), scroll.clone());
    Some(status_row(IconName::Archive, color, "Backups", text).child(
        side_button("open-backups", "Open backups").on_click(move |_, _, cx| {
            scroll.set_offset(Default::default());
            backups.update(cx, |open, cx| {
                *open =
                    PcBackup::global(cx).map(|backup| cx.new(|cx| BackupsView::new(backup, cx)));
                cx.notify();
            });
        }),
    ))
}

fn notes_card(backups: &OpenBackups, scroll: &ScrollHandle, cx: &App) -> Option<AnyElement> {
    let notes = second_brain_ui::notes_on_pcs(cx)?;
    let (_, color) = notes_icon(notes.is_good);
    Some(
        card(cx)
            .child(Label::new("Where your notes are"))
            .child(status_row(IconName::Laptop, color, "Laptop", notes.laptop))
            .child(status_row(
                IconName::Screen,
                color,
                "Desktop",
                notes.desktop,
            ))
            .children(backups_row(backups, scroll, cx))
            .into_any_element(),
    )
}

fn sync_row(other: PcKind, link_status: Status, cx: &App) -> Div {
    let sync_status = sync_status(cx);
    let (icon, color) = match (&sync_status, link_status) {
        (SyncStatus::UpToDate, _) => (IconName::Check, Color::Success),
        (SyncStatus::Syncing { .. }, _) => (IconName::ArrowCircle, Color::Muted),
        _ => (IconName::Clock, Color::Warning),
    };
    let text = match (sync_status, link_status) {
        (SyncStatus::UpToDate, _) => "Up to date".into(),
        (SyncStatus::Syncing { left }, _) => format!("Syncing, {left} to go"),
        (SyncStatus::Problems, _) => "Not everything came over".into(),
        (SyncStatus::Waiting, Status::DifferentVersions { .. }) => "Waiting for the update".into(),
        (SyncStatus::Waiting, _) => format!("Waiting for the {}", other.lowercase()),
    };
    status_row(icon, color, "Projects and threads", text)
}

fn problems_card(cx: &App) -> Option<AnyElement> {
    let problems = PcSync::global(cx)?.read(cx).problems(cx);
    if problems.is_empty() {
        return None;
    }
    Some(
        card(cx)
            .child(title_and_note(
                "Did not come over",
                "Zed tries again the next time that the PCs connect.",
            ))
            .children(problems.into_iter().map(|problem| {
                status_row(
                    IconName::Warning,
                    Color::Warning,
                    problem.name,
                    problem.reason,
                )
            }))
            .into_any_element(),
    )
}

fn projects_card(cx: &App) -> Option<AnyElement> {
    let sync = PcSync::global(cx)?;
    let folder = sync.read(cx).projects_folder();
    let projects = sync.read(cx).projects();
    let change = side_button("change-projects-folder", "Change").on_click(move |_, window, cx| {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        let sync = sync.clone();
        window
            .spawn(cx, async move |cx| {
                if let Some(folder) = chosen.await??.and_then(|paths| paths.into_iter().next()) {
                    sync.update(cx, |sync, cx| sync.set_projects_folder(folder, cx));
                }
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    });
    Some(
        card(cx)
            .child(title_and_note(
                "Your projects",
                "The same project is one item in your list, with the threads of both PCs. Files \
                 and branches stay as they are on each PC.",
            ))
            .when(!projects.is_empty(), |this| {
                this.child(inset(cx).children(projects.into_iter().map(|project| {
                    let (text, color) = match project.state {
                        ProjectState::Shared => {
                            ("Threads sync, code goes through Git", Color::Muted)
                        }
                        ProjectState::Getting => ("Getting it from Git", Color::Muted),
                        ProjectState::NoGitAddress => (
                            "No Git remote yet. Threads sync, files do not.",
                            Color::Warning,
                        ),
                    };
                    h_flex()
                        .gap_3()
                        .child(
                            Icon::new(IconName::Folder)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(
                            div()
                                .w(rems(10.))
                                .child(Label::new(project.name).truncate()),
                        )
                        .child(div().flex_1().min_w_0().child(note(text).color(color)))
                })))
            })
            .child(
                h_flex()
                    .child(title_and_note(
                        "Folder for projects from the other PC",
                        folder.display().to_string(),
                    ))
                    .child(change),
            )
            .into_any_element(),
    )
}
