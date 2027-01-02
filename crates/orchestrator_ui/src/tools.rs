//! What the coordinator can do with tasks.

use std::sync::Arc;

use agent::{AgentTool, ToolCallEventStream, ToolInput, ToolPermissionContext};
use agent_client_protocol::v2::schema as acp;
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::{App, AsyncApp, Entity, SharedString, Task, WeakEntity};
use language_model::LanguageModelToolResultContent;
use orchestrator::{Kind, Model, NewTask, Permission, Protected, TaskId, worktree};
use pc_link::PcKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    board::Act,
    coordinator::describe,
    manager::{Orchestrator, Shown},
};

const MAX_CHANGES: usize = 24_000;

#[derive(Clone)]
pub(crate) struct Tools {
    pub project: String,
    pub orchestrator: WeakEntity<Orchestrator>,
}

pub(crate) fn short_id(id: TaskId) -> String {
    id.simple().to_string().chars().take(8).collect()
}

impl Tools {
    fn orchestrator(&self) -> Result<Entity<Orchestrator>> {
        self.orchestrator.upgrade().context("Zed is closing")
    }

    /// Finds a task by its short id or its title.
    fn find(&self, name: &str, cx: &App) -> Result<Shown> {
        let name = name.trim().trim_matches(['[', ']']);
        let tasks = self.orchestrator()?.read(cx).tasks(&self.project, cx);
        tasks
            .iter()
            .find(|shown| short_id(shown.row.task.id) == name)
            .or_else(|| {
                tasks
                    .iter()
                    .rev()
                    .find(|shown| shown.row.task.title.eq_ignore_ascii_case(name))
            })
            .cloned()
            .with_context(|| format!("There is no task \"{name}\". Use list_tasks to see them"))
    }

    async fn act(&self, name: &str, act: Act, cx: &mut AsyncApp) -> Result<Shown> {
        let shown = cx.update(|cx| self.find(name, cx))?;
        self.orchestrator()?
            .update(cx, |orchestrator, cx| {
                orchestrator.act(shown.row.task.id, act, cx)
            })
            .await?;
        Ok(shown)
    }

    /// Each task works in a copy that Git makes, so without Git none can start.
    async fn ask_to_put_in_git(
        &self,
        tool: &str,
        events: &ToolCallEventStream,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let folder = self.orchestrator()?.read_with(cx, |orchestrator, _| {
            orchestrator.project_folder(&self.project)
        });
        // The other PC looks after its own copy of the project.
        let Ok(folder) = folder else {
            return Ok(());
        };
        let can_copy = cx
            .background_spawn({
                let folder = folder.clone();
                async move { worktree::can_copy(&folder).await }
            })
            .await?;
        if can_copy {
            return Ok(());
        }
        cx.update(|cx| {
            let context =
                ToolPermissionContext::new(tool, vec![folder.display().to_string()]).once_only();
            events.authorize_always_prompt(
                "Tasks need this project in Git. Make a first commit with its files? \
                 It stays on this PC.",
                context,
                cx,
            )
        })
        .await
        .context(
            "No task can start, because this project has no commit in Git. \
             Tell the person, and do not do the work yourself",
        )?;
        cx.background_spawn(async move { worktree::put_in_git(&folder).await })
            .await
    }

