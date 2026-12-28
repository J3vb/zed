mod log;

use std::{collections::BTreeMap, path::PathBuf};

use editor::Editor;
use gpui::{AnyElement, App, Context, Entity, Window, prelude::*};
use personal_network::{LogFilter, LogPage};
use ui::prelude::*;
use zeroize::Zeroizing;

use super::{Panel, button, caption, field, input, panel, time};
use crate::{Controller, Preferences, open_projects};

pub(super) struct Fields {
    destination: Entity<Editor>,
    secondary: Entity<Editor>,
    archive: Entity<Editor>,
    staging: Entity<Editor>,
    linked: BTreeMap<PathBuf, Entity<Editor>>,
    names: BTreeMap<PathBuf, Entity<Editor>>,
    device: Entity<Editor>,
    errors_only: bool,
    today: bool,
    log_filter: LogFilter,
    log_page: LogPage,
    preparing_log: Option<gpui::Task<()>>,
    preview: Option<log::Preview>,
    preview_page: usize,
    export: Entity<Editor>,
}

impl Fields {
    pub fn new(preferences: &Preferences, window: &mut Window, cx: &mut App) -> Self {
        Self {
            destination: input(
                "Existing backup folder",
                &preferences.backup.to_string_lossy(),
                false,
                window,
                cx,
            ),
            secondary: input(
                "Second folder or NAS (optional)",
                &preferences.second_destination.to_string_lossy(),
                false,
                window,
                cx,
            ),
            archive: input("Full path to .zedbackup", "", false, window, cx),
            staging: input("New restore folder", "", false, window, cx),
            device: input("Filter by short device ID", "", false, window, cx),
            export: input("New .json file", "", false, window, cx),
            linked: BTreeMap::new(),
            names: BTreeMap::new(),
            log_page: LogPage::default(),
            log_filter: LogFilter::default(),
            preparing_log: None,
            preview: None,
            errors_only: false,
            today: false,
            preview_page: 0,
        }
    }

    pub(super) fn ensure_project_fields(
        &mut self,
        controller: &Entity<Controller>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for root in open_projects(cx)
            .into_values()
            .flat_map(|local| local.roots)
        {
            if self.names.contains_key(&root) {
                continue;
            }
            let preferences = &controller.read(cx).preferences;
            let name = crate::backup::comparison_name(preferences, &root);
            let git = preferences
                .git_directories
                .get(&root)
                .cloned()
                .unwrap_or_default();
            self.names.insert(
                root.clone(),
                input("Comparison name", &name, false, window, cx),
            );
            if root.join(".git").is_file() {
                self.linked.insert(
                    root,
                    input(
                        "Shared .git directory",
                        &git.to_string_lossy(),
                        false,
                        window,
                        cx,
                    ),
                );
            }
        }
    }

    fn project_preferences(&self, original: &Preferences, cx: &App) -> Preferences {
        let mut preferences = original.clone();
        for (root, editor) in &self.names {
            let text = editor.read(cx).text(cx);
            let name = text.trim();
            if name.is_empty() {
                preferences.comparison_names.remove(root);
            } else {
                preferences
                    .comparison_names
                    .insert(root.clone(), name.into());
            }
        }
        for (root, editor) in &self.linked {
            let text = editor.read(cx).text(cx);
            let path = text.trim();
            if path.is_empty() {
                preferences.git_directories.remove(root);
            } else {
                preferences
                    .git_directories
                    .insert(root.clone(), path.into());
            }
        }
        preferences
    }
}

impl Panel {
    fn save_and_back_up(&self, cx: &mut Context<Self>) {
        self.controller.update(cx, |state, cx| {
            if state.busy || state.backups.running {
                return;
            }
            let mut preferences = self.tools.project_preferences(&state.preferences, cx);
            preferences.backup = self.tools.destination.read(cx).text(cx).trim().into();
            preferences.second_destination = self.tools.secondary.read(cx).text(cx).trim().into();
            if let Err(error) = preferences.save(&state.directory) {
                return state.fail(error, cx);
            }
            state.preferences = preferences;
            state.update_backup_timer(cx);
            state.run_backup(false, cx);
        });
    }

