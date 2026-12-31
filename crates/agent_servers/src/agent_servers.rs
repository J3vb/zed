mod acp;
mod custom;

#[cfg(any(test, feature = "test-support"))]
pub mod e2e_tests;

use client::ProxySettings;
use collections::{HashMap, HashSet};
pub use custom::*;
use fs::Fs;
use http_client::read_no_proxy_from_env;
use project::{AgentId, Project, agent_server_store::AgentServerStore};

use acp_thread::AgentConnection;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{App, AppContext, Entity, Global, Task};
use settings::{AgentConfigOptionValue, SettingsStore};
use std::{
    any::Any,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use util::path_list::PathList;

#[cfg(any(test, feature = "test-support"))]
pub use acp::test_support::{
    FakeAcpAgentServer, FakeAcpConnectionHarness, connect_fake_acp_connection,
};
pub use acp::{
    AcpConnection, AcpDebugMessage, AcpDebugMessageContent, AcpDebugMessageDirection,
    AcpV2Connection, DecodedTerminalNotification, DecodedTerminalUpdate,
    GEMINI_TERMINAL_AUTH_METHOD_ID, v2_terminal_client_builder,
};

#[derive(Default)]
struct SessionLimits(HashMap<PathBuf, acp_v2::Meta>);

impl Global for SessionLimits {}

/// From now on, chats that an agent opens in this folder get these limits, in the
/// words of that agent, and no MCP servers. This is for work that nobody watches.
/// Returns the limits before this.
pub fn limit_sessions(
    folder: &Path,
    limits: Option<acp_v2::Meta>,
    cx: &mut App,
) -> Option<acp_v2::Meta> {
    let folder = real_folder(folder);
    let all = &mut cx.default_global::<SessionLimits>().0;
    match limits {
        Some(limits) => all.insert(folder, limits),
        None => all.remove(&folder),
    }
}

/// Zed can open a folder under another path than was asked, and then the limits must
/// still count.
fn real_folder(folder: &Path) -> PathBuf {
    folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf())
}

pub(crate) fn session_limits(work_dirs: &PathList, cx: &App) -> Option<acp_v2::Meta> {
    let limits = &cx.try_global::<SessionLimits>()?.0;
    let folder = work_dirs.ordered_paths().next()?;
    limits.get(&real_folder(folder)).cloned()
}

pub struct AgentServerDelegate {
    store: Entity<AgentServerStore>,
    new_version_available: Option<watch::Sender<Option<String>>>,
    loading_status: Option<watch::Sender<Option<String>>>,
}

impl AgentServerDelegate {
    pub fn new(
        store: Entity<AgentServerStore>,
        new_version_tx: Option<watch::Sender<Option<String>>>,
        loading_status_tx: Option<watch::Sender<Option<String>>>,
    ) -> Self {
        Self {
            store,
            new_version_available: new_version_tx,
            loading_status: loading_status_tx,
        }
    }
}

pub trait AgentServer: Send {
    fn logo(&self) -> ui::IconName;
    fn agent_id(&self) -> AgentId;
    fn connect(
        &self,
        delegate: AgentServerDelegate,
        project: Entity<Project>,
        cx: &mut App,
    ) -> Task<Result<Rc<dyn AgentConnection>>>;

    fn into_any(self: Rc<Self>) -> Rc<dyn Any>;

    fn default_mode(&self, _cx: &App) -> Option<acp_v2::SessionConfigValueId> {
        None
    }

    fn set_default_mode(
        &self,
        _mode_id: Option<acp_v2::SessionConfigValueId>,
        _fs: Arc<dyn Fs>,
        _cx: &mut App,
    ) {
    }

    fn default_config_option(&self, _config_id: &str, _cx: &App) -> Option<AgentConfigOptionValue> {
        None
    }

    fn set_default_config_option(
        &self,
        _config_id: &str,
        _value: Option<AgentConfigOptionValue>,
        _fs: Arc<dyn Fs>,
        _cx: &mut App,
    ) {
    }

    fn favorite_config_option_value_ids(
        &self,
        _config_id: &acp_v2::SessionConfigId,
        _cx: &mut App,
    ) -> HashSet<acp_v2::SessionConfigValueId> {
        HashSet::default()
    }

    fn toggle_favorite_config_option_value(
        &self,
        _config_id: acp_v2::SessionConfigId,
        _value_id: acp_v2::SessionConfigValueId,
        _should_be_favorite: bool,
        _fs: Arc<dyn Fs>,
        _cx: &App,
    ) {
    }
}

impl dyn AgentServer {
    pub fn downcast<T: 'static + AgentServer + Sized>(self: Rc<Self>) -> Option<Rc<T>> {
        self.into_any().downcast().ok()
    }
}

/// Load the default proxy environment variables to pass through to the agent
pub fn load_proxy_env(cx: &mut App) -> HashMap<String, String> {
    let proxy_url = cx
        .read_global(|settings: &SettingsStore, _| settings.get::<ProxySettings>(None).proxy_url());
    let mut env = HashMap::default();

    if let Some(proxy_url) = &proxy_url {
        let env_var = if proxy_url.scheme() == "https" {
            "HTTPS_PROXY"
        } else {
            "HTTP_PROXY"
        };
        env.insert(env_var.to_owned(), proxy_url.to_string());
    }

    if let Some(no_proxy) = read_no_proxy_from_env() {
        env.insert("NO_PROXY".to_owned(), no_proxy);
    } else if proxy_url.is_some() {
        // We sometimes need local MCP servers that we don't want to proxy
        env.insert("NO_PROXY".to_owned(), "localhost,127.0.0.1".to_owned());
    }

    env
}

#[cfg(all(test, unix))]
mod limit_tests {
    use super::*;

    #[gpui::test]
    fn test_limits_count_for_every_path_of_a_folder(cx: &mut App) {
        let place = tempfile::tempdir().unwrap();
        let (folder, link) = (place.path().join("copy"), place.path().join("link"));
        std::fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        limit_sessions(&link, Some(acp_v2::Meta::new()), cx);
        for path in [&folder, &link] {
            assert!(session_limits(&PathList::new(&[path]), cx).is_some());
        }
        assert!(session_limits(&PathList::new(&[place.path()]), cx).is_none());
        limit_sessions(&folder, None, cx);
        assert!(session_limits(&PathList::new(&[&link]), cx).is_none());
    }
}
