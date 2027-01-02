use std::{fs, path::Path, process::Command};

use uuid::Uuid;

use crate::{
    ApiPrice, Chat, Ending, Group, Kind, Model, NewTask, Permission, Problem, Protected, Queue,
    Settings, State, TaskId, Tokens, WaitingFor, WhenBusy,
    worktree::{self, ChangedFile, Merged},
};

fn qwen() -> Model {
    Model {
        agent: "zed".into(),
        model: Some("llama.cpp/qwen".into()),
        name: "Qwen".into(),
    }
}

fn claude() -> Model {
    Model {
        agent: "claude-acp".into(),
        model: None,
        name: "Claude".into(),
    }
}

fn task(title: &str) -> NewTask {
    NewTask {
        project: "bookshelf".into(),
        title: title.into(),
        prompt: format!("Do {title}"),
        kind: Kind::Code,
        model: None,
        start_after: None,
        model_allowed: false,
        request: None,
        may: None,
        context: None,
    }
}

fn file(path: &str) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        added: 1,
        removed: 0,
    }
}

fn open(folder: &Path) -> Queue {
    let mut queue = Queue::open(folder, 0).unwrap();
    queue.set_local_model(Some(qwen()), true);
    queue
}

fn started(queue: &mut Queue, now: i64) -> Vec<String> {
    queue
        .start(now)
        .unwrap()
        .into_iter()
        .map(|claim| claim.task.title)
        .collect()
}

fn finish(queue: &mut Queue, id: TaskId, files: Vec<ChangedFile>, now: i64) {
    let run = queue.task(id).unwrap().run;
    queue.finished(id, run, files, None, None, now).unwrap();
}

#[test]
fn test_local_tasks_wait_for_a_slot() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let first = queue.add(task("one"), 1).unwrap();
    queue.add(task("two"), 2).unwrap();
    let third = queue.add(task("three"), 3).unwrap();

    assert_eq!(started(&mut queue, 4), ["one", "two"]);
    let waiting = queue.waiting_for(queue.task(third).unwrap());
    assert_eq!(waiting, Some(WaitingFor::Slot));
    let slots = queue.slots();
    assert_eq!((slots.used, slots.total, slots.waiting), (2, 2, 1));

    finish(&mut queue, first, vec![file("a.rs")], 5);
    assert_eq!(queue.task(first).unwrap().group(), Group::Review);
    assert_eq!(started(&mut queue, 6), ["three"]);
}

#[test]
fn test_a_task_that_waits_for_the_person_gives_its_slot_away() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let mut settings = Settings::default();
    settings.local_slots = 1;
    queue.set_settings(settings).unwrap();
    let first = queue.add(task("one"), 1).unwrap();
    queue.add(task("two"), 2).unwrap();
    assert_eq!(started(&mut queue, 3), ["one"]);
    queue
        .needs(first, 1, Problem::Permission("run the tests".into()), 4)
        .unwrap();
    assert_eq!(started(&mut queue, 5), ["two"]);

    // The answer is there: the chat goes on at once.
    queue
        .is_doing(first, 1, Some("running tests".into()), None, 6)
        .unwrap();
    assert!(queue.task(first).unwrap().is_working());
}

#[test]
fn test_a_cloud_model_is_asked_once_for_each_task() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let mut settings = Settings::default();
    settings.models.insert(Kind::HeavyWork, claude());
    queue.set_settings(settings).unwrap();
    let mut heavy = task("heavy");
    heavy.kind = Kind::HeavyWork;
    let heavy = queue.add(heavy, 1).unwrap();
    assert!(started(&mut queue, 2).is_empty());
    assert_eq!(
        queue.task(heavy).unwrap().state,
        State::NeedsInput(Problem::UseModel(claude()))
    );

    queue.use_model(heavy, claude(), 3).unwrap();
    assert_eq!(started(&mut queue, 4), ["heavy"]);
    finish(&mut queue, heavy, vec![file("a.rs")], 5);
    queue
        .ask_for_changes(heavy, "Also the docs".into(), 6)
        .unwrap();
    let claims = queue.start(7).unwrap();
    assert_eq!(claims[0].message, "Also the docs");
    assert_eq!(claims[0].model, claude());

    let mut chosen = task("chosen");
    chosen.model = Some(claude());
    chosen.model_allowed = true;
    queue.add(chosen, 8).unwrap();
    assert_eq!(started(&mut queue, 9), ["chosen"]);
}

