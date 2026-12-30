//! Opens projects and chats in the background.

use std::time::Duration;

use acp_thread::AcpThread;
use agent_ui::{AgentPanel, ConversationView};
use anyhow::{Result, anyhow};
use gpui::{AnyWindowHandle, AsyncApp, Entity};
use util::path_list::PathList;
use workspace::{MultiWorkspace, OpenMode, Workspace};

const MAX_OPENING_TIME: Duration = Duration::from_secs(90);

/// Waits until the agent of this chat has started.
pub async fn opened(
    view: &Entity<ConversationView>,
    cx: &mut AsyncApp,
) -> Result<Entity<AcpThread>> {
    let give_up = cx.background_executor().now() + MAX_OPENING_TIME;
    loop {
        let (thread, error) =
            view.read_with(cx, |view, cx| (view.root_thread(cx), view.load_error()));
        if let Some(thread) = thread {
            return Ok(thread);
        }
        if let Some(error) = error {
            return Err(anyhow!("{error}"));
        }
        anyhow::ensure!(
            cx.background_executor().now() < give_up,
            "the agent did not start. It may need to sign in on that PC"
        );
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
}

/// The agent panel of a project. Opens the project behind the one on the screen
/// when it is not open yet.
pub async fn panel_for(
    paths: PathList,
    cx: &mut AsyncApp,
) -> Result<(Entity<AgentPanel>, AnyWindowHandle)> {
    let (workspace, window) = workspace_for(paths, cx).await?;
    // Panels load after the project is there.
    for _ in 0..400 {
        let panel = workspace.read_with(cx, |workspace, cx| workspace.panel::<AgentPanel>(cx));
        if let Some(panel) = panel {
            return Ok((panel, window));
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
    Err(anyhow!("the agent panel did not open"))
}

async fn workspace_for(
    paths: PathList,
    cx: &mut AsyncApp,
) -> Result<(Entity<Workspace>, AnyWindowHandle)> {
    let opening = cx.update(|cx| {
        let windows: Vec<_> = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .collect();
        let mut with_project = None;
        for window in &windows {
            let multi_workspace = window.read(cx)?;
            if let Some(workspace) = multi_workspace.workspace_for_paths(&paths, None, cx) {
                return Ok((None, Some((workspace, (*window).into()))));
            }
            if multi_workspace
                .project_group_keys()
                .iter()
                .any(|key| *key.path_list() == paths)
            {
                with_project = Some(*window);
            }
        }
        let window = with_project.or_else(|| windows.first().copied());
        let app_state = workspace::AppState::global(cx);
        let mode = if window.is_some() {
            OpenMode::Add
        } else {
            OpenMode::NewWindow
        };
        let opening = Workspace::new_local(
            paths.ordered_paths().cloned().collect(),
            app_state,
            window,
            None,
            None,
            mode,
            cx,
        );
        anyhow::Ok((Some(opening), None))
    })?;
    match opening {
        (_, Some(found)) => Ok(found),
        (Some(opening), None) => {
            let opened = opening.await?;
            Ok((opened.workspace, opened.window.into()))
        }
        (None, None) => Err(anyhow!("the project did not open")),
    }
}
