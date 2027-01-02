use std::{cell::RefCell, path::Path, rc::Rc};

use acp_thread::{
    AuthorizationKind, PermissionOptions, RequestPermissionOutcome, StubAgentConnection,
};
use agent_client_protocol::v1::schema as acp_v1;
use agent_ui::{
    AgentPanel,
    test_support::{init_test, set_stub_agent_connection},
};
use fs::FakeFs;
use gpui::{TestAppContext, VisualTestContext};
use project::Project;
use serde_json::json;
use workspace::MultiWorkspace;

use super::*;

async fn setup(cx: &mut TestAppContext) -> StubAgentConnection {
    init_test(cx);
    cx.update(|cx| {
        ::agent::ThreadStore::init_global(cx);
        ThreadMetadataStore::init_global(cx);
        LanguageModelRegistry::test(cx);
    });
    let fs = FakeFs::new(cx.executor());
    cx.update(|cx| <dyn fs::Fs>::set_global(fs.clone(), cx));
    fs.insert_tree("/project", json!({ "file.txt": "" })).await;
    let project = Project::test(fs, [Path::new("/project")], cx).await;
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = window
        .read_with(cx, |window, _| window.workspace().clone())
        .expect("a window");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    workspace.update_in(&mut cx, |workspace, window, cx| {
        let panel = cx.new(|cx| AgentPanel::test_new(workspace, window, cx));
        workspace.add_panel(panel, window, cx);
    });
    set_stub_agent_connection(StubAgentConnection::new().with_supports_load_session(true))
}

fn new_chat(prompt: &str) -> NewTaskChat {
    NewTaskChat {
        folders: PathList::new(&[Path::new("/project")]),
        agent: "stub".into(),
        model: None,
        profile: None,
        may: None,
        title: "Morning summary".into(),
        prompt: vec![prompt.into()],
    }
}

async fn started(cx: &mut TestAppContext) -> Entity<TaskChat> {
    let starting = cx.spawn(async move |mut cx| start(new_chat("What changed?"), &mut cx).await);
    let chat = starting.await.expect("the chat starts");
    cx.run_until_parked();
    chat
}

fn state(chat: &Entity<TaskChat>, cx: &TestAppContext) -> ChatState {
    chat.read_with(cx, |chat, _| chat.state().clone())
}

#[gpui::test]
async fn test_a_chat_from_start_to_answer(cx: &mut TestAppContext) {
    let connection = setup(cx).await;
    let chat = started(cx).await;
    assert_eq!(state(&chat, cx), ChatState::Working);
    let session = chat.read_with(cx, |chat, cx| {
        assert_eq!(
            chat.thread().read(cx).title(),
            Some("Morning summary".into())
        );
        chat.session_id(cx)
    });

    cx.update(|cx| {
        connection.send_update(
            session.clone(),
            acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                "Nothing changed.".into(),
            )),
            cx,
        )
    });
    connection.end_turn(session.clone(), acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    assert_eq!(state(&chat, cx), ChatState::Finished);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.last_answer(cx).as_deref(), Some("Nothing changed."));
    });

    chat.update(cx, |chat, cx| chat.send(vec!["And now?".into()], cx));
    cx.run_until_parked();
    assert_eq!(state(&chat, cx), ChatState::Working);
    chat.read_with(cx, |chat, cx| assert_eq!(chat.last_answer(cx), None));
    connection.end_turn(session, acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    assert_eq!(state(&chat, cx), ChatState::Finished);
}

