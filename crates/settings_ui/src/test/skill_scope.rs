use super::*;

#[gpui::test]
async fn test_skills_page_scope_switch_updates_displayed_skills(cx: &mut gpui::TestAppContext) {
    use agent_skills::{
        ProjectSkillGroup, Skill, SkillScopeId, SkillSource, load_skills_from_directory,
    };
    use project::Project;
    use serde_json::json;
    use std::path::Path;

    cx.update(|cx| {
        register_settings(cx);
    });

    let app_state = cx.update(|cx| {
        let app_state = AppState::test(cx);
        AppState::set_global(app_state.clone(), cx);
        app_state
    });

    let fake_fs = app_state.fs.as_fake();

    fake_fs
            .insert_tree(
                "/global-skills",
                json!({
                    "global-skill": {
                        "SKILL.md": "---\nname: global-skill\ndescription: A user level skill\n---\n\nGlobal instructions."
                    }
                }),
            )
            .await;

    fake_fs
            .insert_tree(
                "/project",
                json!({
                    ".agents": {
                        "skills": {
                            "project-skill": {
                                "SKILL.md": "---\nname: project-skill\ndescription: A project level skill\n---\n\nProject instructions."
                            }
                        }
                    },
                    "main.rs": "fn main() {}"
                }),
            )
            .await;

    let project = cx.update(|cx| {
        Project::local(
            app_state.client.clone(),
            app_state.managed_resources.clone(),
            app_state.user_store.clone(),
            app_state.languages.clone(),
            app_state.fs.clone(),
            None,
            project::LocalProjectFlags::default(),
            cx,
        )
    });

    let (worktree, _) = project
        .update(cx, |project, cx| {
            project.find_or_create_worktree("/project", true, cx)
        })
        .await
        .expect("Failed to create worktree");
    let worktree_id = worktree.read_with(cx, |worktree, _| worktree.id());

    // Load both skills from the fake filesystem the same way the agent
    // does, then publish them as the global skill index.
    let fs = app_state.fs.clone();
    let global_skills: Vec<Skill> =
        load_skills_from_directory(&fs, Path::new("/global-skills"), SkillSource::Global)
            .await
            .into_iter()
            .map(|result| result.expect("global skill should load"))
            .collect();
    let project_skills: Vec<Skill> = load_skills_from_directory(
        &fs,
        Path::new("/project/.agents/skills"),
        SkillSource::ProjectLocal {
            worktree_id: SkillScopeId(worktree_id.to_usize()),
            worktree_root_name: "project".into(),
        },
    )
    .await
    .into_iter()
    .map(|result| result.expect("project skill should load"))
    .collect();
    assert_eq!(global_skills.len(), 1);
    assert_eq!(project_skills.len(), 1);

    cx.update(|cx| {
        cx.set_global(SkillIndex {
            global_skills,
            remote_global_skills: Default::default(),
            project_skills: vec![ProjectSkillGroup {
                worktree_id: SkillScopeId(worktree_id.to_usize()),
                worktree_root_name: "project".into(),
                skills: project_skills,
            }],
        });
    });

    let (_multi_workspace, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| {
            Workspace::new(
                Default::default(),
                project.clone(),
                app_state.clone(),
                window,
                cx,
            )
        });
        MultiWorkspace::new(workspace, window, cx)
    });
    let workspace_handle = cx.window_handle().downcast::<MultiWorkspace>().unwrap();

    cx.run_until_parked();

    let (settings_window, cx) =
        cx.add_window_view(|window, cx| SettingsWindow::new(Some(workspace_handle), window, cx));

    cx.run_until_parked();

    settings_window.update_in(cx, |settings_window, window, cx| {
        fn displayed_skill_names(settings_window: &SettingsWindow, cx: &App) -> Vec<String> {
            crate::pages::displayed_skills(settings_window, None, cx)
                .iter()
                .map(|skill| skill.name.to_string())
                .collect()
        }

        assert_eq!(settings_window.current_file, SettingsUiFile::User);
        assert!(
            settings_window.navigate_to_sub_page(AGENT_SKILLS_SETTINGS_PATH, window, cx),
            "Skills sub-page should exist"
        );
        assert_eq!(displayed_skill_names(settings_window, cx), ["global-skill"]);

        let project_file_index = settings_window
            .files
            .iter()
            .position(|(file, _)| file.worktree_id() == Some(worktree_id))
            .expect("project settings file should be listed");
        settings_window.change_file_in_sub_page(project_file_index, window, cx);

        assert_eq!(
            settings_window.current_file.worktree_id(),
            Some(worktree_id)
        );
        assert_eq!(
            settings_window.sub_page_stack.len(),
            1,
            "Skills sub-page should stay open when switching scope"
        );
        assert_eq!(settings_window.sub_page_stack[0].link.title, "Skills");
        assert_eq!(
            displayed_skill_names(settings_window, cx),
            ["project-skill"]
        );

        let user_file_index = settings_window
            .files
            .iter()
            .position(|(file, _)| file == &SettingsUiFile::User)
            .expect("user settings file should be listed");
        settings_window.change_file_in_sub_page(user_file_index, window, cx);

        assert_eq!(settings_window.current_file, SettingsUiFile::User);
        assert_eq!(settings_window.sub_page_stack.len(), 1);
        assert_eq!(displayed_skill_names(settings_window, cx), ["global-skill"]);
    });
}

