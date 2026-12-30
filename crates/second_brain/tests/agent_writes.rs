use std::fs;
use std::path::Path;
use std::sync::Arc;

use second_brain::{
    AgentChange, AgentWriteStatus, AgentWrites, ChangeRequest, FactOutcome, FactRequest,
    FactTarget, McpHandler, ProjectScope, SearchNotesQuery, SecondBrain, SecondBrainConfig,
    SecondBrainError, project_slug_from_name,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Fixture {
    directory: TempDir,
    brain: Arc<SecondBrain>,
    writes: Arc<AgentWrites>,
}

fn setup(ask_first: bool) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let config = SecondBrainConfig::new(directory.path().join("brain"))
        .with_index_path(directory.path().join("state/index.sqlite"));
    let brain = Arc::new(SecondBrain::open(config).unwrap());
    let writes = Arc::new(AgentWrites::new(
        brain.clone(),
        directory.path().join("state/writes.json"),
        ask_first,
        None,
    ));
    Fixture {
        directory,
        brain,
        writes,
    }
}

fn fact(text: &str) -> FactRequest {
    FactRequest {
        text: text.to_string(),
        reason: "Jeroen decided this".to_string(),
        agent: "Claude".to_string(),
        target: FactTarget::Shared,
        note: None,
    }
}

fn saved(outcome: FactOutcome) -> second_brain::AgentWrite {
    match outcome {
        FactOutcome::Saved(write) => write,
        other => panic!("expected a saved fact, got {other:?}"),
    }
}

const FACTS: &str = "shared/memory/facts.md";

fn content(brain: &SecondBrain, path: &str) -> String {
    brain.read_note(path, None).unwrap().content
}

fn repository(directory: &Path, name: &str, remote: &str) -> std::path::PathBuf {
    let folder = directory.join(name);
    fs::create_dir_all(folder.join(".git")).unwrap();
    fs::write(
        folder.join(".git/config"),
        format!("[remote \"origin\"]\n\turl = {remote}\n"),
    )
    .unwrap();
    folder
}

fn call(handler: &McpHandler, tool: &str, arguments: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let response = handler.handle_json_rpc(&request.to_string()).unwrap();
    serde_json::from_str(&response).unwrap()
}

#[test]
fn adding_undoing_and_putting_back_a_fact() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(false);
    writes.add_fact(fact("Notes are in one repo.")).unwrap();
    let write = saved(writes.add_fact(fact("Work goes\n to dev.")).unwrap());
    let both = "- Notes are in one repo.\n\n- Work goes to dev.\n";
    assert_eq!(content(&brain, FACTS), both);
    let document = brain.read_note(FACTS, None).unwrap();
    assert_eq!(document.title, "Facts");
    assert_eq!(document.updated_by.as_deref(), Some("Claude"));

    let undone = writes.undo(&write.id).unwrap();
    assert_eq!(undone.status, AgentWriteStatus::Undone);
    assert_eq!(content(&brain, FACTS), "- Notes are in one repo.\n");

    writes.approve(&write.id).unwrap();
    assert_eq!(content(&brain, FACTS), both);
    assert_eq!(writes.list().unwrap()[0].id, write.id, "newest first");
}

#[test]
fn undoing_the_only_fact_removes_the_note() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(false);
    let write = saved(writes.add_fact(fact("Only one.")).unwrap());
    writes.undo(&write.id).unwrap();
    assert!(matches!(
        brain.read_note(FACTS, None),
        Err(SecondBrainError::NoteNotFound(_))
    ));
    let hits = brain
        .search_notes(SearchNotesQuery {
            query: "only".to_string(),
            scope: Some(ProjectScope::All),
            ..Default::default()
        })
        .unwrap();
    assert!(hits.is_empty());
}

#[test]
fn undo_leaves_a_fact_alone_that_was_edited() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(false);
    let write = saved(writes.add_fact(fact("Old wording.")).unwrap());
    let path = brain.resolve_absolute_path(FACTS).unwrap();
    let edited = fs::read_to_string(&path).unwrap().replace("Old", "Better");
    fs::write(&path, edited).unwrap();

    assert!(writes.undo(&write.id).is_err());
    assert_eq!(content(&brain, FACTS), "- Better wording.\n");
    assert_eq!(writes.list().unwrap()[0].status, AgentWriteStatus::Saved);
}

