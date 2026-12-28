use super::*;

// Registers its focus handle as a reopenable picker on construction, like a real
// `Picker` does, so the modal layer recognizes it by focus identity.
struct ReopenableTestModal(FocusHandle);

impl ReopenableTestModal {
    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        register_reopenable_picker(&focus_handle, cx);
        Self(focus_handle)
    }
}

impl EventEmitter<DismissEvent> for ReopenableTestModal {}

impl Focusable for ReopenableTestModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.0.clone()
    }
}

impl ModalView for ReopenableTestModal {}

impl Render for ReopenableTestModal {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<ReopenableTestModal>,
    ) -> impl IntoElement {
        div().track_focus(&self.0)
    }
}

#[gpui::test]
async fn test_reopen_last_picker(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    // A non-reopenable modal is dropped on dismissal and cannot be revealed.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_modal(window, cx, TestModal::new);
    });
    cx.executor().run_until_parked();
    assert!(workspace.read_with(cx, |workspace, cx| {
        workspace.active_modal::<TestModal>(cx).is_some()
    }));
    workspace.update_in(cx, |workspace, window, cx| {
        let revealed = workspace.modal_layer.update(cx, |modal_layer, cx| {
            modal_layer.hide_modal(window, cx);
            modal_layer.reveal_stashed_modal(window, cx)
        });
        assert!(!revealed, "a non-reopenable modal should not be revealable");
    });

    // A reopenable modal is stashed on dismissal and revealed as the *same*
    // entity, so its prior state is preserved exactly.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_modal(window, cx, ReopenableTestModal::new);
    });
    cx.executor().run_until_parked();
    let original_id = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_modal::<ReopenableTestModal>(cx)
            .unwrap()
            .entity_id()
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .modal_layer
            .update(cx, |modal_layer, cx| modal_layer.hide_modal(window, cx));
    });
    cx.executor().run_until_parked();
    assert!(workspace.read_with(cx, |workspace, cx| {
        workspace.active_modal::<ReopenableTestModal>(cx).is_none()
    }));
    workspace.update_in(cx, |workspace, window, cx| {
        let revealed = workspace.modal_layer.update(cx, |modal_layer, cx| {
            modal_layer.reveal_stashed_modal(window, cx)
        });
        assert!(revealed, "a reopenable modal should be revealable");
    });
    cx.executor().run_until_parked();
    let revealed_id = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_modal::<ReopenableTestModal>(cx)
            .unwrap()
            .entity_id()
    });
    assert_eq!(
        original_id, revealed_id,
        "reveal should restore the same modal entity rather than building a new one"
    );

    workspace.update_in(cx, |workspace, window, cx| {
        let revealed = workspace.modal_layer.update(cx, |modal_layer, cx| {
            modal_layer.reveal_stashed_modal(window, cx)
        });
        assert!(!revealed, "reveal should be a no-op while a modal is open");
    });

    // A non-reopenable modal must not discard the stash, which is what lets the
    // command palette be used to trigger the reopen.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .modal_layer
            .update(cx, |modal_layer, cx| modal_layer.hide_modal(window, cx));
        workspace.toggle_modal(window, cx, TestModal::new);
    });
    cx.executor().run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        let revealed = workspace.modal_layer.update(cx, |modal_layer, cx| {
            modal_layer.hide_modal(window, cx);
            modal_layer.reveal_stashed_modal(window, cx)
        });
        assert!(
            revealed,
            "a non-reopenable modal must not discard the stash"
        );
    });
    cx.executor().run_until_parked();

    // Reopen triggered from within a modal that dismisses asynchronously and
    // dispatches the action in the same cycle, as the command palette does.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .modal_layer
            .update(cx, |modal_layer, cx| modal_layer.hide_modal(window, cx));
        workspace.toggle_modal(window, cx, TestModal::new);
    });
    cx.executor().run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        // Mirror the command palette's confirm: emit DismissEvent on itself and
        // dispatch the reopen action within the same update.
        let palette = workspace.active_modal::<TestModal>(cx).unwrap();
        palette.update(cx, |_, cx| cx.emit(DismissEvent));
        workspace.reopen_last_picker(&ReopenLastPicker, window, cx);
    });
    cx.executor().run_until_parked();
    assert!(
        workspace.read_with(cx, |workspace, cx| workspace
            .active_modal::<ReopenableTestModal>(cx)
            .is_some()),
        "reopen triggered from within a dismissing modal should reveal the stash"
    );
}

#[gpui::test]
async fn test_reopen_last_picker_with_active_leader_modal(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    // Stash a reopenable modal.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_modal(window, cx, ReopenableTestModal::new);
    });
    cx.executor().run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .modal_layer
            .update(cx, |modal_layer, cx| modal_layer.hide_modal(window, cx));
    });
    cx.executor().run_until_parked();

    // A non-reopenable modal is already active when the reopen fires, and it
    // dismisses *after* the action rather than before it.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_modal(window, cx, TestModal::new);
    });
    cx.executor().run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        // Reopen fires first (chord completes and dispatches the action)...
        workspace.reopen_last_picker(&ReopenLastPicker, window, cx);
        // ...then the modal dismisses
        let modal = workspace.active_modal::<TestModal>(cx).unwrap();
        modal.update(cx, |_, cx| cx.emit(DismissEvent));
    });
    cx.executor().run_until_parked();
    assert!(
        workspace.read_with(cx, |workspace, cx| workspace
            .active_modal::<ReopenableTestModal>(cx)
            .is_some()),
        "reopen with an active modal that dismisses after the action should reveal the stash"
    );
}
