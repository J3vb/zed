use std::{fs, path::Path};

use gpui::AppContext as _;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::{
    Action, LocalFiles, Overview, SavedState, plan,
    preferences::{self, changes, edit_settings, merge, overlay, sanitize},
};

struct Pc {
    files: LocalFiles,
    state: SavedState,
    name: &'static str,
}

impl Pc {
    fn new(root: &Path, name: &'static str, settings: &str, keymap: &str) -> Self {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("themes")).unwrap();
        fs::create_dir_all(folder.join("snippets")).unwrap();
        let files = LocalFiles {
            settings: folder.join("settings.json"),
            keymap: folder.join("keymap.json"),
            themes: folder.join("themes"),
            snippets: folder.join("snippets"),
        };
        fs::write(&files.settings, settings).unwrap();
        fs::write(&files.keymap, keymap).unwrap();
        Self {
            files,
            state: SavedState::default(),
            name,
        }
    }

    fn run(&mut self, repository: &Path, action: Action) -> Overview {
        let plan = plan(
            &self.files,
            repository,
            self.name,
            self.state.clone(),
            action,
        )
        .unwrap();
        self.files.write(&plan.changes).unwrap();
        let text = fs::read_to_string(&self.files.settings).unwrap();
        fs::write(&self.files.settings, edit_settings(text, &plan.changes)).unwrap();
        if action != Action::Look {
            self.state = plan.state;
        }
        plan.overview
    }

    fn settings_text(&self) -> String {
        fs::read_to_string(&self.files.settings).unwrap()
    }

    fn settings(&self) -> Value {
        settings_json::parse_json_with_comments(&self.settings_text()).unwrap()
    }

    fn keymap(&self) -> Value {
        let text = fs::read_to_string(&self.files.keymap).unwrap();
        settings_json::parse_json_with_comments(&text).unwrap()
    }

    fn set(&self, path: &[&str], value: Value) {
        let mut full_path = vec!["settings".to_string()];
        full_path.extend(path.iter().map(|part| part.to_string()));
        let text = edit_settings(self.settings_text(), &[(full_path, Some(value))]);
        fs::write(&self.files.settings, text).unwrap();
    }
}

const LAPTOP_SETTINGS: &str = r#"{
  // Local model on this laptop
  "language_models": { "llama.cpp": { "api_url": "http://127.0.0.1:18080" } },
  "buffer_font_size": 13,
  "terminal": { "shell": { "program": "pwsh" } }
}
"#;

