//! Shows a thread that runs in another Zed.
//!
//! The Zed that runs the thread describes each entry with [`AcpThread::mirror_entry`].
//! The other one builds the same entries with [`AcpThread::apply_mirror_item`].

use super::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MirrorItem {
    User {
        id: String,
        content: Vec<acp_v2::ContentBlock>,
    },
    Assistant {
        id: String,
        content: Vec<acp_v2::ContentBlock>,
    },
    Thought {
        id: String,
        content: Vec<acp_v2::ContentBlock>,
    },
    Tool(Box<MirrorTool>),
    Terminal(MirrorTerminal),
    Compaction(Box<acp_v2::CompactionUpdate>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MirrorTool {
    id: acp_v2::ToolCallId,
    title: Option<String>,
    has_plain_title: bool,
    name: Option<String>,
    kind: Option<acp_v2::ToolKind>,
    status: ToolCallStatus,
    content: Vec<MirrorToolContent>,
    raw_input: Option<serde_json::Value>,
    raw_output: Option<serde_json::Value>,
    meta: Option<acp_v2::Meta>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum MirrorToolContent {
    Block(acp_v2::ContentBlock),
    Diff {
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
    Patch(Box<acp_v2::Diff>),
    Terminal(acp_v2::TerminalId),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MirrorTerminal {
    id: acp_v2::TerminalId,
    command: Option<String>,
    working_directory: Option<std::path::PathBuf>,
    output: String,
    exit_status: Option<acp_v2::TerminalExitStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MirrorPlan {
    Items(Vec<acp_v2::PlanEntry>),
    Markdown(String),
}

/// Something that the agent asks the person and that is still open.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MirrorQuestion {
    pub id: String,
    kind: MirrorQuestionKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum MirrorQuestionKind {
    Tool {
        tool_call_id: acp_v2::ToolCallId,
        options: PermissionOptions,
        kind: AuthorizationKind,
    },
    Permission(Box<acp_v2::RequestPermissionRequest>),
    Form(Box<acp_v2::CreateElicitationRequest>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum MirrorAnswer {
    Tool {
        option_id: acp_v2::PermissionOptionId,
        option_kind: acp_v2::PermissionOptionKind,
        patterns: Option<Vec<String>>,
    },
    Permission(acp_v2::RequestPermissionOutcome),
    Form(acp_v2::CreateElicitationResponse),
    Cancelled,
}

/// A [`MirrorQuestion`] as it is on this side.
#[derive(Clone, Debug)]
pub enum MirroredQuestion {
    Permission(PermissionRequestId),
    Form(ElicitationEntryId),
}

const MIRROR_PLAN_ID: &str = "mirror";
/// Everything of a long build log would be sent again after each new line.
const MAX_TERMINAL_OUTPUT: usize = 64 * 1024;

pub fn mirrored_user_message_id(entry_index: usize) -> acp_v2::MessageId {
    acp_v2::MessageId::new(format!("mirror-{entry_index}"))
}

fn joined_text(blocks: &[acp_v2::ContentBlock]) -> Vec<acp_v2::ContentBlock> {
    let mut joined: Vec<acp_v2::ContentBlock> = Vec::new();
    for block in blocks {
        if let (Some(acp_v2::ContentBlock::Text(before)), acp_v2::ContentBlock::Text(text)) =
            (joined.last_mut(), block)
        {
            before.text.push_str(&text.text);
        } else {
            joined.push(block.clone());
        }
    }
    joined
}

impl AcpThread {
    pub fn mirror_entry(&self, index: usize, cx: &App) -> Vec<MirrorItem> {
        let Some(entry) = self.entries.get(index) else {
            return Vec::new();
        };
        match entry {
            AgentThreadEntry::UserMessage(message) => vec![MirrorItem::User {
                id: mirrored_user_message_id(index).to_string(),
                content: joined_text(message.content.source_blocks()),
            }],
            AgentThreadEntry::AssistantMessage(message) => message
                .chunks
                .iter()
                .enumerate()
                .map(|(chunk_index, chunk)| {
                    let id = format!("mirror-{index}-{chunk_index}");
                    match chunk {
                        AssistantMessageChunk::Message { block, .. } => MirrorItem::Assistant {
                            id,
                            content: joined_text(block.source_blocks()),
                        },
                        AssistantMessageChunk::Thought { block, .. } => MirrorItem::Thought {
                            id,
                            content: joined_text(block.source_blocks()),
                        },
                    }
                })
                .collect(),
            AgentThreadEntry::SessionMessage(message) => vec![MirrorItem::Assistant {
                id: format!("mirror-{index}"),
                content: joined_text(message.content.source_blocks()),
            }],
            AgentThreadEntry::ToolCall(call) => {
                let mut items: Vec<MirrorItem> = call
                    .terminals()
                    .map(|terminal| MirrorItem::Terminal(mirror_terminal(terminal, cx)))
                    .collect();
                items.push(MirrorItem::Tool(Box::new(call.mirror(cx))));
                items
            }
            AgentThreadEntry::ContextCompaction(compaction) => {
                let mut update = acp_v2::CompactionUpdate::new(compaction.id.0.to_string()).status(
                    match compaction.status {
                        ContextCompactionStatus::Completed => acp_v2::CompactionStatus::Completed,
                        ContextCompactionStatus::Failed => acp_v2::CompactionStatus::Failed,
                        ContextCompactionStatus::Canceled => acp_v2::CompactionStatus::Cancelled,
                        _ => acp_v2::CompactionStatus::InProgress,
                    },
                );
                update.summary =
                    MaybeUndefined::Value(joined_text(compaction.summary.source_blocks()));
                if let Some(error) = &compaction.error {
                    update.error = MaybeUndefined::Value(error.read(cx).source().to_string());
                }
                vec![MirrorItem::Compaction(Box::new(update))]
            }
            // While it is open it is a question, see `mirror_questions`.
            AgentThreadEntry::Elicitation(_) => Vec::new(),
        }
    }

    pub fn apply_mirror_item(&mut self, item: MirrorItem, cx: &mut Context<Self>) -> Result<()> {
        match item {
            MirrorItem::User { id, content } => {
                self.upsert_user_message(acp_v2::UserMessage::new(id).content(content), cx)
            }
            MirrorItem::Assistant { id, content } => {
                self.upsert_assistant_message(acp_v2::AgentMessage::new(id).content(content), cx)
            }
            MirrorItem::Thought { id, content } => {
                self.upsert_thought(acp_v2::AgentThought::new(id).content(content), cx)
            }
            MirrorItem::Tool(tool) => self.apply_mirror_tool(*tool, cx),
            MirrorItem::Terminal(terminal) => {
                // The output is what a terminal shows, so it needs its line starts back.
                let output = terminal.output.replace("\r\n", "\n").replace('\n', "\r\n");
                self.upsert_display_terminal(
                    terminal.id,
                    DisplayTerminalPatch {
                        command: terminal
                            .command
                            .map(MaybeUndefined::Value)
                            .unwrap_or_default(),
                        cwd: terminal
                            .working_directory
                            .map(|path| MaybeUndefined::Value(acp_v2::AbsolutePath::new(path)))
                            .unwrap_or_default(),
                        output: MaybeUndefined::Value(DisplayTerminalOutput {
                            data: output.into_bytes(),
                            meta: None,
                        }),
                        exit_status: terminal
                            .exit_status
                            .map(MaybeUndefined::Value)
                            .unwrap_or_default(),
                        ..Default::default()
                    },
                    cx,
                )
            }
            MirrorItem::Compaction(update) => {
                self.upsert_context_compaction_update(*update, cx);
                Ok(())
            }
        }
    }

    fn apply_mirror_tool(&mut self, tool: MirrorTool, cx: &mut Context<Self>) -> Result<()> {
        let mut content = Vec::with_capacity(tool.content.len());
        for item in tool.content {
            content.push(match item {
                MirrorToolContent::Block(block) => {
                    PreparedToolCallContent::ContentBlock(acp_v2::Content::new(block))
                }
                MirrorToolContent::Diff {
                    path,
                    old_text,
                    new_text,
                } => PreparedToolCallContent::LegacyDiff(
                    acp_v1::Diff::new(path, new_text).old_text(old_text),
                ),
                MirrorToolContent::Patch(diff) => PreparedToolCallContent::DiffPatch(*diff),
                MirrorToolContent::Terminal(id) => PreparedToolCallContent::Terminal {
                    terminal: self.ensure_display_terminal(id, cx),
                    meta: None,
                },
            });
        }
        fn field<T>(value: Option<T>) -> MaybeUndefined<T> {
            value.map_or(MaybeUndefined::Null, MaybeUndefined::Value)
        }
        let patch = ToolCallPatch {
            title: field(tool.title),
            name: field(tool.name),
            kind: field(tool.kind),
            status: MaybeUndefined::Undefined,
            content: MaybeUndefined::Value(ToolContentPatch::Prepared(content)),
            locations: MaybeUndefined::Undefined,
            raw_input: field(tool.raw_input),
            raw_output: field(tool.raw_output),
            capabilities: MaybeUndefined::Undefined,
            meta: ToolMetadataPatch::Protocol(field(tool.meta)),
        };
        let origin = if tool.has_plain_title {
            ToolCallOrigin::AcpV2
        } else {
            ToolCallOrigin::AcpV1
        };
        self.upsert_tool_call_patch(tool.id.clone(), patch, origin, cx)?;
        if let Some((index, call)) = self.tool_call_mut(&tool.id)
            && call.local_status != Some(tool.status)
        {
            call.set_local_status(tool.status);
            cx.emit(AcpThreadEvent::EntryUpdated(index));
        }
        Ok(())
    }

    /// For when entries are gone on the other side, before it sends all of them again.
    pub fn clear_mirror(&mut self, cx: &mut Context<Self>) {
        let count = self.entries.len();
        self.entries.clear();
        self.claimed_entry_count = 0;
        if count > 0 {
            cx.emit(AcpThreadEvent::EntriesRemoved(0..count));
        }
        cx.notify();
    }

    pub fn mirror_plan(&self, cx: &App) -> Option<MirrorPlan> {
        Some(match &self.plan()?.content {
            PlanContent::Items(entries) => {
                MirrorPlan::Items(entries.iter().map(|entry| entry.source.clone()).collect())
            }
            PlanContent::Markdown { markdown, .. } => {
                MirrorPlan::Markdown(markdown.read(cx).source().to_string())
            }
        })
    }

    pub fn apply_mirror_plan(&mut self, plan: Option<MirrorPlan>, cx: &mut Context<Self>) {
        match plan {
            Some(MirrorPlan::Items(entries)) => {
                self.upsert_plan_items(acp_v2::PlanItems::new(MIRROR_PLAN_ID, entries), None, cx)
            }
            Some(MirrorPlan::Markdown(text)) => {
                self.upsert_plan_markdown(acp_v2::PlanMarkdown::new(MIRROR_PLAN_ID, text), None, cx)
            }
            None => self.remove_plan(acp_v2::PlanId::new(MIRROR_PLAN_ID), cx),
        }
    }

    pub fn mirror_questions(&self) -> Vec<MirrorQuestion> {
        let permissions = self.permission_requests.values().map(|request| {
            let kind = match &request.data {
                PermissionRequestData::LegacyTool {
                    tool_call_id,
                    options,
                    kind,
                    ..
                } => MirrorQuestionKind::Tool {
                    tool_call_id: tool_call_id.clone(),
                    options: options.clone(),
                    kind: *kind,
                },
                PermissionRequestData::Generic { request, .. } => {
                    MirrorQuestionKind::Permission(Box::new(request.clone()))
                }
            };
            MirrorQuestion {
                id: request.id.0.to_string(),
                kind,
            }
        });
        let forms = self
            .elicitations
            .elicitations()
            .iter()
            .filter(|form| matches!(form.status, ElicitationStatus::Pending { .. }))
            .map(|form| MirrorQuestion {
                id: form.id.0.to_string(),
                kind: MirrorQuestionKind::Form(Box::new(form.request.clone())),
            });
        permissions.chain(forms).collect()
    }

    pub fn answer_mirror_question(
        &mut self,
        id: &str,
        answer: MirrorAnswer,
        cx: &mut Context<Self>,
    ) {
        let permission = self
            .permission_requests
            .keys()
            .copied()
            .find(|request| request.0.to_string() == id);
        let form = ElicitationEntryId(id.into());
        match (permission, answer) {
            (
                Some(id),
                MirrorAnswer::Tool {
                    option_id,
                    option_kind,
                    patterns,
                },
            ) => {
                let outcome = SelectedPermissionOutcome::new(option_id, option_kind).params(
                    patterns.map(|patterns| SelectedPermissionParams::Terminal { patterns }),
                );
                self.authorize_permission_request(id, outcome, cx);
            }
            (
                Some(id),
                MirrorAnswer::Permission(acp_v2::RequestPermissionOutcome::Selected(selected)),
            ) => self.select_permission_option(id, selected.option_id, cx),
            (Some(id), _) => self.cancel_permission_request(id, cx),
            (None, MirrorAnswer::Form(response)) => {
                self.respond_to_elicitation(&form, response, cx)
            }
            (None, _) => self.cancel_elicitation(&form, cx),
        }
    }

    pub fn ask_mirror_question(
        &mut self,
        question: MirrorQuestion,
        cx: &mut Context<Self>,
    ) -> Result<(MirroredQuestion, Task<MirrorAnswer>)> {
        Ok(match question.kind {
            MirrorQuestionKind::Tool {
                tool_call_id,
                options,
                kind,
            } => {
                let (id, answer) =
                    self.install_tool_call_authorization(tool_call_id, options, kind, cx)?;
                let answer = cx.background_spawn(async move {
                    match answer.await {
                        RequestPermissionOutcome::Selected(selected) => MirrorAnswer::Tool {
                            option_id: selected.option_id,
                            option_kind: selected.option_kind,
                            patterns: selected
                                .params
                                .map(|SelectedPermissionParams::Terminal { patterns }| patterns),
                        },
                        RequestPermissionOutcome::Cancelled
                        | RequestPermissionOutcome::InterruptedByFollowUp => {
                            MirrorAnswer::Cancelled
                        }
                    }
                });
                (MirroredQuestion::Permission(id), answer)
            }
            MirrorQuestionKind::Permission(mut request) => {
                // The tool call itself comes as an entry.
                request.subject = None;
                let (id, answer) = self.request_permission(*request, cx)?;
                let answer =
                    cx.background_spawn(async move { MirrorAnswer::Permission(answer.await) });
                (MirroredQuestion::Permission(id), answer)
            }
            MirrorQuestionKind::Form(request) => {
                let (id, answer) = self
                    .request_elicitation_with_id(*request, cx)
                    .map_err(|error| anyhow!(error.message))?;
                let answer = cx.background_spawn(async move { MirrorAnswer::Form(answer.await) });
                (MirroredQuestion::Form(id), answer)
            }
        })
    }

    /// Closes a question that was answered on the other side.
    pub fn close_mirror_question(&mut self, question: MirroredQuestion, cx: &mut Context<Self>) {
        match question {
            MirroredQuestion::Permission(id) => self.cancel_permission_request(id, cx),
            MirroredQuestion::Form(id) => self.cancel_elicitation(&id, cx),
        }
    }
}

fn mirror_terminal(terminal: &Entity<Terminal>, cx: &App) -> MirrorTerminal {
    let terminal = terminal.read(cx);
    let output = terminal.current_output(cx);
    let label = terminal.command().read(cx).source().to_string();
    let command = label
        .strip_prefix("```\n")
        .and_then(|label| label.strip_suffix("\n```"))
        .map_or(label.clone(), str::to_string);
    let mut text = output.output;
    if text.len() > MAX_TERMINAL_OUTPUT {
        let mut start = text.len() - MAX_TERMINAL_OUTPUT;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text.drain(..start);
    }
    MirrorTerminal {
        id: terminal.id().clone(),
        working_directory: terminal.working_dir().clone(),
        command: Some(command),
        output: text,
        exit_status: output.exit_status,
    }
}

impl ToolCall {
    fn mirror(&self, cx: &App) -> MirrorTool {
        // The other side does not have the thread of a subagent.
        let meta = self.meta.clone().and_then(|mut meta| {
            meta.remove(SUBAGENT_SESSION_INFO_META_KEY);
            (!meta.is_empty()).then_some(meta)
        });
        MirrorTool {
            id: self.id.clone(),
            title: self.title.as_ref().map(ToString::to_string),
            has_plain_title: self.origin == ToolCallOrigin::AcpV2,
            name: self
                .name
                .as_ref()
                .or(self.tool_name.as_ref())
                .map(ToString::to_string),
            kind: self.reported_kind.clone(),
            status: self.underlying_status(),
            content: self
                .structured_content
                .iter()
                .flat_map(|content| content.mirror(cx))
                .collect(),
            raw_input: self.raw_input.clone(),
            raw_output: self.raw_output.clone(),
            meta,
        }
    }
}

impl ToolCallContent {
    fn mirror(&self, cx: &App) -> Vec<MirrorToolContent> {
        vec![match self {
            Self::Text { fragments, .. } => {
                MirrorToolContent::Block(ToolCallText::join(fragments).into())
            }
            Self::ContentBlock { block, .. } => MirrorToolContent::Block(
                block
                    .source
                    .clone()
                    .unwrap_or_else(|| block.to_markdown(cx).into()),
            ),
            Self::Diff(diff) => {
                let diff = diff.read(cx);
                let (old_text, new_text) = diff.texts(cx);
                MirrorToolContent::Diff {
                    path: diff.file_path(cx).unwrap_or_default(),
                    old_text: Some(old_text),
                    new_text,
                }
            }
            Self::LegacyDiff { source, .. } => MirrorToolContent::Diff {
                path: source.path.to_string_lossy().into_owned(),
                old_text: source.old_text.clone(),
                new_text: source.new_text.clone(),
            },
            Self::Terminal { terminal, .. } => {
                MirrorToolContent::Terminal(terminal.read(cx).id().clone())
            }
            Self::DiffPatch { source, .. } => MirrorToolContent::Patch(Box::new(source.clone())),
            Self::SessionReference(_) | Self::Other { .. } => return Vec::new(),
        }]
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, rc::Rc};

    use gpui::TestAppContext;
    use project::{FakeFs, Project};
    use settings::SettingsStore;
    use util::{path, path_list::PathList};

    use super::*;
    use crate::StubAgentConnection;

    async fn new_thread(cx: &mut TestAppContext) -> Entity<AcpThread> {
        let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
        let connection = Rc::new(StubAgentConnection::new().with_receipt_submissions(true));
        cx.update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("a thread")
    }

    /// Like over the connection between two PCs.
    fn send(from: &Entity<AcpThread>, to: &Entity<AcpThread>, cx: &mut TestAppContext) {
        let items = from.read_with(cx, |thread, cx| {
            let items: Vec<MirrorItem> = (0..thread.entries().len())
                .flat_map(|index| thread.mirror_entry(index, cx))
                .collect();
            serde_json::to_string(&items).expect("items as text")
        });
        let items: Vec<MirrorItem> = serde_json::from_str(&items).expect("items from text");
        to.update(cx, |thread, cx| {
            for item in items {
                thread.apply_mirror_item(item, cx).expect("an item");
            }
        });
        cx.run_until_parked();
    }

    fn markdown(thread: &Entity<AcpThread>, cx: &mut TestAppContext) -> Vec<String> {
        thread.read_with(cx, |thread, cx| {
            let entries = thread.entries().iter();
            entries.map(|entry| entry.to_markdown(cx)).collect()
        })
    }

    #[gpui::test]
    async fn test_mirror_shows_the_same_and_answers_questions(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut settings_store = SettingsStore::test(cx);
            settings_store.register_setting::<feature_flags::FeatureFlagsSettings>();
            cx.set_global(settings_store);
        });
        let original = new_thread(cx).await;
        let mirror = new_thread(cx).await;

        original.update(cx, |thread, cx| {
            thread
                .upsert_user_message(
                    acp_v2::UserMessage::new("one").content(vec!["Run the tests".into()]),
                    cx,
                )
                .expect("a message");
            thread
                .upsert_assistant_message(
                    acp_v2::AgentMessage::new("two").content(vec!["I will".into()]),
                    cx,
                )
                .expect("an answer");
        });
        send(&original, &mirror, cx);
        assert_eq!(markdown(&mirror, cx), markdown(&original, cx));

        let answer = original.update(cx, |thread, cx| {
            thread
                .upsert_assistant_message(
                    acp_v2::AgentMessage::new("two").content(vec!["I will do that".into()]),
                    cx,
                )
                .expect("more of the answer");
            thread
                .request_tool_call_authorization(
                    acp_v1::ToolCall::new("tool", "cargo test").into(),
                    PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                        "yes",
                        "Allow",
                        acp_v2::PermissionOptionKind::AllowOnce,
                    )]),
                    AuthorizationKind::PermissionGrant,
                    cx,
                )
                .expect("a question")
        });
        send(&original, &mirror, cx);
        assert_eq!(markdown(&mirror, cx).len(), 3);
        assert_eq!(markdown(&mirror, cx)[..2], markdown(&original, cx)[..2]);

        let questions = original.read_with(cx, |thread, _| thread.mirror_questions());
        assert_eq!(questions.len(), 1);
        let question = questions[0].clone();
        let id = question.id.clone();
        let (_, mirrored) = mirror.update(cx, |thread, cx| {
            thread
                .ask_mirror_question(question, cx)
                .expect("the question on the other side")
        });
        mirror.update(cx, |thread, cx| {
            let id = *thread
                .permission_requests
                .keys()
                .next()
                .expect("an open question");
            let outcome = SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("yes"),
                acp_v2::PermissionOptionKind::AllowOnce,
            );
            thread.authorize_permission_request(id, outcome, cx);
        });
        let mirrored = mirrored.await;
        original.update(cx, |thread, cx| {
            thread.answer_mirror_question(&id, mirrored, cx)
        });
        assert!(matches!(
            answer.await,
            RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "yes"
        ));
        send(&original, &mirror, cx);
        assert_eq!(markdown(&mirror, cx), markdown(&original, cx));

        mirror.update(cx, |thread, cx| thread.clear_mirror(cx));
        send(&original, &mirror, cx);
        assert_eq!(markdown(&mirror, cx), markdown(&original, cx));
    }
}
