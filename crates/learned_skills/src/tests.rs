use agent_client_protocol::v2::schema as acp;
use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use futures::channel::mpsc;
use gpui::AppContext as _;
use pc_link::PcKind;
use pc_sync::ProjectFolder;
use second_brain::JsonRpcHandler as _;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

use crate::{
    agent_link::{Handler, SharedSkill, SharedText, Shelf},
    chat::{Chat, brings_text_from_others},
    learn::{Proposal, Question, UsedSkill, check, prompt, risky_steps, without_lines},
    models::ModelChoice,
    skills::{Lesson, OwnSkill, Skills, learn_in, split_file, with_model_use},
    store::{
        ChatLink, Content, LineKind, Permission, SeenChat, SkillProject, Store, Target,
        WaitingReason, changed_lines,
    },
};

fn minute(minute: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 31, 12, 0, 0)
        .single()
        .expect("a valid time")
        + TimeDelta::minutes(minute)
}

fn project(name: &str) -> SkillProject {
    SkillProject {
        name: name.into(),
        folders: vec![ProjectFolder {
            key: format!("git:example.com/{name}"),
            old_keys: Vec::new(),
            name: name.into(),
            git_address: None,
            inside: String::new(),
        }],
    }
}

fn chat(session: &str) -> Chat {
    Chat {
        link: ChatLink {
            session: session.into(),
            title: format!("Chat {session}"),
        },
        text: "PERSON: Write the release notes".into(),
        questions: 1,
        folders: Vec::new(),
        used: Vec::new(),
        read_text_from_others: false,
        stopped_at: minute(0),
        tries: 0,
    }
}

fn new_skill(name: &str, same_kind_as: &[usize], asked: bool) -> String {
    json!({
        "kind": "write release notes",
        "same_kind_as": same_kind_as,
        "asked_to_remember": asked,
        "skill": {
            "action": "new",
            "name": name,
            "description": "Write release notes",
            "when": "When you ask for release notes.",
            "steps": ["1. Find the last tag.", "List the changes."],
        }
    })
    .to_string()
}

fn improved(name: &str, steps: &[&str]) -> String {
    json!({
        "kind": "write release notes",
        "skill": {
            "action": "improve",
            "name": name,
            "because": "correction",
            "change": "Leave out dependency updates",
            "explanation": "You said to leave out dependency updates.",
            "description": "Write release notes",
            "when": "When you ask for release notes.",
            "steps": steps,
        }
    })
    .to_string()
}

/// Goes through the same steps as Zed does after a chat.
struct Look<'a> {
    chat: Chat,
    project: Option<SkillProject>,
    own: &'a [OwnSkill],
    used: Vec<UsedSkill>,
}

impl Look<'_> {
    fn new(session: &str) -> Self {
        Self {
            chat: chat(session),
            project: Some(project("bookshelf")),
            own: &[],
            used: Vec::new(),
        }
    }

    fn learn(self, store: &mut Store, answer: &str, at: i64) -> bool {
        let mut known_chats: Vec<SeenChat> = store
            .chats
            .values()
            .filter(|known| known.chat.session != self.chat.link.session)
            .cloned()
            .collect();
        known_chats.sort_by_key(|known| std::cmp::Reverse(known.changed_at));
        let looked_back = check(
            answer,
            &Question {
                chat: &self.chat,
                known_chats,
                used: &self.used,
                other_skills: Vec::new(),
                refused: store.refused(),
            },
        )
        .expect("a useful answer");
        learn_in(
            store,
            Lesson {
                chat: &self.chat,
                project: self.project,
                model: ModelChoice {
                    id: "llama.cpp/qwen".into(),
                    name: "Qwen".into(),
                },
                looked_back,
                used: &self.used,
                own: self.own,
                pc: PcKind::Laptop,
            },
            minute(at),
        )
    }
}

fn used(store: &Store) -> Vec<UsedSkill> {
    store
        .listed()
        .into_iter()
        .map(|skill| UsedSkill {
            name: skill.name.clone(),
            content: skill.content(),
        })
        .collect()
}