/// The project's fs is separate from the host's, so tests can tell which one was used.
pub(super) async fn init_project_skill_test(
    cx: &mut gpui::TestAppContext,
) -> (
    Entity<SettingsWindow>,
    &mut gpui::VisualTestContext,
    Arc<fs::FakeFs>,
    Arc<fs::FakeFs>,
    project::WorktreeId,
) {
    use project::Project;
    use serde_json::json;

    cx.update(|cx| {
        register_settings(cx);
    });
    let app_state = cx.update(|cx| {
        let app_state = AppState::test(cx);
        AppState::set_global(app_state.clone(), cx);
        app_state
    });

    let host_fs = app_state.fs.as_fake();
    host_fs
        .insert_tree(
            "/project",
            json!({ ".agents": { "skills": { "my-skill": { "SKILL.md": "host copy" } } } }),
        )
        .await;
    let project_fs = fs::FakeFs::new(cx.executor());
    project_fs
        .insert_tree(
            "/project",
            json!({ ".agents": { "skills": { "my-skill": { "SKILL.md": "project copy" } } } }),
        )
        .await;

    let project = Project::test(project_fs.clone(), ["/project".as_ref()], cx).await;
    let worktree_id = project.read_with(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    let (_multi_workspace, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| {
            Workspace::new(
                Default::default(),
                project.clone(),
                app_state.clone(),
                window,
                cx,
            )
        });
        MultiWorkspace::new(workspace, window, cx)
    });
    let workspace_handle = cx.window_handle().downcast::<MultiWorkspace>().unwrap();
    cx.run_until_parked();

    let (settings_window, cx) =
        cx.add_window_view(|window, cx| SettingsWindow::new(Some(workspace_handle), window, cx));
    cx.run_until_parked();

    (settings_window, cx, project_fs, host_fs, worktree_id)
}

pub(super) fn project_skill(worktree_id: project::WorktreeId, name: &str) -> agent_skills::Skill {
    let directory_path = PathBuf::from(format!("/project/.agents/skills/{name}"));
    agent_skills::Skill {
        name: name.to_string(),
        description: String::new(),
        source: agent_skills::SkillSource::ProjectLocal {
            worktree_id: agent_skills::SkillScopeId(worktree_id.to_usize()),
            worktree_root_name: "project".into(),
        },
        skill_file_path: directory_path.join("SKILL.md"),
        directory_path,
        load_warnings: Vec::new(),
        disable_model_invocation: false,
        embedded_body: None,
    }
}
