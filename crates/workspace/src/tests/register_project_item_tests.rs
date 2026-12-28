use super::*;

// View
struct TestPngItemView {
    focus_handle: FocusHandle,
    project_item: Entity<TestPngItem>,
    project_path: ProjectPath,
}

// Model
struct TestPngItem {
    project_path: ProjectPath,
}

impl project::ProjectItem for TestPngItem {
    fn try_open(
        _project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Entity<Self>>>> {
        if path.path.extension().unwrap() == "png" {
            let project_path = path.clone();
            Some(cx.spawn(async move |cx| Ok(cx.new(|_| TestPngItem { project_path }))))
        } else {
            None
        }
    }

    fn entry_id(&self, _: &App) -> Option<ProjectEntryId> {
        None
    }

    fn project_path(&self, _: &App) -> Option<ProjectPath> {
        Some(self.project_path.clone())
    }

    fn is_dirty(&self) -> bool {
        false
    }
}

impl Item for TestPngItemView {
    type Event = ();
    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "".into()
    }

    fn for_each_project_item(
        &self,
        cx: &App,
        callback: &mut dyn FnMut(EntityId, &dyn project::ProjectItem),
    ) {
        callback(self.project_item.entity_id(), self.project_item.read(cx));
    }

    fn buffer_kind(&self, _cx: &App) -> ItemBufferKind {
        ItemBufferKind::Singleton
    }
}

impl EventEmitter<()> for TestPngItemView {}

impl Focusable for TestPngItemView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TestPngItemView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl ProjectItem for TestPngItemView {
    type Item = TestPngItem;

    fn for_project_item(
        _project: Entity<Project>,
        _pane: Option<&Pane>,
        item: Entity<Self::Item>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        Self: Sized,
    {
        Self {
            focus_handle: cx.focus_handle(),
            project_item: item.clone(),
            project_path: item.read(cx).project_path.clone(),
        }
    }
}

// View
struct TestIpynbItemView {
    focus_handle: FocusHandle,
}

// Model
struct TestIpynbItem {}

impl project::ProjectItem for TestIpynbItem {
    fn try_open(
        _project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Entity<Self>>>> {
        if path.path.extension().unwrap() == "ipynb" {
            Some(cx.spawn(async move |cx| Ok(cx.new(|_| TestIpynbItem {}))))
        } else {
            None
        }
    }

    fn entry_id(&self, _: &App) -> Option<ProjectEntryId> {
        None
    }

    fn project_path(&self, _: &App) -> Option<ProjectPath> {
        None
    }

    fn is_dirty(&self) -> bool {
        false
    }
}

impl Item for TestIpynbItemView {
    type Event = ();
    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "".into()
    }
}

impl EventEmitter<()> for TestIpynbItemView {}

impl Focusable for TestIpynbItemView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TestIpynbItemView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl ProjectItem for TestIpynbItemView {
    type Item = TestIpynbItem;

    fn for_project_item(
        _project: Entity<Project>,
        _pane: Option<&Pane>,
        _item: Entity<Self::Item>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        Self: Sized,
    {
        Self {
            focus_handle: cx.focus_handle(),
        }
    }
}

struct TestAlternatePngItemView {
    focus_handle: FocusHandle,
}

impl Item for TestAlternatePngItemView {
    type Event = ();
    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "".into()
    }
}

impl EventEmitter<()> for TestAlternatePngItemView {}

impl Focusable for TestAlternatePngItemView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TestAlternatePngItemView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl ProjectItem for TestAlternatePngItemView {
    type Item = TestPngItem;

    fn for_project_item(
        _project: Entity<Project>,
        _pane: Option<&Pane>,
        _item: Entity<Self::Item>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        Self: Sized,
    {
        Self {
            focus_handle: cx.focus_handle(),
        }
    }
}

#[gpui::test]
async fn test_register_project_item(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_project_item::<TestPngItemView>(cx);
        register_project_item::<TestIpynbItemView>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/root1",
        json!({
            "one.png": "BINARYDATAHERE",
            "two.ipynb": "{ totally a notebook }",
            "three.txt": "editing text, sure why not?"
        }),
    )
    .await;