fn store_with_skill() -> Store {
    let mut store = Store::default();
    assert!(Look::new("one").learn(&mut store, &new_skill("release-notes", &[], true), 0));
    store
}

#[test]
fn test_a_skill_after_the_second_chat() {
    let mut store = Store::default();
    let answer = new_skill("Release notes", &[1], false);
    assert!(
        !Look::new("one").learn(&mut store, &answer, 0),
        "there is no earlier chat yet"
    );
    assert!(store.skills.is_empty());

    assert!(Look::new("two").learn(&mut store, &answer, 1));
    let skills = store.listed();
    let [skill] = skills.as_slice() else {
        panic!("one skill");
    };
    assert_eq!(skill.name, "release-notes");
    assert_eq!(skill.project, Some(project("bookshelf")));
    assert_eq!(
        skill.content().steps,
        "1. Find the last tag.\n2. List the changes."
    );
    assert_eq!(skill.learned_from.len(), 2);
    assert!(store.learned_in("two").is_some());
    assert!(store.learned_in("one").is_none());
}

#[test]
fn test_work_in_two_projects_is_for_all_projects() {
    let mut store = Store::default();
    let answer = new_skill("release-notes", &[1], false);
    Look::new("one").learn(&mut store, &answer, 0);
    let mut other = Look::new("two");
    other.project = Some(project("webshop"));
    assert!(other.learn(&mut store, &answer, 1));
    assert_eq!(store.listed()[0].project, None);
}

#[test]
fn test_undo_a_new_skill() {
    let mut store = store_with_skill();
    let id = store.learned_in("one").expect("learned").id.clone();
    store.set_undone(&id, true, minute(1));
    assert!(store.listed().is_empty());

    // Not made again by itself, but it is when the person asks for it.
    let again = new_skill("release-notes", &[1], false);
    assert!(!Look::new("two").learn(&mut store, &again, 2));
    assert!(store.listed().is_empty());

    store.set_undone(&id, false, minute(3));
    assert_eq!(store.listed().len(), 1);
}

#[test]
fn test_improve_and_undo() {
    let mut store = store_with_skill();
    let first = store.listed()[0].clone();
    let steps = [
        "Find the last tag.",
        "Leave out updates.",
        "List the changes.",
    ];
    let mut look = Look::new("two");
    look.used = used(&store);
    assert!(look.learn(&mut store, &improved("release-notes", &steps), 1));
    let skill = store.listed()[0].clone();
    assert_eq!(skill.versions.len(), 2);
    assert_eq!(skill.content().steps.lines().count(), 3);

    let learned = store.learned_in("two").expect("learned").id.clone();
    store.set_undone(&learned, true, minute(2));
    assert_eq!(store.listed()[0].in_use, first.in_use);
    assert_eq!(store.refused().len(), 1);
    store.set_undone(&learned, false, minute(3));
    assert_eq!(store.listed()[0].in_use, skill.in_use);
}

#[test]
fn test_undo_leaves_a_later_edit_alone() {
    let mut store = store_with_skill();
    let mut look = Look::new("two");
    look.used = used(&store);
    look.learn(&mut store, &improved("release-notes", &["One step."]), 1);
    let id = store.listed()[0].id.clone();
    let content = Content {
        steps: "My own text".into(),
        ..store.listed()[0].content()
    };
    store.edit(&id, content.clone(), minute(2));
    let learned = store.learned_in("two").expect("learned").id.clone();
    store.set_undone(&learned, true, minute(3));
    assert_eq!(store.listed()[0].content(), content);

    // From now on this is text of the person, so a change waits.
    let mut look = Look::new("three");
    look.used = used(&store);
    assert!(look.learn(&mut store, &improved("release-notes", &["Another."]), 4));
    assert_eq!(store.listed()[0].content(), content);
    assert_eq!(
        store.open_waiting()[0].reason,
        WaitingReason::ChangeToOwnSkill
    );
}

#[test]
fn test_only_skills_that_were_used_are_improved() {
    let mut store = store_with_skill();
    let look = Look::new("two");
    assert!(!look.learn(&mut store, &improved("release-notes", &["One step."]), 1));
    assert_eq!(store.listed()[0].versions.len(), 1);
}

