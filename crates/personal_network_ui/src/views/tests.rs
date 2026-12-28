use super::*;
use crate::{
    Preferences,
    desktop::{Selection, Tab},
    install,
};
use agent_ui::test_support::init_test;
use gpui::{TestAppContext, VisualTestContext};
use personal_network::{Phase, Progress, Rights, SharedProject};
use std::path::Path;
use tempfile::tempdir;

#[test]
fn profiles_have_distinct_credential_targets() {
    let first = Path::new("first-profile");
    let other = Path::new("another-profile");
    let keys = [
        crate::CLIENT_KEY,
        crate::HOST_KEY,
        crate::PASSWORD_KEY,
        crate::BACKUP_KEY,
    ];
    let mut targets = std::collections::BTreeSet::new();
    for key in keys {
        for directory in [first, other] {
            let target = crate::credential_target(key, directory);
            assert!(!target.contains("profile"));
            assert!(targets.insert(target));
        }
    }
}

#[gpui::test]
async fn server_mode_pauses_notebook_sync_before_starting_any_listener(cx: &mut TestAppContext) {
    let directory = tempdir().expect("isolated preferences");
    Preferences {
        mode: Mode::Server,
        ..Preferences::default()
    }
    .save(directory.path())
    .expect("write preferences");
    let controller = setup(directory.path(), cx);
    controller.read_with(cx, |state, cx| {
        let store = second_brain_ui::SecondBrainStore::global(cx);
        assert!(store.read(cx).server_mode());
        assert!(!store.read(cx).sharing_notes());
        assert!(state.hosting.is_none());
    });
}

pub(super) fn setup(root: &Path, cx: &mut TestAppContext) -> Entity<Controller> {
    init_test(cx);
    cx.update(|cx| {
        second_brain_ui::SecondBrainStore::init_global(root.join("notebook-state"), cx);
        install(root.to_owned(), cx);
        Controller::global(cx)
    })
}

fn change_mode(panel: &Entity<Panel>, mode: Mode, cx: &mut VisualTestContext) {
    panel.update_in(cx, |panel, window, cx| panel.mode(mode, window, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let state = panel.controller.read(cx);
        assert!(state.preferences.mode == mode);
        let notes = second_brain_ui::SecondBrainStore::global(cx);
        assert_eq!(notes.read(cx).server_mode(), mode == Mode::Server);
        assert!(!notes.read(cx).sharing_notes());
        assert!(state.error.is_none());
        assert!(state.hosting.is_none());
        assert!(state.desktop.connection.is_none());
        assert!(!state.preferences.auto_start);
    });
}

#[gpui::test]
async fn modes_only_change_on_request_and_panels_render_without_a_server(cx: &mut TestAppContext) {
    let directory = tempdir().expect("isolated network directory");
    let controller = setup(directory.path(), cx);
    let (panel, cx) = cx.add_window_view(|window, cx| Panel::new(controller.clone(), window, cx));
    cx.run_until_parked();
    assert!(controller.read_with(cx, |state, _| state.preferences.mode == Mode::Standalone));
    assert!(!directory.path().join("preferences.json").exists());
    change_mode(&panel, Mode::Server, cx);
    for section in [
        Section::Connection,
        Section::Devices,
        Section::Backups,
        Section::Log,
    ] {
        panel.update(cx, |panel, cx| {
            panel.section = section;
            if section == Section::Log {
                panel.refresh_log(cx);
            }
            cx.notify();
        });
        cx.run_until_parked();
    }
    change_mode(&panel, Mode::Client, cx);
    change_mode(&panel, Mode::Standalone, cx);
    let saved = Preferences::read(directory.path()).expect("read temporary preferences");
    assert!(saved.mode == Mode::Standalone && saved.shares.is_empty());
    assert!(!directory.path().join("control.sqlite").exists());
}

