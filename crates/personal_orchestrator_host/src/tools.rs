use std::{path::Path, sync::Arc};

use agent_ui::LocalAgentsPage;
use anyhow::{Context as _, Result, ensure};
use futures::future::LocalBoxFuture;
use gpui::{App, AppContext as _, AsyncApp, WeakEntity};
use personal_network::{Phase, Query, Response};
use personal_orchestrator::{Model, Tool, ToolCall, ToolExecutor, ToolResult};
use util::rel_path::RelPath;

use crate::{Host, Source, files};

#[cfg(feature = "test-support")]
struct TestProvider(Arc<dyn language_model::LanguageModelProvider>);

#[cfg(feature = "test-support")]
impl gpui::Global for TestProvider {}

#[cfg(feature = "test-support")]
impl Host {
    pub fn test_model(
        cx: &mut App,
    ) -> Arc<language_model::fake_provider::FakeLanguageModelProvider> {
        let provider = Arc::new(
            language_model::fake_provider::FakeLanguageModelProvider::new(
                personal_orchestrator::LOCAL_PROVIDER,
                "Isolated model".to_string().into(),
            ),
        );
        language_model::LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx)
        });
        cx.set_global(TestProvider(provider.clone()));
        provider
    }
}

pub(crate) struct Executor {
    pub source: Option<Source>,
    pub host: WeakEntity<Host>,
}

impl ToolExecutor for Executor {
    fn check_project(&self, cx: &mut App) -> Result<()> {
        self.source.as_ref().context("Project is closed")?.check(cx)
    }

    fn check_local<'a>(&'a self, _: &'a Model, cx: &'a AsyncApp) -> LocalBoxFuture<'a, Result<()>> {
        Box::pin(async move {
            #[cfg(feature = "test-support")]
            if cx.update(|cx| {
                cx.try_global::<TestProvider>().is_some_and(|test| {
                    language_model::LanguageModelRegistry::read_global(cx)
                        .provider(&personal_orchestrator::LOCAL_PROVIDER)
                        .is_some_and(|current| Arc::ptr_eq(&test.0, &current))
                })
            }) {
                return cx.update(|cx| self.check_project(cx));
            }
            cx.update(LocalAgentsPage::preflight_personal_server)
                .await?;
            cx.update(|cx| self.check_project(cx))
        })
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall<'a>,
        cx: &'a AsyncApp,
    ) -> LocalBoxFuture<'a, ToolResult> {
        Box::pin(async move {
            match self.run(call, cx).await {
                Ok(result) => result,
                Err(error) => ToolResult::Failed(error.to_string()),
            }
        })
    }
}

impl Executor {
    async fn run(&self, call: ToolCall<'_>, cx: &AsyncApp) -> Result<ToolResult> {
        let source = self.source.as_ref().context("Project unavailable")?;
        cx.update(|cx| source.check(cx))?;
        ensure!(call.project == source.share.id, "The project changed");
        match call.tool {
            Tool::ListFiles { search } => {
                let query = Query::Files {
                    search: search.clone(),
                };
                let response = cx
                    .update(|cx| source.files.update(cx, |files, cx| files.query(query, cx)))
                    .await;
                cx.update(|cx| source.check(cx))?;
                match response {
                    Response::Entries(entries) => Ok(ToolResult::Success(files::listing(entries))),
                    Response::Error(problem) => Err(problem.into()),
                    _ => anyhow::bail!("Could not list project files"),
                }
            }
            Tool::RunCommand { command } => {
                let cx = &mut cx.clone();
                let tree = call.checkout.context("A task worktree is required")?;
                let id = call.attempt;
                let files = source.files.clone();
                let wait = files.update(cx, |files, cx| {
                    files.start_worktree_terminal(
                        id,
                        command.clone(),
                        Arc::<Path>::from(tree.path.as_path()),
                        source.share.rights,
                        cx,
                    )?;
                    Ok::<_, anyhow::Error>(files.wait_terminal(id, cx))
                })?;
                let registered = self.host.update(cx, |state, _| {
                    state.terminals.insert(id, files.clone());
                });
                if registered.is_err() {
                    files.update(cx, |files, cx| files.stop_terminal(id, cx))?;
                    return Ok(ToolResult::Unknown);
                }
                let progress = wait.await;
                files.update(cx, |files, _| files.release_finished(id));
                if self
                    .host
                    .update(cx, |state, _| state.terminals.remove(&id))
                    .is_err()
                {
                    return Ok(ToolResult::Unknown);
                }
                let message = bounded(&progress.text);
                Ok(match progress.phase {
                    Phase::Complete => ToolResult::Success(format!("Command succeeded. {message}")),
                    Phase::Failed => ToolResult::Success(format!("Command failed. {message}")),
                    _ => ToolResult::Unknown,
                })
            }
            Tool::ReadFile { path } | Tool::WriteFile { path, .. } | Tool::DeleteFile { path } => {
                let writing = !matches!(call.tool, Tool::ReadFile { .. });
                let isolated = call.checkout.is_some();
                ensure!(!writing || isolated, "An isolated worktree is required");
                cx.update(|cx| check_path(source, path, writing, isolated, cx))?;
                let root = call
                    .checkout
                    .map(|tree| tree.path.clone())
                    .unwrap_or_else(|| source.root.clone());
                let tool = call.tool.clone();
                cx.background_spawn(async move { files::perform(&root, &tool) })
                    .await
            }
            Tool::PushToGitHub | Tool::Merge { .. } => {
                let tree = call
                    .checkout
                    .cloned()
                    .context("A task branch is required")?;
                let tool = call.tool.clone();
                cx.background_spawn(async move { files::publish(&tree, &tool).await })
                    .await
            }
            Tool::Remember { .. } => anyhow::bail!("Use the project notebook"),
        }
    }
}

fn bounded(text: &str) -> String {
    let start = text.ceil_char_boundary(text.len().saturating_sub(6000));
    let text = text.get(start..).unwrap_or_default().trim();
    if !second_brain::scan_text(text, Default::default()).is_empty() {
        return "Output hidden because it may contain private information.".to_owned();
    }
    text.replace('\0', "")
}

fn check_path(source: &Source, path: &str, writing: bool, isolated: bool, cx: &App) -> Result<()> {
    let path = RelPath::from_unix_str(path)?;
    let tree = source
        .project
        .read(cx)
        .visible_worktrees(cx)
        .find(|tree| tree.read(cx).abs_path().as_ref() == source.root)
        .context("The project folder is no longer open")?;
    let tree = tree.read(cx);
    let settings = tree.as_local().context("Open a local project")?.settings();
    ensure!(
        !settings.is_path_private(path)
            && !settings.is_path_hidden(path)
            && !settings.is_path_excluded(path)
            && (!writing || !settings.is_path_read_only(path))
            && !tree.path_has_symlink(path),
        "This path is protected by Zed"
    );
    match tree.entry_for_path(path) {
        Some(entry) => ensure!(
            entry.is_file()
                && entry.is_created()
                && !entry.is_private
                && !entry.is_ignored
                && !entry.is_hidden
                && !entry.is_external
                && !entry.is_fifo
                && entry.canonical_path.is_none(),
            "This project file is private or unavailable"
        ),
        None => ensure!(isolated, "Choose an indexed project file"),
    }
    Ok(())
}