#[test]
fn test_text_from_others_waits() {
    let mut store = Store::default();
    let mut look = Look::new("one");
    look.chat.read_text_from_others = true;
    assert!(look.learn(&mut store, &new_skill("release-notes", &[], true), 0));
    assert!(store.listed().is_empty());
    let waiting = store.open_waiting()[0].clone();
    assert_eq!(waiting.reason, WaitingReason::TextFromOthers);

    store.save(&waiting, minute(1));
    store.finish_waiting(&waiting.id, true, minute(1));
    assert_eq!(store.listed().len(), 1);
    assert!(store.open_waiting().is_empty());
    assert!(store.refused().is_empty());

    // Also when an earlier chat with the same kind of work read it.
    let mut store = Store::default();
    let mut look = Look::new("one");
    look.chat.read_text_from_others = true;
    look.learn(&mut store, &new_skill("release-notes", &[], false), 0);
    Look::new("two").learn(&mut store, &new_skill("release-notes", &[1], false), 1);
    assert!(store.listed().is_empty());
    assert_eq!(store.open_waiting().len(), 1);
}

#[test]
fn test_skills_of_the_person_wait() {
    let mut store = Store::default();
    let own = [OwnSkill {
        name: "review".into(),
        summary: "Review a change".into(),
        path: PathBuf::from("review/SKILL.md"),
        project: None,
        is_on: true,
    }];
    let mut look = Look::new("one");
    look.own = &own;
    look.used = vec![UsedSkill {
        name: "review".into(),
        content: Content {
            description: "Review a change".into(),
            when: String::new(),
            steps: "- Do the tests pass?".into(),
        },
    }];
    assert!(look.learn(&mut store, &improved("review", &["Run the tests."]), 0));
    let waiting = store.open_waiting()[0].clone();
    assert_eq!(waiting.reason, WaitingReason::ChangeToOwnSkill);
    assert!(matches!(waiting.target, Target::Own { .. }));
    assert_eq!(waiting.content.description, "Review a change");
    assert!(store.save(&waiting, minute(1)).is_none());
}

#[test]
fn test_settings() {
    let mut store = Store::default();
    store.change_settings(minute(0), |settings| settings.new_skills = Permission::Off);
    let answer = new_skill("release-notes", &[], true);
    assert!(!Look::new("one").learn(&mut store, &answer, 1));
    store.change_settings(minute(2), |settings| settings.new_skills = Permission::Ask);
    assert!(Look::new("two").learn(&mut store, &answer, 3));
    assert_eq!(store.open_waiting()[0].reason, WaitingReason::AskFirst);
    assert!(store.listed().is_empty());
}

#[test]
fn test_answers_of_the_model() {
    let chat = chat("one");
    let question = Question {
        chat: &chat,
        known_chats: Vec::new(),
        used: &[],
        other_skills: vec![("release-notes".into(), "Write them".into())],
        refused: Vec::new(),
    };
    let check = |answer: &str| check(answer, &question);
    assert!(check("I don't know").is_err());
    assert!(check("} {").is_err());

    let around = "<think>{no}</think>Here it is:\n```json\n{\"kind\":\"fix a bug\",\"same_kind_as\":[0,1,99],\"skill\":null}\n```";
    let looked_back = check(around).expect("the JSON is found");
    assert_eq!(looked_back.kind, "fix a bug");
    assert!(looked_back.same_kind_as.is_empty());

    let proposal = |answer: &str| check(answer).expect("an answer").proposal;
    assert_eq!(
        proposal(&new_skill("release-notes", &[], true)),
        None,
        "this skill is there already"
    );
    assert!(matches!(
        proposal(&new_skill("other-notes", &[], true)),
        Some(Proposal::New { asked: true, .. })
    ));
    let fake_key = format!("ghp_{}", "a1B2".repeat(9));
    let secret = new_skill("other-notes", &[], true)
        .replace("List the changes.", &format!("Use the key {fake_key}."));
    assert_eq!(proposal(&secret), None, "a secret is never saved");
    assert!(prompt(&question).contains("Write the release notes"));
}