#[test]
fn a_fact_is_saved_once() {
    let Fixture {
        directory: _directory,
        writes,
        ..
    } = setup(false);
    writes.add_fact(fact("Same.")).unwrap();
    let again = writes.add_fact(fact("Same.")).unwrap();
    assert!(matches!(again, FactOutcome::AlreadyThere { .. }));
    assert_eq!(writes.list().unwrap().len(), 1);
}

#[test]
fn asking_first_leaves_the_notes_alone_until_approved() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(true);
    let FactOutcome::Waiting(write) = writes.add_fact(fact("Ask me.")).unwrap() else {
        panic!("should wait");
    };
    assert!(brain.read_note(FACTS, None).is_err());
    writes.approve(&write.id).unwrap();
    assert_eq!(content(&brain, FACTS), "- Ask me.\n");
}

#[test]
fn changes_always_wait_and_can_be_undone() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(false);
    writes.add_fact(fact("Port is 80.")).unwrap();
    let request = |old_text: &str| ChangeRequest {
        path: FACTS.to_string(),
        old_text: old_text.to_string(),
        new_text: "Port is 81.".to_string(),
        reason: "It moved".to_string(),
        agent: "Codex".to_string(),
    };
    assert!(writes.propose_change(request("Not there")).is_err());

    let write = writes.propose_change(request("Port is 80.")).unwrap();
    assert_eq!(write.status, AgentWriteStatus::Waiting);
    assert!(matches!(write.change, AgentChange::Replace { .. }));
    assert_eq!(content(&brain, FACTS), "- Port is 80.\n");

    writes.approve(&write.id).unwrap();
    assert_eq!(content(&brain, FACTS), "- Port is 81.\n");
    writes.undo(&write.id).unwrap();
    assert_eq!(content(&brain, FACTS), "- Port is 80.\n");
}

#[test]
fn secrets_reach_neither_the_notes_nor_the_list() {
    let Fixture {
        directory, writes, ..
    } = setup(true);
    // Put together here, so that no scanner takes this file for a leak.
    let fake_key = format!("ghp_{}", "a1B2c3D4e5F6".repeat(3));
    let mut in_reason = fact("Harmless.");
    in_reason.reason = format!("key {fake_key}");
    for request in [fact(&format!("The key is {fake_key}")), in_reason] {
        assert!(matches!(
            writes.add_fact(request),
            Err(SecondBrainError::SecretDetected { .. })
        ));
    }
    assert!(!directory.path().join("state/writes.json").exists());
}

#[test]
fn long_text_and_paths_outside_the_notes_are_refused() {
    let Fixture {
        directory: _directory,
        writes,
        ..
    } = setup(false);
    assert!(writes.add_fact(fact(&"word ".repeat(200))).is_err());
    let mut outside = fact("Escape.");
    outside.note = Some("../../outside.md".to_string());
    assert!(writes.add_fact(outside).is_err());
}

#[test]
fn a_repository_is_recognized_from_any_folder() {
    let Fixture {
        directory, brain, ..
    } = setup(false);
    let first = repository(directory.path(), "one", "git@github.com:someone/shop.git");
    let clone = repository(directory.path(), "two", "https://github.com/someone/shop");
    let other = repository(directory.path(), "three", "https://github.com/other/shop");

    let project = brain.workspace_project(&first).unwrap().unwrap();
    assert_eq!((project.slug.as_str(), project.exists), ("shop", false));
    assert!(
        brain.list_projects().unwrap().is_empty(),
        "looking creates nothing"
    );

    brain.connect_workspace_project(&project).unwrap();
    let project = brain.workspace_project(&clone).unwrap().unwrap();
    assert_eq!((project.slug.as_str(), project.exists), ("shop", true));
    let project = brain.workspace_project(&other).unwrap().unwrap();
    assert_eq!(
        (project.slug.as_str(), project.exists),
        ("other-shop", false)
    );
}

