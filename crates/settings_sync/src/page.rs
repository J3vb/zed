use gpui::{App, Context, Entity, Render, ScrollHandle, Subscription, Window, prelude::*};
use second_brain::SyncState;
use second_brain_ui::SecondBrainStore;
use ui::{Callout, Severity, TintColor, prelude::*};

use crate::{Action, GlobalSettingsSync, SettingsSync};

const MAX_LISTED: usize = 12;

pub fn page(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(sync) = cx
        .try_global::<GlobalSettingsSync>()
        .map(|global| global.0.clone())
    else {
        return caption("Settings sync is unavailable.").into_any_element();
    };
    let view = window.use_keyed_state("settings-sync-page", cx, |_, cx| Page::new(sync, cx));
    v_flex()
        .id("settings-sync")
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(view)
        .into_any_element()
}

fn caption(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

fn listed(items: &[String]) -> String {
    let mut text = items
        .iter()
        .take(MAX_LISTED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX_LISTED {
        text.push_str(&format!(" and {} more", items.len() - MAX_LISTED));
    }
    text
}

struct Page {
    sync: Entity<SettingsSync>,
    _subscription: Subscription,
}

impl Page {
    fn new(sync: Entity<SettingsSync>, cx: &mut Context<Self>) -> Self {
        sync.update(cx, |sync, cx| sync.run(Action::Look, cx));
        Self {
            _subscription: cx.observe(&sync, |_, _, cx| cx.notify()),
            sync,
        }
    }

    fn action_button(
        &self,
        id: &'static str,
        label: &'static str,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id, label)
            .size(ButtonSize::Medium)
            .style(ButtonStyle::Outlined)
            .disabled(self.sync.read(cx).task.is_some())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.sync.update(cx, |sync, cx| sync.run(action, cx));
            }))
    }

    /// What has to be done first, if anything.
    fn missing_step(&self, cx: &App) -> Option<&'static str> {
        let store = SecondBrainStore::global(cx);
        let sync = self.sync.read(cx);
        if store.read(cx).syncs_between_pcs() {
            Some(
                "Settings are no longer synced. Your notes now go directly between your PCs, and \
                 each PC keeps the settings it has.",
            )
        } else if store.read(cx).folder().is_none() {
            Some("First choose a folder on the Second Brain page. Your settings go in that folder.")
        } else if !sync.has_repository && sync.task.is_none() && sync.error.is_none() {
            Some(
                "Your Second Brain folder is not connected to a Git repository yet. Clone your \
                 private repository on this PC, and choose that folder on the Second Brain page.",
            )
        } else {
            None
        }
    }

    fn status(&self, cx: &App) -> Vec<Label> {
        let sync = self.sync.read(cx);
        let store = SecondBrainStore::global(cx);
        let store = store.read(cx);
        let mut lines = vec![if sync.follows_folder(cx) {
            Label::new("On for this PC. Changes from your other PCs arrive by themselves.")
        } else {
            Label::new("Off for this PC.")
        }];
        match store.sync_status().map(|status| &status.state) {
            Some(SyncState::Offline { .. }) => lines.push(
                Label::new("GitHub can't be reached now. Zed tries again later.")
                    .color(Color::Warning),
            ),
            Some(SyncState::BlockedSecret { blocked_notes })
                if blocked_notes
                    .iter()
                    .any(|note| note.path.starts_with(second_brain::SHARED_SETTINGS_DIR)) =>
            {
                lines.push(
                    Label::new("Not sent: the shared settings seem to hold a password or key.")
                        .color(Color::Error),
                )
            }
            _ => {}
        }
        let Some(overview) = &sync.overview else {
            return lines;
        };
        lines.push(match &overview.shared_by {
            Some((device, time)) => caption(format!(
                "Last shared from {device}, {} UTC.",
                time.replace('T', " ").trim_end_matches('Z')
            )),
            None => caption("Nothing is shared yet."),
        });
        if !overview.different.is_empty() {
            lines.push(caption(format!(
                "Different on this PC: {}.",
                listed(&overview.different)
            )));
        }
        if !overview.skipped.is_empty() {
            lines.push(caption(format!(
                "Never shared from this PC: {}.",
                listed(&overview.skipped)
            )));
        }
        lines
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.sync.read(cx).error.clone();
        let content = v_flex()
            .w_full()
            .gap_3()
            .child(Label::new("Sync Between PCs").size(LabelSize::Large))
            .child(caption(
                "Shares your theme, fonts, layout, editor preferences, shortcuts and snippets \
                 through your private Second Brain repository.",
            ))
            .child(caption(
                "API keys, providers, models, agents, MCP servers, tasks, extensions and paths \
                 stay on each PC. So do shortcuts and formatters that start a program.",
            ))
            .children(error.map(|error| {
                Callout::new()
                    .severity(Severity::Error)
                    .icon(IconName::Warning)
                    .title("That did not work")
                    .description(error)
            }));
        if let Some(step) = self.missing_step(cx) {
            return content.child(Label::new(step));
        }

        let has_shared = self
            .sync
            .read(cx)
            .overview
            .as_ref()
            .is_some_and(|overview| overview.shared_by.is_some());
        let is_on = self.sync.read(cx).follows_folder(cx);
        content
            .child(v_flex().gap_1().children(self.status(cx)))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        self.action_button(
                            "share-settings",
                            "Share with all my PCs",
                            Action::Share,
                            cx,
                        )
                        .style(ButtonStyle::Tinted(TintColor::Accent)),
                    )
                    .when(has_shared, |row| {
                        row.child(self.action_button(
                            "use-shared-settings",
                            "Use the shared settings here",
                            Action::UseShared,
                            cx,
                        ))
                    })
                    .when(is_on, |row| {
                        row.child(
                            Button::new("turn-off-settings-sync", "Turn off on this PC")
                                .size(ButtonSize::Medium)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sync.update(cx, |sync, cx| sync.turn_off(cx));
                                })),
                        )
                    }),
            )
            .child(caption(
                "A change you make on this PC stays here until you share it. Using the shared \
                 settings replaces your own choices on this PC, after a backup.",
            ))
    }
}
