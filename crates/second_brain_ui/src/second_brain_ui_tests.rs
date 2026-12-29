use std::{fs, path::Path};

use gpui::{Entity, TestAppContext, VisualTestContext};
use project::Project;
use second_brain::{ChangeRequest, FactRequest, FactTarget};
use settings::SettingsStore;
use tempfile::TempDir;

use super::*;
use crate::notes_tab::highlight_matches;

mod server;

struct Fixture {
    directory: TempDir,
    workspace: Entity<Workspace>,
}

impl Fixture {
    fn note(&self, path: &str) -> String {
        fs::read_to_string(self.directory.path().join("brain/notes").join(path)).unwrap()
    }
}

async fn setup(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    // The notes are real files, watched by a real thread.
    cx.executor().allow_parking();
    let directory = tempfile::tempdir().unwrap();
    let state_dir = directory.path().join("state");
    cx.update(|cx| {
        let settings_store = SettingsStore::test(cx);
        cx.set_global(settings_store);
        cx.set_global(db::AppDatabase::test_new());
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        editor::init(cx);
        init_with_state_dir(state_dir, cx);
    });
    let project_folder = directory.path().join("shop");
    fs::create_dir_all(&project_folder).unwrap();
    let fake_fs = ::fs::FakeFs::new(cx.executor());
    fake_fs
        .insert_tree(&project_folder, serde_json::json!({ "main.py": "" }))
        .await;
    let project = Project::test(fake_fs, [project_folder.as_path()], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
    workspace.update(cx, |workspace, cx| {
        workspace.enable_full_area::<workspace::dock::test::TestPanel>(cx);
    });
    (
        Fixture {
            directory,
            workspace,
        },
        cx,
    )
}

async fn choose_folder(folder: &Path, cx: &mut VisualTestContext) -> anyhow::Result<()> {
    let folder = folder.to_path_buf();
    cx.update(|_, cx| {
        SecondBrainStore::global(cx).update(cx, |store, cx| store.set_folder(folder, cx))
    })
    .await
}

async fn open_page(fixture: &Fixture, cx: &mut VisualTestContext) -> Entity<SecondBrainPage> {
    choose_folder(&fixture.directory.path().join("brain"), cx)
        .await
        .unwrap();
    show_page(fixture, cx)
}

fn show_page(fixture: &Fixture, cx: &mut VisualTestContext) -> Entity<SecondBrainPage> {
    cx.dispatch_action(OpenSecondBrain);
    cx.run_until_parked();
    fixture
        .workspace
        .read_with(cx, |workspace, _| workspace.page::<SecondBrainPage>())
        .expect("the page should be open")
}

fn write_note(page: &Entity<SecondBrainPage>, title: &str, body: &str, cx: &mut VisualTestContext) {
    page.update_in(cx, |page, window, cx| page.new_note(window, cx));
    page.update_in(cx, |page, window, cx| {
        page.editor
            .as_ref()
            .unwrap()
            .set_text(title, body, window, cx);
    });
    save(page, cx);
}

fn save(page: &Entity<SecondBrainPage>, cx: &mut VisualTestContext) {
    page.update_in(cx, |page, window, cx| page.save_for_test(window, cx));
    cx.run_until_parked();
}

#[gpui::test]
async fn test_first_note_creates_the_project(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let page = show_page(&fixture, cx);
    page.read_with(cx, |page, cx| {
        assert!(page.store.read(cx).folder().is_none());
    });

    let page_after = open_page(&fixture, cx).await;
    assert_eq!(page, page_after);
    write_note(&page, "Release steps", "First *test*, then ship.", cx);

    let text = fixture.note("projects/shop/notes/release-steps.md");
    assert!(text.contains("updated_by: you"), "{text}");
    page.read_with(cx, |page, cx| {
        assert!(page.editor.is_none());
        let document = page.data.document.as_ref().unwrap();
        assert_eq!(document.title, "Release steps");
        assert_eq!(page.project_name(document.project.as_deref()), "shop");
        assert!(page.store.read(cx).draft.is_none());
    });

    write_note(&page, "Release steps", "Another one.", cx);
    assert!(
        fixture
            .note("projects/shop/notes/release-steps-2.md")
            .contains("Another one.")
    );
    assert!(
        fixture
            .note("projects/shop/notes/release-steps.md")
            .contains("then ship")
    );
}

#[gpui::test]
async fn test_search_shows_the_best_hit(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let page = open_page(&fixture, cx).await;
    write_note(&page, "Release steps", "First test, then ship.", cx);
    write_note(&page, "Taxes", "The rate is 21 percent.", cx);

    let search = page.read_with(cx, |page, _| page.search.clone());
    search.update_in(cx, |editor, window, cx| {
        editor.set_text("ship", window, cx);
    });
    cx.run_until_parked();
    page.read_with(cx, |page, _| {
        let (query, hits) = page.data.hits.as_ref().unwrap();
        assert_eq!((query.as_str(), hits.len()), ("ship", 1));
        assert_eq!(page.data.document.as_ref().unwrap().title, "Release steps");
    });
}

#[gpui::test]
async fn test_a_note_changed_meanwhile_is_never_overwritten(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let page = open_page(&fixture, cx).await;
    write_note(&page, "Plan", "Start.", cx);
    let path = fixture
        .directory
        .path()
        .join("brain/notes/projects/shop/notes/plan.md");

    page.update_in(cx, |page, window, cx| page.edit_selected(window, cx));
    page.update_in(cx, |page, window, cx| {
        let editor = page.editor.as_ref().unwrap();
        editor.set_text("Plan", "Mine.", window, cx);
    });
    let theirs = fs::read_to_string(&path)
        .unwrap()
        .replace("Start.", "Theirs.");
    fs::write(&path, theirs).unwrap();

    save(&page, cx);
    assert!(fs::read_to_string(&path).unwrap().contains("Theirs."));
    page.update_in(cx, |page, window, cx| {
        assert!(page.editor.is_some(), "the text should still be there");
        page.keep_both_for_test(window, cx);
    });
    cx.run_until_parked();
    assert!(fs::read_to_string(&path).unwrap().contains("Theirs."));
    assert!(
        fixture
            .note("projects/shop/notes/plan-my-version.md")
            .contains("Mine.")
    );
}

#[gpui::test]
async fn test_unsaved_text_survives_another_page(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let page = open_page(&fixture, cx).await;
    write_note(&page, "Plan", "Start.", cx);
    page.update_in(cx, |page, window, cx| page.new_note(window, cx));
    page.update_in(cx, |page, window, cx| {
        let editor = page.editor.as_ref().unwrap();
        editor.set_text("Idea", "Half a thought", window, cx);
    });
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.select_note("projects/shop/notes/plan.md".to_string(), cx);
        assert!(page.editor.is_some(), "another note should not discard it");
    });

    fixture
        .workspace
        .update_in(cx, |workspace, window, cx| workspace.close_page(window, cx));
    drop(page);
    let page = show_page(&fixture, cx);
    save(&page, cx);
    assert!(
        fixture
            .note("projects/shop/notes/idea.md")
            .contains("Half a thought")
    );
}