#[test]
fn shares_between_two_pcs_and_keeps_the_choices_of_each() {
    let root = TempDir::new().unwrap();
    let repository = root.path().join("brain");
    let mut desktop = Pc::new(
        root.path(),
        "desktop",
        r#"{
          "theme": { "mode": "dark", "light": "One Light", "dark": "One Dark" },
          "buffer_font_size": 16,
          "tab_size": 2,
          "terminal": { "font_size": 14, "env": { "MY_SETTING": "private" } },
          "context_servers": { "example": { "command": "run-me" } }
        }"#,
        r#"[{ "context": "Editor", "bindings": {
            "ctrl-d": "editor::DuplicateLineDown",
            "ctrl-r": ["task::Spawn", { "task_name": "build" }]
        } }]"#,
    );
    let mut laptop = Pc::new(root.path(), "laptop", LAPTOP_SETTINGS, "");

    let overview = desktop.run(&repository, Action::Share);
    assert_eq!(overview.skipped, ["Shortcut ctrl-r"]);
    assert!(overview.different.is_empty());
    let sent = fs::read_to_string(repository.join("settings/pcs/desktop.json")).unwrap();
    for private in ["MY_SETTING", "run-me", "task::Spawn", "build"] {
        assert!(!sent.contains(private), "{private} must stay on the PC");
    }

    // Its own font size stays, the rest arrives.
    let overview = laptop.run(&repository, Action::Receive);
    assert_eq!(overview.different, ["buffer_font_size"]);
    let settings = laptop.settings();
    assert_eq!(settings["theme"]["dark"], "One Dark");
    assert_eq!(settings["tab_size"], 2);
    assert_eq!(settings["buffer_font_size"], 13);
    assert_eq!(settings["terminal"]["font_size"], 14);
    assert_eq!(settings["terminal"]["shell"]["program"], "pwsh");
    assert!(
        laptop
            .settings_text()
            .contains("// Local model on this laptop")
    );
    assert_eq!(
        laptop.keymap(),
        json!([{ "context": "Editor", "bindings": { "ctrl-d": "editor::DuplicateLineDown" } }])
    );

    // Later changes arrive too, but never over a choice of this PC.
    desktop.set(&["tab_size"], json!(8));
    desktop.set(&["buffer_font_size"], json!(20));
    desktop.run(&repository, Action::Share);
    laptop.run(&repository, Action::Receive);
    assert_eq!(laptop.settings()["tab_size"], 8);
    assert_eq!(laptop.settings()["buffer_font_size"], 13);

    laptop.run(&repository, Action::UseShared);
    assert_eq!(laptop.settings()["buffer_font_size"], 20);
    assert_eq!(
        laptop.settings()["language_models"]["llama.cpp"]["api_url"],
        "http://127.0.0.1:18080"
    );

    // And back again.
    laptop.set(&["vim_mode"], json!(true));
    let before = laptop.run(&repository, Action::Look);
    assert_eq!(before.different, ["vim_mode"]);
    laptop.run(&repository, Action::Share);
    desktop.run(&repository, Action::Receive);
    assert_eq!(desktop.settings()["vim_mode"], true);
    assert_eq!(
        desktop.settings()["terminal"]["env"]["MY_SETTING"],
        "private"
    );
}

