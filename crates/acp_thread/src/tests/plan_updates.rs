use super::*;

#[gpui::test]
async fn test_keyed_plan_selection_and_empty_snapshots(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let entries = vec![acp_v2::PlanEntry::new(
            "Same task",
            acp_v2::PlanEntryPriority::Medium,
            acp_v2::PlanEntryStatus::Pending,
        )];
        thread.upsert_plan_items(acp_v2::PlanItems::new("a", entries.clone()), None, cx);
        let first_markdown = thread.plan().expect("A").entries()[0].content.clone();
        thread.upsert_plan_items(acp_v2::PlanItems::new("b", entries.clone()), None, cx);
        let second_markdown = thread
            .plan()
            .expect("new B selects despite identical contents")
            .entries()[0]
            .content
            .clone();
        assert_ne!(
            first_markdown, second_markdown,
            "identity owns its render cache"
        );
        thread.upsert_plan_items(
            acp_v2::PlanItems::new("a", entries.clone()).meta(acp_v2::Meta::new()),
            Some(acp_v2::Meta::new()),
            cx,
        );
        assert_eq!(thread.visible_plan, Some(PlanIdentity::Keyed("b".into())));
        thread.upsert_plan_items(acp_v2::PlanItems::new("empty", vec![]), None, cx);
        assert_eq!(
            thread.visible_plan,
            Some(PlanIdentity::Keyed("b".into())),
            "a new empty plan does not hide the visible one"
        );
        thread.upsert_plan_items(acp_v2::PlanItems::new("a", entries.clone()), None, cx);
        assert_eq!(thread.visible_plan, Some(PlanIdentity::Keyed("b".into())));
        let mut changed = entries.clone();
        changed[0].content = "Changed".into();
        thread.upsert_plan_items(acp_v2::PlanItems::new("a", changed), None, cx);
        assert_eq!(thread.visible_plan, Some(PlanIdentity::Keyed("a".into())));
        assert_eq!(
            thread.plan().expect("A reopens").entries()[0].content,
            first_markdown
        );
        thread.upsert_plan_items(acp_v2::PlanItems::new("b", vec![]), None, cx);
        assert_eq!(
            thread.visible_plan,
            Some(PlanIdentity::Keyed("a".into())),
            "emptying a hidden plan does not select it"
        );
        thread.upsert_plan_items(acp_v2::PlanItems::new("c", entries.clone()), None, cx);
        assert_eq!(thread.visible_plan, Some(PlanIdentity::Keyed("c".into())));
        thread.upsert_plan_items(acp_v2::PlanItems::new("c", vec![]), None, cx);
        assert_eq!(
            thread.visible_plan,
            Some(PlanIdentity::Keyed("a".into())),
            "emptying the visible plan falls back to the most recently changed non-empty plan"
        );
        assert!(
            thread
                .plan_by_id(&"c".into())
                .expect("empty C retained")
                .entries()
                .is_empty(),
            "the empty update still replaces C's content"
        );
        thread.upsert_plan_items(acp_v2::PlanItems::new("c", entries), None, cx);
        assert_eq!(thread.visible_plan, Some(PlanIdentity::Keyed("c".into())));
        assert_eq!(thread.plan().expect("C refilled").entries().len(), 1);
        thread.clear_plan(cx);
        thread.upsert_plan_items(acp_v2::PlanItems::new("b", vec![]), None, cx);
        thread.upsert_plan_items(acp_v2::PlanItems::new("d", vec![]), None, cx);
        assert!(thread.plan().is_none(), "empty plans do not undo dismissal");
        assert!(
            thread
                .plan_by_id(&"b".into())
                .expect("empty B retained")
                .entries()
                .is_empty()
        );
        assert_eq!(
            thread
                .plan_by_id(&"a".into())
                .expect("A retained")
                .entries()
                .len(),
            1
        );
        assert!(thread.entries().is_empty());
    });
}