#[test]
fn connecting_a_project_keeps_unknown_fields_of_the_registry() {
    let Fixture {
        directory, brain, ..
    } = setup(false);
    let registry = directory.path().join("brain/_meta/projects.yaml");
    fs::create_dir_all(registry.parent().unwrap()).unwrap();
    fs::write(
        &registry,
        "color: blue\nprojects:\n  old:\n    name: Old\n    owner: me\n",
    )
    .unwrap();
    let folder = repository(directory.path(), "shop", "https://github.com/someone/shop");
    let project = brain.workspace_project(&folder).unwrap().unwrap();
    brain.connect_workspace_project(&project).unwrap();
    brain.connect_workspace_project(&project).unwrap();

    let text = fs::read_to_string(&registry).unwrap();
    assert!(
        text.contains("color: blue") && text.contains("owner: me"),
        "{text}"
    );
    assert_eq!(text.matches("github.com/someone/shop").count(), 1, "{text}");
}

#[test]
fn agents_get_the_safe_tools_only() {
    let Fixture {
        directory,
        brain,
        writes,
    } = setup(false);
    let handler = McpHandler::with_agent_writes(brain, writes);
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let response: Value =
        serde_json::from_str(&handler.handle_json_rpc(&request.to_string()).unwrap()).unwrap();
    let names = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "list_projects",
            "search_notes",
            "list_notes",
            "read_note",
            "add_fact",
            "propose_change"
        ]
    );
    let overwrite = json!({ "path": FACTS, "title": "x", "content": "x" });
    assert!(call(&handler, "write_note", overwrite)["error"].is_object());

    let folder = repository(directory.path(), "shop", "https://github.com/someone/shop");
    let result = call(
        &handler,
        "add_fact",
        json!({ "text": "Tax is 21%.", "reason": "Asked", "agent": "Claude", "cwd": folder }),
    );
    let result = &result["result"]["structuredContent"];
    assert_eq!(result["status"], "saved", "{result}");
    assert_eq!(result["path"], "projects/shop/memory/facts.md");

    let found = call(
        &handler,
        "search_notes",
        json!({ "query": "tax", "cwd": folder }),
    );
    let found = &found["result"]["structuredContent"];
    assert_eq!(found["active_project"], "shop");
    assert_eq!(found["results"][0]["path"], "projects/shop/memory/facts.md");

    let nowhere = json!({ "text": "x", "reason": "x", "agent": "Claude" });
    assert_eq!(
        call(&handler, "add_fact", nowhere)["result"]["isError"],
        true
    );
}

#[test]
fn approving_a_fact_for_a_new_project_links_its_repository() {
    let Fixture {
        directory,
        brain,
        writes,
    } = setup(true);
    let handler = McpHandler::with_agent_writes(brain.clone(), writes.clone());
    let folder = repository(directory.path(), "shop", "https://github.com/someone/shop");
    call(
        &handler,
        "add_fact",
        json!({ "text": "Later.", "reason": "Asked", "agent": "Claude", "cwd": folder }),
    );
    assert!(brain.list_projects().unwrap().is_empty());
    writes.approve(&writes.list().unwrap()[0].id).unwrap();

    let project = brain.workspace_project(&folder).unwrap().unwrap();
    assert_eq!((project.slug.as_str(), project.exists), ("shop", true));
}

#[test]
fn pending_proposals_are_capped_and_never_evict_saved_undo_history() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(false);

    // Save an approved replacement so it carries an undo RestorePoint.
    writes.add_fact(fact("Port is 8080.")).unwrap();
    let initial_change = writes
        .propose_change(ChangeRequest {
            path: FACTS.to_string(),
            old_text: "Port is 8080.".to_string(),
            new_text: "Port is 9090.".to_string(),
            reason: "Updated port".to_string(),
            agent: "Claude".to_string(),
        })
        .unwrap();
    writes.approve(&initial_change.id).unwrap();
    assert_eq!(content(&brain, FACTS), "- Port is 9090.\n");

    // Flood Waiting proposals up to the 100-entry pending cap.
    for index in 0..100 {
        writes
            .propose_change(ChangeRequest {
                path: FACTS.to_string(),
                old_text: "Port is 9090.".to_string(),
                new_text: format!("Port is {}.", 10_000 + index),
                reason: "Proposal flood".to_string(),
                agent: "Codex".to_string(),
            })
            .unwrap();
    }
    let overflow = writes.propose_change(ChangeRequest {
        path: FACTS.to_string(),
        old_text: "Port is 9090.".to_string(),
        new_text: "Port is 19999.".to_string(),
        reason: "One too many".to_string(),
        agent: "Codex".to_string(),
    });
    assert!(overflow.is_err(), "101st waiting proposal must be rejected");

    // The Saved replacement entry and its RestorePoint must still exist and undo cleanly.
    writes.undo(&initial_change.id).unwrap();
    assert_eq!(content(&brain, FACTS), "- Port is 8080.\n");
}

