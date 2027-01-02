use std::{path::Path, sync::Arc};

use agent::{DbThread, ThreadStore, ZED_AGENT_ID};
use agent_client_protocol::v2::schema as acp;
use agent_ui::{
    ThreadId, draft_prompt_store,
    thread_metadata_store::{ThreadMetadata, ThreadMetadataStore, WorktreePaths},
};
use gpui::{AppContext as _, Entity, TestAppContext};
use orchestrator::{Chat, Kind, NewTask, Queue, TaskId};
use pc_sync::ProjectFolder;
use util::path_list::PathList;

use crate::{board::Board, earlier, manager::Orchestrator};

const OLD: &str = "pc:desktop:/app";
const NEW: &str = "git:example.com/me/app";

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.set_global(db::AppDatabase::test_new());
        let settings = settings::SettingsStore::test(cx);
        cx.set_global(settings);
        ThreadMetadataStore::init_global(cx);
        ThreadStore::init_global(cx);
        language_model::LanguageModelRegistry::test(cx);
    });
    cx.run_until_parked();
}

fn orchestrator(folder: &Path, cx: &mut TestAppContext) -> Entity<Orchestrator> {
    let queue = Queue::open(folder, 0).unwrap();
    let orchestrator = cx.new(|cx| Orchestrator::new(queue, folder.to_path_buf(), cx));
    cx.run_until_parked();
    orchestrator
}

fn chat(session: &str) -> Chat {
    Chat {
        agent: ZED_AGENT_ID.to_string(),
        session: session.into(),
    }
}

/// Puts a chat between the chats of this PC.
fn list(session: Option<&str>, title: &str, cx: &mut TestAppContext) -> ThreadId {
    let thread_id = ThreadId::new();
    let metadata = ThreadMetadata {
        thread_id,
        session_id: session.map(|session| acp::SessionId::new(session.to_string())),
        agent_id: ZED_AGENT_ID.clone(),
        title: Some(title.to_string().into()),
        title_override: None,
        updated_at: chrono::Utc::now(),
        created_at: None,
        interacted_at: None,
        worktree_paths: WorktreePaths::from_folder_paths(&PathList::new(&["/app"])),
        remote_connection: None,
        archived: false,
    };
    cx.update(|cx| {
        ThreadMetadataStore::global(cx).update(cx, |store, cx| store.save(metadata, cx));
    });
    thread_id
}

fn title(session: &str, cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| {
        let store = ThreadMetadataStore::global(cx);
        let session = acp::SessionId::new(session.to_string());
        let chat = store.read(cx).entry_by_session(&session)?;
        Some(chat.display_title().to_string())
    })
}

async fn add(
    orchestrator: &Entity<Orchestrator>,
    project: &str,
    cx: &mut TestAppContext,
) -> TaskId {
    let new = NewTask {
        project: project.into(),
        title: "Make it".into(),
        prompt: "Make it".into(),
        kind: Kind::Code,
        model: None,
        start_after: None,
        model_allowed: false,
        request: None,
        may: None,
        context: None,
    };
    let adding = orchestrator.update(cx, |orchestrator, cx| {
        orchestrator.add(new, orchestrator.this_pc(cx), cx)
    });
    adding.await.unwrap()
}

fn with_git_address() -> ProjectFolder {
    ProjectFolder {
        key: NEW.into(),
        old_keys: vec![OLD.into()],
        name: "app".into(),
        git_address: Some("https://example.com/me/app.git".into()),
        inside: String::new(),
    }
}

#[gpui::test]
async fn test_tasks_stay_when_a_project_gets_a_git_address(cx: &mut TestAppContext) {
    init(cx);
    let folder = tempfile::tempdir().unwrap();
    let desktop = orchestrator(&folder.path().join("desktop"), cx);
    let laptop = orchestrator(&folder.path().join("laptop"), cx);
    let on_desktop = add(&desktop, OLD, cx).await;
    let on_laptop = add(&laptop, OLD, cx).await;
    list(Some("with-messages"), "Coordinator", cx);
    desktop.update(cx, |desktop, cx| {
        desktop
            .set_coordinator(OLD, chat("with-messages"), cx)
            .unwrap();
        // The person clicked on the row after the name changed.
        desktop.set_coordinator(NEW, chat("empty"), cx).unwrap();
    });
    laptop.update(cx, |laptop, cx| {
        laptop
            .set_coordinator(NEW, chat("another-empty"), cx)
            .unwrap();
    });

    desktop.update(cx, |desktop, cx| {
        desktop
            .found_project(Path::new("/app"), with_git_address(), cx)
            .unwrap();
        for name in [OLD, NEW] {
            let tasks = desktop.tasks(name, cx);
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].row.task.id, on_desktop);
            assert_eq!(desktop.coordinator(name), Some(&chat("with-messages")));
        }
    });

    // The laptop only hears it from the desktop.
    let board = desktop.read_with(cx, |desktop, cx| desktop.board(cx));
    laptop.update(cx, |laptop, cx| {
        laptop.got_board(board, cx);
        for name in [OLD, NEW] {
            let tasks = laptop.tasks(name, cx);
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].row.task.id, on_laptop);
            assert_eq!(laptop.coordinator(name), Some(&chat("with-messages")));
        }
    });

    // And it stays like that after a restart.
    let again = orchestrator(&folder.path().join("desktop"), cx);
    again.read_with(cx, |desktop, cx| {
        assert_eq!(desktop.tasks(NEW, cx).len(), 1);
    });
}