#[gpui::test]
async fn test_keyed_plan_content_types_and_removal(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let entries = vec![acp_v2::PlanEntry::new(
            "Task",
            acp_v2::PlanEntryPriority::Medium,
            acp_v2::PlanEntryStatus::Pending,
        )];
        thread.upsert_plan_items(acp_v2::PlanItems::new("items", entries), None, cx);
        thread.upsert_plan_markdown(
            acp_v2::PlanMarkdown::new("doc", "# Design\n- step"),
            None,
            cx,
        );
        let PlanContent::Markdown { markdown, path } =
            &thread.plan().expect("markdown plan").content
        else {
            panic!("markdown plan is visible");
        };
        assert_eq!(path, &None);
        let markdown = markdown.clone();
        assert_eq!(markdown.read(cx).source(), "# Design\n- step");

        thread.clear_plan(cx);
        thread.upsert_plan_markdown(
            acp_v2::PlanMarkdown::new("doc", "# Design\n- step"),
            None,
            cx,
        );
        assert!(
            thread.plan().is_none(),
            "identical markdown keeps dismissal"
        );
        thread.upsert_plan_markdown(
            acp_v2::PlanMarkdown::new("doc", "# Design\n- step\n- another"),
            None,
            cx,
        );
        let PlanContent::Markdown {
            markdown: updated, ..
        } = &thread.plan().expect("changed markdown").content
        else {
            panic!("markdown plan is visible");
        };
        assert_eq!(updated, &markdown, "markdown is updated in place");

        thread.clear_plan(cx);
        thread.upsert_plan_markdown(
            acp_v2::PlanMarkdown::new("doc", "# Design\n- step\n- another")
                .path(path!("/tmp/plan.md")),
            None,
            cx,
        );
        let plan = thread.plan().expect("naming the plan's file is a change");
        let PlanContent::Markdown {
            markdown: with_path,
            path,
        } = &plan.content
        else {
            panic!("markdown plan is visible");
        };
        assert_eq!(with_path, &markdown, "the content is still shown");
        assert_eq!(path.as_deref(), Some(Path::new(path!("/tmp/plan.md"))));
        assert!(plan.entries().is_empty());
        assert!(!plan.is_empty(cx));

        thread.upsert_plan_markdown(
            acp_v2::PlanMarkdown::new("doc", "# Design\n- step\n- another").path("plan.md"),
            None,
            cx,
        );
        assert!(
            matches!(
                &thread.plan().expect("markdown plan").content,
                PlanContent::Markdown { path: None, .. }
            ),
            "a relative path means the plan has no file"
        );

        thread.remove_plan("doc".into(), cx);
        assert!(thread.plan_by_id(&"doc".into()).is_none());
        assert_eq!(
            thread.visible_plan,
            Some(PlanIdentity::Keyed("items".into())),
            "removing the visible plan falls back to the most recently changed plan"
        );

        thread.upsert_plan_items(acp_v2::PlanItems::new("empty", vec![]), None, cx);
        thread.upsert_plan_markdown(acp_v2::PlanMarkdown::new("other", "Other"), None, cx);
        thread.remove_plan("other".into(), cx);
        assert_eq!(
            thread.visible_plan,
            Some(PlanIdentity::Keyed("items".into())),
            "fallback skips empty plans"
        );

        thread.upsert_plan_markdown(acp_v2::PlanMarkdown::new("other", "Other"), None, cx);
        thread.clear_plan(cx);
        thread.remove_plan("other".into(), cx);
        assert!(thread.plan().is_none(), "removal does not undo dismissal");

        thread.remove_plan("missing".into(), cx);
        assert!(thread.plan_by_id(&"items".into()).is_some());
        assert!(thread.entries().is_empty());
    });
}

