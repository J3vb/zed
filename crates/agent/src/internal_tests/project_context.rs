use super::*;

#[gpui::test]
async fn test_maintaining_project_context(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/",
        json!({
            "a": {}
        }),
    )
    .await;
    let project = Project::test(fs.clone(), [], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));

    // Creating a session registers the project and triggers context building.
    let connection = NativeAgentConnection(agent.clone());
    let _acp_thread = cx
        .update(|cx| {
            Rc::new(connection).new_session(project.clone(), PathList::new(&[Path::new("/")]), cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();

    let thread = agent.read_with(cx, |agent, _cx| {
        agent.sessions.values().next().unwrap().thread.clone()
    });

    agent.read_with(cx, |agent, cx| {
        let project_id = project.entity_id();
        let state = agent.projects.get(&project_id).unwrap();
        assert_eq!(state.project_context.read(cx).worktrees, vec![]);
        assert_eq!(thread.read(cx).project_context().read(cx).worktrees, vec![]);
    });

    let worktree = project
        .update(cx, |project, cx| project.create_worktree("/a", true, cx))
        .await
        .unwrap();
    cx.run_until_parked();
    agent.read_with(cx, |agent, cx| {
        let project_id = project.entity_id();
        let state = agent.projects.get(&project_id).unwrap();
        let expected_worktrees = vec![WorktreeContext {
            root_name: "a".into(),
            abs_path: Path::new("/a").into(),
            rules_file: None,
        }];
        assert_eq!(state.project_context.read(cx).worktrees, expected_worktrees);
        assert_eq!(
            thread.read(cx).project_context().read(cx).worktrees,
            expected_worktrees
        );
    });

    // Creating `/a/.rules` updates the project context.
    fs.insert_file("/a/.rules", Vec::new()).await;
    cx.run_until_parked();
    agent.read_with(cx, |agent, cx| {
        let project_id = project.entity_id();
        let state = agent.projects.get(&project_id).unwrap();
        let rules_entry = worktree
            .read(cx)
            .entry_for_path(rel_path(".rules"))
            .unwrap();
        let expected_worktrees = vec![WorktreeContext {
            root_name: "a".into(),
            abs_path: Path::new("/a").into(),
            rules_file: Some(RulesFileContext {
                path_in_worktree: rel_path(".rules").into(),
                text: "".into(),
                project_entry_id: rules_entry.id.to_usize(),
            }),
        }];
        assert_eq!(state.project_context.read(cx).worktrees, expected_worktrees);
        assert_eq!(
            thread.read(cx).project_context().read(cx).worktrees,
            expected_worktrees
        );
    });
}

async fn agent_with_project_session(
    fs: Arc<FakeFs>,
    project: &Entity<Project>,
    cx: &mut TestAppContext,
) -> (Entity<NativeAgent>, Entity<acp_thread::AcpThread>) {
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs, cx));
    let connection = NativeAgentConnection(agent.clone());
    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection).new_session(project.clone(), PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    (agent, acp_thread)
}

fn context_worktree_paths(
    agent: &Entity<NativeAgent>,
    project: &Entity<Project>,
    cx: &mut TestAppContext,
) -> Vec<Arc<Path>> {
    agent.read_with(cx, |agent, cx| {
        agent.projects[&project.entity_id()]
            .project_context
            .read(cx)
            .worktrees
            .iter()
            .map(|worktree| worktree.abs_path.clone())
            .collect()
    })
}

#[gpui::test]
async fn test_project_context_keeps_worktree_readded_during_rebuild(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/a", json!({})).await;
    // Enough skills that the rebuild from the removal is still loading
    // them when the re-added worktree arrives.
    for index in 0..20 {
        let name = format!("skill-{index}");
        fs.insert_tree(
            agent_skills::global_skills_dir().join(&name),
            json!({ "SKILL.md": format!("---\nname: {name}\ndescription: test\n---\n") }),
        )
        .await;
    }
    let project = Project::test(fs.clone(), [Path::new("/a")], cx).await;
    let (agent, _acp_thread) = agent_with_project_session(fs, &project, cx).await;
    assert_eq!(
        context_worktree_paths(&agent, &project, cx),
        [Arc::from(Path::new("/a"))]
    );

    let worktree_id = project.read_with(cx, |project, cx| {
        project.visible_worktrees(cx).next().unwrap().read(cx).id()
    });
    project.update(cx, |project, cx| project.remove_worktree(worktree_id, cx));
    project
        .update(cx, |project, cx| project.create_worktree("/a", true, cx))
        .await
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        context_worktree_paths(&agent, &project, cx),
        [Arc::from(Path::new("/a"))]
    );
}

