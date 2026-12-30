//! What the page shows about the other PC.

use anyhow::Result;
use gpui::{AnyElement, App, Context, Div, ElementId, Task, Window, prelude::*};
use pc_link::{PcLink, Status};
use second_brain::note_sync::{
    Choice, ComparedLine, ConflictTexts, FirstLook, HeldNote, Pc, VersionToCompare,
};
use ui::{ButtonLike, Callout, Indicator, Severity, TintColor, prelude::*};
use util::paths::PathExt as _;

use crate::{
    note_editor::{Draft, NoteTarget},
    notes_tab::relative_time,
    pc_notes::{self, MoveOutcome, OtherPc, changes, held_reason, notes, other_pc},
    second_brain_page::SecondBrainPage,
};

/// Moving the notes from Git to the connection between the PCs.
pub(crate) struct Moving {
    pub(crate) look: ServerLook,
    pub(crate) is_busy: bool,
    pub(crate) github_failed: bool,
    pub(crate) look_task: Task<()>,
}

impl Default for Moving {
    fn default() -> Self {
        Self {
            look: ServerLook::Looking,
            is_busy: false,
            github_failed: false,
            look_task: Task::ready(()),
        }
    }
}

pub(crate) enum ServerLook {
    Looking,
    NotSetUp,
    Found(FirstLook),
    Failed(SharedString),
}

fn card(cx: &App) -> Div {
    let colors = cx.theme().colors();
    v_flex()
        .w_full()
        .p_4()
        .gap_4()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.elevated_surface_background)
}

fn note(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

fn status_row(
    icon: IconName,
    color: Color,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
) -> Div {
    h_flex()
        .gap_3()
        .child(Icon::new(icon).size(IconSize::Small).color(color))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(title))
                .child(note(text)),
        )
}

fn main_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Tinted(TintColor::Accent))
}

fn side_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Outlined)
}

fn pc_icon(pc: Pc) -> IconName {
    match pc {
        Pc::Laptop => IconName::Laptop,
        Pc::Desktop => IconName::Screen,
    }
}

fn pc_off_icon(pc: Pc) -> IconName {
    match pc {
        Pc::Laptop => IconName::LaptopOff,
        Pc::Desktop => IconName::ScreenOff,
    }
}

pub(crate) fn pc_label(pc: Pc) -> &'static str {
    match pc {
        Pc::Laptop => "Laptop",
        Pc::Desktop => "Desktop",
    }
}

fn open_my_pcs(window: &mut Window, cx: &mut App) {
    let action = zed_actions::OpenSettingsAt {
        path: "my_pcs".to_string(),
        target: None,
    };
    window.dispatch_action(Box::new(action), cx);
}

impl SecondBrainPage {
    /// The other PC, when the notes of this one still have to move over.
    pub(crate) fn has_to_move(&self, cx: &App) -> Option<OtherPc> {
        let other = other_pc(cx)?;
        let store = self.store.read(cx);
        if store.folder().is_none() {
            return other.is_server.then_some(other);
        }
        store
            .overview()
            .is_some_and(|overview| !overview.is_on)
            .then_some(other)
    }

    pub(crate) fn other_pc_changed(&mut self, cx: &mut Context<Self>) {
        let is_client = self.has_to_move(cx).is_some_and(|other| other.is_server);
        if is_client && !self.moving.is_busy {
            self.look_at_server(cx);
        }
        let has_conflict = self.selected_path.as_ref().is_some_and(|path| {
            self.store
                .read(cx)
                .overview()
                .is_some_and(|overview| overview.conflicts.contains(path))
        });
        if has_conflict != self.data.conflict.is_some() {
            self.reload(cx);
        }
        cx.notify();
    }

    pub(crate) fn look_at_server(&mut self, cx: &mut Context<Self>) {
        let is_connected = other_pc(cx).is_some_and(|other| other.status == Status::Connected);
        if !is_connected {
            self.moving.look = ServerLook::Looking;
            self.moving.look_task = Task::ready(());
            return;
        }
        let look = pc_notes::look_at_server(self.setup_folder.clone(), cx);
        self.moving.look_task = cx.spawn(async move |this, cx| {
            let result = look.await;
            this.update(cx, |this, cx| {
                this.moving.look = match result {
                    Ok(Some(look)) => ServerLook::Found(look),
                    Ok(None) => ServerLook::NotSetUp,
                    Err(error) => ServerLook::Failed(format!("{error:#}").into()),
                };
                cx.notify();
            })
            .ok();
        });
    }

