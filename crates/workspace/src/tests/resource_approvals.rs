use super::*;

#[gpui::test]
async fn managed_resource_approvals_share_a_queue(cx: &mut TestAppContext) {
    use ::managed_resources::{
        ExecutionBillRoot, NpmResourceId, ResourceExecutionBill, ResourceId,
        ResourcePermissionRequest,
    };

    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs.clone(), [], cx).await;
    let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::test_new(project, window, cx));
        MultiWorkspace::new(workspace, window, cx)
    });
    let workspace = multi_workspace.read_with(cx, |workspace, _| workspace.workspace().clone());
    let store = cx.update(|_, cx| AppState::create_managed_resources(fs, cx));
    let request = |name: &str, cx: &mut gpui::VisualTestContext| {
        workspace.update(cx, |workspace, cx| {
            workspace.request_resource_approval(
                ResourcePermissionRequest::ExecuteCommand {
                    resource: ResourceId::Npm {
                        payload: NpmResourceId {
                            name: "node".into(),
                        },
                    },
                    command: ::managed_resources::ResourceCommand::RunNpmSubcommand(
                        ::managed_resources::RunNpmSubcommand {
                            directory: None,
                            subcommand: name.into(),
                            args: vec![],
                        },
                    ),
                    bill: ResourceExecutionBill {
                        root: ExecutionBillRoot::Extension { id: name.into() },
                        reasoning: vec![format!("Set up {name}").into()],
                        source: None,
                    },
                },
                (name == "tailwind")
                    .then(|| "developer@very-long-build-host.production.example.com:2222".into()),
                store.downgrade(),
                cx,
            )
        })
    };
    let click = |label, cx: &mut gpui::VisualTestContext| {
        let bounds = cx.debug_bounds(label).expect("visible button");
        cx.simulate_click(
            gpui::point(bounds.left() + px(12.), bounds.center().y),
            Modifiers::none(),
        );
        cx.run_until_parked();
    };

    let mut first = request("eslint", cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("Resource approval host").is_none());
    let notification_ids = workspace.read_with(cx, |workspace, _| workspace.notification_ids());
    assert_eq!(notification_ids.len(), 1);
    click("Permission details toggle", cx);
    let cancelled = request("cancelled", cx);
    let mut second = request("tailwind", cx);
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |workspace, _| workspace.notification_ids()),
        notification_ids
    );
    assert!(cx.debug_bounds("Resource approvals: 3").is_some());
    assert!(
        cx.debug_bounds("Permission details").is_some(),
        "new requests must not reset the current card"
    );
    click("ICON-ChevronLeft", cx);
    assert!(cx.debug_bounds("Approval 1 of 3").is_some());
    click("ICON-ChevronRight", cx);
    assert!(cx.debug_bounds("Approval 2 of 3").is_some());
    assert!(cx.debug_bounds("Permission details").is_none());
    click("ICON-ChevronRight", cx);
    assert!(cx.debug_bounds("Approval 3 of 3").is_some());
    let host = cx
        .debug_bounds("Resource approval host")
        .expect("SSH address");
    let previous = cx
        .debug_bounds("ICON-ChevronLeft")
        .expect("previous request");
    let close = cx.debug_bounds("ICON-Close").expect("close control");
    assert!(
        host.right() <= previous.left(),
        "address must leave room for queue controls"
    );
    assert!(
        host.top() < close.bottom() && host.bottom() > close.top(),
        "address must share the header row"
    );
    click("ICON-ChevronRight", cx);
    assert!(cx.debug_bounds("Approval 3 of 3").is_some());
    click("ICON-ChevronLeft", cx);
    assert!(cx.debug_bounds("Approval 2 of 3").is_some());
    assert!(cx.debug_bounds("Resource approval host").is_none());
    click("ICON-ChevronRight", cx);
    click("Permission details toggle", cx);
    assert!((&mut first).now_or_never().is_none());
    assert!(
        (&mut second).now_or_never().is_none(),
        "navigation must not answer a request"
    );
    drop(cancelled);
    cx.run_until_parked();
    assert!(cx.debug_bounds("Approval 2 of 2").is_some());
    assert!(
        cx.debug_bounds("Permission details").is_some(),
        "removing an earlier request must preserve the selection"
    );
    let arriving = request("arriving", cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("Approval 2 of 3").is_some());
    drop(arriving);
    cx.run_until_parked();
    assert!(cx.debug_bounds("Approval 2 of 2").is_some());
    click("Allow", cx);
    assert_eq!(second.await, ResourcePermission::Allowed);
    assert!(
        (&mut first).now_or_never().is_none(),
        "allow only the displayed request"
    );
    assert!(cx.debug_bounds("Resource approvals: 1").is_some());
    assert!(cx.debug_bounds("ICON-ChevronRight").is_none());
    assert!(cx.debug_bounds("Resource approval host").is_none());
    assert!(cx.debug_bounds("Permission details").is_none());
    click("Deny", cx);
    assert_eq!(first.await, ResourcePermission::Denied);
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.notification_ids().is_empty()));

    let cancelled_front = request("cancelled-front", cx);
    let third = request("json", cx);
    cx.run_until_parked();
    drop(cancelled_front);
    cx.run_until_parked();
    assert!(cx.debug_bounds("Resource approvals: 1").is_some());
    let fourth = request("emmet", cx);
    cx.run_until_parked();
    click("ICON-Close", cx);
    assert_eq!(third.await, ResourcePermission::Denied);
    assert_eq!(fourth.await, ResourcePermission::Denied);
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.notification_ids().is_empty()));

    let remaining = request("remaining", cx);
    let cancelled_last = request("cancelled-last", cx);
    cx.run_until_parked();
    click("ICON-ChevronRight", cx);
    drop(cancelled_last);
    cx.run_until_parked();
    assert!(cx.debug_bounds("Resource approvals: 1").is_some());
    click("Deny", cx);
    assert_eq!(remaining.await, ResourcePermission::Denied);

    drop(request("cancelled-before-poll", cx));
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.notification_ids().is_empty()));
}