#[test]
fn test_a_cloud_model_is_never_used_when_that_is_denied() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let mut settings = Settings::default();
    settings.local_slots = 1;
    settings.when_busy = WhenBusy::Use(claude());
    settings
        .permissions
        .insert(Protected::UseCloudModel, Permission::Deny);
    queue.set_settings(settings).unwrap();
    queue.add(task("one"), 1).unwrap();
    let second = queue.add(task("two"), 2).unwrap();
    assert_eq!(started(&mut queue, 3), ["one"]);
    assert!(matches!(
        queue.task(second).unwrap().state,
        State::NeedsInput(Problem::Failed(_))
    ));
}

#[test]
fn test_full_slots_can_go_to_a_cloud_model() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let mut settings = Settings::default();
    settings.local_slots = 1;
    settings.when_busy = WhenBusy::Use(claude());
    settings
        .permissions
        .insert(Protected::UseCloudModel, Permission::Allow);
    queue.set_settings(settings).unwrap();
    queue.add(task("one"), 1).unwrap();
    queue.add(task("two"), 2).unwrap();
    let claims = queue.start(3).unwrap();
    let models: Vec<Model> = claims.into_iter().map(|claim| claim.model).collect();
    assert_eq!(models, [qwen(), claude()]);
}

#[test]
fn test_nothing_goes_to_the_cloud_by_itself_when_the_laptop_is_off() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let mut settings = Settings::default();
    settings.when_busy = WhenBusy::Use(claude());
    queue.set_settings(settings).unwrap();
    queue.set_local_model(Some(qwen()), false);
    let id = queue.add(task("one"), 1).unwrap();
    assert!(started(&mut queue, 2).is_empty());
    assert_eq!(
        queue.waiting_for(queue.task(id).unwrap()),
        Some(WaitingFor::LocalModel)
    );
    queue.set_local_model(Some(qwen()), true);
    assert_eq!(started(&mut queue, 3), ["one"]);
}

#[test]
fn test_start_after_waits_until_the_other_task_is_done() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let first = queue.add(task("one"), 1).unwrap();
    let mut second = task("two");
    second.start_after = Some(first);
    let second = queue.add(second, 2).unwrap();
    assert_eq!(started(&mut queue, 3), ["one"]);
    finish(&mut queue, first, vec![file("a.rs")], 4);
    assert!(started(&mut queue, 5).is_empty());
    assert_eq!(
        queue.waiting_for(queue.task(second).unwrap()),
        Some(WaitingFor::Task("one".into()))
    );
    queue.ended(first, Ending::Approved, 6).unwrap();
    assert_eq!(started(&mut queue, 7), ["two"]);
}

#[test]
fn test_a_task_that_builds_on_discarded_work_asks_first() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let first = queue.add(task("one"), 1).unwrap();
    let mut second = task("two");
    second.start_after = Some(first);
    let second = queue.add(second, 2).unwrap();
    started(&mut queue, 3);
    finish(&mut queue, first, vec![file("a.rs")], 4);
    queue.ended(first, Ending::Discarded, 5).unwrap();
    assert!(started(&mut queue, 6).is_empty());
    assert_eq!(queue.task(second).unwrap().group(), Group::NeedsInput);
    queue.go_on(second, None, 7).unwrap();
    let claims = queue.start(8).unwrap();
    assert_eq!(claims[0].message, "Do two");
}

