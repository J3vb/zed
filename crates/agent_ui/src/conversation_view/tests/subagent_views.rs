use super::*;

#[gpui::test]
async fn test_registered_subagents_get_views_without_loading(cx: &mut TestAppContext) {
    init_test(cx);
    // This connection cannot load sessions, so views can only come from the registry.
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let (child, grandchild) = conversation_view.update(cx, |view, cx| {
        let child = create_test_acp_thread(
            Some(root_session_id),
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        );
        let grandchild = create_test_acp_thread(
            Some(acp_v2::SessionId::new("child")),
            "grandchild",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        );
        (child, grandchild)
    });

    // Registered before its parent has a view, as children replayed during a load are.
    child.update(cx, |child, cx| {
        child.register_subagent(grandchild.clone(), cx)
    });
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    cx.run_until_parked();

    conversation_view.read_with(cx, |view, cx| {
        for thread in [&child, &grandchild] {
            let session_id = thread.read(cx).session_id().clone();
            let thread_view = view
                .thread_view(&session_id)
                .unwrap_or_else(|| panic!("missing view for {session_id}"));
            assert_eq!(&thread_view.read(cx).thread, thread);
        }
    });
}

#[gpui::test]
async fn test_subagent_views_keep_the_root_thread_under_review(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let workspace = conversation_view.read_with(cx, |view, _| view.workspace.clone());
    let reviewed_thread =
        |cx: &mut VisualTestContext| cx.update(|_, cx| AgentDiff::reviewed_thread(&workspace, cx));
    assert_eq!(reviewed_thread(cx).as_ref(), Some(&root));

    let child = conversation_view.update(cx, |view, cx| {
        create_test_acp_thread(
            Some(root_session_id),
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        )
    });
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    cx.run_until_parked();
    assert!(
        conversation_view.read_with(cx, |view, _| view
            .thread_view(&acp_v2::SessionId::new("child"))
            .is_some()),
        "the subagent got its view"
    );
    assert_eq!(reviewed_thread(cx).as_ref(), Some(&root));

    conversation_view.update_in(cx, |view, window, cx| {
        view.navigate_to_thread(acp_v2::SessionId::new("child"), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        reviewed_thread(cx).as_ref(),
        Some(&root),
        "opening a subagent keeps the conversation's edits under review"
    );
}

#[gpui::test]
async fn test_referenced_subagents_load_only_without_the_subagents_rfd(cx: &mut TestAppContext) {
    init_test(cx);
    for announces_subagents in [false, true] {
        let connection = StubAgentConnection::new()
            .with_supports_load_session(true)
            .with_announced_subagents(announces_subagents);
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection), cx).await;
        let root_session_id =
            active_thread(&conversation_view, cx).read_with(cx, |view, _| view.session_id.clone());
        let referenced = acp_v2::SessionId::new("referenced");
        conversation_view.update(cx, |view, cx| {
            view.load_subagent_session(referenced.clone(), root_session_id, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            conversation_view.read_with(cx, |view, _| view.thread_view(&referenced).is_some()),
            !announces_subagents,
            "a session a tool call references is loaded only where the RFD does not apply"
        );
    }
}

#[gpui::test]
async fn test_concurrent_subagent_loads_create_one_thread_view(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) = setup_conversation_view(FakeAcpAgentServer::new(), cx).await;
    let root_session_id =
        active_thread(&conversation_view, cx).read_with(cx, |view, _| view.session_id.clone());
    let subagent_session_id = acp_v2::SessionId::new("subagent");
    let created_views = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|_, cx| {
        cx.observe_new::<ThreadView>({
            let created_views = created_views.clone();
            let subagent_session_id = subagent_session_id.clone();
            move |view, _, cx| {
                if view.session_id == subagent_session_id {
                    created_views.borrow_mut().push(cx.entity_id());
                }
            }
        })
    });

    conversation_view.update(cx, |view, cx| {
        for _ in 0..2 {
            view.load_subagent_session(subagent_session_id.clone(), root_session_id.clone(), cx);
        }
        assert_eq!(view.as_connected().expect("connected").threads.len(), 1);
    });
    cx.run_until_parked();

    let restored_view = conversation_view.read_with(cx, |view, cx| {
        let connected = view.as_connected().expect("connected");
        assert_eq!(connected.threads.len(), 2);
        assert_eq!(connected.conversation.read(cx).subscriptions.len(), 2);
        connected
            .threads
            .get(&subagent_session_id)
            .expect("restored subagent")
            .clone()
    });
    assert_eq!(
        created_views.borrow().as_slice(),
        &[restored_view.entity_id()]
    );
}