#[gpui::test]
async fn managed_resource_snapshots_persist_in_user_settings(cx: &mut TestAppContext) {
    use ::managed_resources::{NpmResourceId, ResourceId};
    use fs::Fs as _;

    let fs = FakeFs::new(cx.background_executor.clone());
    fs.create_dir(paths::settings_file().parent().expect("settings directory"))
        .await
        .expect("create settings directory");
    fs.insert_file(
        paths::settings_file(),
        br#"{"proxy":"http://localhost:1234"}"#.to_vec(),
    )
    .await;
    cx.update(|cx| {
        let settings = SettingsStore::test(cx);
        cx.set_global(settings);
    });
    let store = cx.update(|cx| AppState::create_managed_resources(fs.clone(), cx));
    let id = ResourceId::Npm {
        payload: NpmResourceId {
            name: "test-runtime".into(),
        },
    };
    assert_eq!(
        store.read_with(cx, |store, _| store.permission(&id)),
        Some(ResourcePermission::Allowed),
        "missing user settings must allow resource access"
    );
    store.update(cx, |store, cx| {
        store.set_permission(id.clone(), ResourcePermission::Denied, cx)
    });
    cx.run_until_parked();
    let persisted = fs
        .load(paths::settings_file())
        .await
        .expect("settings persisted");
    let persisted: serde_json::Value = serde_json::from_str(&persisted).expect("valid settings");
    assert_eq!(persisted["proxy"], "http://localhost:1234");
    assert_eq!(
        persisted["experimental"]["permissions"],
        serde_json::to_value(store.read_with(cx, |store, _| store.permissions()))
            .expect("snapshot")
    );

    let updates = Rc::new(RefCell::new(0));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&store, {
            let updates = updates.clone();
            move |_, _: &StateUpdated, _| *updates.borrow_mut() += 1
        })
    });
    let written = cx.update(|cx| {
        cx.global::<SettingsStore>()
            .update_settings_file_with_completion(fs.clone(), |settings, _| {
                settings.experimental.permissions = Some(
                    serde_json::from_value(json!({"default":"allowed","resources":[]}))
                        .expect("replacement state"),
                );
            })
    });
    written
        .await
        .expect("write completed")
        .expect("write succeeded");
    cx.run_until_parked();
    assert_eq!(
        store.read_with(cx, |store, _| store.permission(&id)),
        Some(ResourcePermission::Allowed)
    );
    assert_eq!(*updates.borrow(), 0, "settings updates must not echo");
    cx.update(|cx| {
        cx.update_global::<SettingsStore, _>(|settings, cx| {
            settings
                .set_local_settings(
                    WorktreeId::from_usize(1),
                    settings::LocalSettingsPath::InWorktree(rel_path("project").into()),
                    settings::LocalSettingsKind::Settings,
                    Some(r#"{"experimental":{"permissions":{"default":"denied"}}}"#),
                    cx,
                )
                .expect("project settings");
        });
    });
    cx.run_until_parked();
    assert_eq!(
        store.read_with(cx, |store, _| store.permission(&id)),
        Some(ResourcePermission::Allowed),
        "project settings must not override global permissions"
    );
    let weak = store.downgrade();
    drop(store);
    cx.run_until_parked();
    assert!(
        weak.upgrade().is_none(),
        "settings subscriptions must not retain the store"
    );
}
