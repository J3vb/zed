use super::*;

/// Regression test: if the inner send_task is cancelled before it can
/// fire `tx.send(...)` (e.g. because the underlying future was dropped),
/// the outer task observes `rx.await` returning `Err(Cancelled)` and
/// must still clear `running_turn` so the panel transitions out of
/// `Generating`. Without this, the agent thread is wedged in the
/// loading state until Zed restarts.
#[gpui::test]
async fn test_running_turn_cleared_when_send_task_dropped(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;

    // Handler hangs forever so the spawn at run_turn is parked inside
    // `f(this, cx).await` with `tx` still alive but unsent.
    let connection = Rc::new(FakeAgentConnection::new().on_user_message(
        |_params, _thread, _cx| {
            async move { futures::future::pending::<Result<acp_v1::PromptResponse>>().await }
                .boxed_local()
        },
    ));

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let request = thread.update(cx, |thread, cx| thread.send_raw("hello", cx));
    cx.run_until_parked();

    assert_eq!(
        thread.read_with(cx, |t, _| t.status()),
        ThreadStatus::Generating,
        "thread should be generating while the handler is parked"
    );

    // Replace the in-flight send_task with a no-op. Dropping the original
    // Task cancels its inner future, which drops `tx` without ever calling
    // `tx.send(...)`. This mirrors the production scenario where the
    // send_task future is cancelled before completion.
    thread.update(cx, |thread, _| {
        thread.running_turn.as_mut().unwrap().send_task = Task::ready(());
    });

    let result = request.await;
    assert!(
        matches!(result, Ok(None)),
        "outer task should resolve to Ok(None) on dropped tx, got {result:?}"
    );

    assert_eq!(
        thread.read_with(cx, |t, _| t.status()),
        ThreadStatus::Idle,
        "running_turn must be cleared even when tx was dropped without send"
    );
}

#[gpui::test]
async fn test_dropped_completion_waiter_does_not_leave_thread_generating(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, completion) = oneshot::channel::<()>();
    let backend_finished = Rc::new(AtomicBool::new(false));
    let statuses = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let statuses = statuses.clone();
            move |thread, event, cx| {
                if matches!(event, AcpThreadEvent::StatusChanged) {
                    statuses.borrow_mut().push(thread.read(cx).status());
                }
            }
        })
    });
    let request = thread.update(cx, |thread, cx| {
        let id = thread.register_submission(Arc::from([]), cx);
        thread.run_turn(id, cx, {
            let backend_finished = backend_finished.clone();
            async move |_, _| {
                completion.await?;
                backend_finished.store(true, SeqCst);
                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
            }
        })
    });
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.status()),
        ThreadStatus::Generating
    );
    assert!(!backend_finished.load(SeqCst));

    let submission_id = request.id;
    drop(request);
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.status()),
        ThreadStatus::Generating
    );
    complete.send(()).expect("backend should still be running");
    cx.run_until_parked();

    assert!(backend_finished.load(SeqCst));
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.status()),
        ThreadStatus::Idle
    );
    assert_eq!(
        *statuses.borrow(),
        vec![ThreadStatus::Generating, ThreadStatus::Idle]
    );
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread
                .submission(submission_id)
                .expect("settled submission")
                .state,
            SubmissionState::Completed,
        ));
    });
}