#[gpui::test]
async fn test_stop_and_go_on(cx: &mut TestAppContext) {
    let connection = setup(cx).await;
    let chat = started(cx).await;
    let stopping = chat.update(cx, |chat, cx| chat.stop(cx));
    stopping.await.expect("it stops");
    cx.run_until_parked();
    assert_eq!(state(&chat, cx), ChatState::Stopped);

    chat.update(cx, |chat, cx| chat.send(vec!["Go on".into()], cx));
    cx.run_until_parked();
    assert_eq!(state(&chat, cx), ChatState::Working);
    let session = chat.read_with(cx, |chat, cx| chat.session_id(cx));
    connection.end_turn(session, acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    assert_eq!(state(&chat, cx), ChatState::Finished);
}

#[cfg(unix)]
#[gpui::test]
async fn test_stop_also_stops_background_commands(cx: &mut TestAppContext) {
    setup(cx).await;
    cx.executor().allow_parking();
    let chat = started(cx).await;
    let thread = chat.read_with(cx, |chat, _| chat.thread().clone());
    let terminal = thread
        .update(cx, |thread, cx| {
            thread.create_terminal(
                "sleep 60".into(),
                Vec::new(),
                Vec::new(),
                None,
                None,
                None,
                "/bin/sh".into(),
                cx,
            )
        })
        .await
        .expect("the command starts");
    let exited = thread
        .update(cx, |thread, cx| {
            let id = terminal.read(cx).id().clone();
            thread.run_in_background(id, cx)?;
            terminal.read(cx).wait_for_exit()
        })
        .expect("it runs in the background");

    chat.update(cx, |chat, cx| chat.stop(cx))
        .await
        .expect("it stops");
    exited.await;
    cx.run_until_parked();
    thread.read_with(cx, |thread, cx| {
        assert_eq!(thread.background_terminals(cx).count(), 0);
    });
}

#[gpui::test]
async fn test_a_failure_says_why(cx: &mut TestAppContext) {
    let connection = setup(cx).await;
    let answer = connection.defer_next_prompt_response();
    let chat = started(cx).await;
    answer
        .send(Err(anyhow!("the server is gone")))
        .expect("the chat waits for it");
    cx.run_until_parked();
    let ChatState::Failed(reason) = state(&chat, cx) else {
        panic!("it should have failed: {:?}", state(&chat, cx));
    };
    assert!(reason.contains("the server is gone"), "{reason}");
}

#[gpui::test]
async fn test_attach_gives_the_same_chat(cx: &mut TestAppContext) {
    let connection = setup(cx).await;
    let chat = started(cx).await;
    let session = chat.read_with(cx, |chat, cx| chat.session_id(cx));
    connection.end_turn(session.clone(), acp_v1::StopReason::EndTurn);
    cx.run_until_parked();

    let again = cx
        .spawn({
            let session = session.clone();
            async move |mut cx| attach("stub".into(), session, &mut cx).await
        })
        .await
        .expect("the chat is there");
    assert_eq!(state(&again, cx), ChatState::Finished);
    assert_eq!(
        again.read_with(cx, |chat, _| chat.view().entity_id()),
        chat.read_with(cx, |chat, _| chat.view().entity_id())
    );

    let unknown = cx
        .spawn(async move |mut cx| attach("stub".into(), "unknown".into(), &mut cx).await)
        .await;
    assert!(unknown.is_err());
}

#[gpui::test]
async fn test_never_another_model(cx: &mut TestAppContext) {
    setup(cx).await;
    for agent in [::agent::ZED_AGENT_ID.clone(), "stub".into()] {
        let result = cx
            .spawn(async move |mut cx| {
                start(
                    NewTaskChat {
                        agent,
                        model: Some("fake/not-there".into()),
                        ..new_chat("Hello")
                    },
                    &mut cx,
                )
                .await
            })
            .await;
        let error = result.err().expect("the model is not there").to_string();
        assert!(error.contains("not available"), "{error}");
    }
    cx.run_until_parked();
    cx.update(|cx| {
        let chats = ThreadMetadataStore::global(cx).read(cx).entries().count();
        assert_eq!(chats, 0, "no empty chat stays behind");
    });
}

#[gpui::test]
async fn test_nobody_is_asked(cx: &mut TestAppContext) {
    setup(cx).await;
    let chat = started(cx).await;
    let states = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&chat, {
            let states = states.clone();
            move |chat, _: &StateChanged, cx| {
                states.borrow_mut().push(chat.read(cx).state().clone());
            }
        })
    });
    let thread = chat.update(cx, |chat, _| {
        chat.limits = Some(Limits {
            may: May {
                run_commands: true,
                ..May::default()
            },
            folder: "/project".into(),
        });
        chat.thread().clone()
    });
    for (id, kind, expected) in [
        ("command", acp_v1::ToolKind::Execute, "yes"),
        ("web", acp_v1::ToolKind::Fetch, "no"),
        ("file", acp_v1::ToolKind::Edit, "no"),
        ("read elsewhere", acp_v1::ToolKind::Read, "no"),
    ] {
        let asking = thread
            .update(cx, |thread, cx| {
                thread.request_tool_call_authorization(
                    acp_v1::ToolCall::new(id, id).kind(kind).into(),
                    PermissionOptions::Flat(vec![
                        acp::PermissionOption::new(
                            "yes",
                            "Yes",
                            acp::PermissionOptionKind::AllowOnce,
                        ),
                        acp::PermissionOption::new(
                            "no",
                            "No",
                            acp::PermissionOptionKind::RejectOnce,
                        ),
                    ]),
                    AuthorizationKind::PermissionGrant,
                    cx,
                )
            })
            .expect("the agent asks");
        let RequestPermissionOutcome::Selected(answer) = asking.await else {
            panic!("no answer to {id}");
        };
        assert_eq!(answer.option_id.0.as_ref(), expected, "{id}");
    }
    cx.run_until_parked();
    assert!(!states.borrow().contains(&ChatState::NeedsPermission));
}

