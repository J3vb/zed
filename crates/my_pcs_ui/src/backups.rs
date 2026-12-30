//! The page with what can be restored, and the folder on the NAS.

use std::sync::Arc;

use anyhow::Result;
use gpui::{AnyElement, App, Entity, SharedString, Subscription, Task, Window, prelude::*};
use pc_backup::{BackupProblem, NasProblem, OldContent, OldKind, OldVersion, PcBackup, day, when};
use ui::prelude::*;
use ui_input::InputField;

use crate::{
    open_in_main_window,
    parts::{buttons, card, main_button, note, side_button, status_row},
};

const MAX_LINES: usize = 400;

pub(crate) struct BackupsView {
    backup: Entity<PcBackup>,
    versions: Arc<[OldVersion]>,
    selected: Option<OldVersion>,
    content: Option<Result<OldContent>>,
    nas_field: Option<Entity<InputField>>,
    is_checking_nas: bool,
    nas_error: Option<SharedString>,
    is_restoring: bool,
    /// What restoring did, and whether that worked.
    outcome: Option<(SharedString, bool)>,
    read_task: Task<()>,
    _subscription: Subscription,
}

/// For the row on the "My PCs" page.
pub(crate) fn summary(cx: &App) -> Option<(SharedString, bool)> {
    let backup = PcBackup::global(cx)?.read(cx);
    if let Some(problem) = problem_text(backup, cx) {
        return Some((problem.into(), false));
    }
    let Some(newest) = backup.newest() else {
        return Some(("The first one is made soon".into(), false));
    };
    let newest = when(newest);
    if !backup.is_on_both_pcs() {
        let text = if backup.is_laptop(cx) {
            format!("The desktop does not have the last one yet. Laptop: {newest}")
        } else {
            format!("This desktop does not have the last one yet. Its last one: {newest}")
        };
        return Some((text.into(), false));
    }
    let nas = backup.nas();
    Some(match (&nas.folder, nas.problem) {
        (None, _) => ("Only on both PCs. No folder on your NAS yet".into(), false),
        (Some(_), None) => (
            format!("Both PCs and your NAS. Last one: {newest}").into(),
            true,
        ),
        (Some(_), Some(NasProblem::CanNotReach)) => (
            format!("Can not reach the NAS. Both PCs: {newest}").into(),
            false,
        ),
        (Some(_), Some(NasProblem::CanNotWrite)) => (
            format!("Can not write to the NAS. Both PCs: {newest}").into(),
            false,
        ),
    })
}

fn problem_text(backup: &PcBackup, cx: &App) -> Option<String> {
    let is_laptop = backup.is_laptop(cx);
    let (what, pc) = match backup.problem()? {
        BackupProblem::OnThisPc if !is_laptop => ("save the last backup on this desktop", "it"),
        BackupProblem::OnThisPc => ("make a backup on this laptop", "it"),
        BackupProblem::OnTheLaptop => ("make a backup on the laptop", "the laptop"),
    };
    let mut text = format!("Zed can not {what}. Check if {pc} has free space");
    if let Some(newest) = backup.newest() {
        text.push_str(&format!(". Last one here: {}", when(newest)));
    }
    Some(text)
}