#[gpui::test]
async fn invalid_input_stays_disconnected_and_credentials_are_never_saved(cx: &mut TestAppContext) {
    let directory = tempdir().expect("isolated network directory");
    let controller = setup(directory.path(), cx);
    let (panel, cx) = cx.add_window_view(|window, cx| Panel::new(controller.clone(), window, cx));
    for mode in [Mode::Client, Mode::Server] {
        change_mode(&panel, mode, cx);
        panel.update_in(cx, |panel, window, cx| {
            panel
                .address
                .update(cx, |editor, cx| editor.set_text("invalid", window, cx));
            panel.secrets.password.update(cx, |editor, cx| {
                editor.set_text("example-secret", window, cx)
            });
            panel.submit(window, cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, cx| {
            assert!(panel.secrets.password.read(cx).text(cx).is_empty());
            let state = panel.controller.read(cx);
            assert!(state.error.is_some());
            assert!(!state.busy && state.hosting.is_none() && state.desktop.connection.is_none());
        });
        let saved =
            std::fs::read_to_string(directory.path().join("preferences.json")).expect("settings");
        assert!(!saved.contains("example-secret"));
    }
}

struct ProjectsWindow {
    search: Entity<Editor>,
    scroll: ScrollHandle,
}

impl Render for ProjectsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .children(title_button(window, cx))
            .children(remote_projects(self.search.clone(), window, cx))
            .child(settings(&self.scroll, window, cx))
    }
}

#[gpui::test]
async fn title_settings_and_all_shared_project_tabs_can_rerender_together(cx: &mut TestAppContext) {
    let directory = tempdir().expect("isolated network directory");
    let controller = setup(directory.path(), cx);
    let (window, cx) = cx.add_window_view(|window, cx| {
        crate::observe_client_mode(cx);
        ProjectsWindow {
            search: input("Find a project", "", false, window, cx),
            scroll: ScrollHandle::new(),
        }
    });
    controller.update(cx, |state, cx| {
        state.preferences.mode = Mode::Client;
        state.desktop.projects = vec![SharedProject {
            id: "one".into(),
            name: "Isolated".into(),
            rights: Rights {
                agent: true,
                edit: false,
                terminal: true,
                notes: true,
            },
        }];
        state.desktop.hostname = "Test laptop".into();
        state.desktop.last_seen = Some(1);
        cx.notify();
    });
    cx.run_until_parked();
    for tab in [Tab::Threads, Tab::Files, Tab::Notes, Tab::Terminal] {
        for item in [None, Some("example".to_owned())] {
            controller.update(cx, |state, cx| {
                let desktop = &mut state.desktop;
                desktop.select(Selection {
                    project: "one".into(),
                    tab,
                    item,
                });
                desktop.entries = vec![("example".into(), "Example".into())];
                match tab {
                    Tab::Threads => desktop.thread = Some(Progress::new(Phase::Running, "output")),
                    Tab::Files => {
                        let draft = desktop.drafts.entry(desktop.selection.clone()).or_default();
                        draft.version = "one".into();
                        draft.text = "read only".into();
                    }
                    Tab::Notes => desktop.note = Some("Isolated note".into()),
                    Tab::Terminal => {}
                }
                cx.notify();
            });
            cx.run_until_parked();
            window.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
    }
    assert!(controller.read_with(cx, |state, _| state.desktop.connection.is_none()));
    assert!(!directory.path().join("preferences.json").exists());
}

#[gpui::test]
async fn secrets_are_limited_to_one_panel_and_expire_on_navigation(cx: &mut TestAppContext) {
    use personal_backup::RecoveryCode;
    let directory = tempdir().expect("isolated network directory");
    let controller = setup(directory.path(), cx);
    let (panel, cx) = cx.add_window_view(|window, cx| Panel::new(controller, window, cx));
    change_mode(&panel, Mode::Server, cx);
    panel.update(cx, |panel, cx| {
        panel.section = Section::Backups;
        panel.display_code(gpui::Task::ready(RecoveryCode::generate()), cx);
    });
    cx.run_until_parked();
    assert!(panel.read_with(cx, |panel, _| panel.secrets.code.is_some()));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(60));
    cx.run_until_parked();
    assert!(panel.read_with(cx, |panel, _| !panel.secrets.showing()));
    panel.update_in(cx, |panel, window, cx| {
        panel.secrets.password.update(cx, |editor, cx| {
            editor.set_text("temporary-test-value", window, cx)
        });
        panel.secrets.recovery.update(cx, |editor, cx| {
            editor.set_text("temporary-test-value", window, cx)
        });
        panel.display_code(gpui::Task::ready(RecoveryCode::generate()), cx);
    });
    cx.run_until_parked();
    change_mode(&panel, Mode::Client, cx);
    panel.read_with(cx, |panel, cx| {
        assert!(!panel.secrets.showing());
        assert!(panel.secrets.recovery.read(cx).text(cx).is_empty());
        assert!(panel.secrets.password.read(cx).text(cx).is_empty());
    });
}
