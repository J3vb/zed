use std::{cell::RefCell, rc::Rc, sync::Arc};

use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{App, AsyncApp, SharedString, Task};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentTool, TerminalHandle, ToolCallEventStream, ToolInput};

const DEFAULT_LINES: usize = 50;
const MAX_LINES: usize = 500;

struct Running {
    command: String,
    terminal: Rc<dyn TerminalHandle>,
}

/// The commands of one chat that run while the agent goes on. They stop when this
/// is dropped together with the chat.
#[derive(Clone, Default)]
pub struct BackgroundCommands(Rc<RefCell<Vec<Running>>>);

impl BackgroundCommands {
    /// Returns the number by which the agent knows the command.
    pub(crate) fn add(
        &self,
        command: String,
        terminal: Rc<dyn TerminalHandle>,
        cx: &AsyncApp,
    ) -> Result<usize> {
        terminal.run_in_background(cx)?;
        let mut commands = self.0.borrow_mut();
        commands.push(Running { command, terminal });
        Ok(commands.len())
    }

    fn get(&self, id: usize) -> Option<(String, Rc<dyn TerminalHandle>)> {
        let commands = self.0.borrow();
        let running = commands.get(id.checked_sub(1)?)?;
        Some((running.command.clone(), running.terminal.clone()))
    }
}

/// Looks at a command that you started with `background` in the `terminal` tool, or stops it.
///
/// Stop a command when you do not need it any more, unless the user wants to keep using it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct BackgroundCommandToolInput {
    /// The number that the `terminal` tool gave for the command.
    pub id: usize,
    /// `read` returns the last output and whether it still runs. `stop` ends it.
    pub action: BackgroundAction,
    /// How many of the last lines to return. The default is 50.
    #[serde(default)]
    pub tail_lines: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum BackgroundAction {
    Read,
    Stop,
}

pub struct BackgroundCommandTool {
    commands: BackgroundCommands,
}

impl BackgroundCommandTool {
    pub fn new(commands: BackgroundCommands) -> Self {
        Self { commands }
    }
}

impl AgentTool for BackgroundCommandTool {
    type Input = BackgroundCommandToolInput;
    type Output = String;

    const NAME: &'static str = "background_command";

    fn kind() -> acp_v2::ToolKind {
        acp_v2::ToolKind::Other
    }

    fn allow_in_restricted_mode() -> bool {
        false
    }

    fn initial_title(
        &self,
        input: Result<Self::Input, serde_json::Value>,
        _cx: &mut App,
    ) -> SharedString {
        let Ok(input) = input else {
            return "Background command".into();
        };
        let command = self
            .commands
            .get(input.id)
            .map_or_else(|| "a command".to_string(), |(command, _)| command);
        match input.action {
            BackgroundAction::Read => format!("Read the log of {command}"),
            BackgroundAction::Stop => format!("Stop {command}"),
        }
        .into()
    }

    fn run(
        self: Arc<Self>,
        input: ToolInput<Self::Input>,
        _event_stream: ToolCallEventStream,
        cx: &mut App,
    ) -> Task<Result<Self::Output, Self::Output>> {
        cx.spawn(async move |cx| {
            let input = input.recv().await.map_err(|error| error.to_string())?;
            let (command, terminal) = self.commands.get(input.id).ok_or_else(|| {
                format!(
                    "There is no command with number {}. Commands stop when the chat is closed. \
                     Start it again if you need it.",
                    input.id
                )
            })?;
            let was_running = is_running(&terminal, cx)?;
            if input.action == BackgroundAction::Stop && was_running {
                terminal.kill(cx).map_err(|error| error.to_string())?;
                terminal
                    .wait_for_exit(cx)
                    .map_err(|error| error.to_string())?
                    .await;
            }
            let output = terminal
                .current_output(cx)
                .map_err(|error| error.to_string())?;
            let state = match (input.action, was_running) {
                (BackgroundAction::Read, true) => "still runs".to_string(),
                (BackgroundAction::Stop, true) => "is stopped".to_string(),
                _ if terminal.was_stopped_by_user(cx).unwrap_or(false) => {
                    "was stopped by the user".to_string()
                }
                _ => match output
                    .exit_status
                    .as_ref()
                    .and_then(|status| status.exit_code)
                {
                    Some(code) => format!("ended with exit code {code}"),
                    None => "was stopped".to_string(),
                },
            };
            let lines = input.tail_lines.unwrap_or(DEFAULT_LINES).min(MAX_LINES);
            Ok(format!(
                "`{command}` {state}.\n\n```\n{}\n```",
                last_lines(&output.output, lines)
            ))
        })
    }
}

fn is_running(terminal: &Rc<dyn TerminalHandle>, cx: &AsyncApp) -> Result<bool, String> {
    let output = terminal
        .current_output(cx)
        .map_err(|error| error.to_string())?;
    Ok(output.exit_status.is_none())
}

pub(crate) fn last_lines(output: &str, count: usize) -> String {
    let lines: Vec<&str> = output.trim_end().lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}
