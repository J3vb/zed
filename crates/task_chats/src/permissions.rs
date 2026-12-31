//! What agents ask for, and the answers when nobody is there.

use std::path::{Component, Path};

use acp_thread::{
    AcpThread, AuthorizationKind, PermissionRequest, PermissionRequestId,
    SelectedPermissionOutcome, ToolCall,
};
use agent_client_protocol::v2::schema as acp;
use agent_settings::May;
use gpui::{App, Context, Entity};
use serde_json::json;

pub fn call_of<'a>(thread: &'a AcpThread, request: &'a PermissionRequest) -> Option<&'a ToolCall> {
    let id = match request.generic_request() {
        None => request.legacy_tool_call_id()?,
        Some(generic) => match generic.subject.as_ref()? {
            acp::RequestPermissionSubject::ToolCall(subject) => &subject.tool_call.tool_call_id,
            _ => return None,
        },
    };
    Some(thread.tool_call(id)?.1)
}

pub fn kinds(
    request: &PermissionRequest,
) -> Vec<(acp::PermissionOptionId, acp::PermissionOptionKind)> {
    if let Some(generic) = request.generic_request() {
        return generic
            .options
            .iter()
            .map(|option| (option.option_id.clone(), option.kind.clone()))
            .collect();
    }
    let Some(options) = request.legacy_options() else {
        return Vec::new();
    };
    [
        acp::PermissionOptionKind::AllowOnce,
        acp::PermissionOptionKind::AllowAlways,
        acp::PermissionOptionKind::RejectOnce,
        acp::PermissionOptionKind::RejectAlways,
    ]
    .into_iter()
    .filter_map(|kind| options.first_option_of_kind(kind))
    .map(|option| (option.option_id.clone(), option.kind.clone()))
    .collect()
}

/// A choice between actions, such as "Save" or "Discard", is not a permission.
pub fn is_permission(request: &PermissionRequest) -> bool {
    request.legacy_kind() != Some(AuthorizationKind::ActionChoice)
}

pub fn select(
    thread: &mut AcpThread,
    id: PermissionRequestId,
    wanted: acp::PermissionOptionKind,
    cx: &mut Context<AcpThread>,
) -> bool {
    let Some(request) = thread.permission_request(id) else {
        return false;
    };
    let is_generic = request.generic_request().is_some();
    let Some((option, kind)) = kinds(request).into_iter().find(|(_, kind)| *kind == wanted) else {
        return false;
    };
    if is_generic {
        thread.select_permission_option(id, option, cx);
    } else {
        thread.authorize_permission_request(id, SelectedPermissionOutcome::new(option, kind), cx);
    }
    true
}

/// Settings of Git, Zed and Claude can run commands, so a file there is never a
/// normal file of the project.
pub fn is_own_file(path: &Path, worktree: &Path) -> bool {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        worktree.join(path)
    };
    let Ok(inside) = path.strip_prefix(worktree) else {
        return false;
    };
    let is_normal = inside.components().all(|part| match part {
        Component::Normal(name) => !matches!(
            name.to_string_lossy().to_lowercase().as_str(),
            ".git" | ".zed" | ".claude"
        ),
        _ => false,
    });
    if !is_normal {
        return false;
    }
    // A link in the project can lead to somewhere else.
    let Some(existing) = path.ancestors().find(|path| path.exists()) else {
        return false;
    };
    match (existing.canonicalize(), worktree.canonicalize()) {
        (Ok(existing), Ok(worktree)) => existing.starts_with(worktree),
        _ => false,
    }
}

/// The tools that Claude gets, in the words of its adapter. This is a list of what is
/// there and not of what is off, so that a new tool of Claude is off too.
pub(crate) fn claude_options(may: May) -> acp::Meta {
    let mut tools = vec!["Read", "Glob", "Grep", "TodoWrite"];
    if may.change_files {
        tools.extend(["Edit", "Write", "NotebookEdit"]);
    }
    if may.run_commands {
        tools.extend(["Bash", "PowerShell"]);
    }
    if may.use_internet {
        tools.extend(["WebFetch", "WebSearch"]);
    }
    acp::Meta::from_iter([(
        "claudeCode".to_string(),
        json!({
            "options": {
                "tools": tools,
                "strictMcpConfig": true,
                "allowDangerouslySkipPermissions": false,
            }
        }),
    )])
}

fn is_allowed(call: &ToolCall, may: May, folder: &Path) -> bool {
    match call.kind() {
        acp::ToolKind::Edit | acp::ToolKind::Move | acp::ToolKind::Delete => {
            may.change_files
                && !call.locations.is_empty()
                && call
                    .locations
                    .iter()
                    .all(|location| is_own_file(&location.path, folder))
        }
        acp::ToolKind::Execute => may.run_commands,
        acp::ToolKind::Fetch => may.use_internet,
        // An agent only asks to read what is not in the project.
        _ => false,
    }
}

/// Answers every question with what the person chose before.
pub(crate) fn answer_unattended(thread: &Entity<AcpThread>, may: May, folder: &Path, cx: &mut App) {
    thread.update(cx, |thread, cx| {
        let answers: Vec<(PermissionRequestId, bool)> = thread
            .pending_permission_requests()
            .map(|request| {
                let is_allowed = is_permission(request)
                    && call_of(thread, request).is_some_and(|call| is_allowed(call, may, folder));
                (request.id, is_allowed)
            })
            .collect();
        for (id, is_allowed) in answers {
            if is_allowed && select(thread, id, acp::PermissionOptionKind::AllowOnce, cx) {
                continue;
            }
            let is_answered = select(thread, id, acp::PermissionOptionKind::RejectOnce, cx)
                || select(thread, id, acp::PermissionOptionKind::RejectAlways, cx);
            if !is_answered {
                log::warn!("an agent asked something that has no \"no\" as an answer");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_files_of_the_worktree_are_own_files() {
        let folder = tempfile::tempdir().unwrap();
        let worktree = folder.path().join("task");
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        let is_own = |path: &str| is_own_file(&worktree.join(path), &worktree);
        assert!(is_own("src/new.rs"));
        assert!(is_own("src/new/deep.rs"));
        assert!(is_own_file(Path::new("src/new.rs"), &worktree));
        assert!(!is_own("../other/file.rs"));
        assert!(!is_own(".git/config"));
        assert!(!is_own("src/.zed/settings.json"));
        assert!(!is_own_file(folder.path(), &worktree));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(folder.path(), worktree.join("link")).unwrap();
            assert!(!is_own("link/secret.txt"));
        }
    }

    #[test]
    fn test_claude_only_gets_the_tools_that_are_on() {
        let tools = |may| {
            let options = serde_json::Value::Object(claude_options(may));
            options["claudeCode"]["options"]["tools"].to_string()
        };
        let read_only = tools(May::default());
        for tool in [
            "Bash",
            "PowerShell",
            "Edit",
            "Write",
            "WebFetch",
            "WebSearch",
        ] {
            assert!(!read_only.contains(&format!("\"{tool}\"")), "{tool}");
        }
        let commands = tools(May {
            run_commands: true,
            ..May::default()
        });
        assert!(commands.contains("Bash") && !commands.contains("Edit"));
    }
}