#[gpui::test]
async fn test_secrets_are_not_saved(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let page = open_page(&fixture, cx).await;
    // Put together here, so that no scanner takes this file for a leak.
    let fake_key = format!("ghp_{}", "a1B2c3D4e5F6".repeat(3));
    write_note(&page, "Login", &format!("Key:\n{fake_key}"), cx);
    page.read_with(cx, |page, _| assert!(page.editor.is_some()));
    assert!(
        !fixture
            .directory
            .path()
            .join("brain/notes/projects/shop/notes/login.md")
            .exists()
    );
}

#[gpui::test]
async fn test_agent_writes_are_shown_and_undone(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    choose_folder(&fixture.directory.path().join("brain"), cx)
        .await
        .unwrap();
    let store = cx.update(|_, cx| SecondBrainStore::global(cx));
    store
        .update(cx, |store, cx| {
            store.run(cx, |opened| {
                opened.agent_writes.add_fact(FactRequest {
                    text: "Work goes to dev.".to_string(),
                    reason: "Decided".to_string(),
                    agent: "Claude".to_string(),
                    target: FactTarget::Shared,
                    note: None,
                })?;
                opened.agent_writes.propose_change(ChangeRequest {
                    path: "shared/memory/facts.md".to_string(),
                    old_text: "dev".to_string(),
                    new_text: "main".to_string(),
                    reason: "Changed".to_string(),
                    agent: "Codex".to_string(),
                })?;
                Ok(())
            })
        })
        .await
        .unwrap();
    cx.run_until_parked();
    let toast_count = fixture
        .workspace
        .read_with(cx, |workspace, _| workspace.notification_ids().len());
    assert_eq!(toast_count, 2);

    let page = show_page(&fixture, cx);
    let writes = page.read_with(cx, |page, _| page.data.agent_writes.clone());
    assert_eq!(writes[0].status, AgentWriteStatus::Waiting);
    assert_eq!(writes[1].status, AgentWriteStatus::Saved);
    store
        .update(cx, |store, cx| store.decline(writes[0].id.clone(), cx))
        .await
        .unwrap();
    store
        .update(cx, |store, cx| store.undo(writes[1].id.clone(), cx))
        .await
        .unwrap();
    cx.run_until_parked();
    page.read_with(cx, |page, _| {
        assert_eq!(page.data.agent_writes[1].status, AgentWriteStatus::Undone);
        assert!(page.data.notes.is_empty());
    });
    assert_eq!(
        fixture
            .workspace
            .read_with(cx, |workspace, _| workspace.notification_ids().len()),
        0,
        "declining and undoing should dismiss the agent write toasts"
    );
}