#[test]
fn project_names_become_slugs_and_paths_are_refused() {
    for (name, slug) in [
        ("Rustle", "rustle"),
        (" My App ", "my-app"),
        ("my-app_1", "my-app_1"),
    ] {
        assert_eq!(project_slug_from_name(name).unwrap(), slug);
        assert_eq!(
            ProjectScope::parse(&format!("project:{name}")).unwrap(),
            ProjectScope::Project(slug.to_string())
        );
    }
    let too_long = "a".repeat(65);
    for name in [
        "",
        "!!!",
        "Shared",
        "..",
        "../escape",
        "..\\escape",
        ".hidden",
        "a/b",
        "C:",
        &too_long,
    ] {
        let error = project_slug_from_name(name).unwrap_err().to_string();
        assert!(error.contains("cannot be used as a project name"), "{name}");
    }
}

#[test]
fn agents_can_use_the_name_of_a_project() {
    let Fixture {
        directory: _directory,
        brain,
        writes,
    } = setup(false);
    brain.ensure_project("rustle", Some("Rustle")).unwrap();
    let handler = McpHandler::with_agent_writes(brain, writes);
    let add = |text: &str, project: &str, note: Option<&str>| {
        call(
            &handler,
            "add_fact",
            json!({
                "text": text, "reason": "Test", "agent": "Claude", "project": project, "note": note
            }),
        )
    };

    let added = add("Errors are typed.", "Rustle", None);
    assert_eq!(
        added["result"]["structuredContent"]["path"], "projects/rustle/memory/facts.md",
        "{added}"
    );
    let added = add(
        "Retries stop after three.",
        "Rustle",
        Some("projects/Rustle/memory/decisions.md"),
    );
    assert_eq!(
        added["result"]["structuredContent"]["path"], "projects/rustle/memory/decisions.md",
        "{added}"
    );
    let added = add("Holds everywhere.", "Shared", None);
    assert_eq!(added["result"]["structuredContent"]["path"], FACTS);

    for (tool, arguments) in [
        (
            "read_note",
            json!({ "path": "projects/Rustle/memory/facts.md" }),
        ),
        (
            "propose_change",
            json!({
                "path": "projects/Rustle/memory/facts.md", "old_text": "typed",
                "new_text": "enums", "reason": "Clearer", "agent": "Claude"
            }),
        ),
    ] {
        let response = call(&handler, tool, arguments);
        assert_eq!(response["result"]["isError"], false, "{response}");
    }
    for arguments in [
        json!({ "query": "typed", "scope": "project:Rustle" }),
        json!({ "query": "typed", "scope": "project:rustle" }),
    ] {
        let found = call(&handler, "search_notes", arguments);
        let results = &found["result"]["structuredContent"]["results"];
        assert_eq!(results.as_array().map(Vec::len), Some(1), "{found}");
    }

    let refused = add("Escape.", "../escape", None);
    assert_eq!(refused["result"]["isError"], true);
    let unknown = add("Nowhere.", "Unknown", None);
    let message = unknown["result"]["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("There is no project `unknown`"));
}

#[test]
fn notes_can_be_written_with_the_name_of_a_project() {
    let Fixture {
        directory: _directory,
        brain,
        ..
    } = setup(false);
    let handler = McpHandler::new(brain.clone());
    for (tool, arguments) in [
        (
            "write_note",
            json!({
                "path": "projects/Rustle/notes/a.md", "title": "A", "content": "First.",
                "project": "Rustle"
            }),
        ),
        (
            "append_note",
            json!({ "path": "notes/a.md", "content": "Second.", "project": "Rustle" }),
        ),
    ] {
        let response = call(&handler, tool, arguments);
        assert_eq!(response["result"]["isError"], false, "{response}");
    }
    let content = content(&brain, "projects/rustle/notes/a.md");
    assert!(content.contains("First.") && content.contains("Second."));
}
