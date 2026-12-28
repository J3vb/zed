use super::*;
use crate::streaming::TextCursor;

#[test]
fn test_text_cursor_reads_source_on_utf8_boundaries() {
    let sources = ["visible", "", "aé", "", "🦀b", "", "日本語"].map(acp_v2::ContentBlock::from);
    let whole = "aé🦀b日本語";
    for max_bytes in 1..=whole.len() + 1 {
        let mut cursor = TextCursor {
            source_index: 1,
            byte_offset: 0,
            pending_bytes: whole.len(),
        };
        assert_eq!(cursor.take(&sources, 0).as_deref(), Some(""));

        let mut expected = whole.to_string();
        while !expected.is_empty() {
            assert_eq!(cursor.pending_bytes, expected.len());
            let boundary = expected.ceil_char_boundary(max_bytes);
            assert_eq!(
                cursor.take(&sources, max_bytes),
                Some(expected.drain(..boundary).collect::<String>())
            );
        }
        assert_eq!(cursor.pending_bytes, 0);
        assert_eq!(cursor.take(&sources, usize::MAX).as_deref(), Some(""));
    }

    let mut sources = vec!["aé".into()];
    let mut cursor = TextCursor {
        pending_bytes: 3,
        ..Default::default()
    };
    assert_eq!(cursor.take(&sources, 1).as_deref(), Some("a"));
    sources.push("🦀b".into());
    cursor.pending_bytes += 5;
    assert_eq!(cursor.take(&sources, 3).as_deref(), Some("é🦀"));
    sources.push("日本語".into());
    cursor.pending_bytes += 9;
    assert_eq!(
        cursor.take(&sources, usize::MAX).as_deref(),
        Some("b日本語")
    );
    sources.push("aé".into());
    cursor.pending_bytes += 3;
    assert_eq!(cursor.take(&sources, usize::MAX).as_deref(), Some("aé"));
    assert_eq!(cursor.pending_bytes, 0);
}

#[gpui::test]
async fn test_streaming_cursor_is_flushed_before_rewind(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("session should be created");
    let client_id = ClientUserMessageId::new();

    let previous_markdown = thread.update(cx, |thread, cx| {
        thread.push_user_content_block(Some(client_id.clone()), "prompt".into(), cx);
        thread.push_assistant_content_block("before".into(), false, cx);
        thread.push_assistant_content_block(" buffered".into(), false, cx);
        let (_, target) = thread
            .streaming_content_target(None, false, false)
            .expect("streaming target");
        assert_eq!(target.markdown.read(cx).source(), "before");
        thread.cancel(cx).detach_and_log_err(cx);
        assert_eq!(target.markdown.read(cx).source(), "before buffered");
        assert!(thread.streaming_text_buffer.is_none());
        target.markdown
    });

    let rewind = thread.update(cx, |thread, cx| {
        let rewind = thread.rewind(client_id, cx);
        thread.push_assistant_content_block(" late".into(), false, cx);
        rewind
    });
    rewind.await.expect("rewind should complete");
    thread.read_with(cx, |thread, cx| {
        assert!(thread.entries().is_empty());
        assert!(thread.streaming_text_buffer.is_none());
        assert_eq!(previous_markdown.read(cx).source(), "before buffered late");
    });

    let current_markdown = thread.update(cx, |thread, cx| {
        thread.push_user_content_block(None, "new prompt".into(), cx);
        thread.push_assistant_content_block("fresh".into(), false, cx);
        thread.push_assistant_content_block(" streamed".into(), false, cx);
        let (_, target) = thread
            .streaming_content_target(None, false, false)
            .expect("new streaming target");
        target.markdown
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    current_markdown.read_with(cx, |markdown, _| {
        assert_eq!(markdown.source(), "fresh streamed");
    });
    previous_markdown.read_with(cx, |markdown, _| {
        assert_eq!(markdown.source(), "before buffered late");
    });
}