#[gpui::test]
async fn test_a_folder_inside_a_code_project_is_refused(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let repository = fixture.directory.path().join("code");
    fs::create_dir_all(repository.join(".git")).unwrap();
    assert!(choose_folder(&repository.join("notes"), cx).await.is_err());
    assert!(!repository.join("notes").exists());
    cx.update(|_, cx| assert!(SecondBrainStore::global(cx).read(cx).folder().is_none()));

    choose_folder(&fixture.directory.path().join("brain"), cx)
        .await
        .unwrap();
}

#[gpui::test]
async fn test_move_note_between_project_and_shared(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let page = open_page(&fixture, cx).await;
    write_note(&page, "Deploy notes", "Always verify staging.", cx);

    page.update(cx, |page, cx| {
        page.move_note_to(
            "projects/shop/notes/deploy-notes.md".to_string(),
            crate::note_editor::NoteTarget::Shared,
            cx,
        );
    });
    cx.run_until_parked();

    assert!(
        !fixture
            .directory
            .path()
            .join("brain/notes/projects/shop/notes/deploy-notes.md")
            .exists()
    );
    assert!(
        fixture
            .note("shared/notes/deploy-notes.md")
            .contains("Always verify staging.")
    );
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_path.as_deref(),
            Some("shared/notes/deploy-notes.md")
        );
    });
}

#[gpui::test]
#[allow(clippy::disallowed_methods)]
async fn test_git_sync_status_and_sync_now_with_local_remote(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let bare = fixture.directory.path().join("remote.git");
    let local = fixture.directory.path().join("synced-brain");

    let run_git = async |cwd: &Path, args: &[&str]| {
        let output = util::command::new_command("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .await
            .expect("run isolated git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };

    fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "--bare", "--initial-branch=main"]).await;
    run_git(
        fixture.directory.path(),
        &["clone", bare.to_str().unwrap(), local.to_str().unwrap()],
    )
    .await;
    run_git(&local, &["config", "user.name", "Test User"]).await;
    run_git(&local, &["config", "user.email", "test@example.invalid"]).await;
    run_git(&local, &["checkout", "-B", "main"]).await;

    choose_folder(&local, cx).await.unwrap();
    let page = show_page(&fixture, cx);
    write_note(&page, "Sync test", "Hello from local sync.", cx);

    let status = cx
        .update(|_, cx| SecondBrainStore::global(cx).update(cx, |store, cx| store.sync_now(cx)))
        .await
        .unwrap();
    assert_eq!(status.state, second_brain::SyncState::UpToDate);
    assert!(status.last_synced_at.is_some());

    let log_output = util::command::new_command("git")
        .current_dir(&bare)
        .args(["log", "--all", "--stat", "--oneline"])
        .output()
        .await
        .expect("run isolated git");
    let log_text = String::from_utf8_lossy(&log_output.stdout);
    assert!(
        log_text.contains("sync-test.md"),
        "expected pushed note in bare remote, got: {log_text}"
    );
}

#[test]
fn test_highlight_matches() {
    let (text, ranges) =
        highlight_matches("see [the docs] for [Shipping]\nand [[ship]](x)", "ship");
    assert_eq!(text, "see [the docs] for Shipping and [ship](x)");
    let marked = ranges.iter().map(|range| &text[range.clone()]);
    assert_eq!(marked.collect::<Vec<_>>(), ["Shipping", "ship"]);
}
