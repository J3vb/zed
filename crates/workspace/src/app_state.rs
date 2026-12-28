use super::*;

pub fn init(app_state: Arc<AppState>, cx: &mut App) {
    component::init();
    theme_preview::init(cx);
    toast_layer::init(cx);
    history_manager::init(app_state.fs.clone(), cx);

    cx.on_app_quit(flush_windows_serialization_on_quit).detach();

    cx.on_action(|_: &CloseWindow, cx| Workspace::close_global(cx))
        .on_action(|_: &Reload, cx| reload(cx))
        .on_action(|action: &Open, cx: &mut App| {
            let app_state = AppState::global(cx);
            prompt_and_open_paths(
                app_state,
                PathPromptOptions {
                    files: true,
                    directories: true,
                    multiple: true,
                    prompt: None,
                },
                action.create_new_window.unwrap_or_else(|| {
                    matches!(
                        WorkspaceSettings::get_global(cx).default_open_behavior,
                        DefaultOpenBehavior::NewWindow
                    )
                }),
                cx,
            );
        })
        .on_action(|_: &OpenFiles, cx: &mut App| {
            let directories = cx.can_select_mixed_files_and_dirs();
            let app_state = AppState::global(cx);
            prompt_and_open_paths(
                app_state,
                PathPromptOptions {
                    files: true,
                    directories,
                    multiple: true,
                    prompt: None,
                },
                WorkspaceSettings::get_global(cx).default_open_behavior
                    == DefaultOpenBehavior::NewWindow,
                cx,
            );
        });
}

pub struct AppState {
    pub languages: Arc<LanguageRegistry>,
    pub client: Arc<Client>,
    pub user_store: Entity<UserStore>,
    pub workspace_store: Entity<WorkspaceStore>,
    pub fs: Arc<dyn fs::Fs>,
    pub build_window_options: fn(Option<Uuid>, &mut App) -> WindowOptions,
    pub managed_resources: Entity<ManagedResourceStore>,
    pub session: Entity<AppSession>,
}

struct GlobalAppState(Arc<AppState>);

impl Global for GlobalAppState {}

#[derive(settings::RegisterSetting)]
struct ManagedResourceSettings(ResourcePermissions);

impl Settings for ManagedResourceSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        Self(
            content
                .experimental
                .permissions
                .clone()
                .expect("default resource permissions")
                .into(),
        )
    }
}

impl AppState {
    pub fn create_managed_resources(
        fs: Arc<dyn fs::Fs>,
        cx: &mut App,
    ) -> Entity<ManagedResourceStore> {
        cx.new(|cx: &mut Context<ManagedResourceStore>| {
            cx.subscribe_self(move |_, event: &StateUpdated, cx| {
                let snapshot = event.0.clone().into_content();
                cx.global::<SettingsStore>().update_settings_file(
                    fs.clone(),
                    move |settings, _| {
                        settings.experimental.permissions = Some(snapshot);
                    },
                );
            })
            .detach();
            cx.observe_global::<SettingsStore>(|store, cx| {
                let snapshot = ManagedResourceSettings::get_global(cx).0.clone();
                store.replace_state(snapshot, cx);
            })
            .detach();

            let store = cx.weak_entity();
            ManagedResourceStore::new(
                ManagedResourceSettings::get_global(cx).0.clone(),
                move |request, cx| {
                    notifications::request_resource_approval(request, store.clone(), cx)
                },
            )
        })
    }

    #[track_caller]
    pub fn global(cx: &App) -> Arc<Self> {
        cx.global::<GlobalAppState>().0.clone()
    }
    pub fn try_global(cx: &App) -> Option<Arc<Self>> {
        cx.try_global::<GlobalAppState>()
            .map(|state| state.0.clone())
    }
    pub fn set_global(state: Arc<AppState>, cx: &mut App) {
        cx.set_global(GlobalAppState(state));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test(cx: &mut App) -> Arc<Self> {
        use fs::Fs;
        use session::Session;
        use settings::SettingsStore;

        if !cx.has_global::<SettingsStore>() {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
        }

        let fs = fs::FakeFs::new(cx.background_executor().clone());
        <dyn Fs>::set_global(fs.clone(), cx);
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let clock = Arc::new(clock::FakeSystemClock::new());
        let http_client = http_client::FakeHttpClient::with_404_response();
        let client = Client::new(clock, http_client, cx);
        let session = cx.new(|cx| AppSession::new(Session::test(), cx));
        let user_store = cx.new(|cx| UserStore::new(client.clone(), cx));
        let workspace_store = cx.new(|cx| WorkspaceStore::new(client.clone(), cx));

        theme_settings::init(theme::LoadThemes::JustBase, cx);
        client::init(&client, cx);

        Arc::new(Self {
            client,
            managed_resources: Self::create_managed_resources(fs.clone(), cx),
            fs,
            languages,
            user_store,
            workspace_store,
            build_window_options: |_, _| Default::default(),
            session,
        })
    }
}