#[test]
fn test_late_news_of_a_stopped_task_is_ignored() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let id = queue.add(task("one"), 1).unwrap();
    started(&mut queue, 2);
    queue
        .stopped(id, "desktop".into(), vec![file("a.rs")], 3)
        .unwrap();
    queue.finished(id, 1, Vec::new(), None, None, 4).unwrap();
    assert_eq!(
        queue.task(id).unwrap().state,
        State::NeedsInput(Problem::Stopped {
            by: "desktop".into(),
            at: 3
        })
    );
    queue.go_on(id, None, 5).unwrap();
    assert_eq!(started(&mut queue, 6), ["one"]);
    assert_eq!(queue.task(id).unwrap().run, 2);
}

#[test]
fn test_tasks_go_on_after_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let writing = queue.add(task("writing"), 1).unwrap();
    let running = queue.add(task("running"), 2).unwrap();
    started(&mut queue, 3);
    let chat = Chat {
        agent: "zed".into(),
        session: "one".into(),
    };
    queue.has_chat(writing, chat.clone(), 4).unwrap();
    queue.message_sent(writing, 1, 4).unwrap();
    queue
        .is_doing(running, 1, None, Some("cargo test".into()), 4)
        .unwrap();
    drop(queue);

    let mut queue = open(folder.path());
    assert_eq!(queue.task_of_chat("zed", "one").unwrap().id, writing);
    assert_eq!(
        queue.task(running).unwrap().state,
        State::NeedsInput(Problem::Interrupted {
            command: "cargo test".into()
        })
    );
    let claims = queue.start(6).unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].task.chat, Some(chat));
    assert!(claims[0].message.contains("already done"));

    queue.run_command_again(running, true, 7).unwrap();
    assert!(queue.run_command_again(running, true, 8).is_err());
    let claims = queue.start(9).unwrap();
    assert!(claims[0].message.contains("Run it again"));
}

#[test]
fn test_the_first_message_is_not_lost_when_zed_closes_before_it_is_sent() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    queue.add(task("one"), 1).unwrap();
    started(&mut queue, 2);
    drop(queue);
    let mut queue = open(folder.path());
    assert_eq!(queue.start(3).unwrap()[0].message, "Do one");
}

#[test]
fn test_the_coordinator_hears_results_once_and_a_failure_stops_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let request = Some(Uuid::new_v4());
    let add = |queue: &mut Queue, title: &str, now| {
        let mut new = task(title);
        new.request = request;
        queue.add(new, now).unwrap()
    };
    let first = add(&mut queue, "one", 1);
    let second = add(&mut queue, "two", 2);
    started(&mut queue, 3);
    queue
        .needs(first, 1, Problem::Failed("no answer".into()), 4)
        .unwrap();
    assert!(queue.take_reports(5).unwrap().is_empty());
    assert!(queue.task(second).unwrap().is_working());
    finish(&mut queue, second, Vec::new(), 6);

    let reports = queue.take_reports(7).unwrap();
    assert_eq!(reports.len(), 1);
    let titles: Vec<&str> = reports[0]
        .tasks
        .iter()
        .map(|task| task.title.as_str())
        .collect();
    assert_eq!(titles, ["one", "two"]);
    assert_eq!(queue.task(second).unwrap().changed, 6);
    assert!(queue.take_reports(8).unwrap().is_empty());
}

#[test]
fn test_usage_counts_tasks_and_tokens_of_each_model() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let first = queue.add(task("one"), 1).unwrap();
    started(&mut queue, 2);
    let tokens = Tokens {
        input: 2_000_000,
        output: 1_000_000,
        ..Default::default()
    };
    queue.add_usage(&qwen(), tokens, 3).unwrap();
    queue.add_usage(&claude(), tokens, 50).unwrap();
    finish(&mut queue, first, vec![file("a.rs")], 4);

    let report = queue.usage(0..10).unwrap();
    assert_eq!(report.tasks(), 1);
    assert_eq!(report.models.len(), 1);
    let local = report.local();
    assert_eq!((local.tasks, local.tokens), (1, tokens));
    let price = ApiPrice {
        model: claude(),
        input: 200,
        output: 800,
        cache_read: 20,
        cache_write: 220,
    };
    assert_eq!(price.cost(&local.tokens), 1200);
    assert_eq!(queue.usage(0..100).unwrap().models.len(), 2);
}