    let project = Project::test(fs, ["root1".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    let handle = workspace
        .update_in(cx, |workspace, window, cx| {
            let project_path = (worktree_id, rel_path("one.png"));
            workspace.open_path(project_path, None, true, window, cx)
        })
        .await
        .unwrap();

    // Now we can check if the handle we got back errored or not
    assert_eq!(
        handle.to_any_view().entity_type(),
        TypeId::of::<TestPngItemView>()
    );

    let handle = workspace
        .update_in(cx, |workspace, window, cx| {
            let project_path = (worktree_id, rel_path("two.ipynb"));
            workspace.open_path(project_path, None, true, window, cx)
        })
        .await
        .unwrap();

    assert_eq!(
        handle.to_any_view().entity_type(),
        TypeId::of::<TestIpynbItemView>()
    );

    let handle = workspace
        .update_in(cx, |workspace, window, cx| {
            let project_path = (worktree_id, rel_path("three.txt"));
            workspace.open_path(project_path, None, true, window, cx)
        })
        .await;
    assert!(handle.is_err());
}

#[gpui::test]
async fn test_reveal_if_open(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(register_project_item::<TestPngItemView>);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/root",
        json!({
            "one.png": "",
            "two.png": "",
        }),
    )
    .await;
    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });
    let left_pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());

    let one_in_left_pane = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_path(
                (worktree_id, rel_path("one.png")),
                Some(left_pane.downgrade()),
                true,
                window,
                cx,
            )
        })
        .await
        .unwrap();
    let two_in_left_pane = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_path(
                (worktree_id, rel_path("two.png")),
                Some(left_pane.downgrade()),
                true,
                window,
                cx,
            )
        })
        .await
        .unwrap();

    let right_pane = workspace.update_in(cx, |workspace, window, cx| {
        let right_pane = workspace.split_pane(left_pane.clone(), SplitDirection::Right, window, cx);
        workspace.set_active_pane(&right_pane, window, cx);
        right_pane
    });

    workspace.read_with(cx, |_, cx| {
        assert!(!WorkspaceSettings::get_global(cx).reveal_if_open);
    });
    let one_in_right_pane = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_path(
                (worktree_id, rel_path("one.png")),
                Some(right_pane.downgrade()),
                true,
                window,
                cx,
            )
        })
        .await
        .unwrap();
    assert_ne!(one_in_left_pane.item_id(), one_in_right_pane.item_id());

    cx.update_global(|store: &mut SettingsStore, cx| {
        store.update_user_settings(cx, |settings| {
            settings.workspace.reveal_if_open = Some(true);
        });
    });

    let revealed_two = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_path((worktree_id, rel_path("two.png")), None, true, window, cx)
        })
        .await
        .unwrap();

    assert_eq!(revealed_two.item_id(), two_in_left_pane.item_id());
    assert_eq!(left_pane.read_with(cx, |pane, _| pane.items_len()), 2);
    assert_eq!(right_pane.read_with(cx, |pane, _| pane.items_len()), 1);
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.active_pane(), &left_pane);
    });

    let two_in_right_pane = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_path(
                (worktree_id, rel_path("two.png")),
                Some(right_pane.downgrade()),
                true,
                window,
                cx,
            )
        })
        .await
        .unwrap();

    assert_ne!(two_in_right_pane.item_id(), two_in_left_pane.item_id());
    assert_eq!(right_pane.read_with(cx, |pane, _| pane.items_len()), 2);

    let two_in_split_pane = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.split_path((worktree_id, rel_path("two.png")), window, cx)
        })
        .await
        .unwrap();

    assert_ne!(two_in_split_pane.item_id(), two_in_left_pane.item_id());
    assert_ne!(two_in_split_pane.item_id(), two_in_right_pane.item_id());
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.panes.len(), 3);
    });
}

#[gpui::test]
async fn test_open_url_or_file_resolves_remote_base_path(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(register_project_item::<TestPngItemView>);

    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let worktree = project.update(cx, |project, cx| {
        let worktree = project.add_test_remote_worktree("/remote/project", cx);
        project.mark_as_collab_for_testing();
        worktree
    });
    let worktree_id = worktree.read_with(cx, |worktree, _| worktree.id());
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_url_or_file(
            "./sibling.png",
            Some(Path::new("/remote/project/docs")),
            window,
            cx,
        );
    });
    cx.run_until_parked();

    let opened_item = workspace
        .read_with(cx, |workspace, cx| {
            workspace
                .active_item(cx)
                .and_then(|item| item.downcast::<TestPngItemView>())
        })
        .expect("resolved remote project item should be opened");
    let project_path = opened_item.read_with(cx, |item, _| item.project_path.clone());
    assert_eq!(project_path.worktree_id, worktree_id);
    assert_eq!(project_path.path.as_ref(), rel_path("docs/sibling.png"));
}

#[gpui::test]
async fn test_register_project_item_two_enter_one_leaves(cx: &mut TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        register_project_item::<TestPngItemView>(cx);
        register_project_item::<TestAlternatePngItemView>(cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/root1",
        json!({
            "one.png": "BINARYDATAHERE",
            "two.ipynb": "{ totally a notebook }",
            "three.txt": "editing text, sure why not?"
        }),
    )
    .await;
    let project = Project::test(fs, ["root1".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    let handle = workspace
        .update_in(cx, |workspace, window, cx| {
            let project_path = (worktree_id, rel_path("one.png"));
            workspace.open_path(project_path, None, true, window, cx)
        })
        .await
        .unwrap();

    // This _must_ be the second item registered
    assert_eq!(
        handle.to_any_view().entity_type(),
        TypeId::of::<TestAlternatePngItemView>()
    );

    let handle = workspace
        .update_in(cx, |workspace, window, cx| {
            let project_path = (worktree_id, rel_path("three.txt"));
            workspace.open_path(project_path, None, true, window, cx)
        })
        .await;
    assert!(handle.is_err());
}
