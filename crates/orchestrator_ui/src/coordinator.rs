//! The chat that splits the work of a project over tasks, and hears how they go.

use std::path::PathBuf;

use agent::{AgentTool as _, ThreadRole, ZED_AGENT_ID};
use agent_client_protocol::v2::schema as acp;
use agent_settings::{AgentProfileId, AgentSettings};
use agent_ui::{
    AgentInitialContent, AgentPanel, AgentThreadSource, CreateThreadOptions,
    thread_metadata_store::ThreadMetadataStore,
};
use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, WeakEntity, Window};
use orchestrator::{Chat, Ending, Problem, Report, State, Task as Work};
use pc_link::PcKind;
use project::AgentId;
use settings::Settings as _;
use util::path_list::PathList;
use workspace::{Workspace, notifications::NotifyTaskExt as _};

use crate::{
    earlier,
    manager::{Orchestrator, Shown},
    models, open, tools, words,
};

pub(crate) const TITLE: &str = "Coordinator";
const PROFILE: &str = "ask";
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(2);

pub(crate) fn open(
    project: &str,
    folder: Option<PathBuf>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(orchestrator) = Orchestrator::global(cx) else {
        return;
    };
    let known = orchestrator.read(cx).coordinator(project).cloned();
    if let Some(chat) = known.filter(|chat| open::is_here(chat, cx)) {
        open::open_chat(&chat, workspace, window, cx);
        return;
    }
    // Without a message in it, the chat is only known by its panel.
    let new = orchestrator.read(cx).new_coordinators.get(project).cloned();
    if let Some((thread_id, panel)) = new
        && let Some(panel) = panel.upgrade()
        && panel
            .read(cx)
            .conversation_view_for_id(&thread_id, cx)
            .is_some()
        && let Some(folder) = &folder
    {
        let opening = open::open_folder(PathList::new(std::slice::from_ref(folder)), window, cx);
        window
            .spawn(cx, async move |cx| {
                show(&opening.await?, &panel, thread_id, cx)
            })
            .detach_and_notify_err(workspace, window, cx);
        return;
    }
    let Some(folder) = folder else {
        return;
    };
    let project = project.to_string();
    let opening = open::open_folder(PathList::new(&[folder]), window, cx);
    window
        .spawn(cx, async move |cx| {
            let workspace = opening.await?;
            let (chat, thread_id, panel) = make(&project, &workspace, &orchestrator, cx).await?;
            orchestrator.update(cx, |orchestrator, cx| {
                orchestrator
                    .new_coordinators
                    .insert(project.clone(), (thread_id, panel.downgrade()));
                orchestrator.set_coordinator(&project, chat, cx)
            })?;
            show(&workspace, &panel, thread_id, cx)
        })
        .detach_and_notify_err(workspace, window, cx);
}

