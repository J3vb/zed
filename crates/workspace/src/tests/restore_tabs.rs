use super::*;
use crate::serialization::serialize_pane_handle;

#[gpui::test]
async fn test_restoring_pinned_tabs_when_items_fail_to_deserialize(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "test.txt": "" })).await;
    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    // Items whose kind has no registered descriptor always fail to deserialize,
    // which is what happens to a real item when its file or serialized state is
    // gone by the time the workspace is restored.
    let pane = restore_pane(
        &workspace,
        SerializedPane::new(
            vec![
                SerializedItem::new("TestItem", 1, false, false),
                SerializedItem::new("Unrestorable", 2, false, false),
                SerializedItem::new("TestItem", 3, true, false),
                SerializedItem::new("TestItem", 4, false, false),
            ],
            true,
            2,
        ),
        cx,
    )
    .await;
    let (items_len, pinned_count) =
        pane.read_with(cx, |pane, _| (pane.items_len(), pane.pinned_count()));
    assert_eq!(items_len, 3);
    assert_eq!(
        pinned_count, 1,
        "only the pinned item that was restored should stay pinned"
    );

    let pane = restore_pane(
        &workspace,
        SerializedPane::new(
            vec![
                SerializedItem::new("TestItem", 1, false, false),
                SerializedItem::new("TestItem", 2, true, false),
                SerializedItem::new("Unrestorable", 3, false, false),
            ],
            true,
            2,
        ),
        cx,
    )
    .await;
    let (items_len, pinned_count) =
        pane.read_with(cx, |pane, _| (pane.items_len(), pane.pinned_count()));
    assert_eq!(items_len, 2);
    assert_eq!(
        pinned_count, 2,
        "an unpinned item failing to restore should not unpin anything"
    );
}

#[gpui::test]
async fn test_restoring_pinned_tabs_past_max_tabs(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.workspace.max_tabs = std::num::NonZero::new(1);
            });
        });
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "test.txt": "" })).await;
    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    let (item, missing) = ("TestItem", "Unrestorable");
    for (kinds, pinned_count, expected) in [
        (vec![item; 3], 3, (3, 3)),
        // A pinned item that fails to restore must not shield the tab that shifts into its place.
        (vec![missing, item, item, item], 1, (1, 0)),
    ] {
        let children = kinds
            .iter()
            .enumerate()
            .map(|(id, kind)| SerializedItem::new(kind, id as u64, false, false))
            .collect();
        let serialized_pane = SerializedPane::new(children, true, pinned_count);
        let pane = restore_pane(&workspace, serialized_pane, cx).await;
        let restored = pane.read_with(cx, |pane, _| (pane.items_len(), pane.pinned_count()));
        assert_eq!(restored, expected);
    }
}

#[gpui::test]
async fn test_restoring_active_and_preview_tabs_when_items_fail_to_deserialize(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "test.txt": "" })).await;
    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    // The active and preview tabs both sit behind an item that fails to restore, so
    // their serialized indices are one ahead of where those tabs end up.
    let pane = restore_pane(
        &workspace,
        SerializedPane::new(
            vec![
                SerializedItem::new("Unrestorable", 1, false, false),
                SerializedItem::new("TestItem", 2, true, false),
                SerializedItem::new("TestItem", 3, false, true),
            ],
            true,
            0,
        ),
        cx,
    )
    .await;
    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.items_len(), 2);
        assert_eq!(pane.active_item_index(), 0);
        assert_eq!(
            pane.preview_item_id(),
            pane.item_for_index(1).map(|item| item.item_id()),
            "the preview tab should follow the item it was serialized with"
        );
    });

    // The active item itself fails to restore, so nothing should be activated in its
    // place and the pane should keep the tab it settled on.
    let pane = restore_pane(
        &workspace,
        SerializedPane::new(
            vec![
                SerializedItem::new("TestItem", 1, false, false),
                SerializedItem::new("Unrestorable", 2, true, true),
                SerializedItem::new("TestItem", 3, false, false),
            ],
            true,
            0,
        ),
        cx,
    )
    .await;
    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.items_len(), 2);
        assert_eq!(pane.active_item_index(), 1);
        assert_eq!(pane.preview_item_id(), None);
    });
}

#[gpui::test]
async fn test_serializing_pinned_tabs_when_items_are_not_serializable(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        register_serializable_item::<TestItem>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "test.txt": "" })).await;
    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    // A pane where the last two of four pinned tabs cannot be serialized, which is
    // what an item that failed to open turns into. Every dropped tab has to be
    // counted against the pinned region of the original pane, not against the
    // count that the earlier drops already shrank.
    let pane = serialize_pane(&workspace, &[true, true, false, false, true, true], 4, cx);
    assert_eq!(pane.children.len(), 4);
    assert_eq!(
        pane.pinned_count, 2,
        "both dropped pinned tabs should shrink the pinned count"
    );

    // The same holds when the dropped tabs lead the pinned region.
    let pane = serialize_pane(&workspace, &[false, false, true, true, true], 4, cx);
    assert_eq!(pane.children.len(), 3);
    assert_eq!(pane.pinned_count, 2);

    // Dropping an unpinned tab must leave the pinned count alone.
    let pane = serialize_pane(&workspace, &[true, true, false, true], 2, cx);
    assert_eq!(pane.children.len(), 3);
    assert_eq!(
        pane.pinned_count, 2,
        "an unpinned tab that is not serialized should not unpin anything"
    );
}

/// Serializes a fresh pane holding one tab per entry of `serializable`, where a
/// `false` entry is a tab that `serialize_pane_handle` has to drop.
fn serialize_pane(
    workspace: &Entity<Workspace>,
    serializable: &[bool],
    pinned_count: usize,
    cx: &mut VisualTestContext,
) -> SerializedPane {
    workspace.update_in(cx, |workspace, window, cx| {
        let pane = workspace.add_pane(window, cx);
        pane.update(cx, |pane, cx| {
            for (index, serializable) in serializable.iter().enumerate() {
                let item: Box<dyn ItemHandle> = if *serializable {
                    Box::new(cx.new(|cx| TestItem::new(cx)))
                } else {
                    Box::new(cx.new(|cx| {
                        InvalidItemView::new(
                            Path::new(&format!("/root/{index}.txt")),
                            true,
                            &anyhow::anyhow!("failed to open"),
                            window,
                            cx,
                        )
                    }))
                };
                pane.add_item(item, false, false, None, window, cx);
            }
            pane.set_pinned_count(pinned_count);
        });
        serialize_pane_handle(&pane, window, cx)
    })
}

async fn restore_pane(
    workspace: &Entity<Workspace>,
    serialized_pane: SerializedPane,
    cx: &mut VisualTestContext,
) -> Entity<Pane> {
    let (pane, task) = workspace.update_in(cx, |workspace, window, cx| {
        let pane = workspace.add_pane(window, cx);
        let weak_pane = pane.downgrade();
        let project = workspace.project().clone();
        let workspace = cx.entity().downgrade();
        let task = window.spawn(cx, async move |cx| {
            serialized_pane
                .deserialize_to(
                    &project,
                    &weak_pane,
                    WorkspaceId::from_i64(1),
                    workspace,
                    cx,
                )
                .await
        });
        (pane, task)
    });
    task.await.unwrap();
    pane
}
