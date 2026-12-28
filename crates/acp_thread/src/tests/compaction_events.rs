use super::*;

#[gpui::test]
async fn test_context_compaction_updates_preserve_timeline_and_emit_events(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("failed to create ACP thread");
    let events = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        let events = events.clone();
        cx.subscribe(&thread, move |_, event, _| match event {
            AcpThreadEvent::NewEntry => events.borrow_mut().push(None),
            AcpThreadEvent::EntryUpdated(index) => events.borrow_mut().push(Some(*index)),
            _ => {}
        })
    });

    thread.update(cx, |thread, cx| {
        for update in [
            acp_v1::SessionUpdate::CompactionUpdate(
                acp_v1::CompactionUpdate::new("first", acp_v1::CompactionStatus::InProgress)
                    .meta(acp_v1::Meta::from_iter([("original".into(), true.into())])),
            ),
            acp_v1::SessionUpdate::ToolCall(acp_v1::ToolCall::new("tool", "Unrelated tool")),
            acp_v1::SessionUpdate::CompactionUpdate(acp_v1::CompactionUpdate::new(
                "second",
                acp_v1::CompactionStatus::InProgress,
            )),
            acp_v1::SessionUpdate::CompactionUpdate(acp_v1::CompactionUpdate::new(
                "second",
                acp_v1::CompactionStatus::Completed,
            )),
            acp_v1::SessionUpdate::CompactionSummaryChunk(
                acp_v1::CompactionSummaryChunk::new(
                    "first",
                    acp_v1::ContentBlock::Text(acp_v1::TextContent::new("partial summary")),
                )
                .meta(acp_v1::Meta::from_iter([("delivery".into(), true.into())])),
            ),
        ] {
            thread
                .handle_session_update(update, cx)
                .expect("failed to apply interleaved session update");
        }
        assert!(thread.is_compacting());
    });
    assert_eq!(*events.borrow(), [None, None, None, Some(2), Some(0)]);

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::CompactionUpdate(acp_v1::CompactionUpdate::new(
                    "first",
                    acp_v1::CompactionStatus::Cancelled,
                )),
                cx,
            )
            .expect("failed to cancel compaction");
        assert!(!thread.is_compacting());
    });
    assert_eq!(
        *events.borrow(),
        [None, None, None, Some(2), Some(0), Some(0)]
    );
    thread.read_with(cx, |thread, cx| {
        let [
            AgentThreadEntry::ContextCompaction(first),
            AgentThreadEntry::ToolCall(_),
            AgentThreadEntry::ContextCompaction(second),
        ] = thread.entries.as_slice()
        else {
            panic!("updates must preserve the original timeline positions");
        };
        assert_eq!(first.id.0.as_ref(), "first");
        assert_eq!(first.status, ContextCompactionStatus::Canceled);
        assert_eq!(
            first.meta,
            Some(acp_v2::Meta::from_iter([("original".into(), true.into())]))
        );
        assert_eq!(second.id.0.as_ref(), "second");
        assert_eq!(second.status, ContextCompactionStatus::Completed);
        assert!(
            thread
                .to_markdown(cx)
                .starts_with("## Context Compaction (Canceled)\n\npartial summary\n\n")
        );
    });

    let mut source = vec![
        acp_v2::ContentBlock::Text(acp_v2::TextContent::new("replacement ").meta(
            acp_v2::Meta::from_iter([(
                "content".into(),
                serde_json::json!({"nested": [null, true]}),
            )]),
        )),
        acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_future_summary",
            AcpIndexMap::from([(
                "payload".into(),
                serde_json::json!({"nested": [1, {"value": "retained"}]}),
            )]),
        )),
    ];
    let metadata = acp_v2::Meta::from_iter([(
        "compaction".into(),
        serde_json::json!({"nested": [1, "retained"]}),
    )]);
    let mut expected_metadata = metadata.clone();
    expected_metadata.insert("original".into(), json!(true));
    thread.update(cx, |thread, cx| {
        thread.upsert_context_compaction_update(
            acp_v2::CompactionUpdate::new("first")
                .status(acp_v2::CompactionStatus::Completed)
                .summary(source.clone())
                .meta(metadata.clone()),
            cx,
        );
        thread.upsert_context_compaction_update(
            acp_v2::CompactionUpdate::new("first")
                .status(acp_v2::CompactionStatus::Other("_future".into())),
            cx,
        );
        let late_text = acp_v2::ContentBlock::from("late text");
        thread.append_context_compaction_summary(
            acp_v2::CompactionSummaryChunk::new("first", late_text.clone())
                .meta(acp_v2::Meta::from_iter([("delivery".into(), true.into())])),
            cx,
        );
        source.push(late_text);
        let Some(AgentThreadEntry::ContextCompaction(first)) = thread.entries.first() else {
            panic!("the original timeline position must remain");
        };
        assert_eq!(
            first.status,
            ContextCompactionStatus::Other("_future".into())
        );
        assert_eq!(first.summary.source_blocks(), source);
        assert_eq!(first.meta.as_ref(), Some(&expected_metadata));
        assert!(!thread.is_compacting());
    });
    assert_eq!(
        *events.borrow(),
        [
            None,
            None,
            None,
            Some(2),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0)
        ]
    );
    thread.update(cx, |thread, cx| {
        thread.upsert_context_compaction_update(
            acp_v2::CompactionUpdate::new("first")
                .status(acp_v2::CompactionStatus::Failed)
                .error("failure detail")
                .meta(acp_v2::Meta::new()),
            cx,
        );
        thread.upsert_context_compaction_update(acp_v2::CompactionUpdate::new("first"), cx);
        let Some(AgentThreadEntry::ContextCompaction(first)) = thread.entries.first() else {
            panic!("the original compaction must remain");
        };
        assert_eq!(first.status, ContextCompactionStatus::Failed);
        assert_eq!(first.summary.source_blocks(), source);
        assert_eq!(first.meta, Some(expected_metadata.clone()));
        assert_eq!(
            first
                .error
                .as_ref()
                .expect("failure detail")
                .read(cx)
                .source(),
            "failure detail"
        );
        thread.upsert_context_compaction_update(
            acp_v2::CompactionUpdate::new("first")
                .status(MaybeUndefined::Null)
                .summary(MaybeUndefined::Null)
                .error(MaybeUndefined::Null)
                .meta(MaybeUndefined::Null),
            cx,
        );
        let Some(AgentThreadEntry::ContextCompaction(first)) = thread.entries.first() else {
            panic!("clearing details must not remove the compaction");
        };
        assert!(first.is_in_progress());
        assert!(first.summary.source_blocks().is_empty());
        assert_eq!(first.summary.blocks().len(), 0);
        assert!(first.error.is_none());
        assert!(first.meta.is_none());
    });
}

#[gpui::test]
fn test_context_compaction_exports_status(cx: &mut App) {
    for (status, expected_label) in [
        (acp_v2::CompactionStatus::InProgress, "In Progress"),
        (acp_v2::CompactionStatus::Completed, "Completed"),
        (acp_v2::CompactionStatus::Failed, "Failed"),
        (acp_v2::CompactionStatus::Cancelled, "Canceled"),
        (
            acp_v2::CompactionStatus::Other("interrupted".into()),
            "interrupted",
        ),
    ] {
        let entry = AgentThreadEntry::ContextCompaction(ContextCompaction {
            id: ContextCompactionId("compaction".into()),
            status: status.into(),
            error: None,
            summary: MessageContent::default(),
            meta: None,
        });
        assert_eq!(
            entry.to_markdown(cx),
            format!("## Context Compaction ({expected_label})\n\n")
        );
    }
}
