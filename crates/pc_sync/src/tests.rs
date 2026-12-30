use std::{cell::RefCell, fs, rc::Rc};

use agent_ui::ThreadId;
use anyhow::Context as _;
use chrono::Utc;
use gpui::TestAppContext;

use super::*;
use crate::{
    decide::{ItemState, Step, Winner, compare, decide},
    pass::run,
    record::{Chat, Content},
    session_files::{FileAgent, SessionContent, TextFile},
};

fn line(text: &str) -> String {
    format!("{{\"type\":\"user\",\"text\":\"{text}\"}}\n")
}

fn chat(session: &str, messages: &[&str]) -> Chat {
    Chat {
        thread_id: ThreadId::new(),
        session_id: session.into(),
        agent_id: agent_servers::CLAUDE_AGENT_ID.into(),
        title: Some("Chat".into()),
        title_override: None,
        updated_at: Utc::now(),
        created_at: None,
        interacted_at: None,
        is_archived: false,
        project: Vec::new(),
        place: PcKind::Laptop,
        content: Content::Files(SessionContent {
            agent: FileAgent::Claude,
            main: TextFile {
                path: format!("{session}.jsonl"),
                text: messages.iter().map(|text| line(text)).collect(),
            },
            side: Vec::new(),
        }),
    }
}

#[derive(Default)]
struct FakePc {
    chats: BTreeMap<String, Chat>,
    deleted: Vec<String>,
    agreed: BTreeMap<String, String>,
    in_use: Vec<String>,
    broken: Vec<String>,
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<FakePc>>);

impl Fake {
    fn write(&self, id: &str, text: &str) {
        let mut pc = self.0.borrow_mut();
        pc.deleted.retain(|deleted| deleted != id);
        let chat = pc.chats.entry(id.into()).or_insert_with(|| chat(id, &[]));
        if let Content::Files(content) = &mut chat.content {
            content.main.text.push_str(&line(text));
        }
    }

    fn remove(&self, id: &str) {
        let mut pc = self.0.borrow_mut();
        if pc.chats.remove(id).is_some() {
            pc.deleted.push(id.into());
        }
    }

    fn texts(&self) -> Vec<String> {
        let mut texts: Vec<String> = self
            .0
            .borrow()
            .chats
            .values()
            .map(|chat| match &chat.content {
                Content::Files(content) => content.main.text.clone(),
                Content::Zed(_) => String::new(),
            })
            .collect();
        texts.sort();
        texts
    }
}

fn ready<T: 'static>(value: T) -> LocalBoxFuture<'static, T> {
    async move { value }.boxed_local()
}