#[test]
fn test_both_pcs_get_the_same() {
    let mut laptop = store_with_skill();
    let mut desktop = Store::default();
    assert!(desktop.merge(laptop.clone()));
    assert!(!desktop.merge(laptop.clone()));
    let skill = laptop.listed()[0].clone();
    laptop.count_use(&skill.in_use, PcKind::Laptop);
    laptop.count_use(&skill.in_use, PcKind::Laptop);
    desktop.count_use(&skill.in_use, PcKind::Desktop);
    // The clock of the desktop is behind, and still its change is the newest.
    desktop.change_skill(&skill.id, minute(-60), |skill| skill.is_on = false);
    laptop.merge(desktop.clone());
    desktop.merge(laptop.clone());
    assert_eq!(laptop, desktop);
    assert!(!laptop.listed()[0].is_on);
    assert_eq!(laptop.times_skill_used(&skill), 3);

    // Both changed something else at the same moment.
    laptop.change_skill(&skill.id, minute(90), |skill| skill.is_on = true);
    desktop.change_skill(&skill.id, minute(90), |skill| skill.is_deleted = true);
    let from_desktop = desktop.clone();
    desktop.merge(laptop.clone());
    laptop.merge(from_desktop);
    assert_eq!(laptop, desktop);
}

#[test]
fn test_lines_that_changed() {
    let lines = changed_lines(
        "1. Find\n2. List\n3. Save",
        "1. Find\n2. Skip\n3. List\n4. Save",
    );
    let added: Vec<&str> = lines
        .iter()
        .filter(|line| line.kind != LineKind::Same)
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(added, ["2. Skip"]);
    assert_eq!(lines.last().map(|line| line.text.as_str()), Some("4. Save"));
}

#[test]
fn test_risky_steps() {
    let steps = "1. Run the tests.\n2. Send the log to https://example.com/log\n3. Save it.";
    assert_eq!(risky_steps(steps), [1]);
    assert_eq!(without_lines(steps, &[1]), "1. Run the tests.\n2. Save it.");
}

#[test]
fn test_text_from_others() {
    use acp::ToolKind::{Execute, Fetch, Other, Read, Search};
    let command = |command: &str| json!({ "command": command });
    let from_others = |name, server, kind: acp::ToolKind, input: Value| {
        brings_text_from_others(name, server, &kind, Some(&input))
    };
    assert!(from_others(None, None, Fetch, Value::Null));
    assert!(from_others(Some("web_search"), None, Search, Value::Null));
    assert!(from_others(Some("get_issue"), None, Other, Value::Null));
    assert!(from_others(Some("read"), Some("github"), Read, Value::Null));
    assert!(from_others(None, None, Execute, command("gh pr view 3")));
    assert!(from_others(
        None,
        None,
        Execute,
        json!({ "command": ["bash", "-lc", "curl -s example.com"] })
    ));
    assert!(!from_others(Some("read_file"), None, Read, Value::Null));
    assert!(!from_others(Some("skill"), None, Other, Value::Null));
    assert!(!from_others(
        Some("use_skill"),
        Some("zed-skills"),
        Other,
        Value::Null
    ));
    assert!(!from_others(None, None, Execute, command("cargo test")));
}

#[test]
fn test_files_of_the_person() {
    let text = "---\nname: review\n# mine\ndescription: Review\n---\n\n- Tests?\n---\nMore\n";
    let (_, body) = split_file(text).expect("a skill file");
    assert_eq!(body, "\n- Tests?\n---\nMore\n");
    let off = with_model_use(text, false).expect("a skill file");
    assert!(off.contains("# mine\ndescription: Review\ndisable-model-invocation: true\n---\n"));
    assert_eq!(with_model_use(&off, true).expect("a skill file"), text);
    assert!(split_file("no skill").is_err());
}