#[test]
fn test_long_requests_get_a_short_title() {
    let folder = tempfile::tempdir().unwrap();
    let mut queue = open(folder.path());
    let mut new = task("");
    new.prompt = "Find out why some of the books are missing after an import.\nLook at rows".into();
    let id = queue.add(new, 1).unwrap();
    assert_eq!(
        queue.task(id).unwrap().title,
        "Find out why some of the books are missing after"
    );
}

struct Repository(tempfile::TempDir);

impl Repository {
    fn new() -> Self {
        let repository = Self(tempfile::tempdir().unwrap());
        fs::create_dir(repository.project()).unwrap();
        repository.git(&["init", "--quiet", "--initial-branch", "dev"]);
        repository.git(&["config", "user.name", "Test"]);
        repository.git(&["config", "user.email", "test@example.com"]);
        repository.git(&["config", "core.autocrlf", "false"]);
        repository.write("search.rs", "one\ntwo\nthree\n");
        repository.commit("Start");
        repository
    }

    fn project(&self) -> std::path::PathBuf {
        self.0.path().join("project")
    }

    fn worktrees(&self) -> std::path::PathBuf {
        self.0.path().join("worktrees")
    }

    #[allow(clippy::disallowed_methods, reason = "Tests can wait for Git")]
    fn git(&self, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.project())
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.project().join(path), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.project().join(path)).unwrap()
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", message]);
    }
}

#[test]
fn test_changes_are_merged_after_approve() {
    smol::block_on(async {
        let repository = Repository::new();
        let project = repository.project();
        repository.write("notes.txt", "mine, not committed");
        let worktree = worktree::create(&project, &repository.worktrees(), Uuid::new_v4())
            .await
            .unwrap();
        assert_eq!(worktree.into, "dev");
        assert!(worktree::changed_files(&worktree).await.unwrap().is_empty());

        let folder = Path::new(&worktree.path);
        fs::write(folder.join("search.rs"), "one\nTWO\nthree\n").unwrap();
        fs::write(folder.join("nieuw één.rs"), "new\n").unwrap();
        let files = worktree::changed_files(&worktree).await.unwrap();
        assert_eq!(
            files,
            [
                file("nieuw één.rs"),
                ChangedFile {
                    path: "search.rs".into(),
                    added: 1,
                    removed: 1
                }
            ]
        );
        let changes = worktree::changes(&worktree).await.unwrap();
        assert!(changes.contains("+TWO") && changes.contains("+new"));

        let merged = worktree::approve(&project, &worktree, "Search")
            .await
            .unwrap();
        assert_eq!(merged, Merged::Yes);
        assert_eq!(repository.read("search.rs"), "one\nTWO\nthree\n");
        assert_eq!(repository.read("notes.txt"), "mine, not committed");
        worktree::remove(&project, &worktree).await.unwrap();
        assert!(!folder.exists());
        assert_eq!(
            repository.git(&["branch", "--format=%(refname:short)"]),
            "dev"
        );
    });
}

#[test]
fn test_changes_that_are_too_long_say_so() {
    smol::block_on(async {
        let repository = Repository::new();
        let worktree = worktree::create(
            &repository.project(),
            &repository.worktrees(),
            Uuid::new_v4(),
        )
        .await
        .unwrap();
        let folder = Path::new(&worktree.path);
        fs::write(folder.join("long.txt"), "één line\n".repeat(300_000)).unwrap();
        fs::write(folder.join("short.txt"), "short\n").unwrap();
        let changes = worktree::changes(&worktree).await.unwrap();
        assert!(!changes.contains("short.txt"));
        assert!(changes.ends_with(&format!("+één line\n{}", worktree::NOT_ALL_CHANGES)));
        assert_eq!(worktree::changed_files(&worktree).await.unwrap().len(), 2);
    });
}