    fn restore(&mut self, confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        let archive = PathBuf::from(self.tools.archive.read(cx).text(cx));
        let code = Zeroizing::new(self.secrets.recovery.read(cx).text(cx));
        if confirm {
            self.secrets = super::credentials::SecretFields::new(self.secrets.mode, window, cx);
        }
        let staging = confirm.then(|| PathBuf::from(self.tools.staging.read(cx).text(cx)));
        self.tools.preview_page = 0;
        self.controller.update(cx, |state, cx| {
            let preferences = self.tools.project_preferences(&state.preferences, cx);
            state.preview_restore(archive, code, staging, &preferences, cx)
        });
    }

    fn backup_projects(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let mut list = v_flex()
            .gap_2()
            .child(caption("Include local folders without sharing them. Use the same comparison name on both computers to compare two copies."));
        let projects = open_projects(cx);
        for (index, (id, local)) in projects.iter().enumerate() {
            let shared = state.preferences.shares.contains_key(id);
            let included = shared || state.preferences.backup_projects.contains(id);
            let id = id.clone();
            let label = if shared {
                format!("Included with shared projects · {}", local.name)
            } else {
                format!("Include in backup · {}", local.name)
            };
            list = list.child(
                button(format!("backup-project-{index}"), label)
                    .toggle_state(included)
                    .disabled(state.busy || state.backups.running || shared)
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.controller.update(cx, |state, cx| {
                            if !state.preferences.backup_projects.remove(&id) {
                                state.preferences.backup_projects.insert(id.clone());
                            }
                            state.save(cx);
                        });
                    })),
            );
            if included {
                for root in &local.roots {
                    list = list.child(caption(root.display().to_string()));
                    if let Some(editor) = self.tools.names.get(root) {
                        list = list.child(field(editor, cx));
                    }
                    if let Some(editor) = self.tools.linked.get(root) {
                        list = list.child(field(editor, cx));
                    }
                }
            }
        }
        let missing: Vec<_> = state
            .preferences
            .backup_projects
            .iter()
            .filter(|id| !projects.contains_key(*id))
            .cloned()
            .collect();
        if !missing.is_empty() {
            list = list.child(
                button(
                    "remove-closed-backups",
                    format!("Remove {} closed projects from backups", missing.len()),
                )
                .disabled(state.busy || state.backups.running)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.controller.update(cx, |state, cx| {
                        for id in &missing {
                            state.preferences.backup_projects.remove(id);
                        }
                        state.save(cx);
                    });
                })),
            );
        }
        list.into_any_element()
    }

    pub(super) fn backups(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let backup = &state.backups;
        let mut settings = panel(cx)
            .child(Label::new("Encrypted backups"))
            .child(caption("In Server mode, hourly backups continue while Zed is open, even when sharing is stopped."))
            .child(caption("Keep 24 hourly, 7 daily and 4 weekly copies."))
            .child(caption(
                "Includes shared projects, Git history, threads, workspaces and Second Brain.",
            ));
        if state.preferences.mode == crate::Mode::Server {
            let enabled = !state.preferences.pause_hourly_backups;
            settings = settings
                .child(
                    button("auto-backup", "Hourly backups")
                        .toggle_state(enabled)
                        .disabled(backup.running || state.busy)
                        .on_click(cx.listener(|panel, _, _, cx| {
                            panel.controller.update(cx, |state, cx| {
                                state.preferences.pause_hourly_backups =
                                    !state.preferences.pause_hourly_backups;
                                state.save(cx);
                            });
                        })),
                )
                .child(caption("Save the folders and make the first copy below."));
        }
        settings = settings.child(self.backup_projects(state, cx));
        for exclusion in personal_backup::EXCLUSIONS {
            settings = settings.child(caption(format!("Excluded · {exclusion}")));
        }
        settings = settings
            .child(field(&self.tools.destination, cx))
            .child(field(&self.tools.secondary, cx))
            .child(
                caption("Keep a second copy off the laptop. Save the recovery code separately.")
                    .color(Color::Warning),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        button("backup-now", "Save folders and back up now")
                            .disabled(backup.running || state.busy)
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.save_and_back_up(cx);
                            })),
                    )
                    .child(
                        button(
                            "recovery-code",
                            if self.secrets.showing() {
                                "Hide code"
                            } else {
                                "Show recovery code"
                            },
                        )
                        .disabled(backup.running && !self.secrets.showing())
                        .on_click(cx.listener(|panel, _, _, cx| panel.toggle_code(cx))),
                    ),
            )
            .child(caption(backup.message.clone()));
        if let Some(code) = &self.secrets.code {
            settings = settings
                .child(div().child(code.expose()))
                .child(caption("The code hides automatically after 60 seconds."));
        }
        if let Some(last) = &backup.last {
            settings = settings
                .child(caption(format!(
                    "Verified {} · {} MiB used",
                    time(last.verified_at),
                    backup.used / (1024 * 1024)
                )))
                .child(caption(last.path.display().to_string()));
        }
        let mut restore = panel(cx)
            .child(Label::new("Restore to a new folder"))
            .child(caption("Compare the contents first. Existing files, approvals and blocked devices stay untouched."))
            .child(field(&self.tools.archive, cx))
            .child(field(&self.secrets.recovery, cx));
        let preview = button("backup-preview", "Verify and compare")
            .disabled(backup.running || state.busy)
            .on_click(cx.listener(|panel, _, window, cx| panel.restore(false, window, cx)));
        restore = restore.child(preview);
        let page = self.tools.preview_page;
        let size = 50;
        for line in backup.preview.iter().skip(page * size).take(size) {
            restore = restore.child(caption(line.clone()));
        }
        if backup.preview.len() > size {
            let previous = button("older-page", "Previous")
                .disabled(page == 0)
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.tools.preview_page = panel.tools.preview_page.saturating_sub(1);
                    cx.notify();
                }));
            let next = button("next-page", "Next")
                .disabled((page + 1) * size >= backup.preview.len())
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.tools.preview_page += 1;
                    cx.notify();
                }));
            restore = restore.child(
                h_flex()
                    .gap_1()
                    .child(previous)
                    .child(caption(format!(
                        "{} / {}",
                        page + 1,
                        backup.preview.len().div_ceil(size)
                    )))
                    .child(next),
            );
        }
        if backup.reviewed() {
            restore = restore.child(field(&self.tools.staging, cx)).child(
                button("restore", "Confirm restore to new folder")
                    .disabled(backup.running)
                    .on_click(cx.listener(|panel, _, window, cx| panel.restore(true, window, cx))),
            );
        }
        v_flex()
            .gap_3()
            .child(settings)
            .child(restore)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_ui::test_support::init_test;
    use gpui::TestAppContext;

    #[gpui::test]
    async fn comparison_uses_unsaved_fields_without_changing_saved_folders(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let root = PathBuf::from("laptop");
            let other = PathBuf::from("closed");
            let mut original = Preferences::default();
            original.comparison_names.insert(root.clone(), "old".into());
            original
                .git_directories
                .insert(other.clone(), "other.git".into());
            let mut fields = Fields::new(&original, window, cx);
            let name = input("name", "  desktop  ", false, window, cx);
            fields.names.insert(root.clone(), name.clone());
            fields
                .linked
                .insert(root.clone(), input("git", "shared.git", false, window, cx));
            let preview = fields.project_preferences(&original, cx);
            assert_eq!(crate::backup::comparison_name(&preview, &root), "desktop");
            assert_eq!(
                preview.git_directories.get(&other),
                original.git_directories.get(&other)
            );
            assert_eq!(
                preview.git_directories.get(&root),
                Some(&PathBuf::from("shared.git"))
            );
            assert_eq!(crate::backup::comparison_name(&original, &root), "old");
            assert!(!original.git_directories.contains_key(&root));
            name.update(cx, |editor, cx| editor.set_text(" ", window, cx));
            let preview = fields.project_preferences(&original, cx);
            assert_eq!(crate::backup::comparison_name(&preview, &root), "laptop");
        });
    }
}