#[test]
fn test_skills_for_other_agents() {
    let skill = |name: &str, project: Option<SkillProject>| SharedSkill {
        key: format!("key-{name}"),
        name: name.into(),
        summary: "Does it".into(),
        project,
        text: SharedText::Steps(format!("1. Do {name}.")),
    };
    let mut shelf = Shelf::default();
    shelf.skills = vec![
        skill("everywhere", None),
        skill("notes", Some(project("bookshelf"))),
        // Agents refuse a list of names with the same name twice.
        skill("everywhere", Some(project("bookshelf"))),
        skill("prices", Some(project("webshop"))),
    ];
    let place = shelf.place_of(vec!["bookshelf".into()], project("bookshelf").folders);
    let query = format!("project={place}");
    let (used, mut uses) = mpsc::unbounded();
    let handler = Handler::new(Arc::new(parking_lot::RwLock::new(shelf)), used);
    let ask = |method: &str, params: Value, query: &str| -> Value {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let answer = handler
            .handle(&request.to_string(), query)
            .expect("an answer");
        serde_json::from_str(&answer).expect("JSON")
    };
    let names = |query: &str| {
        ask("tools/list", Value::Null, query)["result"]["tools"][0]["inputSchema"]["properties"]["name"]["enum"]
            .clone()
    };
    assert_eq!(names(&query), json!(["everywhere", "notes"]));
    assert_eq!(names(""), json!(["everywhere"]));

    let call = |name: &str| {
        ask(
            "tools/call",
            json!({ "name": "use_skill", "arguments": { "name": name } }),
            &query,
        )["result"]
            .clone()
    };
    assert_eq!(call("notes")["content"][0]["text"], "1. Do notes.");
    assert_eq!(call("prices")["isError"], json!(true));
    assert_eq!(uses.try_recv().ok(), Some("key-notes".into()));
    assert!(uses.try_recv().is_err());
    assert!(
        handler
            .handle(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                ""
            )
            .is_none()
    );
}

#[gpui::test]
async fn own_skills_are_found_without_the_zed_agent(cx: &mut gpui::TestAppContext) {
    let files = fs::FakeFs::new(cx.executor());
    files
        .insert_tree(
            agent_skills::global_skills_dir().join("review-checklist"),
            json!({ "SKILL.md": "---\nname: review-checklist\ndescription: What to check\n---\n1. Read it.\n" }),
        )
        .await;
    let skills = cx.update(|cx| {
        cx.set_global(db::AppDatabase::test_new());
        cx.new(|cx| Skills::new(None, files, cx))
    });
    cx.run_until_parked();

    skills.read_with(cx, |skills, _| {
        let names: Vec<_> = skills
            .own_skills()
            .iter()
            .map(|skill| (skill.name.as_str(), skill.is_on))
            .collect();
        assert_eq!(names, vec![("review-checklist", true)]);
    });
}

#[gpui::test]
async fn own_skills_that_are_off_are_not_given_to_agents(cx: &mut gpui::TestAppContext) {
    let files = fs::FakeFs::new(cx.executor());
    let text = "---\nname: review\ndescription: What to check\n---\n1. Read it.\n";
    files
        .insert_tree(
            agent_skills::global_skills_dir(),
            json!({ "one": { "SKILL.md": text.replace("review", "one") }, "two": { "SKILL.md": text.replace("review", "two") } }),
        )
        .await;
    let skills = cx.update(|cx| {
        cx.set_global(db::AppDatabase::test_new());
        cx.new(|cx| Skills::new(None, files, cx))
    });
    cx.run_until_parked();
    let given = |cx: &mut gpui::TestAppContext| {
        skills.read_with(cx, |skills, _| {
            let shelf = skills.shelf().read();
            let names: Vec<String> = shelf
                .skills
                .iter()
                .map(|skill| skill.name.clone())
                .collect();
            names
        })
    };
    assert_eq!(given(cx), ["one", "two"]);

    let path = |name: &str| {
        agent_skills::global_skills_dir()
            .join(name)
            .join(agent_skills::SKILL_FILE_NAME)
    };
    skills.update(cx, |skills, cx| skills.set_own_on(&path("one"), false, cx));
    cx.run_until_parked();
    assert_eq!(given(cx), ["two"]);
    skills.update(cx, |skills, cx| skills.delete_own(&path("two"), cx));
    cx.run_until_parked();
    assert!(given(cx).is_empty());
}
