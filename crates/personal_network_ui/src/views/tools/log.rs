use std::{
    fs::File,
    io::{BufWriter, Seek as _, Write as _},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use gpui::{AnyElement, AppContext as _, Context, prelude::*};
use personal_network::{LogFilter, LogPage, timestamp};
use ui::prelude::*;
use util::ResultExt as _;

use crate::{
    Controller,
    views::{Panel, button, caption, field, panel, time},
};

pub(super) struct Preview {
    sample: SharedString,
    count: usize,
    contents: File,
}

impl Preview {
    fn prepare(directory: &Path, filter: &LogFilter) -> Result<Self> {
        let mut contents = tempfile::tempfile()?;
        let mut buffer = BufWriter::new(&mut contents);
        let (count, sample) = filter.export(directory, &mut buffer)?;
        buffer.flush()?;
        drop(buffer);
        contents.rewind()?;
        Ok(Self {
            sample: serde_json::to_string_pretty(&sample)?.into(),
            count,
            contents,
        })
    }

    fn save(mut self, path: &Path) -> Result<()> {
        let parent = path.parent().context("Choose an export folder")?;
        let mut output = tempfile::NamedTempFile::new_in(parent)?;
        std::io::copy(&mut self.contents, &mut output)?;
        output.as_file().sync_all()?;
        output
            .persist_noclobber(path)
            .context("Choose a new file in a writable folder.")?;
        Ok(())
    }
}

impl Panel {
    pub(in crate::views) fn cancel_log_preview(&mut self) {
        self.tools.preview = None;
        self.tools.preparing_log = None;
    }

    pub(in crate::views) fn refresh_log(&mut self, cx: &mut Context<Self>) {
        let device = self.tools.device.read(cx).text(cx);
        let device = device.trim();
        self.tools.log_filter = LogFilter {
            device: (!device.is_empty()).then(|| device.to_ascii_lowercase()),
            since: if self.tools.today {
                timestamp().saturating_sub(86400)
            } else {
                0
            },
            errors_only: self.tools.errors_only,
        };
        self.load_log_page(None, cx);
    }

    fn load_log_page(&mut self, before: Option<u64>, cx: &mut Context<Self>) {
        self.cancel_log_preview();
        self.tools.log_page = self.controller.update(cx, |state, cx| {
            match state
                .journal()
                .and_then(|journal| journal.page(&self.tools.log_filter, before))
            {
                Ok(page) => page,
                Err(error) => {
                    state.fail(error, cx);
                    LogPage::default()
                }
            }
        });
        cx.notify();
    }

    fn prepare_log_export(&mut self, cx: &mut Context<Self>) {
        self.refresh_log(cx);
        if self.tools.log_page.entries.is_empty() {
            return;
        }
        let directory = self.controller.read(cx).directory.clone();
        let filter = self.tools.log_filter.clone();
        self.tools.preparing_log = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { Preview::prepare(&directory, &filter) })
                .await;
            this.update(cx, |panel, cx| {
                panel.tools.preparing_log = None;
                match result {
                    Ok(preview) => panel.tools.preview = Some(preview),
                    Err(error) => panel
                        .controller
                        .update(cx, |state, cx| state.fail(error, cx)),
                }
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let path = PathBuf::from(self.tools.export.read(cx).text(cx));
        ensure!(
            path.is_absolute() && path.extension().is_some_and(|ext| ext == "json"),
            "Choose a new .json file with its full path."
        );
        let preview = self
            .tools
            .preview
            .take()
            .context("Review the log preview first.")?;
        let controller = self.controller.clone();
        cx.spawn(async move |_, cx| {
            if let Err(error) = cx
                .background_spawn(async move { preview.save(&path) })
                .await
            {
                controller.update(cx, |state, cx| state.fail(format!("{error:#}"), cx));
            }
        })
        .detach();
        cx.notify();
        Ok(())
    }

    pub(in crate::views) fn log(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let time_filter = button("filter-day", "24 hours")
            .toggle_state(self.tools.today)
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.tools.today = !panel.tools.today;
                panel.refresh_log(cx);
            }));
        let severity = button("filter-error", "Errors only")
            .toggle_state(self.tools.errors_only)
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.tools.errors_only = !panel.tools.errors_only;
                panel.refresh_log(cx);
            }));
        let refresh = button("filter-apply", "Refresh")
            .on_click(cx.listener(|panel, _, _, cx| panel.refresh_log(cx)));
        let preparing = self.tools.preparing_log.is_some();
        let preview = button(
            "log-preview",
            if preparing {
                "Preparing export…"
            } else {
                "Preview export"
            },
        )
        .disabled(preparing)
        .on_click(cx.listener(|panel, _, _, cx| panel.prepare_log_export(cx)));
        let confirming = self.confirm.as_deref() == Some("clear");
        let clear = button(
            "log-clear",
            if confirming {
                "Confirm clear"
            } else {
                "Clear log"
            },
        )
        .on_click(cx.listener(move |panel, _, _, cx| {
            if confirming {
                panel.controller.update(cx, |state, cx| {
                    if let Err(error) = state.journal().and_then(|journal| journal.clear()) {
                        state.fail(error, cx);
                    }
                });
                panel.refresh_log(cx);
                panel.confirm = None;
            } else {
                panel.confirm = Some("clear".into());
            }
            cx.notify();
        }));
        let controls = h_flex()
            .flex_wrap()
            .gap_1()
            .child(time_filter)
            .child(severity)
            .child(refresh)
            .when_some(self.tools.log_page.older, |controls, before| {
                controls.child(button("log-older", "Older").on_click(
                    cx.listener(move |panel, _, _, cx| panel.load_log_page(Some(before), cx)),
                ))
            })
            .child(preview)
            .child(clear);
        let mut view = panel(cx)
            .child(Label::new("Connection history"))
            .child(caption(
                "Refresh shows the newest 100 matches. Export includes all matching entries, with no passwords, commands or file contents.",
            ))
            .child(field(&self.tools.device, cx))
            .child(controls);
        let short = state.preferences.log_days == Some(7);
        view = view.child(
            button(
                "retention",
                if short {
                    "Keep 7 days or 10 MB"
                } else {
                    "Keep 14 days or 50 MB"
                },
            )
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.controller.update(cx, |state, cx| {
                    let (days, limit) = if state.preferences.log_days == Some(7) {
                        (14, 50)
                    } else {
                        (7, 10)
                    };
                    state.preferences.log_days = Some(days);
                    state.preferences.log_megabytes = Some(limit);
                    if let Some(journal) = state.journal.as_mut() {
                        journal.days = days;
                        journal.max_bytes = u64::from(limit) * 1024 * 1024;
                    }
                    state.save(cx);
                });
                panel.refresh_log(cx);
            })),
        );
        if let Some(preview) = &self.tools.preview {
            view = view
                .child(caption(format!(
                    "{} matching entries · Sample of up to five",
                    preview.count
                )))
                .child(
                    div()
                        .id("log-preview-text")
                        .max_h_64()
                        .overflow_y_scroll()
                        .child(preview.sample.clone()),
                )
                .child(field(&self.tools.export, cx))
                .child(
                    button("save-log", "Save local export").on_click(cx.listener(
                        |panel, _, _, cx| {
                            if let Err(error) = panel.export(cx) {
                                panel
                                    .controller
                                    .update(cx, |state, cx| state.fail(error, cx));
                            }
                        },
                    )),
                );
        }
        for entry in &self.tools.log_page.entries {
            let (title, step, error) = entry.event.detail();
            let id = entry
                .connection
                .map(|id| id.simple().to_string().chars().take(12).collect::<String>())
                .unwrap_or_default();
            view = view.child(
                v_flex()
                    .child(
                        Label::new(format!("{title} · ×{}", entry.count)).color(if error {
                            Color::Error
                        } else {
                            Color::Default
                        }),
                    )
                    .child(caption(format!(
                        "{} · {:?} · {} · {id}",
                        time(entry.time),
                        entry.event,
                        entry.device
                    )))
                    .child(caption(step)),
            );
        }
        view.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::{Section, tests::setup};
    use gpui::TestAppContext;
    use personal_network::Event;
    use uuid::Uuid;

    #[gpui::test]
    async fn preview_saves_all_matches_once_and_never_replaces_existing_files(
        cx: &mut TestAppContext,
    ) {
        let directory = tempfile::tempdir().expect("isolated log");
        let target = directory.path().join("export.json");
        let controller = setup(directory.path(), cx);
        controller.update(cx, |state, _| {
            let journal = state.journal().expect("open log");
            for _ in 0..103 {
                journal
                    .record(Event::Model, Some("abcdef01234567"), Some(Uuid::new_v4()))
                    .expect("model error");
            }
            journal
                .record(Event::Connected, Some("abcdef01234567"), None)
                .expect("connection");
        });
        let (panel, cx) =
            cx.add_window_view(|window, cx| Panel::new(controller.clone(), window, cx));
        panel.update_in(cx, |panel, window, cx| {
            panel.section = Section::Log;
            panel.tools.errors_only = true;
            panel.tools.export.update(cx, |editor, cx| {
                editor.set_text(target.to_string_lossy().to_string(), window, cx)
            });
            panel.refresh_log(cx);
            assert_eq!(panel.tools.log_page.entries.len(), 100);
            let before = panel.tools.log_page.older;
            panel.load_log_page(before, cx);
            assert_eq!(panel.tools.log_page.entries.len(), 3);
            panel.prepare_log_export(cx);
        });
        cx.run_until_parked();
        controller.update(cx, |state, _| {
            state
                .journal()
                .expect("open log")
                .record(Event::Power, None, None)
                .expect("new event");
        });
        panel.update(cx, |panel, cx| {
            let preview = panel.tools.preview.as_ref().expect("export preview");
            assert_eq!(preview.count, 103);
            assert!(!preview.sample.contains("abcdef01234567"));
            panel.export(cx).expect("start saving");
        });
        cx.run_until_parked();
        let exported = std::fs::read(&target).expect("export");
        let entries: Vec<serde_json::Value> =
            serde_json::from_slice(&exported).expect("valid JSON");
        assert_eq!(entries.len(), 103);
        assert!(
            entries
                .iter()
                .all(|entry| entry.get("event").and_then(|value| value.as_str()) == Some("Model"))
        );
        panel.update(cx, |panel, cx| panel.prepare_log_export(cx));
        cx.run_until_parked();
        panel.update(cx, |panel, cx| {
            assert_eq!(
                panel.tools.preview.as_ref().expect("new preview").count,
                104
            );
            panel.export(cx).expect("start saving");
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read(target).expect("original export"), exported);
        assert!(controller.read_with(cx, |state, _| {
            state
                .error
                .as_ref()
                .is_some_and(|error| error.contains("Choose a new file"))
        }));
        panel.update(cx, |panel, cx| {
            panel.prepare_log_export(cx);
            panel.refresh_log(cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(panel.tools.preview.is_none() && panel.tools.preparing_log.is_none());
        });
    }
}
