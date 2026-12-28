use super::{MultiWorkspace, ui};
use crate::workspace_error::{ErrorAction, ErrorSeverity, WorkspaceError};
use anyhow::{Context as _, Result};
use gpui::{AsyncApp, WindowHandle};
use sqlez::bindable::{Bind, Column, StaticColumnCount};
use sqlez::statement::Statement;
use std::hash::Hash;
use ui::prelude::*;
use util::ResultExt;
use zed_actions::auto_update::Check;
use zed_actions::feedback::FileBugReport;

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Hash,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct WorkspaceId(pub(super) i64);

impl WorkspaceId {
    pub fn from_i64(value: i64) -> Self {
        Self(value)
    }
}

impl StaticColumnCount for WorkspaceId {}

impl Bind for WorkspaceId {
    fn bind(&self, statement: &Statement, start_index: i32) -> Result<i32> {
        self.0.bind(statement, start_index)
    }
}

impl Column for WorkspaceId {
    fn column(statement: &mut Statement, start_index: i32) -> Result<(Self, i32)> {
        i64::column(statement, start_index)
            .map(|(i, next_index)| (Self(i), next_index))
            .with_context(|| format!("Failed to read WorkspaceId at index {start_index}"))
    }
}

impl From<WorkspaceId> for i64 {
    fn from(val: WorkspaceId) -> Self {
        val.0
    }
}

pub(super) fn notify_if_database_failed(window: WindowHandle<MultiWorkspace>, cx: &mut AsyncApp) {
    window
        .update(cx, |multi_workspace, _, cx| {
            let workspace = multi_workspace.workspace().clone();
            workspace.update(cx, |workspace, cx| {
                if let Some(failure) = db::file_db_failure() {
                    workspace.show_error(failure, cx);
                }
            });
        })
        .log_err();
}

impl WorkspaceError for db::FileDbFailure {
    fn primary_message(&self) -> SharedString {
        match self {
            Self::NewerVersion => "A newer version of Zed changed the database.",
            Self::Other => "Failed to load the database file.",
        }
        .into()
    }

    fn secondary_message(&self) -> Option<SharedString> {
        match self {
            Self::NewerVersion => {
                Some("Update Zed to restore your workspace; until then, nothing is saved.".into())
            }
            Self::Other => None,
        }
    }

    fn primary_action(&self) -> ErrorAction {
        match self {
            Self::NewerVersion => ErrorAction::new("Check for Updates", Check),
            Self::Other => {
                ErrorAction::new("File an Issue", FileBugReport).with_icon(IconName::Plus)
            }
        }
    }

    fn severity(&self) -> ErrorSeverity {
        ErrorSeverity::Critical
    }
}