#[test]
fn test_work_that_does_not_fit_changes_nothing_until_it_is_fixed() {
    smol::block_on(async {
        let repository = Repository::new();
        let project = repository.project();
        let worktree = worktree::create(&project, &repository.worktrees(), Uuid::new_v4())
            .await
            .unwrap();
        let folder = Path::new(&worktree.path);
        fs::write(folder.join("search.rs"), "one\ntask\nthree\n").unwrap();
        repository.write("search.rs", "one\nperson\nthree\n");
        repository.commit("Change search");
        let before = repository.git(&["rev-parse", "HEAD"]);

        let merged = worktree::approve(&project, &worktree, "Search")
            .await
            .unwrap();
        assert_eq!(merged, Merged::Conflicts(vec!["search.rs".into()]));
        assert_eq!(repository.git(&["rev-parse", "HEAD"]), before);
        assert_eq!(repository.read("search.rs"), "one\nperson\nthree\n");

        worktree::bring_in_target(&worktree, "Search")
            .await
            .unwrap();
        let text = fs::read_to_string(folder.join("search.rs")).unwrap();
        assert!(text.contains("<<<<<<<"));
        let error = worktree::approve(&project, &worktree, "Search")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("still conflicts"));

        fs::write(folder.join("search.rs"), "one\nperson task\nthree\n").unwrap();
        let changes = worktree::changes(&worktree).await.unwrap();
        assert!(changes.contains("-person\n") && changes.contains("+person task\n"));
        let merged = worktree::approve(&project, &worktree, "Search")
            .await
            .unwrap();
        assert_eq!(merged, Merged::Yes);
        assert_eq!(repository.read("search.rs"), "one\nperson task\nthree\n");
    });
}

#[test]
fn test_approve_never_overwrites_work_that_is_not_committed() {
    smol::block_on(async {
        let repository = Repository::new();
        let project = repository.project();
        let worktree = worktree::create(&project, &repository.worktrees(), Uuid::new_v4())
            .await
            .unwrap();
        fs::write(Path::new(&worktree.path).join("search.rs"), "task\n").unwrap();
        repository.write("search.rs", "mine\n");
        let error = worktree::approve(&project, &worktree, "Search")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not committed yet"));
        assert_eq!(repository.read("search.rs"), "mine\n");
    });
}

#[test]
fn test_approve_goes_to_the_branch_where_the_task_started() {
    smol::block_on(async {
        let repository = Repository::new();
        let project = repository.project();
        let worktree = worktree::create(&project, &repository.worktrees(), Uuid::new_v4())
            .await
            .unwrap();
        fs::write(Path::new(&worktree.path).join("new.rs"), "new\n").unwrap();
        repository.git(&["checkout", "--quiet", "-b", "other"]);
        worktree::approve(&project, &worktree, "Search")
            .await
            .unwrap();
        assert!(!project.join("new.rs").exists());
        assert_eq!(repository.git(&["show", "dev:new.rs"]), "new");
        assert_eq!(repository.git(&["status", "--porcelain"]), "");
    });
}

#[test]
fn test_a_project_without_git_says_so() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let error = worktree::create(
            folder.path(),
            &folder.path().join("worktrees"),
            Uuid::new_v4(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Put this project in Git first"));
    });
}

#[test]
fn test_putting_a_project_in_git_lets_tasks_start() {
    smol::block_on(async {
        let repository = Repository(tempfile::tempdir().unwrap());
        let project = repository.project();
        fs::create_dir(&project).unwrap();
        repository.write("main.cpp", "int main() {}\n");
        repository.write(".env", "KEY=<token>\n");
        assert!(!worktree::can_copy(&project).await.unwrap());

        // A repository without a commit is not enough.
        repository.git(&["init", "--quiet"]);
        repository.git(&["config", "user.name", "Test"]);
        repository.git(&["config", "user.email", "test@example.com"]);
        assert!(!worktree::can_copy(&project).await.unwrap());
        let config = repository.read(".git/config");
        fs::remove_dir_all(project.join(".git")).unwrap();

        // Git asks for a name when the person never gave one.
        if worktree::put_in_git(&project).await.is_err() {
            fs::write(project.join(".git/config"), config).unwrap();
            worktree::put_in_git(&project).await.unwrap();
        }
        assert!(worktree::can_copy(&project).await.unwrap());
        assert_eq!(repository.git(&["ls-files"]), ".gitignore\nmain.cpp");
        let first = repository.git(&["rev-parse", "HEAD"]);
        worktree::put_in_git(&project).await.unwrap();
        assert_eq!(repository.git(&["rev-parse", "HEAD"]), first);

        let worktree = worktree::create(&project, &repository.worktrees(), Uuid::new_v4())
            .await
            .unwrap();
        assert!(Path::new(&worktree.path).join("main.cpp").exists());
    });
}