#[gpui::test]
fn test_both_pcs_agree_when_the_chat_arrives_late(cx: &mut TestAppContext) {
    init(cx);
    let folder = tempfile::tempdir().unwrap();
    let desktop = orchestrator(folder.path(), cx);
    list(Some("b"), "Coordinator", cx);
    let board = Board {
        coordinators: [(NEW.to_string(), chat("a"))].into(),
        ..Board::default()
    };
    desktop.update(cx, |desktop, cx| {
        desktop.set_coordinator(NEW, chat("b"), cx).unwrap();
        desktop.got_board(board, cx);
        assert_eq!(desktop.coordinator(NEW), Some(&chat("b")));
    });
    list(Some("a"), "Coordinator", cx);
    desktop.update(cx, |desktop, cx| {
        desktop.agree(cx);
        assert_eq!(desktop.coordinator(NEW), Some(&chat("a")));
    });
    assert_eq!(title("b", cx).as_deref(), Some("Earlier Coordinator"));
    assert_eq!(title("a", cx).as_deref(), Some("Coordinator"));
}

#[gpui::test]
async fn test_empty_coordinators_are_cleaned_up_once(cx: &mut TestAppContext) {
    init(cx);
    let folder = tempfile::tempdir().unwrap();
    let desktop = orchestrator(folder.path(), cx);
    desktop.update(cx, |desktop, cx| {
        desktop.set_coordinator(NEW, chat("current"), cx).unwrap();
    });
    for (session, messages) in [
        ("current", vec!["Resume"]),
        ("earlier", vec!["Resume"]),
        ("empty", Vec::new()),
    ] {
        let thread: DbThread = serde_json::from_value(serde_json::json!({
            "title": "Coordinator",
            "messages": messages,
            "updated_at": chrono::Utc::now(),
        }))
        .unwrap();
        let saving = cx.update(|cx| {
            ThreadStore::global(cx).update(cx, |store, cx| {
                store.save_thread(
                    acp::SessionId::new(session.to_string()),
                    thread,
                    PathList::new(&["/app"]),
                    cx,
                )
            })
        });
        saving.await.unwrap();
        list(Some(session), "Coordinator", cx);
    }
    let left = list(None, "Coordinator", cx);

    let weak = desktop.downgrade();
    earlier::try_to_tidy(&weak, &mut cx.to_async())
        .await
        .unwrap();
    assert_eq!(title("current", cx).as_deref(), Some("Coordinator"));
    assert_eq!(title("earlier", cx).as_deref(), Some("Earlier Coordinator"));
    assert_eq!(title("empty", cx), None);
    cx.run_until_parked();
    cx.update(|cx| {
        let saved = ThreadStore::global(cx).read(cx).entries().count();
        assert_eq!(saved, 2);
    });

    let folders: Vec<Arc<Path>> = vec![Path::new("/app").into()];
    cx.update(|cx| {
        assert!(earlier::take_unsent(&folders, cx).is_none());
        let store = ThreadMetadataStore::global(cx);
        assert!(store.read(cx).entry(left).is_none());
        assert_eq!(store.read(cx).entries().count(), 2);
    });

    for text in ["typed first", "typed later"] {
        let draft = list(None, "Coordinator", cx);
        let blocks = vec![acp::ContentBlock::Text(acp::TextContent::new(text))];
        let saving = cx.update(|cx| draft_prompt_store::write(draft, &blocks, cx));
        saving.await.unwrap();
    }
    let typed: String = cx
        .update(|cx| earlier::take_unsent(&folders, cx))
        .unwrap()
        .into_iter()
        .map(|block| match block {
            acp::ContentBlock::Text(text) => text.text,
            _ => String::new(),
        })
        .collect();
    assert!(typed.contains("typed first"));
    assert!(typed.contains("typed later"));
}