fn start_with_capital(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

fn description(version: &OldVersion) -> String {
    let mut text = version.kind.label().to_string();
    if let Some(project) = &version.project {
        text.push_str(&format!(" in {project}"));
    }
    text.push_str(&format!(". {}", start_with_capital(&when(version.made_at))));
    if let Some(deleted_at) = version.deleted_at {
        let day = day(deleted_at);
        let on = if matches!(day.as_str(), "today" | "yesterday") {
            ""
        } else {
            "on "
        };
        text.push_str(&format!(". Deleted {on}{day}"));
    }
    if version.was_replaced {
        text.push_str(". Replaced");
    }
    text
}

impl BackupsView {
    pub(crate) fn new(backup: Entity<PcBackup>, cx: &mut Context<Self>) -> Self {
        backup.update(cx, |backup, cx| backup.refresh(cx));
        let subscription = cx.observe(&backup, |this, backup, cx| {
            this.versions = backup.read(cx).versions();
            let is_there = this
                .selected
                .as_ref()
                .is_some_and(|selected| this.versions.contains(selected));
            if !is_there && !this.is_restoring && this.outcome.is_none() {
                this.select(this.versions.first().cloned(), cx);
            }
            cx.notify();
        });
        let versions = backup.read(cx).versions();
        let mut this = Self {
            backup,
            selected: None,
            content: None,
            nas_field: None,
            is_checking_nas: false,
            nas_error: None,
            is_restoring: false,
            outcome: None,
            read_task: Task::ready(()),
            _subscription: subscription,
            versions,
        };
        this.select(this.versions.first().cloned(), cx);
        this
    }

    fn select(&mut self, version: Option<OldVersion>, cx: &mut Context<Self>) {
        self.content = None;
        self.outcome = None;
        if let Some(version) = &version {
            let read = self
                .backup
                .update(cx, |backup, cx| backup.read(version, cx));
            self.read_task = cx.spawn(async move |this, cx| {
                let content = read.await;
                this.update(cx, |this, cx| {
                    this.content = Some(content);
                    cx.notify();
                })
                .ok();
            });
        }
        self.selected = version;
        cx.notify();
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.selected.clone() else {
            return;
        };
        self.is_restoring = true;
        self.outcome = None;
        let restored = self
            .backup
            .update(cx, |backup, cx| backup.restore(&version, cx));
        cx.spawn(async move |this, cx| {
            let result = restored.await;
            this.update(cx, |this, cx| {
                this.is_restoring = false;
                let is_note = version.kind == OldKind::Note;
                match result {
                    Ok(()) if is_note => cx.defer(|cx| {
                        open_in_main_window(Box::new(second_brain_ui::OpenSecondBrain), cx);
                    }),
                    Ok(()) => {
                        let text = match version.kind {
                            OldKind::Project => {
                                format!("{} is in your list of projects.", version.name)
                            }
                            _ => format!(
                                "Restored. It is in your list as \"{} (restored)\".",
                                version.name
                            ),
                        };
                        this.outcome = Some((text.into(), true));
                    }
                    Err(error) => {
                        this.outcome =
                            Some((format!("That did not work: {error:#}").into(), false));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.backup.read(cx).nas().folder.clone();
        let field = cx.new(|cx| {
            InputField::new(window, cx, "\\\\NAS\\Backup\\Zed").label("Folder on the NAS")
        });
        if let Some(folder) = folder {
            field.update(cx, |field, cx| field.set_text(&folder, window, cx));
        }
        self.nas_error = None;
        self.nas_field = Some(field);
        cx.notify();
    }

    fn use_folder(&mut self, cx: &mut Context<Self>) {
        let Some(field) = &self.nas_field else {
            return;
        };
        let folder = field.read(cx).text(cx);
        self.is_checking_nas = true;
        self.nas_error = None;
        let used = self
            .backup
            .update(cx, |backup, cx| backup.use_nas_folder(folder, cx));
        cx.spawn(async move |this, cx| {
            let result = used.await;
            this.update(cx, |this, cx| {
                this.is_checking_nas = false;
                match result {
                    Ok(()) => this.nas_field = None,
                    Err(error) => this.nas_error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_nas(&self, cx: &mut Context<Self>) -> Div {
        let backup = self.backup.read(cx);
        let can_change = backup.can_change_nas(cx);
        let nas = backup.nas();
        let last_backup = nas.last_backup.map(when);
        let problem = match nas.problem {
            Some(NasProblem::CanNotReach) => Some("Can not reach the NAS"),
            Some(NasProblem::CanNotWrite) => Some("Can not write to the NAS"),
            None => None,
        };
        let row = match (&nas.folder, problem) {
            (None, _) => status_row(
                IconName::Warning,
                Color::Warning,
                "No folder on your NAS yet",
                "Backups are only on your two PCs now.",
            ),
            (Some(folder), Some(problem)) => status_row(
                IconName::Warning,
                Color::Warning,
                problem,
                match last_backup {
                    Some(time) => {
                        format!("Last backup there: {time}. Zed tries again every hour.")
                    }
                    None => format!("{folder}. Zed tries again every hour."),
                },
            ),
            (Some(folder), None) => match last_backup {
                Some(time) => status_row(
                    IconName::Check,
                    Color::Success,
                    "Your NAS",
                    format!("{folder}. Last backup: {time}"),
                ),
                None => status_row(
                    IconName::Clock,
                    Color::Warning,
                    "Your NAS",
                    format!("{folder}. The first backup is on its way."),
                ),
            },
        };
        let Some(field) = &self.nas_field else {
            return card(cx)
                .child(
                    row.when(problem.is_some(), |this| {
                        this.child(
                            side_button("try-nas-again", "Try again")
                                .disabled(!can_change)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.backup
                                        .update(cx, |backup, cx| backup.try_nas_again(cx));
                                })),
                        )
                    })
                    .child(
                        side_button("choose-nas-folder", "Choose folder")
                            .disabled(!can_change)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.choose_folder(window, cx);
                            })),
                    ),
                )
                .when(!can_change, |this| {
                    this.child(note(
                        "The laptop looks after this folder. Turn it on to change something here.",
                    ))
                });
        };
        card(cx)
            .child(row)
            .child(field.clone())
            .children(self.nas_error.clone().map(|error| {
                Label::new(error)
                    .size(LabelSize::Small)
                    .color(Color::Warning)
            }))
            .child(note(
                "Zed uses the sign-in Windows has for your NAS and never keeps that password. \
                 Everyone who can open this folder can read the backups.",
            ))
            .child(buttons([
                main_button(
                    "use-nas-folder",
                    if self.is_checking_nas {
                        "Checking…"
                    } else {
                        "Use this folder"
                    },
                )
                .disabled(self.is_checking_nas)
                .on_click(cx.listener(|this, _, _, cx| this.use_folder(cx))),
                side_button("cancel-nas-folder", "Cancel").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.nas_field = None;
                        cx.notify();
                    },
                )),
            ]))
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let versions = self.versions.clone();
        let selected = self.selected.clone();
        let view = cx.weak_entity();
        div()
            .w(rems(17.))
            .h_full()
            .flex_none()
            .p_2()
            .border_r_1()
            .border_color(cx.theme().colors().border)
            .child(
                gpui::uniform_list("old-versions", versions.len(), move |range, _, cx| {
                    let colors = cx.theme().colors();
                    range
                        .filter_map(|index| {
                            let version = versions.get(index)?.clone();
                            let is_selected = selected.as_ref() == Some(&version);
                            let view = view.clone();
                            Some(
                                v_flex()
                                    .id(index)
                                    .w_full()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(colors.element_hover))
                                    .when(is_selected, |this| this.bg(colors.element_selected))
                                    .child(Label::new(version.name.clone()).truncate())
                                    .child(note(description(&version)).truncate())
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.select(Some(version.clone()), cx);
                                        })
                                        .ok();
                                    }),
                            )
                        })
                        .collect()
                })
                .size_full(),
            )
    }

    fn render_content(&self) -> AnyElement {
        match &self.content {
            None => note("Opening…").into_any_element(),
            Some(Err(error)) => Label::new(format!("Can not open this backup: {error:#}"))
                .color(Color::Warning)
                .into_any_element(),
            Some(Ok(OldContent::Project)) => {
                note("Only the place in your list. The code of a project goes through Git.")
                    .into_any_element()
            }
            Some(Ok(OldContent::Text(text))) => v_flex()
                .gap_1()
                .children(text.trim().lines().take(MAX_LINES).map(|line| {
                    if line.trim().is_empty() {
                        div().h_2().into_any_element()
                    } else {
                        Label::new(line.to_string()).into_any_element()
                    }
                }))
                .into_any_element(),
            Some(Ok(OldContent::Chat(lines))) => {
                // The end of a long chat says most about which one it is.
                let skipped = lines.len().saturating_sub(MAX_LINES);
                v_flex()
                    .gap_3()
                    .when(skipped > 0, |this| {
                        this.child(note(format!("{skipped} earlier messages")))
                    })
                    .children(lines.iter().skip(skipped).map(|line| {
                        v_flex()
                            .child(note(line.from))
                            .child(Label::new(line.text.clone()))
                    }))
                    .into_any_element()
            }
        }
    }

    fn render_selected(&self, version: &OldVersion, cx: &mut Context<Self>) -> Div {
        let (label, explanation) = match version.kind {
            OldKind::Note => ("Restore", None),
            OldKind::Chat => (
                "Restore as new chat",
                Some("The chat you have now stays as it is."),
            ),
            OldKind::Project => ("Restore in the list", None),
        };
        let can_restore = !self.is_restoring && matches!(self.content, Some(Ok(_)));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .p_4()
            .gap_4()
            .child(
                v_flex()
                    .child(Headline::new(version.name.clone()).size(HeadlineSize::Small))
                    .child(note(description(version))),
            )
            .child(
                div()
                    .id("old-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.render_content()),
            )
            .children(self.outcome.clone().map(|(text, worked)| {
                Label::new(text).size(LabelSize::Small).color(if worked {
                    Color::Success
                } else {
                    Color::Warning
                })
            }))
            .child(buttons([main_button("restore", label)
                .disabled(!can_restore)
                .on_click(cx.listener(|this, _, _, cx| this.restore(cx)))]))
            .children(explanation.map(note))
    }
}

impl Render for BackupsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().colors().border;
        v_flex()
            .w_full()
            .gap_4()
            .child(
                v_flex()
                    .child(note(
                        "Zed backs up your notes, chats and project list every day, on both PCs \
                         and on your NAS. Backups are kept for 30 days.",
                    ))
                    .child(note(
                        "Project code is not in here. It goes through Git, so push what you want \
                         to keep.",
                    )),
            )
            .children(problem_text(self.backup.read(cx), cx).map(|problem| {
                card(cx).child(status_row(
                    IconName::Warning,
                    Color::Warning,
                    "The last backup did not work",
                    format!("{problem}. Zed tries again every hour."),
                ))
            }))
            .child(self.render_nas(cx))
            .child(match self.selected.clone() {
                Some(selected) => h_flex()
                    .w_full()
                    .h(rems(30.))
                    .items_start()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .child(self.render_list(cx))
                    .child(self.render_selected(&selected, cx)),
                None => card(cx).child(note(if self.backup.read(cx).is_working() {
                    "Making the first backup…"
                } else {
                    "There is no backup yet. The laptop makes the first one a minute after Zed \
                     starts."
                })),
            })
    }
}
