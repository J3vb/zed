use crate::{git::Git, *};
use futures::{StreamExt as _, channel::mpsc};
use http_client::{FakeHttpClient, Response};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tempfile::TempDir;

fn fake_key() -> String {
    ["wK7pQz", "93nVbT", "55xRmLc8"].concat()
}

fn write(folder: &Path, file: &str, content: &str) {
    let path = folder.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn options(path: &Path) -> RunOptions {
    RunOptions {
        path: path.to_path_buf(),
        fallback_branch: "main".into(),
        left_out_files: BTreeSet::new(),
        kept_folders: HashSet::new(),
        allowances: HashSet::new(),
        account: Some(Account::for_test("someone")),
        target: None,
    }
}

async fn run_quietly(options: RunOptions) -> Result<Outcome, Failure> {
    let (sender, _receiver) = mpsc::unbounded();
    run(options, sender).await
}

async fn files_in_git(path: &Path) -> Vec<String> {
    Git::new(path)
        .list(&["ls-tree", "-r", "-z", "--name-only", "HEAD"])
        .await
        .unwrap()
}

/// A folder in the place of github.com, with an empty project in it.
async fn fake_github(project: &str) -> (TempDir, String) {
    let github = tempfile::tempdir().unwrap();
    let remote = github.path().join("someone").join(format!("{project}.git"));
    std::fs::create_dir_all(&remote).unwrap();
    Git::new(&remote)
        .run(&["init", "-q", "--bare", "."])
        .await
        .unwrap();
    let address = format!(
        "file:///{}",
        github
            .path()
            .to_str()
            .unwrap()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    (github, address)
}

#[test]
fn test_first_version_leaves_out_what_does_not_belong() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        write(path, "src/main.ts", "let a = 1;\n");
        write(path, "package.json", "{}\n");
        write(path, "dist/main.js", "a\n");
        write(path, "node_modules/b/index.js", "b\n");
        write(path, ".env", "SOMETHING=1\n");
        write(path, "notes/ignored.log", "c\n");
        write(path, ".gitignore", "*.log");
        write(path, "library/file.txt", "d\n");
        let library = path.join("library");
        Git::new(&library).run(&["init", "-q", "."]).await.unwrap();

        let check = check_folder(path.to_path_buf(), HashSet::new())
            .await
            .unwrap();
        assert_eq!(check.files, [".gitignore", "package.json", "src/main.ts"]);
        assert!(!path.join(".git").exists());
        let problems = check
            .problems
            .iter()
            .map(|problem| problem.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(problems, [".env", "library"]);

        let outcome = run_quietly(options(path)).await.unwrap();
        assert_eq!(outcome.url, None);
        assert_eq!(
            files_in_git(path).await,
            [".gitignore", "package.json", "src/main.ts"]
        );
        assert_eq!(unsaved_changes(path.to_path_buf()).await.unwrap(), 0);
        let ignored = std::fs::read_to_string(path.join(".gitignore")).unwrap();
        assert_eq!(ignored, "*.log\nnode_modules/\n/dist/\n/.env\n/library\n");

        // A second run has nothing left to do.
        run_quietly(options(path)).await.unwrap();
        assert_eq!(
            project_state(path.to_path_buf()).await.unwrap(),
            ProjectState::OnlyLocal {
                branch: Some(outcome.branch),
                has_commits: true
            }
        );
    });
}

#[test]
fn test_possible_key_stops_until_there_is_a_choice() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        write(path, "readme.md", "hello\n");
        write(
            path,
            "a.ts",
            &format!("const apiKey = \"{}\";\n", fake_key()),
        );

        let result = run_quietly(options(path)).await;
        assert!(matches!(result, Err(Failure::CheckAgain)));
        assert!(!path.join(".git").exists());

        let mut left_out = options(path);
        left_out.left_out_files.insert("a.ts".into());
        run_quietly(left_out).await.unwrap();
        assert_eq!(files_in_git(path).await, [".gitignore", "readme.md"]);
    });
}

#[test]
fn test_files_staged_by_hand_are_left_out_too() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        write(path, "readme.md", "hello\n");
        write(path, ".env", "SOMETHING=1\n");
        let git = Git::new(path);
        git.run(&["init", "-q", "."]).await.unwrap();
        git.run(&["add", "-A"]).await.unwrap();

        run_quietly(options(path)).await.unwrap();
        assert_eq!(files_in_git(path).await, [".gitignore", "readme.md"]);
        assert!(path.join(".env").exists());
    });
}

#[test]
fn test_put_on_github_and_try_again() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        write(path, "readme.md", "hello\n");
        let (github_folder, address) = fake_github("garden").await;
        let remote = github_folder.path().join("someone/garden.git");
        let hidden = github_folder.path().join("offline");
        std::fs::rename(&remote, &hidden).unwrap();

        let created = Arc::new(AtomicUsize::new(0));
        let http_client = FakeHttpClient::create({
            let created = created.clone();
            move |request| {
                let created = created.clone();
                async move {
                    assert_eq!(request.uri().path(), "/user/repos");
                    created.fetch_add(1, Ordering::SeqCst);
                    Ok(Response::builder().status(201).body("{}".into()).unwrap())
                }
            }
        });
        let mut options = options(path);
        let mut target = Target {
            github: GitHub::for_test(http_client, address),
            account: Account::for_test("someone"),
            name: "garden".into(),
            private: true,
            exists: false,
        };
        options.target = Some(target.clone());

        let (sender, receiver) = mpsc::unbounded();
        let result = run(options.clone(), sender).await;
        assert!(matches!(result, Err(Failure::Error(_))));
        let progress = receiver.collect::<Vec<_>>().await;
        let made = Progress::Finished(Step::MakeProject, "someone/garden".into());
        assert!(progress.contains(&made), "{result:?} {progress:?}");
        assert!(matches!(
            project_state(path.to_path_buf()).await.unwrap(),
            ProjectState::OnlyLocal { .. }
        ));

        std::fs::rename(&hidden, &remote).unwrap();
        target.exists = true;
        options.target = Some(target);
        let outcome = run_quietly(options).await.unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 1);

        let git = Git::new(path);
        let sent = Git::new(&remote)
            .read(&["rev-parse", &outcome.branch])
            .await
            .unwrap();
        assert!(sent.is_some());
        assert_eq!(git.read(&["rev-parse", "HEAD"]).await.unwrap(), sent);
        assert_eq!(git.read(&["rev-parse", "@{u}"]).await.unwrap(), sent);
    });
}