#[gpui::test]
async fn test_only_agents_that_can_be_limited_work_alone(cx: &mut TestAppContext) {
    setup(cx).await;
    let result = cx
        .spawn(async move |mut cx| {
            start(
                NewTaskChat {
                    may: Some(May::default()),
                    ..new_chat("Hello")
                },
                &mut cx,
            )
            .await
        })
        .await;
    let error = result.err().expect("it does not start").to_string();
    assert!(error.contains("cannot limit"), "{error}");
}

#[cfg(unix)]
#[gpui::test]
async fn test_the_folder_as_the_project_has_it(cx: &mut TestAppContext) {
    init_test(cx);
    let place = tempfile::tempdir().expect("a folder");
    let folder = place.path().join("copy");
    let link = place.path().join("link");
    std::fs::create_dir(&folder).expect("a folder");
    std::os::unix::fs::symlink(&folder, &link).expect("a link");
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(&folder, json!({})).await;
    let project = Project::test(fs, [folder.as_path()], cx).await;
    project.read_with(cx, |project, cx| {
        assert_eq!(folder_as_opened(&link, project, cx), folder);
        assert_eq!(folder_as_opened(place.path(), project, cx), place.path());
    });
}

#[gpui::test]
async fn test_stop_before_the_agent_has_started(cx: &mut TestAppContext) {
    setup(cx).await;
    let folder = PathBuf::from("/project");
    let limits = || Some(permissions::claude_options(May::default()));
    let (panel, window) = cx
        .spawn(async move |mut cx| {
            panel_for(PathList::new(&[Path::new("/project")]), &mut cx).await
        })
        .await
        .expect("the project is open");
    let thread_id = window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.create_thread_with_options(
                    CreateThreadOptions {
                        agent: Some(Agent::from(AgentId::new("stub"))),
                        ..Default::default()
                    },
                    AgentThreadSource::AgentPanel,
                    window,
                    cx,
                )
            })
        })
        .expect("a window");
    cx.update(|cx| limit_sessions(&folder, limits(), cx));
    let starting = Starting {
        limits: Some((folder.clone(), None)),
        chat: Some((panel.clone(), window, thread_id)),
        cx: cx.to_async(),
    };
    // Zed is in the middle of an update when a person presses Stop.
    cx.update(|_| drop(starting));
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(limit_sessions(&folder, None, cx), None);
        let is_open = panel
            .read(cx)
            .conversation_view_for_id(&thread_id, cx)
            .is_some();
        assert!(!is_open, "no empty chat stays behind");
    });
}
