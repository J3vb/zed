use super::*;

const MAXIMUM_RETRY_JITTER_FRACTION: f64 = 0.1;

pub(crate) fn jitter_retry_delay(delay: Duration) -> Duration {
    let jitter = delay.mul_f64(rand::rng().random_range(0.0..MAXIMUM_RETRY_JITTER_FRACTION));
    delay.checked_add(jitter).unwrap_or(Duration::MAX)
}

#[cfg(test)]
pub(crate) fn maximum_retry_delay_with_jitter(delay: Duration) -> Duration {
    let maximum_jitter = delay.mul_f64(MAXIMUM_RETRY_JITTER_FRACTION);
    delay.checked_add(maximum_jitter).unwrap_or(Duration::MAX)
}

pub(super) type NativeCompletion =
    Shared<oneshot::Receiver<std::result::Result<acp_v2::StopReason, Arc<anyhow::Error>>>>;

#[derive(Clone, Copy)]
pub(super) enum NativeCancellation {
    InterruptedByFollowUp,
    Cancelled,
}

pub(super) struct NativeExecution {
    pub(super) _driver: Task<()>,
    pub(super) message_id: ClientUserMessageId,
    pub(super) retry_action: Option<NativeRetryAction>,
    pub(super) cancellation: Option<oneshot::Sender<NativeCancellation>>,
    pub(super) completion: NativeCompletion,
}

#[derive(Clone)]
pub(super) enum NativeRetryAction {
    Prompt(Vec<acp_v2::ContentBlock>),
    Mcp {
        prompt_name: String,
        server_id: ContextServerId,
        arguments: HashMap<String, String>,
        content: Vec<acp_v2::ContentBlock>,
    },
    Skill {
        skill: Skill,
        content: Vec<acp_v2::ContentBlock>,
    },
    Compact,
}

impl NativeRetryAction {
    pub(super) fn for_prompt(
        content: Vec<acp_v2::ContentBlock>,
        project_state: &ProjectState,
        cx: &App,
    ) -> Self {
        if let Some(parsed_command) = Command::parse(&content) {
            if parsed_command.is_unqualified(COMPACT_COMMAND_NAME) {
                return Self::Compact;
            }

            // Skill scope qualifiers (`/:<name>` and
            // `/<worktree>:<name>`) use a colon separator that can't
            // collide with MCP's `/<server>.<name>` grammar. The popup
            // inserts a qualified form for every skill so picking the
            // global row unambiguously runs the global skill even when
            // a same-named project-local one exists.
            if let Some(scope) = parsed_command.skill_scope
                && let Some(skill) = project_state.skills.iter().find(|skill| {
                    skill.name == parsed_command.prompt_name && skill.source.matches_scope(scope)
                })
            {
                return Self::Skill {
                    skill: skill.clone(),
                    content,
                };
            }

            // MCP prompts and skills both register slash commands. MCP
            // prompts are checked first — if a user has both an MCP prompt
            // and a skill with the same name, the MCP prompt wins (matching
            // the order they appear in the catalog).
            let registry = project_state.context_server_registry.read(cx);
            let explicit_server_id = parsed_command
                .explicit_server_id
                .map(|server_id| ContextServerId(server_id.into()));

            if let Some(prompt) =
                registry.find_prompt(explicit_server_id.as_ref(), parsed_command.prompt_name)
            {
                let arguments = if !parsed_command.arg_value.is_empty()
                    && let Some(arg_name) = prompt
                        .prompt
                        .arguments
                        .as_ref()
                        .and_then(|args| args.first())
                        .map(|arg| arg.name.clone())
                {
                    HashMap::from_iter([(arg_name, parsed_command.arg_value.to_string())])
                } else {
                    Default::default()
                };
                return Self::Mcp {
                    prompt_name: prompt.prompt.name.clone(),
                    server_id: prompt.server_id.clone(),
                    arguments,
                    content,
                };
            }

            // Unqualified skill match (`/skill-name` with no scope
            // prefix and no MCP server prefix). Slash commands work
            // for *all* skills regardless of `disable_model_invocation`
            // — that flag only hides the skill from the model's catalog.
            // The user explicitly typed the name, so they get to invoke
            // it.
            //
            // Inlined rather than calling `apply_skill_overrides` so
            // we don't clone the entire skill list on every prompt
            // (including prompts like `/help` that aren't skills at
            // all). The resolution rule matches the override-applied
            // view: among skills with the matching name, pick the one
            // with the highest source precedence, so the slash command
            // picks the same entry the model sees in its catalog.
            // Ties (e.g. two project-local skills from different
            // worktrees) resolve to the first in iteration order to
            // match `apply_skill_overrides`.
            if parsed_command.explicit_server_id.is_none()
                && parsed_command.skill_scope.is_none()
                && !project_state.skills.is_empty()
            {
                let prompt_name = parsed_command.prompt_name;
                let resolved = project_state
                    .skills
                    .iter()
                    .filter(|skill| skill.name == prompt_name)
                    .reduce(|best, candidate| {
                        if candidate.source.precedence() > best.source.precedence() {
                            candidate
                        } else {
                            best
                        }
                    });
                if let Some(skill) = resolved {
                    return Self::Skill {
                        skill: skill.clone(),
                        content,
                    };
                }
            }
        }
        Self::Prompt(content)
    }
}

impl NativeAgent {
    pub(super) fn mark_execution_history_prepared(
        &mut self,
        session_id: &acp_v2::SessionId,
    ) -> Result<()> {
        let execution = self
            .sessions
            .get_mut(session_id)
            .and_then(|session| session.execution.as_mut())
            .context("Native execution not found")?;
        if !matches!(execution.retry_action, Some(NativeRetryAction::Compact)) {
            execution.retry_action = None;
        }
        Ok(())
    }

    pub(super) fn set_execution_retry_action(
        &mut self,
        session_id: &acp_v2::SessionId,
        retry_action: NativeRetryAction,
    ) -> Result<()> {
        let execution = self
            .sessions
            .get_mut(session_id)
            .and_then(|session| session.execution.as_mut())
            .context("Native execution not found")?;
        execution.retry_action = Some(retry_action);
        Ok(())
    }
}
