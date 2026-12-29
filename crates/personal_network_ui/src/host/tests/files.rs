use super::*;

fn open_file(fixture: &Fixture, cx: &mut TestAppContext) {
    fixture.state.update(cx, |state, _| {
        state.desktop.select(Selection {
            project: "one".into(),
            tab: Tab::Files,
            item: Some("main.txt".into()),
        })
    });
    fixture.until(cx, |_, desktop| !desktop.draft().version.is_empty());
}

fn save(fixture: &Fixture, text: &str, cx: &mut TestAppContext) -> String {
    fixture.state.update(cx, |state, _| {
        let desktop = &mut state.desktop;
        let mut draft = desktop.draft();
        draft.text = text.to_owned();
        desktop
            .drafts
            .insert(desktop.selection.clone(), draft.clone());
        let version = draft.version.clone();
        let action = Action::Edit {
            path: "main.txt".into(),
            version: version.clone(),
            text: draft.text.clone(),
        };
        desktop.submit(action, draft).expect("file submission");
        version
    })
}

#[gpui::test]
async fn two_consecutive_network_edits_reach_one_live_laptop_buffer(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    open_file(&fixture, cx);
    fixture.state.read_with(cx, |state, _| {
        assert_eq!(state.desktop.draft().text, "before")
    });
    for text in ["first save", "second save"] {
        let version = save(&fixture, text, cx);
        fixture.until(cx, |_, desktop| {
            let draft = desktop.draft();
            !desktop.waiting() && draft.version != version && !draft.version.is_empty()
        });
        fixture.state.read_with(cx, |state, _| {
            assert_eq!(state.desktop.draft().text, text);
            assert!(state.desktop.draft().incoming.is_none());
            assert_eq!(
                state.desktop.last_result().expect("result").progress.phase,
                Phase::Complete
            );
        });
    }
    fixture
        .state
        .update(cx, |state, _| state.desktop.drafts.clear());
    open_file(&fixture, cx);
    fixture.state.read_with(cx, |state, _| {
        assert_eq!(state.desktop.draft().text, "second save");
        assert_eq!(state.hosting.as_ref().expect("host").jobs.len(), 2);
    });
}

async fn change_on_laptop(fixture: &Fixture, contents: &str, cx: &mut TestAppContext) {
    let (project, version) = fixture.state.read_with(cx, |state, _| {
        let project = state
            .hosting
            .as_ref()
            .and_then(|host| host.projects.get("one"))
            .expect("test laptop");
        (project.files.clone(), state.desktop.draft().version)
    });
    let outcome = project
        .update(cx, |project, cx| {
            project.edit(
                Uuid::new_v4(),
                "main.txt".into(),
                version,
                contents.into(),
                Rights {
                    edit: true,
                    ..Rights::default()
                },
                cx,
            )
        })
        .await;
    assert_eq!(outcome.phase, Phase::Complete);
}

#[gpui::test]
async fn live_file_updates_leave_unsent_desktop_text_intact(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    open_file(&fixture, cx);
    change_on_laptop(&fixture, "from laptop", cx).await;
    fixture.until(cx, |_, desktop| desktop.draft().text == "from laptop");
    fixture.state.update(cx, |state, _| {
        let desktop = &mut state.desktop;
        desktop
            .drafts
            .get_mut(&desktop.selection)
            .expect("open file")
            .text = "unsent desktop change".into();
    });
    change_on_laptop(&fixture, "second laptop change", cx).await;
    fixture.until(cx, |_, desktop| desktop.draft().incoming.is_some());
    fixture.state.read_with(cx, |state, _| {
        let draft = state.desktop.draft();
        assert_eq!(draft.text, "unsent desktop change");
        assert_eq!(
            draft.incoming.expect("laptop version").1,
            "second laptop change"
        );
    });
}