pub(crate) fn show(
    workspace: &Entity<Workspace>,
    panel: &Entity<AgentPanel>,
    thread_id: agent_ui::ThreadId,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<()> {
    workspace.update_in(cx, |workspace, window, cx| {
        panel.update(cx, |panel, cx| {
            panel.load_agent_thread(
                agent_ui::Agent::NativeAgent,
                thread_id,
                None,
                Some(TITLE.into()),
                true,
                AgentThreadSource::AgentPanel,
                window,
                cx,
            );
        });
        workspace.focus_panel::<AgentPanel>(window, cx);
    })
}

pub(crate) async fn make(
    project: &str,
    workspace: &Entity<Workspace>,
    orchestrator: &Entity<Orchestrator>,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<(Chat, agent_ui::ThreadId, Entity<AgentPanel>)> {
    let model = orchestrator.read_with(cx, |orchestrator, cx| {
        orchestrator
            .settings()
            .coordinator_model
            .clone()
            .or_else(|| models::local(cx).0)
            .and_then(|model| model.model)
    });
    let unsent = cx.update(|_, cx| {
        let folders = workspace.read(cx).root_paths(cx);
        earlier::take_unsent(&folders, cx)
    })?;
    let (panel, thread_id, view) = workspace.update_in(cx, |workspace, window, cx| {
        let panel = workspace
            .panel::<AgentPanel>(cx)
            .context("The chat panel is still loading")?;
        let (thread_id, view) = panel.update(cx, |panel, cx| {
            let thread_id = panel.create_thread_with_options(
                CreateThreadOptions {
                    title: Some(TITLE.into()),
                    agent: Some(agent_ui::Agent::NativeAgent),
                    model,
                    initial_content: unsent.map(|blocks| AgentInitialContent::ContentBlock {
                        blocks,
                        auto_submit: false,
                    }),
                    ..Default::default()
                },
                AgentThreadSource::AgentPanel,
                window,
                cx,
            );
            let view = panel.conversation_view_for_id(&thread_id, cx).cloned();
            (thread_id, view)
        });
        anyhow::Ok((panel, thread_id, view.context("the chat did not open")?))
    })??;
    let thread = task_chats::opened(&view, cx).await?;
    let session = thread.read_with(cx, |thread, _| thread.session_id().0.to_string());
    cx.update(|_, cx| {
        let native = view
            .read(cx)
            .as_native_thread(cx)
            .context("the chat did not open")?;
        native.update(cx, |native, cx| {
            // Without a title in the chat itself, Zed does not save it before the first
            // message. A saved chat without messages comes back as another coordinator.
            let profile = AgentProfileId(PROFILE.into());
            // The coordinator only reads: the tasks change files.
            if AgentSettings::get_global(cx)
                .profiles
                .contains_key(&profile)
            {
                let model = native.model().cloned();
                native.set_profile(profile, cx);
                if let Some(model) = model {
                    native.set_model(model, cx);
                }
            }
        });
        give_role(project, &native, orchestrator, cx);
        if let Some(store) = ThreadMetadataStore::try_global(cx) {
            store.update(cx, |store, cx| {
                store.set_title_override(thread_id, TITLE.into(), cx)
            });
        }
        anyhow::Ok(())
    })??;
    let chat = Chat {
        agent: ZED_AGENT_ID.to_string(),
        session,
    };
    Ok((chat, thread_id, panel))
}

/// Has to be done each time that the chat opens, because it is not saved with it.
pub(crate) fn give_role(
    project: &str,
    thread: &Entity<agent::Thread>,
    orchestrator: &Entity<Orchestrator>,
    cx: &mut App,
) {
    if thread.read(cx).has_role() {
        return;
    }
    let context = tools::Tools {
        project: project.to_string(),
        orchestrator: orchestrator.downgrade(),
    };
    thread.update(cx, |thread, cx| {
        thread.set_role(
            ThreadRole {
                instructions: INSTRUCTIONS.into(),
                built_in_tools: BUILT_IN_TOOLS,
                tools: vec![
                    tools::StartTasks(context.clone()).erase(),
                    tools::ListTasks(context.clone()).erase(),
                    tools::ReadTask(context.clone()).erase(),
                    tools::MessageTask(context.clone()).erase(),
                    tools::StopTask(context.clone()).erase(),
                    tools::ApproveTask(context.clone()).erase(),
                    tools::PushChanges(context).erase(),
                ],
            },
            cx,
        );
    });
}

/// Enough to answer a question about the project and to write a good task. Without a
/// way to change files, run commands, search the internet or start helpers that the
/// person does not see, that work can only go to a task.
const BUILT_IN_TOOLS: &[&str] = &[
    "diagnostics",
    "find_path",
    "find_references",
    "go_to_definition",
    "grep",
    "list_directory",
    "read_file",
    "skill",
];

const INSTRUCTIONS: &str = "\
# You are the coordinator of this project

The person tells you what they want. You split it into tasks, and separate agents do them, each in \
its own copy of the project. The person sees all tasks in a list next to this chat. These rules \
go before everything above about doing work yourself until it is solved: here, your work is done \
when the tasks are started.

- When the person asks for work, call `start_tasks` right away. Work is everything that changes \
files, runs commands, needs the internet or takes more than a few steps, such as building, fixing, \
testing, reviewing, researching and writing notes or skills. Do not start on it yourself, and do \
not study the project first: the task does that.
- Only answer yourself when a few looks in the project are enough, or when it is about the tasks.
- Separate things that the person asks for are separate tasks. Start tasks that do not depend \
on each other together. Use `start_after` when a task needs the code of another one.
- Prefer few tasks that each make sense alone. Two tasks that change the same lines get in each \
other's way.
- A task knows nothing about this chat. Write in its prompt everything it needs: the goal, the \
files, what to leave alone, and how to check the result. When a skill fits, name it there: the \
task can load it, so you do not have to.
- When a task can not start or fails, say why and what the person can do. Never do its work here.
- Choose the right `kind`, because the settings of the person choose the model by it. Only give a \
`model` when the person asked for it.
- After starting tasks, say in one or two sentences what you started, and stop. Do not wait or \
check again and again: you get a message when they are ready.
- When you hear how tasks went, tell the person in one or two sentences what is ready and what \
needs them. Their list already shows the details. Use `read_task` first when what a task found out \
is the answer to their question.
- The person approves changes in the review of a task. Use `approve_task` and `push_changes` only \
when the person asks for it here.
- Use the language of the person, and plain words.";

impl Orchestrator {
    pub(crate) fn coordinator(&self, project: &str) -> Option<&Chat> {
        self.queue.coordinator(project)
    }
}

/// Tells the coordinator how its tasks went.
pub(crate) fn tell(
    orchestrator: &mut Orchestrator,
    report: Report,
    pc: PcKind,
    cx: &mut Context<Orchestrator>,
) {
    let Some(chat) = orchestrator.coordinator(&report.project).cloned() else {
        return;
    };
    let message = news(&report.tasks, pc);
    let project = report.project;
    let sending = cx.spawn(async move |this, cx| {
        send(
            &this.upgrade().context("Zed is closing")?,
            &project,
            &chat,
            message,
            cx,
        )
        .await
    });
    cx.background_spawn(async move {
        if let Err(error) = sending.await {
            log::error!("orchestrator: the coordinator did not get the news: {error:#}");
        }
    })
    .detach();
}

async fn send(
    orchestrator: &Entity<Orchestrator>,
    project: &str,
    chat: &Chat,
    message: String,
    cx: &mut AsyncApp,
) -> Result<()> {
    let coordinator = task_chats::attach(
        AgentId::new(chat.agent.clone()),
        acp::SessionId::new(chat.session.clone()),
        cx,
    )
    .await?;
    cx.update(|cx| {
        if let Some(native) = coordinator.read(cx).view().read(cx).as_native_thread(cx) {
            give_role(project, &native, orchestrator, cx);
        }
    });
    // A message to a chat that works would stop it.
    while coordinator.read_with(cx, |chat, _| chat.state().is_active()) {
        cx.background_executor().timer(LOOK_AGAIN).await;
    }
    coordinator.update(cx, |chat, cx| chat.send(vec![message.into()], cx));
    Ok(())
}

fn news(tasks: &[Work], pc: PcKind) -> String {
    let mut text = String::from("News about your tasks:\n");
    for task in tasks {
        text.push_str(&format!("- {}: {}\n", task.title, state_of(task, pc)));
    }
    text.push_str("\nTell me in one or two sentences what is ready and what needs me.");
    text
}

/// A task in words that a model understands.
pub(crate) fn describe(task: &Work, pc: PcKind) -> String {
    let mut text = format!(
        "[{}] {} ({}): {}.",
        tools::short_id(task.id),
        task.title,
        pc.lowercase(),
        state_of(task, pc)
    );
    if let Some(tests) = &task.tests {
        text.push_str(&format!(" {}.", tests.label(pc.lowercase())));
    }
    if let Some(summary) = &task.summary {
        text.push_str(&format!(" It said: {summary}"));
    }
    text
}

fn state_of(task: &Work, pc: PcKind) -> String {
    match &task.state {
        State::Waiting => "waiting to start".to_string(),
        State::Working { doing, .. } => {
            format!("working, {}", doing.as_deref().unwrap_or("starting"))
        }
        State::NeedsInput(problem) => match problem {
            Problem::Permission(wants) => {
                format!("waits for permission of the person: it {wants}")
            }
            Problem::Question(_) => "asks the person a question in its chat".into(),
            Problem::UseModel(model) => format!(
                "waits for the person to allow the model {}, which is not local",
                model.name
            ),
            Problem::SignIn(agent) => format!(
                "the person has to sign in to {} on the {} first",
                words::agent_name(agent),
                pc.lowercase()
            ),
            Problem::Stopped { .. } => "stopped by the person".into(),
            Problem::Interrupted { command } => {
                format!("Zed closed while it ran `{command}`, and asks the person what to do")
            }
            Problem::Failed(reason) => format!("failed: {reason}"),
            Problem::CheckFailed => format!(
                "the check `{}` still fails, and the person has to decide",
                task.check.as_ref().map_or("", |check| &check.command)
            ),
        },
        State::Review { conflicts } if !conflicts.is_empty() => format!(
            "its changes do not fit any more, because of {}",
            conflicts.join(", ")
        ),
        State::Review { .. } => format!(
            "ready for review, {} changed",
            words::files(task.files.len())
        ),
        State::Done(Ending::Approved) => "approved and merged".into(),
        State::Done(Ending::Discarded) => "its changes were thrown away by the person".into(),
        State::Done(Ending::NoChanges) => "done, without changes in files".into(),
    }
}

/// The second line of the row under the project.
pub(crate) fn summary_line(orchestrator: &Orchestrator, project: &str, cx: &App) -> (String, bool) {
    use orchestrator::Group;
    let tasks: Vec<Shown> = orchestrator.tasks(project, cx);
    let count = |group| {
        tasks
            .iter()
            .filter(|shown| words::group(shown) == group)
            .count()
    };
    let text = match (
        count(Group::NeedsInput),
        count(Group::Review),
        count(Group::Working) + count(Group::Waiting),
    ) {
        (1, _, _) => "1 question".to_string(),
        (questions, _, _) if questions > 0 => format!("{questions} questions"),
        (_, ready, _) if ready > 0 => format!("{ready} ready for review"),
        (_, _, 1) => "1 task working".into(),
        (_, _, working) if working > 0 => format!("{working} tasks working"),
        _ => "No open tasks".into(),
    };
    (text, count(Group::NeedsInput) > 0)
}