    pub(crate) fn render_pc_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let other = other_pc(cx)?;
        let store = self.store.read(cx);
        let overview = store.overview()?;
        let other_name = other.pc.name();
        let waiting = overview.waiting.len();
        let is_connected = other.status == Status::Connected;
        let (color, label) = if !overview.is_on {
            (Color::Muted, "Not set up on this PC yet".to_string())
        } else if !overview.conflicts.is_empty() {
            (
                Color::Warning,
                format!("{} changed on both PCs", notes(overview.conflicts.len())),
            )
        } else if !overview.held.is_empty() {
            (
                Color::Error,
                format!("{} not synced", notes(overview.held.len())),
            )
        } else if matches!(other.status, Status::DifferentVersions { .. }) {
            (Color::Warning, "Waiting for the update".to_string())
        } else if is_connected && store.other_is_not_set_up() {
            (
                Color::Warning,
                format!("Not set up on the {other_name} yet"),
            )
        } else if is_connected && waiting > 0 && store.is_syncing_with_other_pc() {
            (Color::Accent, "Syncing…".to_string())
        } else if waiting > 0 {
            (
                Color::Warning,
                format!("{} waiting for the {other_name}", changes(waiting)),
            )
        } else if !is_connected {
            (Color::Warning, "Not connected".to_string())
        } else if store.sync_problem().is_some() {
            (Color::Warning, "Could not sync, trying again".to_string())
        } else {
            (Color::Success, "On both PCs".to_string())
        };
        Some(
            ButtonLike::new("second-brain-pc-status")
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(Indicator::dot().color(color))
                        .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
                )
                .on_click(|_, window, cx| open_my_pcs(window, cx))
                .into_any_element(),
        )
    }

    /// The line below a note in the list, once the notes are on both PCs.
    pub(crate) fn note_place(
        &self,
        path: &str,
        updated_on: Option<&str>,
        updated: Option<&str>,
        cx: &App,
    ) -> Option<(String, Color)> {
        other_pc(cx)?;
        let overview = self
            .store
            .read(cx)
            .overview()
            .filter(|overview| overview.is_on)?;
        let state = if overview.conflicts.contains(path) {
            "Changed on both PCs"
        } else if overview.held.contains_key(path) {
            "Not synced"
        } else if overview.waiting.contains(path) {
            "Waiting to sync"
        } else {
            let place = match updated_on? {
                "laptop" => "Laptop",
                "desktop" => "Desktop",
                _ => return None,
            };
            let time = updated.and_then(relative_time)?;
            return Some((format!("{place}, {}", in_sentence(&time)), Color::Muted));
        };
        Some((state.to_string(), Color::Warning))
    }

    /// Between the header and the notes.
    pub(crate) fn render_pc_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let other = other_pc(cx)?;
        let store = self.store.read(cx);
        let overview = store.overview().filter(|overview| overview.is_on)?;
        let callout = Callout::new()
            .severity(Severity::Warning)
            .icon(IconName::Warning);

        if let Some(path) = &self.selected_path
            && let Some(held) = overview.held.get(path)
        {
            let callout = callout
                .title("This note is not synced")
                .description(held_reason(held, other.pc.other()));
            let HeldNote::PossibleSecret {
                line,
                body_line: Some(body_line),
            } = *held
            else {
                return Some(callout.into_any_element());
            };
            let allow_path = path.clone();
            let remove_path = path.clone();
            return Some(
                callout
                    .actions_slot(
                        h_flex()
                            .gap_1()
                            .child(side_button("no-secret", "It is not a secret").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let change = this.store.update(cx, |store, cx| {
                                        store.allow_line(allow_path.clone(), line, cx)
                                    });
                                    this.run_change(change, cx);
                                }),
                            ))
                            .child(
                                side_button("remove-line", format!("Remove line {body_line}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let change = this.store.update(cx, |store, cx| {
                                            store.remove_line(remove_path.clone(), line, cx)
                                        });
                                        this.run_change(change, cx);
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if let Some(choice) = store.last_choice()
            && self.selected_path.as_ref() == Some(&choice.path)
        {
            let path = choice.path.clone();
            let is_there = other.status == Status::Connected;
            return Some(
                Callout::new()
                    .severity(Severity::Success)
                    .icon(IconName::Check)
                    .title(if is_there {
                        "Your choice is saved on both PCs".to_string()
                    } else {
                        format!(
                            "Your choice is saved. It goes to the {} when it is on again",
                            other.pc.name()
                        )
                    })
                    .description(if choice.kept_both {
                        "Both versions are now separate notes."
                    } else {
                        "The other version stays available for 30 days."
                    })
                    .actions_slot(side_button("undo-choice", "Undo").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let change = this
                                .store
                                .update(cx, |store, cx| store.undo_choice(path.clone(), cx));
                            this.run_change(change, cx);
                        },
                    )))
                    .into_any_element(),
            );
        }

        render_connection_banner(&other)
    }

    /// Takes the place of a note that was changed on both PCs.
    pub(crate) fn render_conflict(
        &self,
        texts: &ConflictTexts,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (laptop, desktop) = texts.compare();
        v_flex()
            .w_full()
            .max_w(rems(48.))
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Headline::new(format!("{} changed on both PCs", texts.title()))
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
                    .child(self.render_version(texts, Pc::Laptop, laptop, cx))
                    .child(self.render_version(texts, Pc::Desktop, desktop, cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(self.choice_button(
                        side_button("combine-versions", "Compare and combine"),
                        texts,
                        Choice::Combine,
                        cx,
                    ))
                    .child(self.choice_button(
                        side_button("keep-both-versions", "Keep both"),
                        texts,
                        Choice::KeepBoth,
                        cx,
                    )),
            )
    }

    fn render_version(
        &self,
        texts: &ConflictTexts,
        pc: Pc,
        version: VersionToCompare,
        cx: &mut Context<Self>,
    ) -> Div {
        let highlight = cx.theme().status().warning.opacity(0.15);
        let time = version.updated.as_deref().and_then(relative_time);
        let choice = match pc {
            Pc::Laptop => Choice::Laptop,
            Pc::Desktop => Choice::Desktop,
        };
        card(cx)
            .flex_1()
            .min_w_0()
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(pc_icon(pc)).size(IconSize::Small))
                    .child(div().flex_1().child(Label::new(pc_label(pc))))
                    .children(time.map(note)),
            )
            .child(
                v_flex()
                    .id(ElementId::Name(format!("version-{}", pc.name()).into()))
                    .max_h(rems(24.))
                    .overflow_y_scroll()
                    .gap_1()
                    .children(version.lines.into_iter().map(|line| {
                        match line {
                            ComparedLine::Same(line) => div().min_h_4().child(Label::new(line)),
                            ComparedLine::Different(line) => div()
                                .min_h_4()
                                .px_1()
                                .rounded_sm()
                                .bg(highlight)
                                .child(Label::new(line)),
                            ComparedLine::Skipped(count) => div().child(note(match count {
                                1 => "1 line is the same".to_string(),
                                count => format!("{count} lines are the same"),
                            })),
                        }
                    })),
            )
            .child(h_flex().child(self.choice_button(
                main_button(pc_label(pc), format!("Use {} version", pc.name())),
                texts,
                choice,
                cx,
            )))
    }

    fn choice_button(
        &self,
        button: Button,
        texts: &ConflictTexts,
        choice: Choice,
        cx: &mut Context<Self>,
    ) -> Button {
        let texts = texts.clone();
        button.on_click(cx.listener(move |this, _, window, cx| {
            this.choose_version(texts.clone(), choice, window, cx);
        }))
    }

    pub(crate) fn choose_version(
        &mut self,
        texts: ConflictTexts,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = texts.path.clone();
        self.selected_path = Some(path.clone());
        let change = self
            .store
            .update(cx, |store, cx| store.choose_version(texts, choice, cx));
        if choice != Choice::Combine {
            self.run_change(change, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let result = change.await;
            let read = this.update(cx, |this, cx| {
                this.store.update(cx, |store, cx| {
                    store.run(cx, move |opened| Ok(opened.brain.read_note(&path, None)?))
                })
            })?;
            let document = match result {
                Ok(()) => read.await,
                Err(error) => Err(error),
            };
            this.update_in(cx, |this, window, cx| match document {
                Ok(document) => this.start_editing(
                    Draft {
                        target: match &document.project {
                            Some(slug) => NoteTarget::Project(slug.clone()),
                            None => NoteTarget::Shared,
                        },
                        title: document.title.clone(),
                        body: document.content.clone(),
                        original: Some(document),
                    },
                    window,
                    cx,
                ),
                Err(error) => {
                    this.error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn start_moving(&mut self, needs_git: bool, cx: &mut Context<Self>) {
        self.moving.is_busy = true;
        self.moving.github_failed = false;
        self.error = None;
        let change = self
            .store
            .update(cx, |store, cx| store.move_to_direct_sync(needs_git, cx));
        cx.spawn(async move |this, cx| {
            let result = change.await;
            this.update(cx, |this, cx| {
                this.finish_moving(result.map(|outcome| match outcome {
                    MoveOutcome::Moved => false,
                    MoveOutcome::CanNotReachGitHub => true,
                }));
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn get_notes(&mut self, cx: &mut Context<Self>) {
        self.moving.is_busy = true;
        self.error = None;
        let folder = self.setup_folder.clone();
        let change = self
            .store
            .update(cx, |store, cx| store.get_notes(folder, cx));
        cx.spawn(async move |this, cx| {
            let result = change.await;
            this.update(cx, |this, cx| {
                this.finish_moving(result.map(|()| false));
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn finish_moving(&mut self, github_failed: Result<bool>) {
        self.moving.is_busy = false;
        match github_failed {
            Ok(github_failed) => self.moving.github_failed = github_failed,
            Err(error) => self.error = Some(format!("{error:#}").into()),
        }
    }

    pub(crate) fn render_moving(&self, other: OtherPc, cx: &mut Context<Self>) -> AnyElement {
        let (title, text, content) = if other.is_server {
            (
                format!("Get your Second Brain on this {}", other.pc.other().name()),
                format!(
                    "The notes come directly from {}. This PC keeps a copy, so you can work when \
                     the {} is off.",
                    other.name,
                    other.pc.name()
                ),
                self.render_moving_client(&other, cx),
            )
        } else {
            (
                format!("Your {} keeps your Second Brain", other.pc.other().name()),
                "From now on your notes go directly between your PCs. They no longer go through \
                 GitHub."
                    .to_string(),
                self.render_moving_server(other.pc.other(), cx),
            )
        };
        v_flex()
            .id("second-brain-moving")
            .size_full()
            .overflow_y_scroll()
            .child(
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
                            .child(Label::new(text).color(Color::Muted)),
                    )
                    .children(self.render_error())
                    .child(content),
            )
            .into_any_element()
    }

    fn render_moving_server(&self, this_pc: Pc, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let count = store.overview().map_or(0, |overview| overview.note_count);
        let folder = store
            .folder()
            .map(|folder| folder.compact().to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_busy = self.moving.is_busy;
        let github = if self.moving.github_failed {
            status_row(
                IconName::Warning,
                Color::Warning,
                "Can not reach GitHub",
                "Notes that are only there would be missing. Your notes on this PC are safe.",
            )
        } else {
            status_row(
                IconName::Github,
                Color::Muted,
                "Last check on GitHub",
                "Notes that are only there are added. After that, Zed stops using GitHub.",
            )
        };
        let start = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            main_button(id, label)
                .disabled(is_busy)
                .on_click(cx.listener(|this, _, _, cx| this.start_moving(true, cx)))
        };
        let buttons = if self.moving.github_failed {
            h_flex()
                .gap_2()
                .child(start("try-github-again", "Try again", cx))
                .child(
                    side_button("without-github", "Continue without GitHub")
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, _, cx| this.start_moving(false, cx))),
                )
        } else {
            let label = if is_busy {
                "Checking GitHub…"
            } else {
                "Start"
            };
            h_flex().child(start("start-moving", label, cx))
        };
        v_flex()
            .gap_6()
            .child(
                card(cx)
                    .child(status_row(
                        pc_icon(this_pc),
                        Color::Muted,
                        format!("{} on this {}", notes(count), this_pc.name()),
                        format!("They stay in {folder}. A backup is made first."),
                    ))
                    .child(github)
                    .child(status_row(
                        IconName::Settings,
                        Color::Muted,
                        "Settings are not synced",
                        "Each PC keeps the settings it has now.",
                    )),
            )
            .child(note(
                "Nothing on GitHub is deleted. Your old copy stays there.",
            ))
            .child(buttons)
    }

    fn render_moving_client(&self, other: &OtherPc, cx: &mut Context<Self>) -> Div {
        let is_connected = other.status == Status::Connected;
        let name = other.pc.name();
        let look = if !is_connected {
            card(cx).child(status_row(
                pc_off_icon(other.pc),
                Color::Warning,
                format!("The {name} is not connected"),
                "Turn it on and open Zed there. This page goes on by itself.",
            ))
        } else {
            match &self.moving.look {
                ServerLook::Looking => card(cx).child(status_row(
                    pc_icon(other.pc),
                    Color::Muted,
                    format!("Looking on the {name}"),
                    "This takes a few seconds.",
                )),
                ServerLook::NotSetUp => card(cx).child(status_row(
                    pc_icon(other.pc),
                    Color::Warning,
                    format!("Not set up on the {name} yet"),
                    format!("Open Second Brain on the {name} first. This page goes on by itself."),
                )),
                ServerLook::Failed(message) => card(cx).child(status_row(
                    IconName::Warning,
                    Color::Warning,
                    "Can not look at the notes",
                    message.clone(),
                )),
                ServerLook::Found(look) => card(cx)
                    .child(status_row(
                        pc_icon(other.pc),
                        Color::Muted,
                        format!("{} on the {name}", notes(look.notes_on_other)),
                        if look.notes_on_other == 1 {
                            "It is copied to this PC."
                        } else {
                            "They are copied to this PC."
                        },
                    ))
                    .when(look.notes_only_here > 0, |this| {
                        this.child(status_row(
                            pc_icon(other.pc.other()),
                            Color::Muted,
                            format!("{} only on this PC", notes(look.notes_only_here)),
                            if look.notes_only_here == 1 {
                                format!("It is added to the {name}. Nothing is overwritten.")
                            } else {
                                format!("They are added to the {name}. Nothing is overwritten.")
                            },
                        ))
                    }),
            }
        };
        let can_start = is_connected
            && matches!(self.moving.look, ServerLook::Found(_))
            && !self.moving.is_busy;
        let folder = self.setup_folder.compact().to_string_lossy().into_owned();
        v_flex()
            .gap_6()
            .child(
                v_flex().gap_1().child(note("Folder on this PC")).child(
                    h_flex()
                        .gap_2()
                        .p_2()
                        .border_1()
                        .border_color(cx.theme().colors().border)
                        .rounded_md()
                        .child(
                            Icon::new(IconName::Folder)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(folder).truncate_start()),
                        )
                        .child(
                            Button::new("choose-notes-folder", "Choose…")
                                .disabled(self.moving.is_busy)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.choose_folder(false, cx)),
                                ),
                        ),
                ),
            )
            .child(look)
            .child(
                h_flex().child(
                    main_button("get-notes", "Get my notes")
                        .disabled(!can_start)
                        .on_click(cx.listener(|this, _, _, cx| this.get_notes(cx))),
                ),
            )
    }
}

fn render_connection_banner(other: &OtherPc) -> Option<AnyElement> {
    let name = other.pc.name();
    let callout = Callout::new()
        .severity(Severity::Warning)
        .icon(pc_off_icon(other.pc));
    let callout = match other.status {
        Status::Off => callout
            .title(format!("{} is off", pc_label(other.pc)))
            .description(format!(
                "You can keep writing. Your changes go to the {name} when it is on again."
            )),
        Status::NotFound => {
            let callout = callout
                .title(format!("Can not find the {name}"))
                .description(
                    "Your notes are saved on this PC. Check that both PCs are on the same network.",
                );
            // The server only waits, the client does the searching.
            if other.is_server {
                callout.actions_slot(side_button("search-again", "Try again").on_click(
                    |_, _, cx| {
                        if let Some(link) = PcLink::global(cx) {
                            link.update(cx, |link, cx| link.search_again(cx));
                        }
                    },
                ))
            } else {
                callout
            }
        }
        _ => return None,
    };
    Some(callout.into_any_element())
}

/// "Today, 14:10" becomes "today, 14:10".
pub(crate) fn in_sentence(time: &str) -> String {
    let starts_with_capital = ["Today", "Yesterday", "Just now"]
        .iter()
        .any(|day| time.starts_with(day));
    if starts_with_capital {
        time[..1].to_lowercase() + &time[1..]
    } else {
        time.to_string()
    }
}