    async fn ask_permission(
        &self,
        action: Protected,
        title: String,
        tool: &str,
        events: &ToolCallEventStream,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let permission = self
            .orchestrator()?
            .read_with(cx, |orchestrator, _| orchestrator.permission(action));
        match permission {
            Permission::Allow => Ok(()),
            Permission::Deny => bail!("The settings of the person do not allow this"),
            Permission::Ask => {
                cx.update(|cx| {
                    let context = ToolPermissionContext::new(tool, vec![title.clone()]);
                    events.authorize_always_prompt(title, context, cx)
                })
                .await
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Answer(String);

impl From<Answer> for LanguageModelToolResultContent {
    fn from(answer: Answer) -> Self {
        answer.0.into()
    }
}

macro_rules! tool {
    ($tool:ident, $input:ident, $name:literal, $kind:ident, $title:expr, $run:expr) => {
        pub(crate) struct $tool(pub Tools);

        impl AgentTool for $tool {
            type Input = $input;
            type Output = Answer;

            const NAME: &'static str = $name;

            fn kind() -> acp::ToolKind {
                acp::ToolKind::$kind
            }

            fn initial_title(
                &self,
                input: Result<Self::Input, serde_json::Value>,
                _: &mut App,
            ) -> SharedString {
                let title: fn(Option<$input>) -> String = $title;
                title(input.ok()).into()
            }

            fn run(
                self: Arc<Self>,
                input: ToolInput<Self::Input>,
                events: ToolCallEventStream,
                cx: &mut App,
            ) -> Task<Result<Self::Output, Self::Output>> {
                cx.spawn(async move |cx| {
                    let run = async {
                        let input = input
                            .recv()
                            .await
                            .map_err(|error| anyhow!("The input is not right: {error}"))?;
                        $run(&self.0, input, &events, cx).await
                    };
                    let result: Result<String> = run.await;
                    result
                        .map(Answer)
                        .map_err(|error| Answer(format!("{error:#}")))
                })
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskKind {
    /// Find something out, without changing files.
    Research,
    #[default]
    Code,
    /// Write or run tests.
    Tests,
    /// Read code and say what is wrong with it.
    CodeReview,
    /// Large or difficult work that needs the best model.
    HeavyWork,
}

impl From<TaskKind> for Kind {
    fn from(kind: TaskKind) -> Self {
        match kind {
            TaskKind::Research => Kind::Research,
            TaskKind::Code => Kind::Code,
            TaskKind::Tests => Kind::Test,
            TaskKind::CodeReview => Kind::Review,
            TaskKind::HeavyWork => Kind::HeavyWork,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunsOn {
    Laptop,
    Desktop,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct OneTask {
    /// Three to five words, such as "Speed up search index".
    pub title: String,
    /// Everything the agent needs. It does not know this chat.
    pub prompt: String,
    #[serde(default)]
    pub kind: TaskKind,
    /// The title or id of a task that has to be approved first. This task then
    /// starts with its code. It can be an earlier task in this list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_after: Option<String>,
    /// Only when the person asked for this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Only when the person asked for this PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_on: Option<RunsOn>,
}

/// Starts tasks. Each one is done by its own agent, in its own copy of the project.
/// This returns right away: you get a message when the tasks are ready.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct StartTasksInput {
    pub tasks: Vec<OneTask>,
}

tool!(
    StartTasks,
    StartTasksInput,
    "start_tasks",
    Other,
    |input| match input.map(|input| input.tasks) {
        Some(tasks) if tasks.len() == 1 => "Start a task".into(),
        Some(tasks) => format!("Start {} tasks", tasks.len()),
        None => "Start tasks".into(),
    },
    start_tasks
);

fn find_model(name: &str, models: &[Model]) -> Result<Model> {
    let wanted = name.to_lowercase();
    models
        .iter()
        .find(|model| model.name.to_lowercase() == wanted || model.model.as_deref() == Some(name))
        .or_else(|| {
            models
                .iter()
                .find(|model| model.name.to_lowercase().contains(&wanted))
        })
        .cloned()
        .with_context(|| {
            let names: Vec<_> = models.iter().map(|model| model.name.as_str()).collect();
            format!(
                "There is no model \"{name}\". These are there: {}",
                names.join(", ")
            )
        })
}

async fn start_tasks(
    tools: &Tools,
    input: StartTasksInput,
    events: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    if input.tasks.is_empty() {
        bail!("Give at least one task");
    }
    let orchestrator = tools.orchestrator()?;
    tools
        .ask_to_put_in_git(StartTasks::NAME, events, cx)
        .await?;
    let request = Some(Uuid::new_v4());
    let mut started: Vec<(String, TaskId)> = Vec::new();
    let mut answer = String::from("Started:\n");
    for task in input.tasks {
        let title = task.title.clone();
        let adding = cx.update(|cx| {
            let start_after = match task.start_after.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(name) => {
                    let new = started
                        .iter()
                        .find(|(title, _)| title.eq_ignore_ascii_case(name))
                        .map(|(_, id)| *id);
                    match new {
                        Some(id) => Some(id),
                        None => Some(tools.find(name, cx)?.row.task.id),
                    }
                }
            };
            orchestrator.update(cx, |orchestrator, cx| {
                let pc = match task.runs_on {
                    Some(RunsOn::Laptop) => PcKind::Laptop,
                    Some(RunsOn::Desktop) => PcKind::Desktop,
                    None => orchestrator.default_pc(cx),
                };
                let model = match task.model.as_deref().map(str::trim) {
                    None | Some("") => None,
                    Some(name) => Some(find_model(name, &orchestrator.models(pc, cx))?),
                };
                let new = NewTask {
                    project: tools.project.clone(),
                    title: task.title,
                    prompt: task.prompt,
                    kind: task.kind.into(),
                    model,
                    start_after,
                    model_allowed: false,
                    request,
                    may: None,
                    context: None,
                };
                anyhow::Ok(orchestrator.add(new, pc, cx))
            })
        });
        let result = match adding {
            Ok(adding) => adding.await,
            Err(error) => Err(error),
        };
        // One wrong task does not stop the others.
        match result {
            Ok(id) => {
                answer.push_str(&format!("- [{}] {title}\n", short_id(id)));
                started.push((title, id));
            }
            Err(error) => answer.push_str(&format!("- {title} did not start: {error:#}\n")),
        }
    }
    if started.is_empty() {
        bail!("{answer}");
    }
    Ok(answer)
}

/// Lists the tasks of this project and how they are doing.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ListTasksInput {}

tool!(
    ListTasks,
    ListTasksInput,
    "list_tasks",
    Read,
    |_| "Look at the tasks".into(),
    list_tasks
);

async fn list_tasks(
    tools: &Tools,
    _: ListTasksInput,
    _: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    let tasks = tools.orchestrator()?.read_with(cx, |orchestrator, cx| {
        orchestrator.tasks(&tools.project, cx)
    });
    if tasks.is_empty() {
        return Ok("There are no tasks yet.".into());
    }
    let lines: Vec<_> = tasks
        .iter()
        .map(|shown| {
            let off = if shown.off_since.is_some() {
                format!(" The {} is off now.", shown.pc.lowercase())
            } else {
                String::new()
            };
            format!("- {}{off}", describe(&shown.row.task, shown.pc))
        })
        .collect();
    Ok(lines.join("\n"))
}

/// Shows how a task is doing, with everything that it changed in files.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ReadTaskInput {
    /// The id or the title of the task.
    pub task: String,
}

fn named(verb: &str, task: Option<String>) -> String {
    match task {
        Some(task) => format!("{verb}: {task}"),
        None => verb.to_string(),
    }
}

tool!(
    ReadTask,
    ReadTaskInput,
    "read_task",
    Read,
    |input| named("Read task", input.map(|input| input.task)),
    read_task
);

async fn read_task(
    tools: &Tools,
    input: ReadTaskInput,
    _: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    let shown = cx.update(|cx| tools.find(&input.task, cx))?;
    let mut changes = tools
        .orchestrator()?
        .update(cx, |orchestrator, cx| {
            orchestrator.changes(shown.row.task.id, cx)
        })
        .await?;
    if changes.len() > MAX_CHANGES {
        changes.truncate(changes.floor_char_boundary(MAX_CHANGES));
        changes.push_str("\n(there is more, which is left out here)");
    }
    let state = describe(&shown.row.task, shown.pc);
    if changes.trim().is_empty() {
        return Ok(format!("{state}\nIt has no changes in files now."));
    }
    Ok(format!("{state}\n\n```diff\n{changes}\n```"))
}

/// Sends a message to a task that is ready for review, stopped or failed, and lets
/// it go on. A task that still works can not get one.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MessageTaskInput {
    /// The id or the title of the task.
    pub task: String,
    /// What it should do now.
    pub message: String,
}

tool!(
    MessageTask,
    MessageTaskInput,
    "message_task",
    Other,
    |input| named("Message task", input.map(|input| input.task)),
    message_task
);

async fn message_task(
    tools: &Tools,
    input: MessageTaskInput,
    events: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    // It can be a task that did not start because of this.
    tools
        .ask_to_put_in_git(MessageTask::NAME, events, cx)
        .await?;
    let shown = tools
        .act(&input.task, Act::Message(input.message), cx)
        .await?;
    Ok(format!("{} goes on.", shown.row.task.title))
}

/// Stops a task. What it already changed is kept.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct StopTaskInput {
    /// The id or the title of the task.
    pub task: String,
}

tool!(
    StopTask,
    StopTaskInput,
    "stop_task",
    Other,
    |input| named("Stop task", input.map(|input| input.task)),
    stop_task
);

async fn stop_task(
    tools: &Tools,
    input: StopTaskInput,
    _: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    let shown = tools.act(&input.task, Act::Stop, cx).await?;
    Ok(format!("{} is stopped.", shown.row.task.title))
}

/// Merges the changes of a task into the branch of the person. Only use this when
/// the person asked for it.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ApproveTaskInput {
    /// The id or the title of the task.
    pub task: String,
}

tool!(
    ApproveTask,
    ApproveTaskInput,
    "approve_task",
    Other,
    |input| named("Approve task", input.map(|input| input.task)),
    approve_task
);

async fn approve_task(
    tools: &Tools,
    input: ApproveTaskInput,
    events: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    let shown = cx.update(|cx| tools.find(&input.task, cx))?;
    let title = format!(
        "Merge {} into {}",
        shown.row.task.title,
        crate::words::target(&shown)
    );
    tools
        .ask_permission(Protected::Merge, title, ApproveTask::NAME, events, cx)
        .await?;
    // The person may have taken a while to answer.
    let id = short_id(shown.row.task.id);
    tools.act(&id, Act::Approve, cx).await?;
    let shown = cx.update(|cx| tools.find(&id, cx))?;
    Ok(describe(&shown.row.task, shown.pc))
}

/// Pushes approved work to GitHub, or where the project came from. Only use this
/// when the person asked for it.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct PushChangesInput {}

tool!(
    PushChanges,
    PushChangesInput,
    "push_changes",
    Other,
    |_| "Push approved changes".into(),
    push_changes
);

async fn push_changes(
    tools: &Tools,
    _: PushChangesInput,
    events: &ToolCallEventStream,
    cx: &mut AsyncApp,
) -> Result<String> {
    let orchestrator = tools.orchestrator()?;
    let to_push = orchestrator.read_with(cx, |orchestrator, cx| {
        orchestrator.to_push(&tools.project, cx)
    });
    if to_push.is_empty() {
        return Ok("There is no approved work to push.".into());
    }
    let mut answer = String::new();
    for (pc, to_push) in to_push {
        let title = format!("Push {} from the {}", to_push.branch, pc.lowercase());
        tools
            .ask_permission(Protected::Push, title, PushChanges::NAME, events, cx)
            .await?;
        orchestrator
            .update(cx, |orchestrator, cx| {
                orchestrator.push(&tools.project, pc, true, cx)
            })
            .await?;
        answer.push_str(&format!(
            "Pushed {} from the {}.\n",
            to_push.branch,
            pc.lowercase()
        ));
    }
    Ok(answer)
}