impl Side for Fake {
    fn index(&self, _: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Index>> {
        let pc = self.0.borrow();
        let present = pc
            .chats
            .iter()
            .map(|(id, chat)| (id.clone(), ItemState::Present { hash: chat.hash() }));
        let deleted = pc.deleted.iter().map(|id| (id.clone(), ItemState::Deleted));
        ready(Ok(present.chain(deleted).collect()))
    }

    fn get(&self, id: &str, _: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Item>> {
        let chat = self.0.borrow().chats.get(id).cloned();
        ready(chat.map(|chat| Item::Chat(Box::new(chat))).context("gone"))
    }

    fn put(
        &self,
        id: &str,
        item: Item,
        expected: Option<String>,
        _: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>> {
        let mut pc = self.0.borrow_mut();
        if pc.broken.iter().any(|broken| broken == id) {
            return ready(Err(anyhow::anyhow!("broken")));
        }
        if pc.in_use.iter().any(|in_use| in_use == id) {
            return ready(Ok(Outcome::InUse));
        }
        if pc.chats.get(id).map(Chat::hash) != expected {
            return ready(Ok(Outcome::Changed));
        }
        let Item::Chat(chat) = item else {
            return ready(Ok(Outcome::Done));
        };
        pc.deleted.retain(|deleted| deleted != id);
        pc.chats.insert(id.into(), *chat);
        ready(Ok(Outcome::Done))
    }

    fn delete(
        &self,
        id: &str,
        expected: String,
        _: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>> {
        let mut pc = self.0.borrow_mut();
        if pc.chats.get(id).map(Chat::hash) != Some(expected) {
            return ready(Ok(Outcome::Changed));
        }
        pc.chats.remove(id);
        ready(Ok(Outcome::Done))
    }
}

impl Here for Fake {
    fn agreed(&self, _: &mut AsyncApp) -> BTreeMap<String, String> {
        self.0.borrow().agreed.clone()
    }

    fn agree(&self, id: &str, hash: Option<String>, _: &mut AsyncApp) {
        let mut pc = self.0.borrow_mut();
        match hash {
            Some(hash) => {
                pc.agreed.insert(id.into(), hash);
            }
            None => {
                pc.agreed.remove(id);
            }
        }
    }

    fn keep_copy(
        &self,
        item: Item,
        _: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<(String, String)>> {
        let Item::Chat(chat) = item else {
            return ready(Err(anyhow::anyhow!("not a chat")));
        };
        let copy = chat.into_copy("desktop");
        let result = (copy.session_id.clone(), copy.hash());
        self.0
            .borrow_mut()
            .chats
            .insert(copy.session_id.clone(), copy);
        ready(Ok(result))
    }

    fn known_problem(&self, _: &str, _: Option<&str>, _: &mut AsyncApp) -> Option<String> {
        None
    }

    fn progress(&self, _: usize, _: &mut AsyncApp) {}
}

async fn sync(desktop: &Fake, laptop: &Fake, cx: &mut TestAppContext) -> Report {
    let mut cx = cx.to_async();
    for _ in 0..5 {
        let report = run(desktop, laptop, &|_| true, &mut cx)
            .await
            .expect("a round");
        if !report.again {
            // What both PCs agree is gone needs no memory, just like in the app.
            let agreed = desktop.0.borrow().agreed.clone();
            for pc in [desktop, laptop] {
                pc.0.borrow_mut()
                    .deleted
                    .retain(|id| agreed.contains_key(id));
            }
            return report;
        }
    }
    panic!("syncing never ends");
}

#[gpui::test]
async fn both_pcs_get_everything(cx: &mut TestAppContext) {
    let (desktop, laptop) = (Fake::default(), Fake::default());
    desktop.write("a", "one");
    laptop.write("b", "two");
    sync(&desktop, &laptop, cx).await;
    assert_eq!(desktop.texts(), [line("one"), line("two")]);
    assert_eq!(laptop.texts(), desktop.texts());

    laptop.write("a", "three");
    desktop.remove("b");
    sync(&desktop, &laptop, cx).await;
    assert_eq!(desktop.texts(), [line("one") + &line("three")]);
    assert_eq!(laptop.texts(), desktop.texts());
}

#[gpui::test]
async fn going_on_beats_deleting(cx: &mut TestAppContext) {
    let (desktop, laptop) = (Fake::default(), Fake::default());
    desktop.write("a", "one");
    laptop.write("b", "two");
    sync(&desktop, &laptop, cx).await;
    desktop.remove("a");
    laptop.write("a", "more");
    laptop.remove("b");
    desktop.write("b", "more");
    sync(&desktop, &laptop, cx).await;
    assert_eq!(
        desktop.texts(),
        [line("one") + &line("more"), line("two") + &line("more")]
    );
    assert_eq!(laptop.texts(), desktop.texts());
}

#[gpui::test]
async fn different_answers_become_two_chats(cx: &mut TestAppContext) {
    let (desktop, laptop) = (Fake::default(), Fake::default());
    desktop.write("a", "one");
    sync(&desktop, &laptop, cx).await;
    desktop.write("a", "on the desktop");
    laptop.write("a", "on the laptop");

    // While someone uses it, nothing changes and no copies pile up.
    desktop.0.borrow_mut().in_use.push("a".into());
    let report = sync(&desktop, &laptop, cx).await;
    assert_eq!(report.waiting, 1);
    assert_eq!(desktop.texts().len(), 1);

    desktop.0.borrow_mut().in_use.clear();
    sync(&desktop, &laptop, cx).await;
    assert_eq!(
        desktop.texts(),
        [
            line("one") + &line("on the desktop"),
            line("one") + &line("on the laptop")
        ]
    );
    assert_eq!(laptop.texts(), desktop.texts());
    let titles: Vec<_> = laptop
        .0
        .borrow()
        .chats
        .values()
        .filter_map(|chat| chat.title_override.clone())
        .collect();
    assert_eq!(titles, ["Chat (desktop)"]);
}

#[gpui::test]
async fn one_broken_chat_does_not_stop_the_rest(cx: &mut TestAppContext) {
    let (desktop, laptop) = (Fake::default(), Fake::default());
    for id in ["a", "b", "c"] {
        desktop.write(id, id);
    }
    laptop.0.borrow_mut().broken.push("b".into());
    let report = sync(&desktop, &laptop, cx).await;
    assert_eq!(report.problems.keys().collect::<Vec<_>>(), ["b"]);
    assert_eq!(laptop.texts(), [line("a"), line("c")]);
}

#[gpui::test(iterations = 200)]
async fn nothing_that_was_written_gets_lost(
    mut random: rand::rngs::StdRng,
    cx: &mut TestAppContext,
) {
    use rand::Rng as _;
    let (desktop, laptop) = (Fake::default(), Fake::default());
    let mut written: Vec<(String, String)> = Vec::new();
    for number in 0..40 {
        let pc = if random.random_bool(0.5) {
            &desktop
        } else {
            &laptop
        };
        let ids: Vec<String> = pc.0.borrow().chats.keys().cloned().collect();
        let id = if ids.is_empty() || random.random_bool(0.2) {
            format!("chat-{number}")
        } else {
            ids[random.random_range(0..ids.len())].clone()
        };
        match random.random_range(0..10) {
            0 => {
                // Whatever was in it on this PC may go.
                let text =
                    pc.0.borrow()
                        .chats
                        .get(&id)
                        .map(|chat| chat.content.message_hashes());
                if let Some(hashes) = text {
                    written.retain(|(_, hash)| !hashes.contains(hash));
                }
                pc.remove(&id);
            }
            1..=3 => {
                sync(&desktop, &laptop, cx).await;
            }
            _ => {
                let text = format!("text-{number}");
                written.push((text.clone(), record::hash_text(line(&text).trim_end())));
                pc.write(&id, &text);
            }
        }
    }
    sync(&desktop, &laptop, cx).await;
    assert_eq!(desktop.texts(), laptop.texts());
    let everything = desktop.texts().concat();
    for (text, _) in written {
        assert!(
            everything.contains(&format!("\"{text}\"")),
            "{text} is gone"
        );
    }
}

#[test]
fn an_agent_at_work_makes_both_wait() {
    let present = |hash: &str| ItemState::Present { hash: hash.into() };
    assert_eq!(
        decide(Some(&ItemState::Busy), Some(&present("a")), Some("a")),
        Step::Wait
    );
    // A chat that can not be read here is not a deleted chat.
    assert_eq!(decide(None, Some(&present("a")), Some("a")), Step::Pull);
}

#[test]
fn the_longer_chat_wins_when_nothing_is_lost() {
    let messages = |texts: &[&str]| {
        texts
            .iter()
            .map(|text| text.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        compare(&messages(&["a"]), &messages(&["a", "b"])),
        Winner::There
    );
    assert_eq!(
        compare(&messages(&["a", "b"]), &messages(&["a"])),
        Winner::Here
    );
    assert_eq!(
        compare(&messages(&["a", "b"]), &messages(&["a", "c"])),
        Winner::KeepBoth
    );
}

const SESSION: &str = "11111111-2222-3333-4444-555555555555";

#[test]
fn claude_and_codex_files_go_to_another_pc() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (one, two) = (temp.path().join("one"), temp.path().join("two"));
    let first = SessionFiles::new(&one.join(".claude"), &one.join(".codex"));
    let second = SessionFiles::new(&two.join(".claude"), &two.join(".codex"));
    let text = line("hello");

    let folder = one.join(".claude/projects/-home-one-app");
    fs::create_dir_all(folder.join(SESSION).join("subagents"))?;
    fs::write(folder.join(format!("{SESSION}.jsonl")), &text)?;
    fs::write(folder.join(SESSION).join("subagents/agent-1.jsonl"), "{}")?;
    let day = one.join(".codex/sessions/2026/12/30");
    let codex_name = format!("rollout-2026-12-30T10-00-00-{SESSION}.jsonl");
    fs::create_dir_all(&day)?;
    fs::write(day.join(&codex_name), "{\"type\":\"response_item\"}\n")?;

    let project = Path::new("/home/two.x/My app");
    let found = first.scan();
    assert_eq!(found.len(), 2);
    for ((agent, session), file) in &found {
        let content = first.read(*agent, session, file)?;
        assert_eq!(content.message_hashes().len(), 1);
        second.write(session, &content, project, None)?;
    }
    let claude = two.join(".claude/projects/-home-two-x-My-app");
    assert_eq!(
        fs::read_to_string(claude.join(format!("{SESSION}.jsonl")))?,
        text
    );
    assert!(
        claude
            .join(SESSION)
            .join("subagents/agent-1.jsonl")
            .exists()
    );
    assert!(
        two.join(".codex/sessions/2026/12/30")
            .join(codex_name)
            .exists()
    );
    assert_eq!(second.scan().len(), 2);
    Ok(())
}

#[test]
fn a_file_can_not_land_outside_the_chats() {
    let temp = tempfile::tempdir().expect("a folder");
    let files = SessionFiles::new(temp.path(), temp.path());
    let content = |main: &str, side: &str| SessionContent {
        agent: if side.is_empty() {
            FileAgent::Codex
        } else {
            FileAgent::Claude
        },
        main: TextFile {
            path: main.into(),
            text: String::new(),
        },
        side: vec![TextFile {
            path: side.into(),
            text: String::new(),
        }],
    };
    let project = Path::new("/project");
    for side in [
        "../x.jsonl",
        "/etc/x",
        "other/x",
        &format!("{SESSION}/../../x"),
        &format!("{SESSION}\\..\\x"),
        "C:x",
    ] {
        assert!(
            files
                .write(SESSION, &content("x", side), project, None)
                .is_err(),
            "{side}"
        );
    }
    let mut codex = content(&format!("../rollout-{SESSION}.jsonl"), "");
    codex.side.clear();
    assert!(files.write(SESSION, &codex, project, None).is_err());
    assert!(files.write("../x", &codex, project, None).is_err());
}

#[test]
fn opening_a_chat_is_not_a_change() {
    let before = chat(SESSION, &["one"]);
    let mut after = before.clone();
    after.updated_at = Utc::now();
    if let Content::Files(content) = &mut after.content {
        content.main.text.push_str("{\"type\":\"mode\"}\n");
    }
    assert_eq!(before.hash(), after.hash());
    after.title_override = Some("New name".into());
    assert_ne!(before.hash(), after.hash());
}

#[test]
fn a_backup_of_a_chat_can_be_read_and_comes_back_as_a_new_chat() -> Result<()> {
    let mut claude = chat(SESSION, &[]);
    if let Content::Files(content) = &mut claude.content {
        content.main.text = [
            format!(r#"{{"type":"user","sessionId":"{SESSION}","message":{{"role":"user","content":"Hello"}}}}"#),
            r#"{"type":"user","message":{"role":"user","content":"<system-reminder>x</system-reminder>"}}"#.into(),
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Hm"},{"type":"text","text":"Hi"}]}}"#.into(),
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"x"}]}}"#.into(),
            r#"{"type":"summary","summary":"x"}"#.into(),
        ]
        .join("\n");
    }
    let mut zed = claude.clone();
    zed.content = Content::Zed(vec![record::ZedThread {
        session_id: SESSION.into(),
        thread: serde_json::json!({
            "title": "Chat",
            "messages": [
                { "User": { "id": "1", "content": [{ "Text": "Hello" }] } },
                { "Agent": { "content": [{ "Thinking": { "text": "Hm" } }, { "Text": "Hi" }] } },
                "Resume",
            ],
        }),
    }]);
    let mut codex = claude.clone();
    codex.content = Content::Files(SessionContent {
        agent: FileAgent::Codex,
        main: TextFile {
            path: format!("rollout-{SESSION}.jsonl"),
            text: [
                r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"x"}]}}"#,
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Hello"}]}}"#,
                r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Hi"}]}}"#,
            ]
            .join("\n"),
        },
        side: Vec::new(),
    });

    for (chat, agent) in [(claude, "Claude"), (zed, "Zed Agent"), (codex, "Codex")] {
        let exported = pack(&Item::Chat(Box::new(chat.clone())))?;
        let lines = PcSync::read_exported_chat(&exported)?;
        let lines: Vec<_> = lines
            .iter()
            .map(|line| (line.from, line.text.as_str()))
            .collect();
        assert_eq!(lines, [("You", "Hello"), (agent, "Hi")]);

        let Item::Chat(restored) = unpack(&exported)? else {
            anyhow::bail!("not a chat");
        };
        assert_eq!(restored.hash(), chat.hash());
        let copy = restored.into_copy("restored");
        assert_ne!(copy.session_id, chat.session_id);
        assert_ne!(copy.thread_id, chat.thread_id);
        assert_eq!(copy.title.as_deref(), Some("Chat (restored)"));
        assert_eq!(copy.lines(), chat.lines());
        assert!(!serde_json::to_string(&copy.content)?.contains(SESSION));
    }
    Ok(())
}
