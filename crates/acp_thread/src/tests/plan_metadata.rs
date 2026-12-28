use super::*;

#[test]
fn test_legacy_plan_entry_conversion_preserves_fields() {
    for priority in [
        acp_v1::PlanEntryPriority::High,
        acp_v1::PlanEntryPriority::Medium,
        acp_v1::PlanEntryPriority::Low,
    ] {
        for status in [
            acp_v1::PlanEntryStatus::Pending,
            acp_v1::PlanEntryStatus::InProgress,
            acp_v1::PlanEntryStatus::Completed,
        ] {
            for meta in [
                None,
                Some(acp_v1::Meta::new()),
                Some(acp_v1::Meta::from_iter([(
                    "nested".into(),
                    json!({"value": [1, null]}),
                )])),
            ] {
                let entry =
                    acp_v1::PlanEntry::new("Task 🦀\n`code`", priority.clone(), status.clone())
                        .meta(meta);
                let expected = serde_json::to_value(&entry).expect("v1 entry");
                let converted = plan_entry_from_v1(entry).expect("supported v1 entry");
                assert_eq!(serde_json::to_value(converted).expect("v2 entry"), expected);
            }
        }
    }
}

#[gpui::test]
async fn test_keyed_plan_metadata_and_unknown_values_are_retained(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
            let id = acp_v2::PlanId::new("plan");
            let mut items: acp_v2::PlanItems = serde_json::from_value(json!({
                "planId": "plan",
                "entries": [
                    {"content": "Unknown state", "priority": "_urgent", "status": "_blocked", "_meta": {"entry": [1, null]}},
                    {"content": "Finished", "priority": "medium", "status": "completed"},
                    {"content": "Not needed", "priority": "low", "status": "cancelled"}
                ],
                "_meta": {"plan": true}
            })).expect("keyed items");
            let update_meta = Some(acp_v2::Meta::from_iter([("update".into(), json!(true))]));
            thread.upsert_plan_items(items.clone(), update_meta.clone(), cx);
            let plan = thread.plan().expect("visible plan");
            assert_eq!(plan.meta, items.meta);
            assert_eq!(plan.update_meta, update_meta);
            for (entry, source) in plan.entries().iter().zip(&items.entries) {
                assert_eq!(&entry.source, source);
                assert_eq!(entry.content.read(cx).source().as_ref(), source.content);
            }
            let markdown = plan.entries()[0].content.clone();
            let stats = plan.stats();
            assert_eq!((stats.pending, stats.completed, stats.cancelled), (1, 1, 1));
            assert!(stats.in_progress_entry.is_none());
            thread.clear_plan(cx);
            thread.upsert_plan_items(items.clone(), update_meta, cx);
            assert!(thread.plan().is_none(), "an identical snapshot does not undo dismissal");
            items.meta = Some(acp_v2::Meta::new());
            items.entries[0].meta = Some(acp_v2::Meta::new());
            thread.upsert_plan_items(items.clone(), Some(acp_v2::Meta::new()), cx);
            assert!(thread.plan().is_none());
            let plan = thread.plan_by_id(&id).expect("retained hidden plan");
            assert_eq!(plan.meta, Some(acp_v2::Meta::new()));
            assert_eq!(plan.update_meta, Some(acp_v2::Meta::new()));
            assert_eq!(plan.entries()[0].source.meta, Some(acp_v2::Meta::new()));
            assert_eq!(plan.entries()[0].content, markdown);
            items.meta = None;
            items.entries[0].meta = None;
            thread.upsert_plan_items(items.clone(), None, cx);
            let plan = thread.plan_by_id(&id).expect("retained plan");
            assert_eq!(plan.meta, None);
            assert_eq!(plan.update_meta, None);
            assert_eq!(plan.entries()[0].source.meta, None);
            assert!(thread.plan().is_none(), "absent metadata replaces, but does not show the plan");
            items.entries[0].status = acp_v2::PlanEntryStatus::Other("_waiting".into());
            thread.upsert_plan_items(items, None, cx);
            let plan = thread.plan().expect("changed unknown status reopens the plan");
            assert_eq!(plan.entries()[0].content, markdown);
            assert_eq!(plan.stats().pending, 1);
            assert!(thread.entries().is_empty(), "plans never become transcript entries");
        });
}

#[gpui::test]
async fn test_keyed_plan_task_changes_reopen_dismissed_plan(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let original = vec![
            acp_v2::PlanEntry::new(
                "First",
                acp_v2::PlanEntryPriority::Medium,
                acp_v2::PlanEntryStatus::Pending,
            ),
            acp_v2::PlanEntry::new(
                "Second",
                acp_v2::PlanEntryPriority::Low,
                acp_v2::PlanEntryStatus::Pending,
            ),
        ];
        let mut content = original.clone();
        content[0].content = "First, revised".into();
        let mut status = original.clone();
        status[0].status = acp_v2::PlanEntryStatus::InProgress;
        let mut priority = original.clone();
        priority[0].priority = acp_v2::PlanEntryPriority::High;
        let mut reordered = original.clone();
        reordered.swap(0, 1);
        let mut appended = original.clone();
        appended.push(acp_v2::PlanEntry::new(
            "Third",
            acp_v2::PlanEntryPriority::Low,
            acp_v2::PlanEntryStatus::Pending,
        ));
        for updated in [
            content,
            status,
            priority,
            reordered,
            appended,
            vec![original[0].clone()],
        ] {
            thread.upsert_plan_items(acp_v2::PlanItems::new("plan", original.clone()), None, cx);
            let markdown = thread.plan_by_id(&"plan".into()).expect("plan").entries()[0]
                .content
                .clone();
            thread.clear_plan(cx);
            thread.upsert_plan_items(acp_v2::PlanItems::new("plan", updated.clone()), None, cx);
            let plan = thread.plan().expect("meaningful changes select the plan");
            assert_eq!(plan.entries().len(), updated.len());
            for (entry, source) in plan.entries().iter().zip(&updated) {
                assert_eq!(&entry.source, source);
                assert_eq!(entry.content.read(cx).source().as_ref(), source.content);
            }
            if let Some(first) = plan.entries().first() {
                assert_eq!(first.content, markdown);
            }
        }

        thread.clear_plan(cx);
        thread.upsert_plan_items(acp_v2::PlanItems::new("plan", vec![]), None, cx);
        assert!(
            thread.plan().is_none(),
            "emptying a plan does not reopen it"
        );
        assert!(
            thread
                .plan_by_id(&"plan".into())
                .expect("plan")
                .entries()
                .is_empty()
        );
    });
}
