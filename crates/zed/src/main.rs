// Disable command line from opening on release mode
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod command_line;
mod fonts_and_themes;
mod identification;
mod open_requests;
mod restore_windows;
mod restore_workspace;
mod startup_errors;
mod startup_request;
pub(crate) use command_line::*;
use fonts_and_themes::*;
use identification::{IdType, authenticate, installation_id, system_id};
use open_requests::handle_open_request;
use restore_windows::{
    outermost_paths, repository_paths, resolved_paths, restore_errors_message,
    restore_local_windows, show_toast_in_active_workspace,
};
pub(crate) use restore_workspace::*;
use startup_errors::*;
pub(crate) use startup_request::*;

mod app_startup;
mod features;
mod reliability;

#[cfg(all(target_os = "macos", feature = "visual-tests"))]
mod screenshot;
mod watcher_debug;
mod zed;

// Ensure the binary name stays in sync with APP_NAME so that the paths used
// at runtime (data dir, config dir, etc.) match what the binary is called.
const _: () = assert!(
    paths::APP_NAME_LOWERCASE
        .as_bytes()
        .eq_ignore_ascii_case(env!("CARGO_BIN_NAME").as_bytes()),
    "paths::APP_NAME_LOWERCASE must match the binary name. \
     Forks: update APP_NAME in crates/paths/src/paths.rs when renaming the binary.",
);

use anyhow::{Context as _, Result};
use clap::Parser;
use cli::FORCE_CLI_MODE_ENV_VAR_NAME;
use client::{Client, ProxySettings, RefreshLlmTokenListener, UserStore, parse_zed_link};
use collections::HashMap;
use crashes::InitCrashHandler;
use db::kvp::KeyValueStore;
use extension::ExtensionHostProxy;
use fs::{Fs, RealFs};
use futures::{
    FutureExt, StreamExt,
    channel::{mpsc, oneshot},
    future::{self, FusedFuture},
};
use git::GitHostingProviderRegistry;
use gpui::{
    App, AppContext, Application, AsyncApp, QuitMode, Task, TaskExt, UpdateGlobal as _, block_on,
};

use gpui_tokio::Tokio;
use language::LanguageRegistry;
use reqwest_client::ReqwestClient;

use assets::Assets;
use project::{ProjectGroupKey, trusted_worktrees};
use release_channel::{AppCommitSha, AppVersion, ReleaseChannel};
use session::{AppSession, Session};
use settings::{BaseKeymap, Settings, SettingsStore, watch_config_file};
use smol::future::poll_once;
use std::{
    cell::RefCell,
    env,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    process,
    rc::Rc,
    sync::{Arc, LazyLock, OnceLock},
    time::{Duration, Instant},
};
use theme::{ActiveTheme, GlobalTheme, ThemeRegistry};
use theme_settings::load_user_theme;
use util::ResultExt;
use uuid::Uuid;
use workspace::{
    AppState, MultiWorkspace, PathList, SerializedWorkspaceLocation, WorkspaceSettings,
    WorkspaceStore,
};
use zed::{
    OpenListener, OpenRequest, RawOpenRequest, app_menus, build_window_options,
    derive_paths_with_position, edit_prediction_registry, handle_cli_connection,
    handle_cli_request, handle_keymap_file_changes, initialize_workspace,
    open_paths_with_positions,
};

use crate::zed::{CrashHandler, OpenRequestKind, eager_load_active_theme_and_icon_theme};

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn build_application() -> Application {
    let platform = gpui_platform::current_platform(false);
    if std::env::var("ZED_EXPERIMENTAL_A11Y").as_deref() == Ok("1") {
        Application::with_platform(platform)
    } else {
        Application::new_inaccessible(platform)
    }
}

static STARTUP_TIME: OnceLock<Instant> = OnceLock::new();

fn main() -> Result<()> {
    STARTUP_TIME.get_or_init(Instant::now);

    // If this process was re-executed as a Linux sandbox helper, run that mode
    // without returning. Must run before argument parsing: the wrapped command's
    // args are appended verbatim and would otherwise be misinterpreted as Zed's
    // own arguments.
    sandbox::run_sandbox_launcher_if_invoked();
    #[cfg(target_os = "linux")]
    sandbox_linux::run_hidden_entrypoint_if_invoked();

    #[cfg(unix)]
    util::prevent_root_execution();

    let args = Args::parse();

    // `zed --askpass` Makes zed operate in nc/netcat mode for use with askpass
    #[cfg(not(target_os = "windows"))]
    if let Some(socket) = &args.askpass {
        askpass::main(socket);
        return Ok(());
    }

    // `zed --crash-handler` Makes zed operate in minidump crash handler mode
    if let Some(socket) = &args.crash_handler {
        crashes::crash_server(socket.as_path(), paths::logs_dir().clone());
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    if args.record_etw_trace {
        let Some(etw_socket) = args.etw_socket else {
            eprintln!("--etw-socket is required for --record-etw-trace");
            process::exit(1);
        };

        if let Err(error) = etw_tracing::record_etw_trace(args.etw_zed_pid, &etw_socket) {
            eprintln!("ETW trace recording failed: {error:#}");
            process::exit(1);
        }
        return Ok(());
    }

    #[cfg(all(not(debug_assertions), target_os = "windows"))]
    unsafe {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

        if args.foreground {
            AttachConsole(ATTACH_PARENT_PROCESS).log_err();
        }
    }

    // `zed --printenv` Outputs environment variables as JSON to stdout
    if args.printenv {
        util::shell_env::print_env();
        return Ok(());
    }

    if args.dump_all_actions {
        return dump_all_gpui_actions();
    }

    let restart_arguments = if let Some(directory) = args.user_data_dir.as_deref() {
        let directory = paths::set_custom_data_dir(directory);
        vec![
            std::ffi::OsString::from("--user-data-dir"),
            directory.as_os_str().to_owned(),
        ]
    } else {
        Vec::new()
    };

    #[cfg(target_os = "windows")]
    match util::get_zed_cli_path() {
        Ok(path) => askpass::set_askpass_program(path),
        Err(err) => {
            eprintln!("Error: {}", err);
            if std::option_env!("ZED_BUNDLE").is_some() {
                process::exit(1);
            }
        }
    }

    let file_errors = init_paths();
    if !file_errors.is_empty() {
        files_not_created_on_launch(file_errors);
        return Ok(());
    }

    zlog::init();

    if stdout_is_a_pty() {
        zlog::init_output_stdout();
    } else {
        let result = zlog::init_output_file(paths::log_file(), Some(paths::old_log_file()));
        if let Err(err) = result {
            eprintln!("Could not open log file: {}... Defaulting to stdout", err);
            zlog::init_output_stdout();
        };
    }
    ztracing::init();

    #[cfg(unix)]
    util::increase_open_file_limit().log_err();

    let version = option_env!("ZED_BUILD_ID");
    let app_commit_sha =
        option_env!("ZED_COMMIT_SHA").map(|commit_sha| AppCommitSha::new(commit_sha.to_string()));
    let app_version = AppVersion::load(env!("CARGO_PKG_VERSION"), version, app_commit_sha.clone());

    if args.system_specs {
        let system_specs = system_specs::SystemSpecs::new_stateless(
            app_version,
            app_commit_sha,
            *release_channel::RELEASE_CHANNEL,
            client::telemetry::guessed_os_name(),
            client::telemetry::os_version(),
        );
        println!("Zed System Specs (from CLI):\n{}", system_specs);
        return Ok(());
    }

    app_startup::run(args, restart_arguments, app_version, app_commit_sha)
}