#[gpui::test]
async fn test_v1_plan_update_and_removal(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
            for update in [
                json!({"sessionUpdate": "plan_update", "plan": {"type": "items", "planId": "a",
                    "entries": [{"content": "Step", "priority": "high", "status": "in_progress"}]}}),
                json!({"sessionUpdate": "plan_update", "plan": {"type": "markdown", "planId": "b",
                    "content": "Notes", "path": path!("/tmp/plan.md")},
                    "_meta": {"scope": "update"}}),
            ] {
                thread
                    .handle_session_update(serde_json::from_value(update).expect("v1 update"), cx)
                    .expect("plan update applies");
            }
            let items = thread.plan_by_id(&"a".into()).expect("items plan");
            assert_eq!(items.stats().pending, 1);
            let markdown = thread.plan().expect("markdown plan is visible");
            assert!(matches!(
                &markdown.content,
                PlanContent::Markdown { path: Some(path), .. }
                    if path == Path::new(path!("/tmp/plan.md"))
            ));
            assert_eq!(
                markdown.update_meta,
                Some(acp_v2::Meta::from_iter([("scope".into(), json!("update"))]))
            );

            thread
                .handle_session_update(
                    serde_json::from_value(json!({"sessionUpdate": "plan_removed", "planId": "b"}))
                        .expect("v1 removal"),
                    cx,
                )
                .expect("plan removal applies");
            assert!(thread.plan_by_id(&"b".into()).is_none());
            assert_eq!(thread.visible_plan, Some(PlanIdentity::Keyed("a".into())));
        });
}

#[gpui::test]
async fn test_legacy_plan_cleanup_does_not_mutate_keyed_plans(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let keyed = acp_v2::PlanItems::new(
        "legacy",
        vec![
            acp_v2::PlanEntry::new(
                "Keyed completion",
                acp_v2::PlanEntryPriority::High,
                acp_v2::PlanEntryStatus::Completed,
            ),
            acp_v2::PlanEntry::new(
                "Keyed cancellation",
                acp_v2::PlanEntryPriority::Low,
                acp_v2::PlanEntryStatus::Cancelled,
            ),
        ],
    )
    .meta(acp_v2::Meta::from_iter([("keyed".into(), json!(true))]));
    thread.update(cx, |thread, cx| {
        let legacy = acp_v1::Plan::new(vec![
            acp_v1::PlanEntry::new(
                "Done",
                acp_v1::PlanEntryPriority::High,
                acp_v1::PlanEntryStatus::Completed,
            ),
            acp_v1::PlanEntry::new(
                "Pending",
                acp_v1::PlanEntryPriority::Medium,
                acp_v1::PlanEntryStatus::Pending,
            )
            .meta(acp_v1::Meta::new()),
        ])
        .meta(acp_v1::Meta::from_iter([("legacy".into(), json!(true))]));
        thread
            .update_plan(legacy.clone(), cx)
            .expect("legacy snapshot");
        assert_eq!(thread.plan().expect("legacy plan").meta, legacy.meta);
        assert_eq!(thread.plan().expect("legacy plan").update_meta, None);
        assert_eq!(
            thread.plan().expect("legacy plan").entries()[1].source.meta,
            Some(acp_v2::Meta::new())
        );
        thread.clear_plan(cx);
        assert!(thread.plan().is_none());
        thread
            .update_plan(legacy, cx)
            .expect("identical legacy update restores the panel");
        assert_eq!(
            thread.plan().expect("legacy compatibility").entries().len(),
            2
        );
        thread.upsert_plan_items(keyed.clone(), None, cx);
        assert_eq!(thread.plans.len(), 2, "legacy has no reserved protocol ID");
    });
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.visible_plan,
            Some(PlanIdentity::Keyed("legacy".into()))
        );
        let retained = thread.plan_by_id(&keyed.plan_id).expect("keyed plan");
        assert_eq!(retained.meta, keyed.meta);
        assert_eq!(retained.entries().len(), keyed.entries.len());
        for (entry, expected) in retained.entries().iter().zip(&keyed.entries) {
            assert_eq!(&entry.source, expected);
        }
        let legacy = thread
            .plans
            .get(&PlanIdentity::Legacy)
            .expect("legacy record");
        assert_eq!(legacy.entries().len(), 1);
        assert_eq!(legacy.entries()[0].source.content, "Pending");
    });
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn is running");
    request.await.expect("turn completes");
}