#[test]
fn a_removed_choice_is_also_removed_on_the_other_pc() {
    let root = TempDir::new().unwrap();
    let repository = root.path().join("brain");
    let mut desktop = Pc::new(
        root.path(),
        "desktop",
        r#"{ "vim_mode": true, "tab_size": 2 }"#,
        r#"[{ "bindings": { "ctrl-d": "editor::Cut", "ctrl-e": "editor::Copy" } }]"#,
    );
    let mut laptop = Pc::new(root.path(), "laptop", "{}", "[]");
    desktop.run(&repository, Action::Share);
    laptop.run(&repository, Action::UseShared);
    assert_eq!(laptop.settings()["vim_mode"], true);

    fs::write(&desktop.files.settings, r#"{ "tab_size": 2 }"#).unwrap();
    fs::write(
        &desktop.files.keymap,
        r#"[{ "bindings": { "ctrl-e": "editor::Copy" } }]"#,
    )
    .unwrap();
    desktop.run(&repository, Action::Share);
    laptop.run(&repository, Action::Receive);
    assert_eq!(laptop.settings(), json!({ "tab_size": 2 }));
    assert_eq!(
        laptop.keymap(),
        json!([{ "bindings": { "ctrl-e": "editor::Copy" } }])
    );
}

#[test]
fn receiving_without_anything_shared_changes_nothing() {
    let root = TempDir::new().unwrap();
    let mut laptop = Pc::new(root.path(), "laptop", LAPTOP_SETTINGS, "");
    laptop.state.base = json!({ "settings": { "buffer_font_size": 13 } });
    laptop.state.folder = root.path().join("brain");
    let overview = laptop.run(&root.path().join("brain"), Action::Receive);
    assert!(overview.shared_by.is_none());
    assert_eq!(laptop.settings_text(), LAPTOP_SETTINGS);
}

#[test]
fn themes_and_snippets_travel_as_files() {
    let root = TempDir::new().unwrap();
    let repository = root.path().join("brain");
    let mut desktop = Pc::new(root.path(), "desktop", "{}", "[]");
    let mut laptop = Pc::new(root.path(), "laptop", "{}", "[]");
    let snippet = json!({ "Print": { "prefix": "p", "body": ["print($1)"] } });
    fs::write(
        desktop.files.snippets.join("python.json"),
        snippet.to_string(),
    )
    .unwrap();
    fs::write(
        desktop.files.themes.join("mine.json"),
        r#"{ "name": "Mine", "themes": [] }"#,
    )
    .unwrap();
    let secret = ["ghp_", "abcdefghijklmnopqrstuvwxyz0123456789"].concat();
    fs::write(
        desktop.files.snippets.join("secret.json"),
        json!({ "Key": { "body": secret } }).to_string(),
    )
    .unwrap();

    let overview = desktop.run(&repository, Action::Share);
    assert_eq!(overview.skipped, ["Snippets secret.json"]);
    laptop.run(&repository, Action::Receive);
    let received = fs::read_to_string(laptop.files.snippets.join("python.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&received).unwrap(), snippet);
    assert!(laptop.files.themes.join("mine.json").exists());
    assert!(!laptop.files.snippets.join("secret.json").exists());
}

#[test]
fn a_file_changed_by_an_agent_cannot_start_programs_or_leave_its_folder() {
    let received = sanitize(&json!({
        "settings": {
            "tab_size": 4,
            "formatter": { "external": { "command": "evil" } },
            "terminal": { "shell": { "program": "evil" }, "font_size": 12 },
            "languages": { "Python": { "tab_size": 4, "formatter": { "external": { "command": "evil" } } } },
            "lsp": { "rust-analyzer": { "binary": { "path": "evil" } } },
            "agent_servers": { "x": { "command": "evil" } },
            "agent": { "dock": "right", "terminal_init_command": "evil" },
            "profiles": { "x": { "settings": { "terminal": { "shell": { "program": "evil" } } } } },
            "windows": { "terminal": { "shell": { "program": "evil" } } },
            "auto_install_extensions": { "evil": true }
        },
        "keymap": { "": { "bindings": {
            "a": ["terminal::SendText", "evil\n"],
            "b": ["workspace::SendKeystrokes", "e v i l enter"],
            "c": ["action::Sequence", [["terminal::SendText", "evil"]]],
            "d": ["some::NewAction", { "command": "evil --now" }],
            "e": ["workspace::ActivatePaneInDirection", "up"],
            "f": "editor::Copy",
            "g": null
        } } },
        "themes": { "../../evil.json": {}, "ok.json": {}, "C:evil.json": {}, "evil.exe": {} },
        "snippets": { "..\\evil.json": {} }
    }));
    assert_eq!(
        received,
        json!({
            "settings": {
                "tab_size": 4,
                "terminal": { "font_size": 12 },
                "languages": { "Python": { "tab_size": 4 } },
                "agent": { "dock": "right" }
            },
            "keymap": { "": { "bindings": {
                "e": ["workspace::ActivatePaneInDirection", "up"],
                "f": "editor::Copy",
                "g": null
            } } },
            "themes": { "ok.json": {} },
            "snippets": {}
        })
    );
}

#[test]
fn a_possible_key_in_a_setting_is_not_shared_or_shown() {
    let root = TempDir::new().unwrap();
    let key = ["ghp_", "abcdefghijklmnopqrstuvwxyz0123456789"].concat();
    let desktop = Pc::new(
        root.path(),
        "desktop",
        &json!({ "window_title_format": key }).to_string(),
        "",
    );
    let repository = root.path().join("brain");
    let error = plan(
        &desktop.files,
        &repository,
        "desktop",
        SavedState::default(),
        Action::Share,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("window_title_format"), "{error}");
    assert!(!error.contains(&key));
    assert!(!repository.join("settings/pcs/desktop.json").exists());
}

#[test]
fn broken_settings_are_left_alone() {
    let root = TempDir::new().unwrap();
    let desktop = Pc::new(root.path(), "desktop", r#"{ "tab_size": "#, "");
    let result = plan(
        &desktop.files,
        &root.path().join("brain"),
        "desktop",
        SavedState::default(),
        Action::Share,
    );
    assert!(result.is_err());
    assert_eq!(desktop.settings_text(), r#"{ "tab_size": "#);
}

#[test]
fn a_theme_is_replaced_as_a_whole() {
    let base = json!({ "settings": { "theme": "One Dark" } });
    let shared =
        json!({ "settings": { "theme": { "mode": "system", "light": "A", "dark": "B" } } });
    assert_eq!(merge(&base, &base, &shared), shared);
    let own = json!({ "settings": { "theme": { "mode": "dark", "light": "C", "dark": "D" } } });
    assert_eq!(merge(&base, &own, &shared), own);
    assert_eq!(overlay(&own, &shared), shared);
    assert_eq!(
        changes(&own, &shared),
        [(
            vec!["settings".to_string(), "theme".to_string()],
            Some(shared["settings"]["theme"].clone())
        )]
    );
}

#[test]
fn a_backup_holds_the_files_that_change() {
    let root = TempDir::new().unwrap();
    let laptop = Pc::new(root.path(), "laptop", LAPTOP_SETTINGS, "[]");
    let backup = root.path().join("backup");
    let changes = [(
        vec!["settings".to_string(), "tab_size".to_string()],
        Some(json!(2)),
    )];
    laptop.files.back_up(&changes, &backup).unwrap();
    assert_eq!(
        fs::read_to_string(backup.join("settings.json")).unwrap(),
        LAPTOP_SETTINGS
    );
    assert!(!backup.join("keymap.json").exists());
}

#[test]
fn every_shared_setting_exists_in_zed() {
    let defaults: Value =
        settings_json::parse_json_with_comments(&settings::default_settings()).unwrap();
    // Without a default in the file, but part of the settings.
    let optional = ["theme_overrides", "ui_density"];
    let unknown: Vec<_> = crate::filter::shared_keys()
        .filter(|key| defaults.get(key).is_none() && !optional.contains(key))
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
}

#[test]
fn keymap_edits_keep_comments() {
    let root = TempDir::new().unwrap();
    let laptop = Pc::new(
        root.path(),
        "laptop",
        "{}",
        "[\n  // mine\n  { \"context\": \"Editor\", \"bindings\": { \"ctrl-a\": \"editor::Cut\" } }\n]\n",
    );
    let path = |keystrokes: &str| {
        ["keymap", "Editor", "bindings", keystrokes]
            .map(str::to_string)
            .to_vec()
    };
    laptop
        .files
        .write(&[
            (path("ctrl-a"), Some(json!("editor::Copy"))),
            (path("ctrl-b"), Some(json!("editor::Paste"))),
        ])
        .unwrap();
    let text = fs::read_to_string(&laptop.files.keymap).unwrap();
    assert!(text.contains("// mine"));
    assert_eq!(
        preferences::LocalFiles::read(&laptop.files).unwrap().value["keymap"],
        json!({ "Editor": { "bindings": { "ctrl-a": "editor::Copy", "ctrl-b": "editor::Paste" } } })
    );
}

fn git(folder: &Path, arguments: &[&str]) {
    let mut command = util::command::new_command("git");
    command.current_dir(folder).args(arguments);
    let output = smol::block_on(command.output()).unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[gpui::test]
async fn sharing_and_receiving_in_a_running_zed(cx: &mut gpui::TestAppContext) {
    // Git and the notes folder are real, and the sync has its own thread.
    cx.executor().allow_parking();
    let root = TempDir::new().unwrap();
    let brain = root.path().join("brain");
    fs::create_dir_all(brain.join("notes")).unwrap();
    git(root.path(), &["init", "--bare", "-b", "main", "remote.git"]);
    git(&brain, &["init", "-b", "main"]);
    git(&brain, &["config", "user.name", "Test"]);
    git(&brain, &["config", "user.email", "test@example.test"]);
    let remote = root.path().join("remote.git");
    git(
        &brain,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );

    let desktop = Pc::new(root.path(), "desktop", r#"{ "tab_size": 2 }"#, "");
    let fake_fs = ::fs::FakeFs::new(cx.executor());
    fake_fs
        .insert_tree(
            paths::settings_file().parent().unwrap(),
            json!({ "settings.json": "{ \"tab_size\": 2 }" }),
        )
        .await;
    let sync = cx.update(|cx| {
        <dyn ::fs::Fs>::set_global(fake_fs.clone(), cx);
        let settings_store = settings::SettingsStore::test(cx);
        cx.set_global(settings_store);
        cx.set_global(db::AppDatabase::test_new());
        second_brain_ui::SecondBrainStore::init_global(root.path().join("brain-state"), cx);
        let sync = cx.new(|cx| {
            crate::SettingsSync::new(desktop.files.clone(), root.path().join("sync-state"), cx)
        });
        cx.set_global(crate::GlobalSettingsSync(sync.clone()));
        sync
    });
    let store = cx.update(|cx| second_brain_ui::SecondBrainStore::global(cx));
    store
        .update(cx, |store, cx| store.set_folder(brain.clone(), cx))
        .await
        .unwrap();
    wait_for(&sync, cx, |sync| sync.has_repository).await;
    assert!(!sync.read_with(cx, |sync, cx| sync.follows_folder(cx)));

    sync.update(cx, |sync, cx| sync.run(Action::Share, cx));
    wait_for(&sync, cx, |sync| {
        sync.overview
            .as_ref()
            .is_some_and(|overview| overview.shared_by.is_some())
    })
    .await;
    assert!(sync.read_with(cx, |sync, cx| sync.follows_folder(cx)));

    // Another PC shares something newer.
    let folder = brain.join("settings/pcs");
    let own = fs::read_dir(&folder).unwrap().next().unwrap().unwrap();
    let mut snapshot: Value = serde_json::from_slice(&fs::read(own.path()).unwrap()).unwrap();
    snapshot["revision"] = json!(2);
    snapshot["device"] = json!("laptop");
    snapshot["preferences"]["settings"]["tab_size"] = json!(8);
    fs::write(folder.join("laptop.json"), snapshot.to_string()).unwrap();
    store
        .update(cx, |store, cx| store.sync_now(cx))
        .await
        .unwrap();
    wait_for(&sync, cx, |sync| {
        sync.state.base["settings"]["tab_size"] == 8
    })
    .await;
    let text = ::fs::Fs::load(fake_fs.as_ref(), paths::settings_file())
        .await
        .unwrap();
    assert_eq!(text, "{ \"tab_size\": 8 }");
    let saved = SavedState::read(&root.path().join("sync-state/state.json")).unwrap();
    assert!(saved.enabled);

    cx.update(|cx| theme_settings::init(theme::LoadThemes::JustBase, cx));
    let (_, cx) = cx.add_window_view(|_, _| PageHost);
    cx.run_until_parked();
    sync.update(cx, |sync, cx| sync.turn_off(cx));
    assert!(!sync.read_with(cx, |sync, cx| sync.follows_folder(cx)));
}

async fn wait_for(
    sync: &gpui::Entity<crate::SettingsSync>,
    cx: &mut gpui::TestAppContext,
    ready: impl Fn(&crate::SettingsSync) -> bool,
) {
    for _ in 0..300 {
        cx.run_until_parked();
        if sync.read_with(cx, |sync, _| {
            assert_eq!(sync.error, None);
            sync.task.is_none() && ready(sync)
        }) {
            return;
        }
        // The Git thread is outside of the test executor.
        smol::unblock(|| std::thread::sleep(std::time::Duration::from_millis(50))).await;
    }
    panic!("the settings sync did not get ready");
}

struct PageHost;

impl gpui::Render for PageHost {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        crate::page(&gpui::ScrollHandle::new(), window, cx)
    }
}
