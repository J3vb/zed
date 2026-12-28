use super::*;

#[gpui::test]
fn test_tool_content_legacy_diff_preserves_raw_source_and_native_authority(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let mut content = ToolCallContent::from_prepared(
            PreparedToolCallContent::LegacyDiff(acp_v1::Diff::new("first.rs", "new")),
            &languages,
            cx,
        );
        let ToolCallContent::LegacyDiff { diff, .. } = &content else {
            panic!("legacy diff")
        };
        let original = diff.clone();
        content.update_from_prepared(
            PreparedToolCallContent::LegacyDiff(
                acp_v1::Diff::new("first.rs", "new")
                    .meta(acp_v1::Meta::from_iter([("revision".into(), 1.into())])),
            ),
            &languages,
            cx,
        );
        let ToolCallContent::LegacyDiff { source, diff } = &content else {
            panic!("legacy diff")
        };
        assert_eq!(diff, &original);
        assert_eq!(
            source.meta.as_ref().and_then(|meta| meta.get("revision")),
            Some(&serde_json::json!(1))
        );
        content.update_from_prepared(
            PreparedToolCallContent::LegacyDiff(acp_v1::Diff::new("first.rs", "new").old_text("")),
            &languages,
            cx,
        );
        let ToolCallContent::LegacyDiff { source, diff } = &content else {
            panic!("legacy diff")
        };
        assert_eq!(source.old_text.as_deref(), Some(""));
        assert_ne!(diff, &original);
        let previous = diff.clone();
        content.update_from_prepared(
            PreparedToolCallContent::LegacyDiff(acp_v1::Diff::new("second.rs", "new").old_text("")),
            &languages,
            cx,
        );
        let ToolCallContent::LegacyDiff { source, diff } = &content else {
            panic!("legacy diff")
        };
        assert_eq!(source.path, PathBuf::from("second.rs"));
        assert_ne!(diff, &previous);
        let native_diff = cx.new(|_| {
            Diff::finalized(
                "native.rs".into(),
                Some("before".into()),
                "after".into(),
                languages.clone(),
            )
        });
        let mut native = ToolCallContent::Diff(native_diff.clone());
        native.update_from_prepared(
            PreparedToolCallContent::LegacyDiff(acp_v1::Diff::new("native.rs", "replacement")),
            &languages,
            cx,
        );
        assert!(matches!(native, ToolCallContent::LegacyDiff { .. }));
        assert_eq!(
            native_diff.read(cx).file_path(cx).as_deref(),
            Some("native.rs")
        );
        assert_ne!(
            native_diff,
            match &native {
                ToolCallContent::LegacyDiff { diff, .. } => diff.clone(),
                _ => panic!("legacy diff"),
            }
        );
    });
}

#[gpui::test]
fn test_tool_diff_patch_reuses_hunks_for_metadata_changes(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let mut source: acp_v2::Diff = serde_json::from_value(serde_json::json!({
            "changes": [{"operation": "modify", "path": "/test.rs"}],
            "patch": {
                "format": "git_patch",
                "text": "--- /test.rs\n+++ /test.rs\n@@ -5 +5 @@\n-before\n+after\n"
            }
        }))
        .expect("diff");
        let mut content = ToolCallContent::from_prepared(
            PreparedToolCallContent::DiffPatch(source.clone()),
            &languages,
            cx,
        );
        let ToolCallContent::DiffPatch { render, .. } = &content else {
            panic!("patch");
        };
        assert!(render.fallback.is_none());
        let buffer = render.files[0].hunks[0].buffer.clone();
        source.meta = Some(acp_v2::Meta::from_iter([("revision".into(), 2.into())]));
        source.changes[0].meta = source.meta.clone();
        source.changes[0].mime_type = Some(acp_v2::MediaType::new("text/x-rust"));
        content.update_from_prepared(
            PreparedToolCallContent::DiffPatch(source.clone()),
            &languages,
            cx,
        );
        let ToolCallContent::DiffPatch {
            source: retained,
            render,
        } = &content
        else {
            panic!("patch");
        };
        assert_eq!(retained, &source);
        assert_eq!(render.files[0].hunks[0].buffer, buffer);
        assert!(
            content.markdown().is_none(),
            "no hidden Markdown copy of a rendered patch"
        );
        assert!(content.to_markdown(cx).contains("-before\n+after"));
        source.patch.as_mut().expect("patch").text = "@@ -5 +5 @@\n-before\n+updated\n".into();
        content.update_from_prepared(
            PreparedToolCallContent::DiffPatch(source.clone()),
            &languages,
            cx,
        );
        let ToolCallContent::DiffPatch {
            source: retained,
            render,
        } = &content
        else {
            panic!("patch");
        };
        assert_eq!(retained, &source);
        assert_ne!(render.files[0].hunks[0].buffer, buffer);
    });
}

#[gpui::test]
fn test_tool_content_v2_diff_patch_and_unknown_retain_source(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let patch = "diff --git a/one b/one\n+``` nested";
        let diff = acp_v2::Diff::patch(patch, vec![])
            .meta(acp_v2::Meta::from_iter([("revision".into(), 1.into())]));
        let unknown: acp_v2::ToolCallContent =
            serde_json::from_value(serde_json::json!({"type":"future","payload":{"value":1}}))
                .expect("unknown content");
        let prepared = PreparedToolCallContent::prepare_v2(
            vec![diff.clone().into(), unknown.clone()],
            ToolCallOrigin::AcpV2,
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("prepare v2 content");
        let mut content: Vec<_> = prepared
            .into_iter()
            .map(|content| ToolCallContent::from_prepared(content, &languages, cx))
            .collect();
        let ToolCallContent::DiffPatch { source, render } = &content[0] else {
            panic!("patch")
        };
        assert_eq!(source, &diff);
        let markdown = render
            .fallback
            .as_ref()
            .expect("unsupported patch fallback");
        assert!(markdown.read(cx).source().contains("````diff\n"));
        let original = markdown.clone();
        content[0].update_from_prepared(
            PreparedToolCallContent::DiffPatch(
                acp_v2::Diff::patch(patch, vec![])
                    .meta(acp_v2::Meta::from_iter([("revision".into(), 2.into())])),
            ),
            &languages,
            cx,
        );
        let ToolCallContent::DiffPatch { source, render } = &content[0] else {
            panic!("patch")
        };
        assert_eq!(render.fallback.as_ref(), Some(&original));
        assert_eq!(
            source.meta.as_ref().and_then(|meta| meta.get("revision")),
            Some(&serde_json::json!(2))
        );
        let ToolCallContent::Other { source, markdown } = &content[1] else {
            panic!("unknown")
        };
        assert_eq!(source, &unknown);
        assert!(!markdown.read(cx).source().is_empty());
    });
}
