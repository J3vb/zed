use super::{SecondBrainPage, Tab};
use crate::notes_tab::relative_time;
use gpui::Context;
use second_brain::{AgentWriteStatus, SyncState, SyncStatus};
use ui::prelude::*;
use ui::{Callout, Indicator, Severity, TintColor, Tooltip};
use util::paths::PathExt as _;

impl SecondBrainPage {
    pub(super) fn render_setup(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(32.))
                    .gap_4()
                    .child(Headline::new("Your Second Brain").size(HeadlineSize::Large))
                    .child(Label::new(
                        "One place for the notes of all your projects. You and your agents can \
                         find things in it. The notes are normal Markdown files in a folder on \
                         this PC.",
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .p_2()
                            .border_1()
                            .border_color(colors.border)
                            .rounded_md()
                            .child(
                                Icon::new(IconName::Folder)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Label::new(
                                        self.setup_folder.compact().to_string_lossy().into_owned(),
                                    )
                                    .truncate_start(),
                                ),
                            )
                            .child(Button::new("choose-folder", "Choose…").on_click(
                                cx.listener(|this, _, _, cx| this.choose_folder(false, cx)),
                            )),
                    )
                    .children(self.render_error())
                    .child(
                        h_flex().child(
                            Button::new("use-folder", "Use this folder")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .size(ButtonSize::Large)
                                .on_click(cx.listener(|this, _, _, cx| this.use_setup_folder(cx))),
                        ),
                    )
                    .child(
                        Label::new(
                            "The folder is made if it does not exist yet. If it is a Git \
                             repository, notes sync automatically.",
                        )
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    ),
            )
    }

    pub(crate) fn render_error(&self) -> Option<impl IntoElement + use<>> {
        let error = self.error.clone()?;
        Some(
            Callout::new()
                .severity(Severity::Error)
                .icon(IconName::Warning)
                .title("That did not work")
                .description(error),
        )
    }

    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let waiting_count = self
            .data
            .agent_writes
            .iter()
            .filter(|write| write.status == AgentWriteStatus::Waiting)
            .count();
        let agent_label = match waiting_count {
            0 => "Added by agents".to_string(),
            count => format!("Added by agents ({count})"),
        };
        let folder = self
            .store
            .read(cx)
            .folder()
            .map(|folder| folder.compact().to_string_lossy().into_owned())
            .unwrap_or_default();
        let tab_button = |id: &'static str, label: String, tab: Tab, cx: &mut Context<Self>| {
            Button::new(id, label)
                .size(ButtonSize::Medium)
                .toggle_state(self.tab == tab)
                .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    this.reload(cx);
                }))
        };

        h_flex()
            .px_4()
            .py_3()
            .gap_4()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(Headline::new("Second Brain").size(HeadlineSize::Medium))
            .child(
                h_flex()
                    .gap_1()
                    .child(tab_button("tab-notes", "Notes".to_string(), Tab::Notes, cx))
                    .child(tab_button("tab-agents", agent_label, Tab::AgentWrites, cx)),
            )
            .child(div().flex_1())
            .child(self.render_sync_controls(cx))
            .child(
                IconButton::new("change-folder", IconName::Folder)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text(format!(
                        "Notes folder: {folder}. Click to change."
                    )))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.keeps_unsaved_text(cx) {
                            this.choose_folder(true, cx);
                        }
                    })),
            )
    }

    fn render_sync_controls(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Some(status) = self.store.read(cx).sync_status().cloned() else {
            return h_flex()
                .child(
                    Label::new(if self.store.read(cx).server_mode() {
                        "Server mode · Git sync paused"
                    } else {
                        "On this PC only"
                    })
                    .size(LabelSize::Small)
                    .color(Color::Muted),
                )
                .into_any_element();
        };
        let (dot_color, label, tooltip) = sync_status_display(&status);
        let syncing = matches!(status.state, SyncState::Syncing);
        h_flex()
            .gap_2()
            .child(
                h_flex()
                    .id("second-brain-sync-status")
                    .gap_1p5()
                    .tooltip(Tooltip::text(tooltip))
                    .child(Indicator::dot().color(dot_color))
                    .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
            )
            .child(
                Button::new("sync-now", "Sync now")
                    .style(ButtonStyle::Outlined)
                    .size(ButtonSize::Compact)
                    .start_icon(
                        Icon::new(IconName::RotateCw)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .disabled(syncing)
                    .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx))),
            )
            .into_any_element()
    }
}

fn sync_status_display(status: &SyncStatus) -> (Color, String, String) {
    let last_synced = status.last_synced_at.as_deref().and_then(relative_time);
    match &status.state {
        SyncState::UpToDate => {
            let label = match &last_synced {
                Some(time) => format!("Synced · {time}"),
                None => "Synced".to_string(),
            };
            let tooltip = match &status.last_synced_at {
                Some(timestamp) => format!("Notes are up to date (last sync: {timestamp})."),
                None => "Notes are up to date.".to_string(),
            };
            (Color::Success, label, tooltip)
        }
        SyncState::Syncing => (
            Color::Accent,
            "Syncing…".to_string(),
            "Synchronizing notes with Git…".to_string(),
        ),
        SyncState::Offline { pending_changes } => {
            let label = match pending_changes {
                0 => "Offline".to_string(),
                1 => "Offline (1 pending)".to_string(),
                count => format!("Offline ({count} pending)"),
            };
            let tooltip = status
                .last_error
                .clone()
                .unwrap_or_else(|| "Git remote could not be reached.".to_string());
            (Color::Warning, label, tooltip)
        }
        SyncState::Conflict { conflict_files } => {
            let count = conflict_files.len();
            let label = if count == 1 {
                "1 conflict".to_string()
            } else {
                format!("{count} conflicts")
            };
            let tooltip = format!("Both versions were kept for: {}", conflict_files.join(", "));
            (Color::Warning, label, tooltip)
        }
        SyncState::BlockedSecret { blocked_notes } => {
            let count = blocked_notes.len();
            let label = if count == 1 {
                "1 note blocked (secret)".to_string()
            } else {
                format!("{count} notes blocked (secret)")
            };
            let paths = blocked_notes
                .iter()
                .map(|note| note.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let tooltip = format!("Not pushed because of a suspected secret: {paths}");
            (Color::Error, label, tooltip)
        }
    }
}