#[test]
fn test_history_with_a_key_is_not_sent() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        write(path, "readme.md", "hello\n");
        run_quietly(options(path)).await.unwrap();
        let git = Git::new(path);
        let commit = async |message| {
            git.run(&["add", "-A"]).await.unwrap();
            git.run(&["commit", "-q", "-m", message]).await.unwrap();
        };
        write(
            path,
            "a.ts",
            &format!("const apiKey = \"{}\";\n", fake_key()),
        );
        commit("add").await;
        write(path, "a.ts", "const apiKey = load();\n");
        commit("remove").await;

        let http_client = FakeHttpClient::create(|_| async { panic!("nothing may be made") });
        let mut options = options(path);
        options.target = Some(Target {
            github: GitHub::for_test(http_client, "file:///nowhere".into()),
            account: Account::for_test("someone"),
            name: "garden".into(),
            private: true,
            exists: false,
        });
        let result = run_quietly(options.clone()).await;
        assert!(matches!(result, Err(Failure::CheckAgain)));

        let problems = check_history(path.to_path_buf(), "HEAD".into())
            .await
            .unwrap();
        assert_eq!(problems.len(), 1);
        assert!(matches!(
            problems[0].kind,
            ProblemKind::PossibleSecret { line: 1, .. }
        ));
    });
}

#[test]
fn test_allowed_secret_file_is_checked_again_after_a_change() {
    smol::block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        write(path, "readme.md", "hello\n");
        run_quietly(options(path)).await.unwrap();
        let git = Git::new(path);
        let commit = async |content| {
            write(path, ".env", content);
            git.run(&["add", "-A", "-f"]).await.unwrap();
            git.run(&["commit", "-q", "-m", "change"]).await.unwrap();
        };
        let allowances = async || {
            check_history(path.to_path_buf(), "HEAD".into())
                .await
                .unwrap()
                .iter()
                .filter_map(|problem| problem.allowance().cloned())
                .collect::<Vec<_>>()
        };
        commit("PORT=1\n").await;
        commit("PORT=2\n").await;
        let allowed = allowances().await;
        assert_eq!(allowed.len(), 1);

        write(path, "readme.md", "hello again\n");
        commit("PORT=2\n").await;
        assert_eq!(allowances().await, allowed);

        commit(&format!("TOKEN={}\n", fake_key())).await;
        let after_change = allowances().await;
        assert_eq!(after_change.len(), 1);
        assert_ne!(after_change, allowed);

        let http_client = FakeHttpClient::create(|_| async { panic!("nothing may be made") });
        let mut options = options(path);
        options.allowances = allowed.into_iter().collect();
        options.target = Some(Target {
            github: GitHub::for_test(http_client, "file:///nowhere".into()),
            account: Account::for_test("someone"),
            name: "garden".into(),
            private: true,
            exists: false,
        });
        assert!(matches!(
            run_quietly(options).await,
            Err(Failure::CheckAgain)
        ));
    });
}

#[test]
fn test_look_up_name() {
    smol::block_on(async {
        let http_client = FakeHttpClient::create(|request| async move {
            let (status, body) = match request.uri().path() {
                "/repos/someone/empty" | "/repos/someone/full" => (200, r#"{"private":true}"#),
                "/repos/someone/empty/commits" => (409, "{}"),
                "/repos/someone/full/commits" => (200, "[]"),
                "/repos/someone/renamed" => (301, "{}"),
                "/repos/someone/broken" => (500, r#"{"message":"Try later"}"#),
                _ => (404, "{}"),
            };
            Ok(Response::builder()
                .status(status)
                .body(body.into())
                .unwrap())
        });
        let github = GitHub::new(http_client);
        let account = Account::for_test("someone");
        let look_up = async |name| github.look_up(&account, name).await;
        assert_eq!(look_up("new").await.unwrap(), NameOnGitHub::Free);
        assert_eq!(look_up("renamed").await.unwrap(), NameOnGitHub::Free);
        assert_eq!(look_up("full").await.unwrap(), NameOnGitHub::HasFiles);
        assert_eq!(
            look_up("empty").await.unwrap(),
            NameOnGitHub::Empty { private: true }
        );
        let error = look_up("broken").await.unwrap_err();
        assert_eq!(error.to_string(), "GitHub says: Try later");
    });
}

#[test]
fn test_names() {
    assert_eq!(
        name_for_folder(Path::new("/a/Garden planner!")),
        "Garden-planner"
    );
    assert_eq!(name_for_folder(Path::new("/a/TF2_Private")), "TF2_Private");
    assert!(name_problem("TF2_Private").is_none());
    for name in ["", "a b", "..", "x.git", &"a".repeat(101)] {
        assert!(name_problem(name).is_some(), "{name}");
    }
}
