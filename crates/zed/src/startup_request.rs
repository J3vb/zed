use super::*;

const STARTUP_RESTORE_WAIT: Duration = Duration::from_secs(5);

pub(crate) fn open_startup_request(
    request: OpenRequest,
    app_state: Arc<AppState>,
    restore_wait: impl Future<Output = ()> + 'static,
    cx: &mut App,
) -> Task<()> {
    let is_cli_connection = matches!(request.kind, Some(OpenRequestKind::CliConnection(_)));
    if !is_cli_connection && RequestedPaths::of_request(&request).is_none() {
        handle_open_request(request, app_state, cx);
        return Task::ready(());
    }

    cx.spawn(async move |cx| {
        let restore_wait = restore_wait.fuse();
        futures::pin_mut!(restore_wait);
        let Some(mut request) =
            StartupRequest::read(request, &mut restore_wait, &app_state, cx).await
        else {
            return;
        };
        let Some(requested) = cx.update(|cx| request.requested_paths(cx)) else {
            request.open(app_state, cx);
            return;
        };

        let mut requested = cx
            .spawn({
                let fs = app_state.fs.clone();
                let db = cx.update(|cx| workspace::WorkspaceDb::global(cx));
                async move |_| RequestedProject::new(fs.as_ref(), &db, &requested).await
            })
            .fuse();
        let requested = futures::select_biased! {
            requested = requested => Some(requested),
            () = restore_wait => None,
        };
        let Some(requested) = requested else {
            request.open(app_state, cx);
            return;
        };
        let joins_restored_windows = requested.joins_restored_windows;
        let restored_in_time =
            restore_local_windows(&app_state, requested, &mut restore_wait, cx).await;
        if !joins_restored_windows || !restored_in_time {
            request.open_in_new_window();
        }
        request.open(app_state, cx);
    })
}

enum StartupRequest {
    Cli {
        request: cli::CliRequest,
        requests: mpsc::UnboundedReceiver<cli::CliRequest>,
        responses: Box<dyn cli::CliResponseSink>,
    },
    Other(OpenRequest),
}

impl StartupRequest {
    async fn read(
        request: OpenRequest,
        mut restore_wait: &mut (impl FusedFuture<Output = ()> + Unpin),
        app_state: &Arc<AppState>,
        cx: &mut AsyncApp,
    ) -> Option<Self> {
        match request.kind {
            Some(OpenRequestKind::CliConnection((mut requests, responses))) => {
                let request = futures::select_biased! {
                    request = requests.next() => Some(request),
                    () = restore_wait => None,
                };
                let Some(request) = request else {
                    cx.spawn({
                        let app_state = app_state.clone();
                        async move |cx| {
                            handle_cli_connection((requests, responses), app_state, cx).await
                        }
                    })
                    .detach();
                    return None;
                };
                Some(Self::Cli {
                    request: request?,
                    requests,
                    responses,
                })
            }
            _ => Some(Self::Other(request)),
        }
    }

    fn requested_paths(&self, cx: &App) -> Option<RequestedPaths> {
        match self {
            Self::Cli { request, .. } => RequestedPaths::of_cli_request(request, cx),
            Self::Other(request) => RequestedPaths::of_request(request),
        }
    }

    fn open_in_new_window(&mut self) {
        match self {
            Self::Cli {
                request: cli::CliRequest::Open { open_behavior, .. },
                ..
            } => *open_behavior = cli::OpenBehavior::AlwaysNew,
            Self::Cli { .. } => {}
            Self::Other(request) => request.open_behavior = Some(cli::OpenBehavior::AlwaysNew),
        }
    }

    fn open(self, app_state: Arc<AppState>, cx: &mut AsyncApp) {
        match self {
            Self::Cli {
                request,
                requests,
                responses,
            } => cx
                .spawn(async move |cx| {
                    handle_cli_request(request, requests, responses, app_state, cx).await
                })
                .detach(),
            Self::Other(request) => cx.update(|cx| handle_open_request(request, app_state, cx)),
        }
    }
}

struct RequestedPaths {
    paths: Vec<String>,
    reuses_windows: bool,
}

