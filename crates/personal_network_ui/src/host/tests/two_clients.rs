use super::*;
use agent::{AgentTool as _, DeletePathTool};
use language_model::{
    LanguageModelCompletionEvent, LanguageModelToolUse, LanguageModelToolUseInput,
};
use personal_network::{ClientEvent, Command, Query, Request};

struct SecondClient(Client);

impl SecondClient {
    fn next(&self, fixture: &Fixture, cx: &mut TestAppContext) -> ClientEvent {
        let mut event = None;
        fixture.until(cx, |_, _| {
            event = self.0.poll();
            event.is_some()
        });
        event.expect("client event")
    }

    fn connect(fixture: &Fixture, cx: &mut TestAppContext) -> Self {
        let second = Self(
            Client::connect(
                fixture.address,
                fixture.pin.clone(),
                Identity::generate().expect("second identity"),
                fixture.password.clone(),
                "Desktop".into(),
            )
            .expect("second client"),
        );
        let ClientEvent::Waiting { id, .. } = second.next(fixture, cx) else {
            panic!("each new device must await approval");
        };
        fixture.until(cx, |host, desktop| {
            assert!(desktop.connected);
            assert_ne!(desktop.session, Some(id));
            host.server.pending().any(|request| request.id == id)
        });
        fixture.approve(id, cx).expect("approve second client");
        assert!(matches!(
            second.next(fixture, cx),
            ClientEvent::Connected { .. }
        ));
        second
    }

    fn request(&self, request: Request, fixture: &Fixture, cx: &mut TestAppContext) -> Response {
        self.0.send(request).expect("request");
        match self.next(fixture, cx) {
            ClientEvent::Received(_, response) => response,
            ClientEvent::Closed(error) => panic!("client disconnected: {error:#}"),
            _ => panic!("expected response"),
        }
    }
}

#[gpui::test]
async fn both_clients_share_one_notebook_until_the_laptop_changes_folders(cx: &mut TestAppContext) {
    let fixture = Fixture::with_notes(true, cx)
        .await
        .expect("isolated laptop");
    fixture.connect(cx);
    let second = SecondClient::connect(&fixture, cx);
    let command = Command {
        id: Uuid::new_v4(),
        project: "one".into(),
        action: Action::CreateNote {
            title: "Test checklist".into(),
            text: "Confirm the lavender marker".into(),
        },
    };
    let id = command.id;
    let receipt = second.request(Request::Submit(command.clone()), &fixture, cx);
    assert!(matches!(receipt, Response::Status(Some(update)) if update.id == id));
    fixture.until(cx, |host, _| {
        host.jobs
            .get(&id)
            .is_some_and(|job| !job.progress.phase.active())
    });
    let repeated = second.request(Request::Submit(command), &fixture, cx);
    assert!(
        matches!(repeated, Response::Status(Some(update)) if update.progress.phase == Phase::Complete)
    );
    fixture.state.update(cx, |state, _| {
        state.desktop.select(Selection {
            project: "one".into(),
            tab: Tab::Notes,
            item: None,
        });
        state.desktop.search = "lavender".into();
        state.desktop.refresh();
    });
    fixture.until(cx, |_, desktop| {
        !desktop.entries.is_empty() || desktop.error.is_some()
    });
    let path = fixture.state.update(cx, |state, _| {
        let desktop = &mut state.desktop;
        assert!(desktop.error.is_none());
        assert_eq!(desktop.entries.len(), 1);
        let (path, title) = desktop.entries.first().cloned().expect("only one note");
        assert_eq!(title, "Test checklist");
        desktop.select(Selection {
            item: Some(path.clone()),
            ..desktop.selection.clone()
        });
        path
    });
    fixture.until(cx, |_, desktop| {
        desktop
            .note
            .as_deref()
            .is_some_and(|note| note.contains("lavender"))
    });
    let response = second.request(
        Request::Read {
            project: "one".into(),
            query: Query::Note { id: path },
        },
        &fixture,
        cx,
    );
    assert!(matches!(response, Response::Document { text, .. } if text.contains("lavender")));
    let store = cx.update(|cx| second_brain_ui::SecondBrainStore::global(cx));
    store
        .update(cx, |store, cx| {
            store.set_folder(fixture._directory.path().join("separate"), cx)
        })
        .await
        .expect("switch local notebook");
    fixture.until(cx, |host, _| !host.server.online());
    store.read_with(cx, |store, _| {
        assert!(store.server_mode());
        assert!(!store.sharing_notes());
    });
}

