//! Reads from the chat of a task what it is doing, and answers its questions.

use std::path::{Component, Path};

use acp_thread::{
    AcpThread, AgentThreadEntry, AssistantMessageChunk, AuthorizationKind, ElicitationStatus,
    PermissionRequest, PermissionRequestId, SelectedPermissionOutcome, ToolCall, ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp;
use gpui::{App, Context, Entity};
use orchestrator::{Permission, Problem, Protected, Settings, TestRun};
use serde::{Deserialize, Serialize};
use util::ResultExt as _;

const MAX_SUMMARY: usize = 240;

/// What the person says to a question of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Deny,
    AlwaysAllow,
    AllowOnce,
}

/// Everything since the last message of the person or the coordinator.
fn newest_entries(thread: &AcpThread) -> impl Iterator<Item = &AgentThreadEntry> {
    thread
        .entries()
        .iter()
        .rev()
        .take_while(|entry| !matches!(entry, AgentThreadEntry::UserMessage(_)))
}

fn newest_calls(thread: &AcpThread) -> impl Iterator<Item = &ToolCall> {
    newest_entries(thread).filter_map(|entry| match entry {
        AgentThreadEntry::ToolCall(call) => Some(call),
        _ => None,
    })
}

pub(crate) fn command_of(call: &ToolCall, cx: &App) -> Option<String> {
    if *call.kind() != acp::ToolKind::Execute {
        return None;
    }
    let from_input = call
        .raw_input
        .as_ref()
        .and_then(|input| input.get("command")?.as_str())
        .map(str::to_string);
    let command = from_input.unwrap_or_else(|| call.label.read(cx).source().to_string());
    let command = command.trim().trim_matches('`').trim();
    (!command.is_empty()).then(|| command.to_string())
}

fn is_test_command(command: &str) -> bool {
    command
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "test" | "tests" | "pytest" | "jest" | "vitest" | "nextest"
            )
        })
}

/// What the task does now, and the command that runs.
pub(crate) fn doing(thread: &AcpThread, cx: &App) -> (Option<String>, Option<String>) {
    let running = newest_calls(thread).find(|call| {
        matches!(
            call.status(),
            ToolCallStatus::InProgress | ToolCallStatus::Pending
        )
    });
    let Some(call) = running else {
        return (Some("thinking".into()), None);
    };
    let command = command_of(call, cx).filter(|_| call.status() == ToolCallStatus::InProgress);
    let doing = match call.kind() {
        acp::ToolKind::Read => "reading files",
        acp::ToolKind::Search => "searching",
        acp::ToolKind::Edit | acp::ToolKind::Move | acp::ToolKind::Delete => "writing code",
        acp::ToolKind::Execute => match command_of(call, cx) {
            Some(command) if is_test_command(&command) => "running tests",
            _ => "running a command",
        },
        acp::ToolKind::Fetch => "reading the web",
        _ => "working",
    };
    (Some(doing.into()), command)
}

/// A question that only the person can answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub title: String,
    /// The command or the files that it is about.
    pub details: String,
    pub can_allow_always: bool,
}

fn call_of<'a>(thread: &'a AcpThread, request: &'a PermissionRequest) -> Option<&'a ToolCall> {
    let id = match request.generic_request() {
        None => request.legacy_tool_call_id()?,
        Some(generic) => match generic.subject.as_ref()? {
            acp::RequestPermissionSubject::ToolCall(subject) => &subject.tool_call.tool_call_id,
            _ => return None,
        },
    };
    Some(thread.tool_call(id)?.1)
}

