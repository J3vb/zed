use super::*;

#[gpui::test]
async fn test_close_window_with_worktrees_hot_exits(cx: &mut TestAppContext) {
    init_test(cx);

    // Register TestItem as a serializable item
    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "one": "" })).await;

    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    // When there are dirty untitled items, but they can serialize, then there is no prompt.
    let item1 = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    let item2 = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_project_items(&[TestProjectItem::new(1, "1.txt", cx)])
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item1.clone()), None, true, window, cx);
        w.add_item_to_active_pane(Box::new(item2.clone()), None, true, window, cx);
    });
    let task = workspace.update_in(cx, |w, window, cx| {
        w.prepare_to_close(CloseIntent::CloseWindow, window, cx)
    });
    assert!(task.await.unwrap());
}

// See https://github.com/zed-industries/zed/issues/55726.
//
// macOS only: on Linux/Windows, closing the last window sets
// `save_last_workspace`, which preserves the session (same as `Quit`),
// so hot-exit is safe there.
#[cfg(target_os = "macos")]
#[gpui::test]
async fn test_close_window_without_worktrees_prompts(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    let task = workspace.update_in(cx, |w, window, cx| {
        w.prepare_to_close(CloseIntent::CloseWindow, window, cx)
    });
    cx.executor().run_until_parked();

    assert!(
        cx.has_pending_prompt(),
        "closing a no-folder workspace with a dirty serializable item should prompt, \
             since the workspace will not be reachable after close"
    );
    cx.simulate_prompt_answer("Don't Save");
    cx.executor().run_until_parked();

    assert!(task.await.unwrap());
}

#[cfg(target_os = "macos")]
#[gpui::test]
async fn test_cancelled_close_window_resets_removing(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    multi_workspace.update_in(cx, |mw, window, cx| {
        mw.close_window(&CloseWindow, window, cx);
    });
    cx.executor().run_until_parked();

    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.executor().run_until_parked();

    assert!(!workspace.read_with(cx, |workspace, _| workspace.removing));
    let remaining_windows = cx.update(|_window, cx| cx.windows().len());
    assert_eq!(remaining_windows, 1);
}

#[gpui::test]
async fn test_failed_close_window_resets_removing(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_save_error("simulated save failure")
            .with_project_items(&[TestProjectItem::new(1, "1.txt", cx)])
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    multi_workspace.update_in(cx, |mw, window, cx| {
        mw.close_window(&CloseWindow, window, cx);
    });
    cx.executor().run_until_parked();

    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Save");
    cx.executor().run_until_parked();

    assert!(!workspace.read_with(cx, |workspace, _| workspace.removing));
    let remaining_windows = cx.update(|_window, cx| cx.windows().len());
    assert_eq!(remaining_windows, 1);
}

#[gpui::test]
async fn test_quit_without_worktrees_hot_exits(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    let task = workspace.update_in(cx, |w, window, cx| {
        w.prepare_to_close(CloseIntent::Quit, window, cx)
    });
    cx.executor().run_until_parked();

    assert!(
        !cx.has_pending_prompt(),
        "quitting should hot-exit silently; the session restore on next \
             launch will bring the dirty buffer back"
    );
    assert!(task.await.unwrap());
}

// See https://github.com/zed-industries/zed/issues/55726.
#[gpui::test]
async fn test_replace_window_without_worktrees_prompts(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    let task = workspace.update_in(cx, |w, window, cx| {
        w.prepare_to_close(CloseIntent::ReplaceWindow, window, cx)
    });
    cx.executor().run_until_parked();

    assert!(
        cx.has_pending_prompt(),
        "replacing a workspace with a dirty serializable item should prompt, \
             since the workspace will be detached afterwards"
    );
    cx.simulate_prompt_answer("Don't Save");
    cx.executor().run_until_parked();

    assert!(task.await.unwrap());
}

#[gpui::test]
async fn test_replace_window_with_worktrees_hot_exits(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "one": "" })).await;

    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx)
            .with_dirty(true)
            .with_serialize(|| Some(Task::ready(Ok(()))))
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    let task = workspace.update_in(cx, |w, window, cx| {
        w.prepare_to_close(CloseIntent::ReplaceWindow, window, cx)
    });
    cx.executor().run_until_parked();

    assert!(
        !cx.has_pending_prompt(),
        "replacing a workspace with folder paths should hot-exit silently; \
             the buffer is recoverable by reopening the project"
    );
    assert!(task.await.unwrap());
}

#[gpui::test]
async fn test_close_window_with_failing_serialize_prompts(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx).with_dirty(true).with_serialize(|| {
            Some(Task::ready(Err(anyhow::anyhow!(
                "FOREIGN KEY constraint failed"
            ))))
        })
    });
    workspace.update_in(cx, |w, window, cx| {
        w.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    let task = workspace.update_in(cx, |w, window, cx| {
        w.prepare_to_close(CloseIntent::CloseWindow, window, cx)
    });
    cx.executor().run_until_parked();

    // The failing serialization must not short-circuit the close; a
    // save/discard prompt must be shown for the dirty scratch item.
    assert!(
        cx.has_pending_prompt(),
        "a save/discard prompt should be shown for the dirty scratch item \
             when its serialization fails"
    );
    cx.simulate_prompt_answer("Don't Save");
    cx.executor().run_until_parked();

    // Preparing to close succeeds, even though serialization failed.
    assert!(task.await.unwrap());
}