#[gpui::test]
async fn one_agent_permission_has_only_one_answer_across_two_sessions(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    let second = SecondClient::connect(&fixture, cx);
    fixture.send_prompt(cx);
    fixture.until(cx, |host, _| {
        host.jobs.values().any(|job| job.progress.thread.is_some())
    });
    let model = fixture.model.model("fake");
    let request = fixture
        .model
        .pending_completions_for(&model)
        .pop()
        .expect("model request");
    let input = json!({"path": "isolated/main.txt"});
    fixture.model.send_event(
        &model,
        &request,
        LanguageModelCompletionEvent::ToolUse(LanguageModelToolUse {
            id: "fake-tool".into(),
            name: DeletePathTool::NAME.into(),
            raw_input: input.to_string(),
            input: LanguageModelToolUseInput::Json(input),
            is_input_complete: true,
            thought_signature: None,
        }),
    );
    fixture.model.end_stream(&model, &request);
    cx.run_until_parked();
    fixture.until(cx, |host, _| {
        host.jobs
            .values()
            .any(|job| job.progress.phase == Phase::Waiting)
    });
    let thread = fixture.state.read_with(cx, |state, _| {
        let host = state.hosting.as_ref().expect("host");
        assert!(host.power_status.is_some_and(|power| !power.keeping_awake));
        host.jobs
            .values()
            .find_map(|job| job.progress.thread.clone())
            .expect("pending turn")
    });
    let read = Request::Read {
        project: "one".into(),
        query: Query::Thread {
            id: thread.clone(),
            known_version: None,
        },
    };
    let Response::Thread {
        revision, progress, ..
    } = second.request(read, &fixture, cx)
    else {
        panic!("same thread on second client");
    };
    let refresh = Request::Read {
        project: "one".into(),
        query: Query::Thread {
            id: thread.clone(),
            known_version: Some(revision),
        },
    };
    assert!(matches!(
        second.request(refresh.clone(), &fixture, cx),
        Response::NotModified
    ));
    let question = progress.question.expect("pending question");
    let answer = |label: &str| Action::Decision {
        thread: thread.clone(),
        question: question.id.clone(),
        option: question
            .options
            .iter()
            .find(|(_, value)| value == label)
            .expect("one-time option")
            .0
            .clone(),
    };
    fixture.until(cx, |_, desktop| {
        desktop
            .thread
            .as_ref()
            .and_then(|progress| progress.question.as_ref())
            == Some(&question)
    });
    let first = fixture.state.update(cx, |state, _| {
        let desktop = &mut state.desktop;
        desktop
            .submit(answer("Decline"), Draft::default())
            .expect("decline from first client");
        desktop.pending_id().expect("decline receipt")
    });
    fixture.until(cx, |host, _| {
        host.jobs
            .get(&first)
            .is_some_and(|job| job.progress.phase == Phase::Complete)
    });
    let stale = Command {
        id: Uuid::new_v4(),
        project: "one".into(),
        action: answer("Allow once"),
    };
    let id = stale.id;
    let receipt = second.request(Request::Submit(stale.clone()), &fixture, cx);
    assert!(matches!(receipt, Response::Status(Some(update)) if update.id == id));
    fixture.until(cx, |host, _| {
        host.jobs
            .get(&id)
            .is_some_and(|job| job.progress.phase == Phase::Failed)
    });
    let repeated = second.request(Request::Submit(stale), &fixture, cx);
    assert!(
        matches!(repeated, Response::Status(Some(update)) if update.id == id && update.progress.phase == Phase::Failed)
    );
    assert!(
        matches!(second.request(refresh, &fixture, cx), Response::Thread {revision: latest, progress, ..} if latest != revision && progress.question.is_none())
    );
    let file = Request::Read {
        project: "one".into(),
        query: Query::Document {
            path: "main.txt".into(),
            known_version: None,
        },
    };
    assert!(
        matches!(second.request(file, &fixture, cx), Response::Document { text, .. } if text == "before")
    );
    fixture.state.read_with(cx, |state, _| {
        assert_eq!(state.hosting.as_ref().expect("host").jobs.len(), 3);
    });
}
