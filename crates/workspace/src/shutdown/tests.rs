use std::cell::RefCell;

use fs::FakeFs;
use gpui::{AppContext as _, TestAppContext};
use project::Project;
use settings::SettingsStore;

use super::*;
use crate::{
    CloseWindow,
    item::test::{TestItem, TestProjectItem},
};

fn execution(id: u128) -> ActiveThread {
    ActiveThread {
        project_id: "first".into(),
        thread_id: "session".into(),
        command_id: Uuid::from_u128(id),
        project_name: "Testproject".into(),
        thread_name: "Controle".into(),
        status: "Bezig".into(),
    }
}

fn init(cx: &mut TestAppContext) {
    crate::tests::init_test(cx);
    cx.update_global::<SettingsStore, _>(|store, cx| {
        store.update_user_settings(cx, |settings| {
            settings.workspace.on_last_window_closed = Some(settings::OnLastWindowClosed::QuitApp);
            settings.workspace.confirm_quit = Some(false);
        });
    });
}

fn keep_open() -> &'static str {
    if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        "Cancel"
    } else {
        "Open houden"
    }
}

#[test]
fn warning_counts_threads_across_projects_and_includes_pending_work() {
    let queued = ActiveThread {
        status: "In de wachtrij".into(),
        ..execution(2)
    };
    let waiting = ActiveThread {
        project_id: "second".into(),
        project_name: "Tweede project".into(),
        thread_name: "Vraag".into(),
        status: "Wacht op toestemming".into(),
        ..execution(3)
    };
    let (message, details, buttons) = warning(Reason::Quit, &[execution(1), queued, waiting], true);
    assert_eq!(
        message,
        "Er zijn nog 2 threads bezig. Wil je Zed-Personal afsluiten?"
    );
    assert!(details.contains("Controle — Testproject — Bezig"));
    assert!(details.contains("Controle — Testproject — In de wachtrij"));
    assert!(details.contains("Vraag — Tweede project — Wacht op toestemming"));
    assert_eq!(
        buttons,
        [
            PromptButton::cancel("Open houden"),
            PromptButton::new("Threads stoppen en afsluiten")
        ]
    );
    let (message, _, buttons) = warning(Reason::Quit, &[execution(1)], false);
    assert_eq!(
        message,
        "Er is nog 1 thread bezig. Wil je Zed-Personal afsluiten?"
    );
    assert_eq!(buttons.first(), Some(&PromptButton::cancel("Cancel")));
}

#[test]
fn authorizations_only_cover_approved_executions() {
    let approved = [execution(1), execution(2)];
    assert!(covers(&approved, &[]));
    assert!(covers(
        &approved,
        &[ActiveThread {
            status: "Wacht".into(),
            ..execution(2)
        }]
    ));
    assert!(!covers(&approved, &[execution(3)]));
    assert!(!covers(
        &approved,
        &[ActiveThread {
            project_id: "other".into(),
            ..execution(1)
        }]
    ));
    assert!(!covers(
        &approved,
        &[ActiveThread {
            thread_id: "other".into(),
            ..execution(1)
        }]
    ));
}

#[gpui::test]
async fn save_cancellation_and_late_work_keep_the_window_open(cx: &mut TestAppContext) {
    init(cx);
    let work = Rc::new(RefCell::new(vec![execution(1)]));
    let stopped = Rc::new(Cell::new(false));
    cx.update(|cx| {
        install(
            {
                let work = work.clone();
                move |_, _| work.borrow().clone()
            },
            {
                let stopped = stopped.clone();
                move |_, _, _| {
                    stopped.set(true);
                    Ok(true)
                }
            },
            cx,
        )
    });

    let project = Project::test(FakeFs::new(cx.executor()), None, cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_project_items(&[TestProjectItem::new(1, "test.txt", cx)])
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });
    multi_workspace.update_in(cx, |multi_workspace, window, cx| {
        multi_workspace.close_window(&CloseWindow, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_prompt_answer("Threads stoppen en afsluiten");
    cx.run_until_parked();
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(!workspace.read_with(cx, |workspace, _| workspace.removing));
    assert!(item.read_with(cx, |item, _| item.is_dirty));
    assert!(!stopped.get());

    work.borrow_mut().clear();
    multi_workspace.update_in(cx, |multi_workspace, window, cx| {
        multi_workspace.close_window(&CloseWindow, window, cx)
    });
    cx.run_until_parked();
    work.borrow_mut().push(execution(2));
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert_eq!(item.read_with(cx, |item, _| item.save_count), 1);
    assert!(
        cx.pending_prompt()
            .is_some_and(|(message, _)| message.starts_with("Er is nog 1 thread"))
    );
    cx.simulate_prompt_answer(keep_open());
    cx.run_until_parked();
    assert!(!workspace.read_with(cx, |workspace, _| workspace.removing));
    assert_eq!(cx.windows().len(), 1);
    assert!(!stopped.get());
}

#[gpui::test]
async fn cancelling_quit_keeps_prepared_windows_with_hosted_work(cx: &mut TestAppContext) {
    init(cx);
    let stopped = Rc::new(Cell::new(false));
    cx.update(|cx| {
        install(
            |_, _| vec![execution(1)],
            {
                let stopped = stopped.clone();
                move |_, _, _| {
                    stopped.set(true);
                    Ok(true)
                }
            },
            cx,
        )
    });
    let dirty = Project::test(FakeFs::new(cx.executor()), None, cx).await;
    let clean = Project::test(FakeFs::new(cx.executor()), None, cx).await;
    let dirty = cx.add_window(|window, cx| MultiWorkspace::test_new(dirty, window, cx));
    assert!(
        dirty
            .update(cx, |multi_workspace, window, cx| {
                let item = cx.new(|cx| TestItem::new(cx).with_dirty(true));
                multi_workspace.workspace().update(cx, |workspace, cx| {
                    workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);
                });
            })
            .is_ok()
    );
    let clean = cx.add_window(|window, cx| MultiWorkspace::test_new(clean, window, cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| clean.is_active(cx)), Some(true));
    let quit = cx.spawn(async move |mut cx| prepare_to_quit(Reason::Quit, &mut cx).await);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Threads stoppen en afsluiten");
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| dirty.is_active(cx)), Some(true));
    cx.simulate_prompt_answer("Cancel");
    assert!(!quit.await);
    assert_eq!(cx.windows().len(), 2);
    assert!(!stopped.get());
}

