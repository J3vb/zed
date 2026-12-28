use super::*;

#[gpui::test]
async fn test_skills_page_lists_the_remote_global_skills_of_a_remote_project(
    cx: &mut gpui::TestAppContext,
) {
    let (settings_window, cx, _project_fs, _host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    let mut local_skill = project_skill(worktree_id, "local-skill");
    local_skill.source = agent_skills::SkillSource::Global;
    let mut remote_skill = project_skill(worktree_id, "remote-skill");
    remote_skill.source = agent_skills::SkillSource::Global;
    // Stands in for a remote project; only its identity matters here.
    let project = settings_window
        .read_with(cx, |settings_window, cx| settings_window.active_project(cx))
        .expect("settings should have the original window's project");
    cx.update(|_window, cx| {
        cx.set_global(SkillIndex {
            global_skills: vec![local_skill],
            remote_global_skills: [(project.entity_id(), vec![remote_skill])]
                .into_iter()
                .collect(),
            project_skills: Vec::new(),
        });
    });

    settings_window.read_with(cx, |settings_window, cx| {
        let displayed_names = |remote_project| {
            crate::pages::displayed_skills(settings_window, remote_project, cx)
                .into_iter()
                .map(|skill| skill.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(displayed_names(None), ["local-skill"]);
        assert_eq!(displayed_names(Some(&project)), ["remote-skill"]);
    });
}

#[gpui::test]
async fn test_project_skill_share_link_reads_through_project(cx: &mut gpui::TestAppContext) {
    let (settings_window, cx, _project_fs, _host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    let skill = project_skill(worktree_id, "my-skill");

    settings_window
        .update(cx, |settings_window, cx| {
            crate::pages::copy_skill_share_link(&skill, None, settings_window, cx)
        })
        .await;

    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(agent_skills::encode_skill_share_link("project copy"))
    );
    settings_window.read_with(cx, |settings_window, _| {
        assert_eq!(
            settings_window.last_copied_skill_directory_path,
            Some(skill.directory_path.clone())
        );
    });
}

#[gpui::test]
async fn test_project_skill_delete_trashes_through_project(cx: &mut gpui::TestAppContext) {
    use fs::Fs as _;

    let (settings_window, cx, project_fs, host_fs, worktree_id) = init_project_skill_test(cx).await;
    let skill = project_skill(worktree_id, "my-skill");

    settings_window
        .update(cx, |settings_window, cx| {
            crate::pages::trash_skill(&skill, None, settings_window, cx)
        })
        .await;

    assert!(!project_fs.is_dir(&skill.directory_path).await);
    assert!(host_fs.is_dir(&skill.directory_path).await);
    settings_window.read_with(cx, |settings_window, _| {
        assert!(
            settings_window
                .hidden_deleted_skills
                .contains(&crate::pages::DeletedSkill::new(&skill, None))
        );
    });
}

#[gpui::test]
async fn test_project_skill_share_link_skips_project_with_same_worktree_id(
    cx: &mut gpui::TestAppContext,
) {
    // Shares the project's worktree id but not its path, as a collab project can.
    let (settings_window, cx, _project_fs, host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    host_fs
            .insert_tree(
                "/elsewhere",
                serde_json::json!({ ".agents": { "skills": { "my-skill": { "SKILL.md": "elsewhere copy" } } } }),
            )
            .await;
    let mut skill = project_skill(worktree_id, "my-skill");
    skill.directory_path = PathBuf::from("/elsewhere/.agents/skills/my-skill");
    skill.skill_file_path = skill.directory_path.join("SKILL.md");

    settings_window
        .update(cx, |settings_window, cx| {
            crate::pages::copy_skill_share_link(&skill, None, settings_window, cx)
        })
        .await;

    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(agent_skills::encode_skill_share_link("elsewhere copy"))
    );
}

#[gpui::test]
async fn test_project_skill_delete_failure_shows_skill_again(cx: &mut gpui::TestAppContext) {
    let (settings_window, cx, project_fs, _host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    let skill = project_skill(worktree_id, "my-skill");
    project_fs.set_remove_dir_error(&skill.directory_path, "permission denied".into());

    settings_window
        .update(cx, |settings_window, cx| {
            crate::pages::trash_skill(&skill, None, settings_window, cx)
        })
        .await;

    settings_window.read_with(cx, |settings_window, _| {
        assert!(
            !settings_window
                .hidden_deleted_skills
                .contains(&crate::pages::DeletedSkill::new(&skill, None))
        );
    });
}

#[gpui::test]
async fn test_project_skill_delete_keeps_already_deleted_skill_hidden(
    cx: &mut gpui::TestAppContext,
) {
    let (settings_window, cx, _project_fs, _host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    let skill = project_skill(worktree_id, "deleted-outside-zed");

    settings_window
        .update(cx, |settings_window, cx| {
            crate::pages::trash_skill(&skill, None, settings_window, cx)
        })
        .await;

    settings_window.read_with(cx, |settings_window, _| {
        assert!(
            settings_window
                .hidden_deleted_skills
                .contains(&crate::pages::DeletedSkill::new(&skill, None))
        );
    });
}

#[gpui::test]
async fn test_global_skill_delete_uses_the_rows_machine(cx: &mut gpui::TestAppContext) {
    use crate::pages::DeletedSkill;
    use fs::Fs as _;

    let (settings_window, cx, _project_fs, host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    // This machine has a global skill at the same path as the remote's.
    let mut skill = project_skill(worktree_id, "my-skill");
    skill.source = agent_skills::SkillSource::Global;
    // Stands in for the remote project the row was rendered for. It has no
    // remote server, so deleting through it fails rather than reaching
    // this machine.
    let remote_project = settings_window
        .read_with(cx, |settings_window, cx| settings_window.active_project(cx))
        .expect("settings should have the original window's project");

    let trash_task = settings_window.update(cx, |settings_window, cx| {
        crate::pages::trash_skill(&skill, Some(remote_project.clone()), settings_window, cx)
    });
    settings_window.read_with(cx, |settings_window, _| {
        assert!(
            settings_window
                .hidden_deleted_skills
                .contains(&DeletedSkill::new(&skill, Some(remote_project.entity_id())))
        );
    });
    trash_task.await;
    assert!(
        host_fs.is_dir(&skill.directory_path).await,
        "a remote row's delete must not touch this machine's skill"
    );
    settings_window.read_with(cx, |settings_window, _| {
        assert!(
            settings_window.hidden_deleted_skills.is_empty(),
            "a failed delete shows the skill again"
        );
    });

    settings_window
        .update(cx, |settings_window, cx| {
            crate::pages::trash_skill(&skill, None, settings_window, cx)
        })
        .await;
    assert!(!host_fs.is_dir(&skill.directory_path).await);
}

#[gpui::test]
async fn test_deleted_remote_global_skill_stays_hidden_only_on_its_machine(
    cx: &mut gpui::TestAppContext,
) {
    use crate::pages::DeletedSkill;

    let (settings_window, cx, _project_fs, _host_fs, worktree_id) =
        init_project_skill_test(cx).await;
    // The local and remote machines can have a skill at the same path.
    let mut skill = project_skill(worktree_id, "same-path-skill");
    skill.source = agent_skills::SkillSource::Global;
    // Stands in for a remote project; only its identity matters here.
    let project = settings_window
        .read_with(cx, |settings_window, cx| settings_window.active_project(cx))
        .expect("settings should have the original window's project");
    let deleted_skill = DeletedSkill::new(&skill, Some(project.entity_id()));
    settings_window.update(cx, |settings_window, _| {
        settings_window
            .hidden_deleted_skills
            .insert(deleted_skill.clone());
    });

    // An index update can arrive before the remote finishes deleting the skill.
    cx.update(|_window, cx| {
        cx.set_global(SkillIndex {
            global_skills: vec![skill.clone()],
            remote_global_skills: [(project.entity_id(), vec![skill.clone()])]
                .into_iter()
                .collect(),
            project_skills: Vec::new(),
        });
    });
    cx.run_until_parked();
    settings_window.read_with(cx, |settings_window, cx| {
        assert!(
            settings_window
                .hidden_deleted_skills
                .contains(&deleted_skill)
        );
        assert!(crate::pages::displayed_skills(settings_window, Some(&project), cx).is_empty());
        assert_eq!(
            crate::pages::displayed_skills(settings_window, None, cx).len(),
            1,
            "the local skill at the same path should stay visible"
        );
    });

    // Once the remote no longer lists it, the local copy doesn't keep it hidden.
    cx.update(|_window, cx| {
        cx.set_global(SkillIndex {
            global_skills: vec![skill.clone()],
            remote_global_skills: Default::default(),
            project_skills: Vec::new(),
        });
    });
    cx.run_until_parked();
    settings_window.read_with(cx, |settings_window, _| {
        assert!(
            !settings_window
                .hidden_deleted_skills
                .contains(&deleted_skill)
        );
    });
}
