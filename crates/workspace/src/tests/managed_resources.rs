use super::*;

#[gpui::test]
async fn managed_resource_approvals_respect_user_settings(cx: &mut TestAppContext) {
    use ::managed_resources::{
        ExecutionBillRoot, ManagedResource, ManagedResourceCommand, NpmResourceId,
        ResourceAccessError, ResourceAcquisition, ResourceExecutionBill, ResourceId,
    };
    use settings::RootUserSettings as _;

    struct TestResource;
    impl ManagedResource for TestResource {
        type Key = ();
        type Context = ();
        type CommandKind = ::managed_resources::NpmCommandKind;
        fn context(_: &mut App) -> Task<Result<Rc<()>>> {
            Task::ready(Ok(Rc::new(())))
        }
        fn id(_: &()) -> ResourceId {
            ResourceId::Npm {
                payload: NpmResourceId {
                    name: "approval-test".into(),
                },
            }
        }
        async fn obtain(
            _: &(),
            _: &(),
            _: ::managed_resources::AuthorizeResourceCommand,
        ) -> Result<ResourceAcquisition<Self>> {
            Ok(ResourceAcquisition::RequiresAction(Box::new(|| {
                async { Ok(Self) }.boxed_local()
            })))
        }
    }
    impl ManagedResourceCommand<Self> for TestResource {
        type Output = bool;
        fn command_kind(&self) -> ::managed_resources::NpmCommandKind {
            ::managed_resources::NpmCommandKind::Run
        }
        fn permission_command(&self) -> ::managed_resources::ResourceCommand {
            ::managed_resources::ResourceCommand::RunNpmSubcommand(
                ::managed_resources::RunNpmSubcommand {
                    directory: None,
                    subcommand: "test".into(),
                    args: vec![],
                },
            )
        }
        async fn run(self, _: &Self, _: &gpui::BackgroundExecutor) -> bool {
            true
        }
    }

    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs.clone(), [], cx).await;
    let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::test_new(project, window, cx));
        MultiWorkspace::new(workspace, window, cx)
    });
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
    for (settings, answers, expected) in [
        (r#"{}"#, vec![], Ok(true)),
        (
            r#"{"experimental":{"permissions":{"management":"ask"}}}"#,
            vec!["Deny"],
            Err(false),
        ),
        (
            r#"{"experimental":{"permissions":{"management":"ask"}}}"#,
            vec!["Deny Always"],
            Err(false),
        ),
        (
            r#"{"experimental":{"permissions":{"default":"prompt"}}}"#,
            vec!["Deny Always"],
            Err(true),
        ),
        (
            r#"{"experimental":{"permissions":{"management":"ask"}}}"#,
            vec!["Dismiss"],
            Err(false),
        ),
        (
            r#"{"experimental":{"permissions":{"management":"ask","default":"prompt"}}}"#,
            vec!["Allow Always", "Allow Always"],
            Ok(true),
        ),
        (
            r#"{"experimental":{"permissions":{"management":"ask","default":"prompt"}}}"#,
            vec!["Allow", "Dismiss"],
            Err(true),
        ),
        (
            r#"{"experimental":{"permissions":{"management":"ask","default":"prompt"}}}"#,
            vec!["Allow", "Allow"],
            Ok(true),
        ),
        (
            r#"{"experimental":{"permissions":{"default":"allowed","resources":[{"resource":"npm","management":"ask"}]}}}"#,
            vec!["Allow"],
            Ok(true),
        ),
        (
            r#"{"experimental":{"permissions":{"resources":[{"resource":"npm","commands":[{"command":"run","permission":"prompt"}]}]}}}"#,
            vec!["Dismiss"],
            Err(true),
        ),
        (
            r#"{"experimental":{"permissions":{"resources":[{"resource":"npm","commands":[{"command":"run","permission":"allowed"}]}]}}}"#,
            vec![],
            Ok(true),
        ),
        (
            r#"{"experimental":{"permissions":{"default":"denied"}}}"#,
            vec![],
            Err(true),
        ),
        (
            r#"{"experimental":{"permissions":{"management":"never"}}}"#,
            vec![],
            Err(false),
        ),
    ] {
        cx.update_global(|store: &mut SettingsStore, cx| {
            store
                .set_user_settings(settings, cx)
                .expect("valid settings");
        });
        cx.run_until_parked();
        let store = cx.update(|_, cx| AppState::create_managed_resources(fs.clone(), cx));
        let mut task = store.update(cx, |store, cx| {
            store.execute_command::<TestResource, _>(
                (),
                Rc::new(()),
                ResourceExecutionBill {
                    root: ExecutionBillRoot::Extension {
                        id: "test-extension".into(),
                    },
                    reasoning: vec!["Test approval".into()],
                    source: None,
                },
                TestResource,
                cx,
            )
        });
        let deny_persist = answers.contains(&"Deny Always");
        let persist = answers.contains(&"Allow Always") || deny_persist;
        let initial_permissions = store.read_with(cx, |store, _| store.permissions());
        for answer in answers {
            cx.run_until_parked();
            assert!(
                (&mut task).now_or_never().is_none(),
                "must await the answer"
            );
            assert!(!cx.has_pending_prompt());
            let notification = workspace.read_with(cx, |workspace, _| {
                assert_eq!(workspace.notification_views().len(), 1);
                workspace.notification_views()[0]
                    .clone()
                    .downcast::<crate::notifications::ResourceApprovalNotification>()
                    .expect("approval notification")
            });
            if answer == "Dismiss" {
                notification.update(cx, |notification, cx| notification.dismiss(cx));
            } else {
                assert!(cx.debug_bounds("Permission details").is_none());
                let toggle = cx
                    .debug_bounds("Permission details toggle")
                    .expect("details toggle");
                cx.simulate_click(toggle.center(), Modifiers::none());
                cx.run_until_parked();
                assert!(cx.debug_bounds("Permission details").is_some());
                assert!((&mut task).now_or_never().is_none());
                let toggle = cx
                    .debug_bounds("Permission details toggle")
                    .expect("details toggle");
                cx.simulate_click(toggle.center(), Modifiers::none());
                cx.run_until_parked();
                assert!(cx.debug_bounds("Permission details").is_none());
                let bounds = cx.debug_bounds(answer).expect("visible approval button");
                let position = if answer.ends_with("Always") {
                    bounds.center()
                } else {
                    gpui::point(bounds.left() + px(12.), bounds.center().y)
                };
                cx.simulate_click(position, Modifiers::none());
            }
        }
        match expected {
            Ok(_) => assert!(task.await.expect("allowed")),
            Err(true) => assert!(matches!(
                task.await,
                Err(ResourceAccessError::CommandDenied(_))
            )),
            Err(false) => assert!(matches!(task.await, Err(ResourceAccessError::Denied))),
        }
        assert!(!cx.has_pending_prompt());
        if persist {
            cx.run_until_parked();
            let persisted = fs
                .load(paths::settings_file())
                .await
                .expect("saved settings");
            let persisted = settings::SettingsContent::parse_json_with_comments(&persisted)
                .expect("settings JSONC");
            let permissions = serde_json::to_value(persisted.experimental.permissions)
                .expect("permission settings");
            let rules = &permissions["resources"];
            assert_eq!(
                rules[0]["resource"],
                json!({"kind":"npm","payload":{"name":"approval-test"}})
            );
            if deny_persist && expected == Err(false) {
                assert_eq!(rules[0]["management"], "never");
            } else {
                let permission = if deny_persist { "denied" } else { "allowed" };
                assert_eq!(
                    rules[0]["commands"],
                    json!([{"command":"run","permission":permission}])
                );
                if !deny_persist {
                    assert_eq!(rules[0]["management"], "automatic");
                }
            }
            let repeated = store.update(cx, |store, cx| {
                store.execute_command::<TestResource, _>(
                    (),
                    Rc::new(()),
                    ResourceExecutionBill {
                        root: ExecutionBillRoot::Extension {
                            id: "another-extension".into(),
                        },
                        reasoning: vec![],
                        source: None,
                    },
                    TestResource,
                    cx,
                )
            });
            cx.run_until_parked();
            let repeated = repeated.now_or_never().expect("must not prompt again");
            match expected {
                Ok(_) => assert!(repeated.expect("remembered approval")),
                Err(true) => {
                    assert!(matches!(
                        repeated,
                        Err(ResourceAccessError::CommandDenied(_))
                    ))
                }
                Err(false) => assert!(matches!(repeated, Err(ResourceAccessError::Denied))),
            }
            assert!(
                workspace.read_with(cx, |workspace, _| workspace.notification_ids().is_empty())
            );
        } else {
            assert_eq!(
                store.read_with(cx, |store, _| store.permissions()),
                initial_permissions
            );
        }
    }
}