impl RequestedPaths {
    fn of_request(request: &OpenRequest) -> Option<Self> {
        let opens_local_paths = request.kind.is_none()
            && request.remote_connection.is_none()
            && request.open_channel_notes.is_empty()
            && request.join_channel.is_none()
            && (!request.open_paths.is_empty() || !request.diff_paths.is_empty());
        opens_local_paths.then(|| Self {
            paths: request.open_paths.clone(),
            reuses_windows: !request.open_paths.is_empty()
                && request.diff_paths.is_empty()
                && !request.dev_container
                && matches!(
                    request.open_behavior,
                    None | Some(cli::OpenBehavior::Default | cli::OpenBehavior::ExistingWindow)
                ),
        })
    }

    fn of_cli_request(request: &cli::CliRequest, cx: &App) -> Option<Self> {
        let cli::CliRequest::Open {
            urls,
            paths,
            diff_paths,
            diff_all,
            wait,
            wsl,
            open_behavior,
            dev_container,
            env,
            cwd,
            ..
        } = request
        else {
            return None;
        };
        if *wait {
            return None;
        }
        if !urls.is_empty() {
            let request = OpenRequest::parse(
                RawOpenRequest {
                    urls: urls.clone(),
                    diff_paths: diff_paths.clone(),
                    diff_all: *diff_all,
                    dev_container: *dev_container,
                    wsl: wsl.clone(),
                    open_behavior: Some(*open_behavior),
                },
                cx,
            )
            .ok()?;
            return Self::of_request(&request);
        }
        if paths.is_empty()
            && diff_paths.is_empty()
            && *open_behavior != cli::OpenBehavior::AlwaysNew
        {
            return None;
        }
        let mut requested = paths.clone();
        if paths.is_empty()
            && !diff_paths.is_empty()
            && let Some(cwd) = cwd
        {
            requested.push(cwd.to_string_lossy().into_owned());
        }
        Some(Self {
            paths: requested,
            reuses_windows: !paths.is_empty()
                && diff_paths.is_empty()
                && !dev_container
                && env.is_none()
                && matches!(
                    open_behavior,
                    cli::OpenBehavior::Default | cli::OpenBehavior::ExistingWindow
                ),
        })
    }
}

pub(super) struct RequestedProject {
    pub(super) paths: Vec<PathBuf>,
    pub(super) roots: Vec<PathBuf>,
    pub(super) repositories: PathList,
    pub(super) joins_restored_windows: bool,
}

impl RequestedProject {
    async fn new(fs: &dyn Fs, db: &workspace::WorkspaceDb, requested: &RequestedPaths) -> Self {
        let paths = derive_paths_with_position(fs, &requested.paths)
            .await
            .into_iter()
            .map(|path| path.path)
            .collect::<Vec<_>>();
        let mut joins_restored_windows =
            requested.reuses_windows && !db.has_workspace_for_roots(&paths);
        for path in &paths {
            if fs.is_dir(path).await {
                joins_restored_windows = false;
            }
        }
        let paths = resolved_paths(fs, &paths).await;
        let roots = outermost_paths(&paths);
        let repositories = PathList::new(&repository_paths(fs, &roots).await);
        Self {
            paths,
            roots,
            repositories,
            joins_restored_windows,
        }
    }

    async fn opens(&self, fs: &dyn Fs, roots: &[PathBuf]) -> bool {
        if roots.is_empty() {
            return false;
        }
        let roots = resolved_paths(fs, roots).await;
        let outermost_roots = outermost_paths(&roots);
        if outermost_roots.iter().all(|root| self.paths.contains(root))
            && self.roots.iter().all(|path| outermost_roots.contains(path))
        {
            return true;
        }
        PathList::new(&repository_paths(fs, &roots).await) == self.repositories
    }

    pub(super) async fn window_to_restore(
        &self,
        fs: &dyn Fs,
        mut multi_workspace: workspace::SerializedMultiWorkspace,
    ) -> Option<workspace::SerializedMultiWorkspace> {
        let saved = &multi_workspace.active_workspace;
        if saved.location != SerializedWorkspaceLocation::Local {
            return None;
        }
        if self.opens(fs, saved.paths.paths()).await {
            return None;
        }
        let mut project_groups = Vec::new();
        for group in std::mem::take(&mut multi_workspace.state.project_groups) {
            let key = ProjectGroupKey::from(group.clone());
            if key.host().is_some() || !self.opens(fs, key.path_list().paths()).await {
                project_groups.push(group);
            }
        }
        multi_workspace.state.project_groups = project_groups;
        Some(multi_workspace)
    }
}

