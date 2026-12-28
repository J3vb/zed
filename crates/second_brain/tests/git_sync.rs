#[path = "git_sync/conflict_resolution.rs"]
mod conflict_resolution;
#[path = "git_sync/managed_files.rs"]
mod managed_files;
#[path = "git_sync/synchronization.rs"]
mod synchronization;

use second_brain::{
    CreateNoteRequest, GitSyncConfig, ProjectScope, SearchNotesQuery, SecondBrain,
    SecondBrainConfig, SyncState, SyncStatus, WriteNoteRequest, start_git_sync,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let mut command = util::command::new_command("git");
    command
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    let output = smol::block_on(command.output()).unwrap_or_else(|error| {
        panic!("failed to run git {:?} in {}: {error}", args, dir.display())
    });
    assert!(
        output.status.success(),
        "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

struct TwoPcGitFixture {
    _root: TempDir,
    remote_dir: PathBuf,
    pc_a_dir: PathBuf,
    pc_b_dir: PathBuf,
    pc_a_brain: Arc<SecondBrain>,
    pc_b_brain: Arc<SecondBrain>,
}

impl TwoPcGitFixture {
    fn new() -> Self {
        let root = TempDir::new().expect("create fixture temp dir");
        let remote_dir = root.path().join("remote.git");
        let pc_a_dir = root.path().join("pc-a");
        let pc_b_dir = root.path().join("pc-b");
        let cache_a = root.path().join("cache-a").join("index.sqlite");
        let cache_b = root.path().join("cache-b").join("index.sqlite");

        fs::create_dir_all(&remote_dir).expect("create remote dir");
        run_git(&remote_dir, &["init", "--bare", "-b", "main"]);

        // Clone PC A, configure local test identity, create initial commit on `main`.
        run_git(
            root.path(),
            &[
                "clone",
                remote_dir.to_string_lossy().as_ref(),
                pc_a_dir.to_string_lossy().as_ref(),
            ],
        );
        configure_test_git_user(&pc_a_dir, "PC Alpha", "alpha@example.test");
        run_git(&pc_a_dir, &["checkout", "-B", "main"]);

        fs::create_dir_all(pc_a_dir.join("notes").join("shared").join("notes"))
            .expect("create notes");
        fs::create_dir_all(pc_a_dir.join("_meta")).expect("create _meta");
        fs::write(
            pc_a_dir.join("_meta").join("projects.yaml"),
            "projects:\n  demo:\n    name: Demo Project\n    remotes:\n      - github.com/fictional/demo\n",
        )
        .expect("write projects.yaml");
        fs::write(
            pc_a_dir
                .join("notes")
                .join("shared")
                .join("notes")
                .join("welcome.md"),
            "---\ntitle: Welcome\ntags:\n  - init\n---\n\nInitial shared welcome note.\n",
        )
        .expect("write welcome note");
        run_git(&pc_a_dir, &["add", "notes", "_meta"]);
        run_git(&pc_a_dir, &["commit", "-m", "initial seed"]);
        run_git(&pc_a_dir, &["push", "-u", "origin", "main"]);

        // Clone PC B from the same bare remote.
        run_git(
            root.path(),
            &[
                "clone",
                remote_dir.to_string_lossy().as_ref(),
                pc_b_dir.to_string_lossy().as_ref(),
            ],
        );
        configure_test_git_user(&pc_b_dir, "PC Beta", "beta@example.test");

        let pc_a_brain = Arc::new(
            SecondBrain::open(SecondBrainConfig::new(pc_a_dir.clone()).with_index_path(cache_a))
                .expect("open pc_a brain"),
        );
        let pc_b_brain = Arc::new(
            SecondBrain::open(SecondBrainConfig::new(pc_b_dir.clone()).with_index_path(cache_b))
                .expect("open pc_b brain"),
        );

        Self {
            _root: root,
            remote_dir,
            pc_a_dir,
            pc_b_dir,
            pc_a_brain,
            pc_b_brain,
        }
    }

    fn set_offline(&self, pc_dir: &Path) {
        let unreachable = self._root.path().join("offline-unreachable-remote.git");
        run_git(
            pc_dir,
            &[
                "remote",
                "set-url",
                "origin",
                unreachable.to_string_lossy().as_ref(),
            ],
        );
    }

    fn set_online(&self, pc_dir: &Path) {
        run_git(
            pc_dir,
            &[
                "remote",
                "set-url",
                "origin",
                self.remote_dir.to_string_lossy().as_ref(),
            ],
        );
    }
}

fn configure_test_git_user(repo_dir: &Path, name: &str, email: &str) {
    run_git(repo_dir, &["config", "user.name", name]);
    run_git(repo_dir, &["config", "user.email", email]);
    run_git(repo_dir, &["config", "commit.gpgsign", "false"]);
}

fn fast_sync_config(device_name: &str, initial_fetch: bool) -> GitSyncConfig {
    GitSyncConfig {
        remote_name: "origin".to_string(),
        branch_name: Some("main".to_string()),
        fetch_interval: Duration::from_secs(60),
        commit_debounce: Duration::from_millis(80),
        push_debounce: Duration::from_millis(80),
        initial_fetch,
        device_name: device_name.to_string(),
    }
}

#[path = "git_sync/personal_server.rs"]
mod personal_server;
