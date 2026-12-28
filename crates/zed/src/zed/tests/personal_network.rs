use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_shutdown_guard_for_native_close_quit_and_restart(cx: &mut TestAppContext) {
    use workspace::shutdown::{self, ActiveThread, Reason};

    let app_state = init_test(cx);
    cx.update(init);
    cx.update_global::<SettingsStore, _>(|store, cx| {
        store.update_user_settings(cx, |settings| {
            settings.workspace.on_last_window_closed = Some(settings::OnLastWindowClosed::QuitApp);
            settings.workspace.confirm_quit = Some(true);
        });
    });
    let stops = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        shutdown::install(
            |_, _| {
                vec![ActiveThread {
                    project_id: "one".into(),
                    thread_id: "session".into(),
                    command_id: Uuid::from_u128(1),
                    project_name: "Testproject".into(),
                    thread_name: "Controle".into(),
                    status: "Bezig".into(),
                }]
            },
            {
                let stops = stops.clone();
                move |reason, approved, _| {
                    assert_eq!(approved.len(), 1);
                    stops.borrow_mut().push(reason);
                    Ok(true)
                }
            },
            cx,
        )
    });
    let first = Project::test(app_state.fs.clone(), None, cx).await;
    let second = Project::test(app_state.fs.clone(), None, cx).await;
    let main = cx.add_window(|window, cx| MultiWorkspace::test_new(first, window, cx));
    let extra = cx.add_window(|window, cx| MultiWorkspace::test_new(second, window, cx));
    cx.run_until_parked();
    assert!(!VisualTestContext::from_window(*extra, cx).simulate_close());
    cx.run_until_parked();
    assert_eq!(cx.windows(), vec![*main]);
    assert!(!cx.has_pending_prompt());
    assert!(stops.borrow().is_empty());

    let keep_open = if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        "Cancel"
    } else {
        "Open houden"
    };
    assert!(!VisualTestContext::from_window(*main, cx).simulate_close());
    cx.run_until_parked();
    assert!(!VisualTestContext::from_window(*main, cx).simulate_close());
    cx.run_until_parked();
    cx.simulate_prompt_answer(keep_open);
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(cx.windows(), vec![*main]);
    assert!(stops.borrow().is_empty());

    cx.dispatch_action(*main, Quit);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Threads stoppen en afsluiten");
    cx.run_until_parked();
    assert_eq!(stops.borrow().as_slice(), &[Reason::Quit]);
    assert!(!cx.has_pending_prompt());

    let restart = cx.expect_restart();
    cx.update(workspace::reload);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Threads stoppen en herstarten");
    cx.run_until_parked();
    assert!(restart.await.is_ok());
    assert_eq!(stops.borrow().as_slice(), &[Reason::Quit, Reason::Restart]);
    assert!(!cx.has_pending_prompt());
}