fn kinds(request: &PermissionRequest) -> Vec<(acp::PermissionOptionId, acp::PermissionOptionKind)> {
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
fn is_permission(request: &PermissionRequest) -> bool {
    request.legacy_kind() != Some(AuthorizationKind::ActionChoice)
}

fn first_request(thread: &AcpThread) -> Option<&PermissionRequest> {
    thread
        .pending_permission_requests()
        .find(|request| is_permission(request))
}

pub(crate) fn question(thread: &AcpThread, cx: &App) -> Option<Question> {
    let request = first_request(thread)?;
    let call = call_of(thread, request);
    let details = call
        .map(|call| {
            command_of(call, cx).unwrap_or_else(|| call.label.read(cx).source().to_string())
        })
        .unwrap_or_default();
    let title = match call.map(|call| call.kind()) {
        Some(acp::ToolKind::Execute) if is_test_command(&details) => "Can I run the tests?",
        Some(acp::ToolKind::Execute) => "Can I run this command?",
        Some(acp::ToolKind::Delete) => "Can I delete this?",
        Some(acp::ToolKind::Edit | acp::ToolKind::Move) => "Can I change this?",
        Some(acp::ToolKind::Read | acp::ToolKind::Search) => "Can I read this?",
        Some(acp::ToolKind::Fetch) => "Can I get this from the web?",
        _ => "Can I do this?",
    };
    Some(Question {
        title: title.into(),
        details,
        can_allow_always: kinds(request)
            .iter()
            .any(|(_, kind)| *kind == acp::PermissionOptionKind::AllowAlways),
    })
}

/// Why the task waits, when it does.
pub(crate) fn problem(thread: &AcpThread, cx: &App) -> Option<Problem> {
    if let Some(question) = question(thread, cx) {
        let wants = match question.title.as_str() {
            "Can I run the tests?" => "wants to run the tests",
            "Can I run this command?" => "wants to run a command",
            "Can I delete this?" => "wants to delete files",
            "Can I change this?" => "wants to change files",
            "Can I read this?" => "wants to read files",
            "Can I get this from the web?" => "wants to use the web",
            _ => "asks for permission",
        };
        return Some(Problem::Permission(wants.into()));
    }
    let has_question = thread.pending_permission_requests().next().is_some()
        || newest_entries(thread).any(|entry| {
            let AgentThreadEntry::Elicitation(id) = entry else {
                return false;
            };
            thread.elicitation(id).is_some_and(|(_, elicitation)| {
                matches!(elicitation.status, ElicitationStatus::Pending { .. })
            })
        });
    has_question.then(|| Problem::Question("has a question".into()))
}

fn select(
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

/// Returns whether this question was still open and has this answer. Another one can
/// have taken its place since the person saw it.
pub(crate) fn answer(
    thread: &Entity<AcpThread>,
    answer: Answer,
    seen: &Question,
    cx: &mut App,
) -> bool {
    thread.update(cx, |thread, cx| {
        if question(thread, cx).as_ref() != Some(seen) {
            return false;
        }
        let Some(id) = first_request(thread).map(|request| request.id) else {
            return false;
        };
        let kinds: &[acp::PermissionOptionKind] = match answer {
            Answer::Deny => &[
                acp::PermissionOptionKind::RejectOnce,
                acp::PermissionOptionKind::RejectAlways,
            ],
            Answer::AlwaysAllow => &[acp::PermissionOptionKind::AllowAlways],
            Answer::AllowOnce => &[acp::PermissionOptionKind::AllowOnce],
        };
        kinds
            .iter()
            .any(|kind| select(thread, id, kind.clone(), cx))
    })
}

/// Answers what the settings of the Coordinator already decide.
pub(crate) fn answer_from_settings(
    thread: &Entity<AcpThread>,
    settings: &Settings,
    worktree: &Path,
    cx: &mut App,
) {
    let answers: Vec<(PermissionRequestId, acp::PermissionOptionKind)> = {
        let thread = thread.read(cx);
        thread
            .pending_permission_requests()
            .filter(|request| is_permission(request))
            .filter_map(|request| {
                let call = call_of(thread, request)?;
                let action = match call.kind() {
                    acp::ToolKind::Read | acp::ToolKind::Search => Protected::ReadFiles,
                    acp::ToolKind::Edit | acp::ToolKind::Move => Protected::EditFiles,
                    acp::ToolKind::Delete => Protected::DeleteFiles,
                    acp::ToolKind::Execute => Protected::RunCommands,
                    _ => return None,
                };
                let is_inside = action == Protected::RunCommands
                    || (!call.locations.is_empty()
                        && call
                            .locations
                            .iter()
                            .all(|location| is_own_file(&location.path, worktree)));
                match settings.permission(action) {
                    Permission::Allow if is_inside => {
                        Some((request.id, acp::PermissionOptionKind::AllowOnce))
                    }
                    Permission::Deny => Some((request.id, acp::PermissionOptionKind::RejectOnce)),
                    _ => None,
                }
            })
            .collect()
    };
    if !answers.is_empty() {
        thread.update(cx, |thread, cx| {
            for (id, kind) in answers {
                select(thread, id, kind, cx);
            }
        });
    }
}

/// Settings of Git and Zed can run commands, so a file there is never a normal
/// file of the project.
fn is_own_file(path: &Path, worktree: &Path) -> bool {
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
            ".git" | ".zed"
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

/// The last line that the agent said.
pub(crate) fn summary(thread: &AcpThread, cx: &App) -> Option<String> {
    let text = last_message(thread, cx)?;
    let line = text
        .lines()
        .map(|line| line.trim().trim_start_matches(['#', '-', '*', ' ']))
        .rfind(|line| !line.is_empty())?;
    let mut line = line.replace("**", "").replace('`', "");
    if line.len() > MAX_SUMMARY {
        line.truncate(line.floor_char_boundary(MAX_SUMMARY));
        line.push('…');
    }
    Some(line)
}

pub(crate) fn last_message(thread: &AcpThread, cx: &App) -> Option<String> {
    newest_entries(thread).find_map(|entry| {
        let AgentThreadEntry::AssistantMessage(message) = entry else {
            return None;
        };
        let text = message
            .chunks
            .iter()
            .filter_map(|chunk| match chunk {
                AssistantMessageChunk::Message { block, .. } => Some(block.to_markdown(cx)),
                AssistantMessageChunk::Thought { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        (!text.trim().is_empty()).then(|| text.trim().to_string())
    })
}

/// The newest test run in the whole chat.
pub(crate) fn test_run(thread: &AcpThread, cx: &App) -> Option<TestRun> {
    thread.entries().iter().rev().find_map(|entry| {
        let AgentThreadEntry::ToolCall(call) = entry else {
            return None;
        };
        if *call.kind() != acp::ToolKind::Execute {
            return None;
        }
        let from_terminal = entry.terminals().find_map(|terminal| {
            let terminal = terminal.read(cx);
            match terminal.output() {
                Some(output) => TestRun::from_output(&output.content),
                None => TestRun::from_output(&terminal.inner().read(cx).get_content()),
            }
        });
        from_terminal.or_else(|| {
            let output = call.raw_output.as_ref()?;
            let text = output
                .as_str()
                .map(str::to_string)
                .or_else(|| serde_json::to_string(output).log_err())?;
            TestRun::from_output(&text.replace("\\n", "\n"))
        })
    })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use acp_thread::{AgentConnection as _, PermissionOptions, StubAgentConnection};
    use agent_client_protocol::v1::schema as acp_v1;
    use gpui::TestAppContext;
    use project::Project;
    use util::path_list::PathList;

    use super::*;

    #[gpui::test]
    async fn test_an_answer_only_goes_to_the_question_that_was_seen(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
        });
        let project = Project::test(fs::FakeFs::new(cx.executor()), [], cx).await;
        let connection = Rc::new(StubAgentConnection::new());
        let starting =
            cx.update(|cx| connection.new_session(project, PathList::new::<&Path>(&[]), cx));
        let thread = starting.await.unwrap();
        let ask = |id: &'static str, title: &'static str, cx: &mut TestAppContext| {
            thread.update(cx, |thread, cx| {
                let option = |id: &'static str, kind| acp::PermissionOption::new(id, id, kind);
                thread
                    .request_tool_call_authorization(
                        acp_v1::ToolCall::new(id, title).into(),
                        PermissionOptions::Flat(vec![
                            option("allow", acp::PermissionOptionKind::AllowOnce),
                            option("deny", acp::PermissionOptionKind::RejectOnce),
                        ]),
                        AuthorizationKind::PermissionGrant,
                        cx,
                    )
                    .unwrap()
            })
        };
        let _first = ask("first", "Read the notes", cx);
        let seen = thread.read_with(cx, question).unwrap();
        assert_eq!(seen.details, "Read the notes");
        let _second = ask("second", "Delete the notes", cx);

        assert!(cx.update(|cx| answer(&thread, Answer::AllowOnce, &seen, cx)));
        let open = thread.read_with(cx, question).unwrap();
        assert_eq!(open.details, "Delete the notes");

        assert!(!cx.update(|cx| answer(&thread, Answer::AllowOnce, &seen, cx)));
        assert_eq!(thread.read_with(cx, question), Some(open.clone()));
        assert!(cx.update(|cx| answer(&thread, Answer::Deny, &open, cx)));
        assert_eq!(thread.read_with(cx, question), None);
    }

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
    fn test_test_commands() {
        assert!(is_test_command("cargo test -p search"));
        assert!(is_test_command("npm run test:unit"));
        assert!(!is_test_command("cat latest.txt"));
    }
}