#[gpui::test]
async fn idle_host_keeps_normal_quit_confirmation(cx: &mut TestAppContext) {
    init(cx);
    cx.update_global::<SettingsStore, _>(|store, cx| {
        store.update_user_settings(cx, |settings| settings.workspace.confirm_quit = Some(true));
    });
    let stopped = Rc::new(Cell::new(false));
    cx.update(|cx| {
        install(
            |_, _| Vec::new(),
            {
                let stopped = stopped.clone();
                move |_, approved, _| {
                    assert!(approved.is_empty());
                    stopped.set(true);
                    Ok(true)
                }
            },
            cx,
        )
    });
    let project = Project::test(FakeFs::new(cx.executor()), None, cx).await;
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
    cx.run_until_parked();
    let quit = cx.spawn(async move |mut cx| prepare_to_quit(Reason::Quit, &mut cx).await);
    cx.run_until_parked();
    assert!(
        cx.pending_prompt()
            .is_some_and(|(message, _)| message == "Are you sure you want to quit?")
    );
    cx.simulate_prompt_answer("Cancel");
    assert!(!quit.await);
    assert!(!stopped.get());
    assert_eq!(cx.windows(), vec![*window]);

    let quit = cx.spawn(async move |mut cx| prepare_to_quit(Reason::Quit, &mut cx).await);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Quit");
    assert!(quit.await);
    assert!(stopped.get());
    assert!(!cx.has_pending_prompt());
}

#[gpui::test]
async fn new_execution_while_prompted_requires_new_consent(cx: &mut TestAppContext) {
    init(cx);
    let work = Rc::new(RefCell::new(vec![execution(1)]));
    cx.update(|cx| {
        install(
            {
                let work = work.clone();
                move |_, _| work.borrow().clone()
            },
            |reason, approved, _| {
                assert_eq!(reason, Reason::ChangeMode);
                assert_eq!(approved, &[execution(2)]);
                Ok(true)
            },
            cx,
        )
    });
    let cx = cx.add_empty_window();
    let change = cx.update(|window, cx| confirm_and_stop(Reason::ChangeMode, window, cx));
    cx.run_until_parked();
    work.replace(vec![execution(2)]);
    cx.simulate_prompt_answer("Threads stoppen en van modus wisselen");
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Threads stoppen en van modus wisselen");
    assert!(change.await);
    assert!(!cx.has_pending_prompt());
}

#[gpui::test]
async fn atomic_gate_rejects_late_arrival_and_waits_for_stop(cx: &mut TestAppContext) {
    init(cx);
    let work = Rc::new(RefCell::new(Vec::new()));
    let (finished, stopping) = futures::channel::oneshot::channel();
    let stopping = RefCell::new(Some(stopping));
    cx.update(|cx| {
        install_async(
            {
                let work = work.clone();
                move |_, _| work.borrow().clone()
            },
            move |reason, approved, cx| {
                assert_eq!(reason, Reason::StopServer);
                if approved.is_empty() {
                    work.borrow_mut().push(execution(1));
                    return Ok(None);
                }
                assert_eq!(approved, &[execution(1)]);
                let stopping = stopping.borrow_mut().take().context("duplicate stop")?;
                Ok(Some(cx.spawn(async move |_| {
                    stopping.await?;
                    Ok(())
                })))
            },
            cx,
        )
    });
    let cx = cx.add_empty_window();
    let stop = cx.update(|window, cx| confirm_and_stop(Reason::StopServer, window, cx));
    cx.run_until_parked();
    cx.simulate_prompt_answer("Threads en server stoppen");
    cx.run_until_parked();
    let duplicate = cx.update(|window, cx| confirm_and_stop(Reason::RestartServer, window, cx));
    assert!(!duplicate.await);
    assert!(finished.send(()).is_ok());
    assert!(stop.await);
}

#[gpui::test]
async fn idle_server_still_closes_admission_and_errors_keep_zed_open(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        install_async(
            |_, _| Vec::new(),
            |_, approved, _| {
                assert!(approved.is_empty());
                Ok(Some(Task::ready(Err(anyhow::anyhow!(
                    "simulated persistence failure"
                )))))
            },
            cx,
        )
    });
    let cx = cx.add_empty_window();
    let restart = cx.update(|window, cx| confirm_and_stop(Reason::RestartServer, window, cx));
    cx.run_until_parked();
    assert!(
        cx.pending_prompt()
            .is_some_and(|(message, _)| message == "Zed-Personal blijft open.")
    );
    cx.simulate_prompt_answer("OK");
    assert!(!restart.await);
}