#[test]
fn test_push_never_overwrites_what_someone_else_sent() {
    smol::block_on(async {
        let repository = Repository::new();
        let project = repository.project();
        let server = repository.0.path().join("server.git");
        let server = server.to_str().unwrap();
        repository.git(&["init", "--quiet", "--bare", server]);
        repository.git(&["remote", "add", "origin", server]);

        worktree::push(&project, "dev").await.unwrap();
        let mine = repository.git(&["rev-parse", "dev"]);
        assert_eq!(repository.git(&["rev-parse", "origin/dev"]), mine);

        repository.write("other.txt", "from the other PC\n");
        repository.commit("Other PC");
        worktree::push(&project, "dev").await.unwrap();
        let theirs = repository.git(&["rev-parse", "dev"]);

        repository.git(&["reset", "--quiet", "--hard", &mine]);
        repository.write("mine.txt", "from this PC\n");
        repository.commit("This PC");
        assert!(worktree::push(&project, "dev").await.is_err());
        assert_eq!(
            repository.git(&["--git-dir", server, "rev-parse", "dev"]),
            theirs
        );
    })
}

#[test]
fn test_a_task_goes_on_from_another_copy_of_the_project() {
    smol::block_on(async {
        let here = Repository::new();
        let server = here.0.path().join("server.git");
        let server = server.to_str().unwrap();
        here.git(&["init", "--quiet", "--bare", server]);
        here.git(&["remote", "add", "origin", server]);
        worktree::push(&here.project(), "dev").await.unwrap();

        let there = Repository::new();
        there.git(&["remote", "add", "origin", server]);
        there.git(&["fetch", "--quiet", "origin"]);
        there.git(&["reset", "--quiet", "--hard", "origin/dev"]);

        let id = Uuid::new_v4();
        let worktree = worktree::create(&here.project(), &here.worktrees(), id)
            .await
            .unwrap();
        fs::write(Path::new(&worktree.path).join("new.rs"), "new\n").unwrap();
        worktree::send(&here.project(), &worktree, "Search")
            .await
            .unwrap();

        let received = worktree::receive(&there.project(), &there.worktrees(), id, &worktree)
            .await
            .unwrap();
        assert!(Path::new(&received.path).starts_with(there.worktrees()));
        let files = worktree::changed_files(&received).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "new.rs");

        worktree::forget_sent(&here.project(), &worktree)
            .await
            .unwrap();
        assert_eq!(
            here.git(&["ls-remote", "--heads", "origin", &worktree.branch]),
            ""
        );
        let merged = worktree::approve(&there.project(), &received, "Search")
            .await
            .unwrap();
        assert_eq!(merged, Merged::Yes);
        assert_eq!(there.read("new.rs"), "new\n");
    })
}

#[test]
fn test_a_moved_task_goes_on_with_what_it_was_told() {
    let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut here = open(here.path());
    let mut there = open(there.path());
    let id = here.add(task("Search"), 1).unwrap();
    assert_eq!(started(&mut here, 2), ["Search"]);

    let mut moving = here.to_move(id).unwrap();
    assert_eq!(moving.state, State::Waiting);
    // The chat did not get this message yet.
    assert_eq!(moving.next_message.as_deref(), Some("Do Search"));
    moving.worktree = None;
    there.take(moving.clone()).unwrap();
    there.take(moving).unwrap();
    here.forget(id).unwrap();
    assert!(here.tasks(None).is_empty());
    assert_eq!(there.tasks(None).len(), 1);
    assert_eq!(started(&mut there, 3), ["Search"]);
}