pub(super) fn open_initial_windows(
    args: Args,
    app_state: Arc<AppState>,
    open_listener: OpenListener,
    mut open_rx: futures::channel::mpsc::UnboundedReceiver<RawOpenRequest>,
    cx: &mut App,
) {
    let urls: Vec<_> = args
        .paths_or_urls
        .iter()
        .map(|arg| parse_url_arg(arg, cx))
        .collect();

    let (diff_pairs, _) = args.diff.as_chunks::<2>();
    let diff_all_mode = diff_pairs
        .iter()
        .any(|[old, new]| Path::new(old).is_dir() || Path::new(new).is_dir());
    let diff_paths = diff_pairs.to_vec();

    #[cfg(target_os = "windows")]
    let wsl = args.wsl;
    #[cfg(not(target_os = "windows"))]
    let wsl = None;

    if !urls.is_empty() || !diff_paths.is_empty() {
        open_listener.open(RawOpenRequest {
            urls,
            diff_paths,
            wsl,
            diff_all: diff_all_mode,
            dev_container: args.dev_container,
            ..Default::default()
        })
    }

    let (current_session_id, last_session_id) = {
        let session = app_state.session.read(cx);
        (
            session.id().to_owned(),
            session.last_session_id().map(|id| id.to_owned()),
        )
    };

    let initial_request = open_rx
        .try_recv()
        .ok()
        .and_then(|request| OpenRequest::parse(request, cx).log_err());
    let runs_full_restore = initial_request
        .as_ref()
        .is_none_or(|request| request.is_focus_app_only());
    let restore_task = match initial_request {
        Some(request) if request.is_focus_app_only() => cx.spawn({
            let app_state = app_state.clone();
            async move |cx| {
                if let Err(e) = restore_or_create_workspace(app_state, cx).await {
                    fail_to_open_window_async(e, cx)
                }
            }
        }),
        Some(request) => {
            let restore_wait = cx.background_executor().timer(STARTUP_RESTORE_WAIT);
            open_startup_request(request, app_state.clone(), restore_wait, cx)
        }
        None => cx.spawn({
            let app_state = app_state.clone();
            async move |cx| {
                if let Err(e) = restore_or_create_workspace(app_state, cx).await {
                    fail_to_open_window_async(e, cx)
                }
            }
        }),
    };

    let (first_window_tx, first_window_rx) = oneshot::channel::<()>();
    let first_window_tx = Rc::new(RefCell::new(Some(first_window_tx)));
    let _first_window_subscription = cx.observe_new::<MultiWorkspace>(move |_, _, _| {
        if runs_full_restore && let Some(tx) = first_window_tx.borrow_mut().take() {
            tx.send(()).ok();
        }
    });

    let restore_finished = cx.background_spawn(restore_task).shared();

    cx.spawn({
        let db = workspace::WorkspaceDb::global(cx);
        let fs = app_state.fs.clone();
        let restore_finished = restore_finished.clone();
        async move |_cx| {
            restore_finished.await;
            db.garbage_collect_workspaces(
                fs.as_ref(),
                &current_session_id,
                last_session_id.as_deref(),
            )
            .await
        }
    })
    .detach_and_log_err(cx);

    component_preview::init(app_state.clone(), cx);

    cx.spawn(async move |cx| {
        let _first_window_subscription = _first_window_subscription;
        let first_window_placed = first_window_rx.shared();
        while let Some(urls) = open_rx.next().await {
            // On a macOS cold launch, `zed <path>` arrives here after startup already
            // began restoring the session, so wait for a restored window to exist before
            // matching. Otherwise this open sees no windows and spawns a redundant one (#61346).
            futures::select_biased! {
                _ = restore_finished.clone() => {}
                _ = first_window_placed.clone() => {}
            }
            cx.update(|cx| {
                if let Some(request) = OpenRequest::parse(urls, cx).log_err() {
                    handle_open_request(request, app_state.clone(), cx);
                }
            });
        }
    })
    .detach();
}