#[gpui::test]
async fn test_invisible_worktrees_dont_rebuild_project_context(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/a", json!({})).await;
    fs.insert_tree("/outside", json!({ "file.txt": "text" }))
        .await;
    // Each rebuild lists the global skills dir.
    fs.insert_tree(agent_skills::global_skills_dir(), json!({}))
        .await;
    let project = Project::test(fs.clone(), [Path::new("/a")], cx).await;
    let (_agent, _acp_thread) = agent_with_project_session(fs.clone(), &project, cx).await;
    let worktree_count = |cx: &mut TestAppContext| {
        project.read_with(cx, |project, cx| project.worktrees(cx).count())
    };
    let read_dir_count = fs.read_dir_call_count();

    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer("/outside/file.txt", cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    assert_eq!(worktree_count(cx), 2);
    drop(buffer);
    // Dropped entities are only freed when effects are next flushed.
    cx.update(|_| {});
    cx.run_until_parked();
    assert_eq!(worktree_count(cx), 1);

    assert_eq!(fs.read_dir_call_count(), read_dir_count);
}

#[gpui::test]
async fn test_project_skills_require_worktree_trust(cx: &mut TestAppContext) {
    use collections::{HashMap, HashSet};
    use project::trusted_worktrees::{self, PathTrust, TrustedWorktrees};

    init_test(cx);
    cx.update(|cx| {
        // The trust global isn't created by `init_test`. We need it
        // for `Project::test_with_worktree_trust` to actually wire up
        // trust tracking and for our subscription in
        // `register_project_with_initial_context` to fire.
        trusted_worktrees::init(HashMap::default(), cx);
    });

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/project",
        json!({
            ".agents": {
                "skills": {
                    "my-skill": {
                        "SKILL.md": "---\nname: my-skill\ndescription: A project skill\n---\n\nbody"
                    }
                }
            }
        }),
    )
    .await;

    // `test_with_worktree_trust` initializes the trust system and
    // starts every worktree as restricted, mirroring production
    // behavior on a freshly opened folder.
    let project = Project::test_with_worktree_trust(fs.clone(), [Path::new("/project")], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));

    let connection = NativeAgentConnection(agent.clone());
    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection.clone()).new_session(
                project.clone(),
                PathList::new(&[Path::new("/project")]),
                cx,
            )
        })
        .await
        .unwrap();
    cx.run_until_parked();

    let project_id = project.entity_id();
    let session_id = acp_thread.read_with(cx, |thread, _cx| thread.session_id().clone());
    let worktree_id = project.read_with(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    // Untrusted: project skills are excluded from the loaded list and
    // never make it into the catalog or slash commands.
    agent.read_with(cx, |agent, cx| {
        let state = agent.projects.get(&project_id).unwrap();
        assert!(
            user_skills(&state.skills).is_empty(),
            "untrusted worktree skills should not load: {:?}",
            state
                .skills
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
        );
        let commands = acp_thread.read(cx).available_commands();
        let names: Vec<&str> = commands.iter().map(|c| c.name()).collect();
        assert!(
            !names.contains(&"my-skill"),
            "untrusted skill leaked into slash commands: {names:?}"
        );
    });

    // Granting trust should trigger a context refresh; the skill then
    // appears in both the catalog and the slash-command list.
    cx.update(|cx| {
        let trusted_worktrees = TrustedWorktrees::try_get_global(cx)
            .expect("trusted worktrees global initialized by test_with_worktree_trust");
        trusted_worktrees.update(cx, |trusted_worktrees, cx| {
            trusted_worktrees.trust(
                &project.read(cx).worktree_store(),
                HashSet::from_iter([PathTrust::Worktree(worktree_id)]),
                cx,
            );
        });
    });
    cx.run_until_parked();

    agent.read_with(cx, |agent, _cx| {
        let state = agent.projects.get(&project_id).unwrap();
        let user = user_skills(&state.skills);
        let names: Vec<&str> = user.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["my-skill"]);
    });

    cx.update(|cx| {
        let skills = connection.available_skills(&session_id, cx);
        let skill_names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert!(
            skill_names.contains(&"my-skill"),
            "trusted skill should appear in available skills: {skill_names:?}"
        );
    });
}
