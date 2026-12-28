mod cancellation;
mod command_parsing;
mod compaction;
mod compaction_retry;
mod failed_commands;
mod global_skills;
mod hosted_models;
mod model_selection;
mod pending_models;
mod project_context;
mod project_skills;
mod restored_models;
mod retries;
mod session_lifetime;
mod session_restore;
mod session_skills;
mod skill_prompts;
mod skill_selection;
mod streaming;
mod submissions;
#[cfg(target_os = "macos")]
mod terminal_tools;
mod thread_storage;
use std::path::Path;

use super::*;
use crate::tests::release_dropped_entities;
use acp_thread::{AgentConnection, AgentModelGroupName, AgentModelInfo, MentionUri};
use agent_settings::COMPACTION_PROMPT;
use fs::FakeFs;
use futures::FutureExt as _;
use gpui::TestAppContext;
use indoc::formatdoc;
use language_model::fake_provider::FakeLanguageModelProvider;
use language_model::{
    CompletionIntent, LanguageModelCompletionError, LanguageModelCompletionEvent,
    LanguageModelName, LanguageModelProviderId, LanguageModelProviderName, Speed,
};
use serde_json::json;
use settings::{LanguageModelProviderSetting, SettingsStore};
use util::{path, rel_path::rel_path};

fn make_global_skill(name: &str, description: &str) -> Skill {
    Skill {
        name: name.to_string(),
        description: description.to_string(),
        source: SkillSource::Global,
        directory_path: PathBuf::from(format!("/home/user/.agents/skills/{name}")),
        skill_file_path: PathBuf::from(format!("/home/user/.agents/skills/{name}/SKILL.md")),
        load_warnings: Vec::new(),
        disable_model_invocation: false,
        embedded_body: None,
    }
}

async fn setup_native_agent_session(
    cx: &mut TestAppContext,
) -> (
    Rc<NativeAgentConnection>,
    Entity<NativeAgent>,
    Entity<Project>,
    Entity<AcpThread>,
) {
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let project = Project::test(fs.clone(), [Path::new("/a")], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs, cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));
    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();

    (connection, agent, project, acp_thread)
}

fn native_thread_for_session(
    agent: &Entity<NativeAgent>,
    session_id: &acp_v2::SessionId,
    cx: &App,
) -> Entity<Thread> {
    agent.read_with(cx, |agent, _cx| {
        agent.sessions.get(session_id).unwrap().thread.clone()
    })
}

fn request_texts_after_system(
    messages: &[language_model::LanguageModelRequestMessage],
) -> Vec<String> {
    messages
        .iter()
        .skip(1)
        .map(language_model::LanguageModelRequestMessage::string_contents)
        .collect()
}

fn setup_native_prompt_server(
    project: &Entity<Project>,
    cx: &mut TestAppContext,
) -> mpsc::UnboundedReceiver<oneshot::Sender<serde_json::Value>> {
    use context_server::types::{Request, requests};
    use project::project_settings::{ContextServerSettings, ProjectSettings};

    struct PromptJsonRequest;
    impl Request for PromptJsonRequest {
        type Params = context_server::types::PromptsGetParams;
        type Response = serde_json::Value;
        const METHOD: &'static str = "prompts/get";
    }
    let server_name = "native-prompts";
    cx.update(|cx| {
        let mut settings = ProjectSettings::get_global(cx).clone();
        settings.context_servers.insert(
            server_name.into(),
            ContextServerSettings::Stdio {
                enabled: true,
                remote: false,
                command: context_server::ContextServerCommand {
                    path: "somebinary".into(),
                    args: Vec::new(),
                    env: None,
                    timeout: None,
                },
            },
        );
        ProjectSettings::override_global(settings, cx);
    });
    let (requests_sender, requests_receiver) = mpsc::unbounded();
    let transport = context_server::test::create_fake_transport(server_name, cx.executor())
        .on_request::<requests::Initialize, _>(move |_params| async move {
            serde_json::from_value(json!({
                "protocolVersion": context_server::types::LATEST_PROTOCOL_VERSION,
                "serverInfo": {"name": server_name, "version": "1.0.0"},
                "capabilities": {"prompts": {}}
            }))
            .expect("initialize response")
        })
        .on_request::<requests::PromptsList, _>(|_params| async {
            context_server::types::PromptsListResponse {
                prompts: vec![context_server::types::Prompt {
                    name: "prepare".into(),
                    title: None,
                    description: None,
                    arguments: None,
                }],
                next_cursor: None,
                meta: None,
            }
        })
        .on_request::<PromptJsonRequest, _>(move |_params| {
            let requests_sender = requests_sender.clone();
            async move {
                let (response_sender, response_receiver) = oneshot::channel();
                requests_sender
                    .unbounded_send(response_sender)
                    .expect("prompt request");
                response_receiver.await.expect("prompt response")
            }
        });
    let server_store = project.read_with(cx, |project, _| project.context_server_store());
    server_store.update(cx, |store, cx| {
        store.start_server(
            Arc::new(context_server::ContextServer::new(
                ContextServerId(server_name.into()),
                Arc::new(transport),
            )),
            cx,
        );
    });
    cx.run_until_parked();
    requests_receiver
}

fn make_project_skill(name: &str, description: &str, worktree: &str) -> Skill {
    Skill {
        name: name.to_string(),
        description: description.to_string(),
        source: SkillSource::ProjectLocal {
            worktree_id: SkillScopeId(1),
            worktree_root_name: worktree.into(),
        },
        directory_path: PathBuf::from(format!("/{worktree}/.agents/skills/{name}")),
        skill_file_path: PathBuf::from(format!("/{worktree}/.agents/skills/{name}/SKILL.md")),
        load_warnings: Vec::new(),
        disable_model_invocation: false,
        embedded_body: None,
    }
}

fn make_builtin_skill(name: &str, description: &str) -> Skill {
    Skill {
        name: name.to_string(),
        description: description.to_string(),
        source: SkillSource::BuiltIn,
        directory_path: PathBuf::from(format!("/builtin/{name}")),
        skill_file_path: PathBuf::from(format!("/builtin/{name}/SKILL.md")),
        load_warnings: Vec::new(),
        disable_model_invocation: false,
        embedded_body: Some("built-in body"),
    }
}

/// Filter to only user-defined (non-built-in) skills for test assertions.
fn user_skills(skills: &[Skill]) -> Vec<&Skill> {
    skills
        .iter()
        .filter(|s| !matches!(s.source, SkillSource::BuiltIn))
        .collect()
}

fn thread_entries(
    thread_store: &Entity<ThreadStore>,
    cx: &mut TestAppContext,
) -> Vec<(acp_v2::SessionId, String)> {
    thread_store.read_with(cx, |store, _| {
        store
            .entries()
            .map(|entry| (entry.id.clone(), entry.title.to_string()))
            .collect::<Vec<_>>()
    })
}

/// Returns the fake provider that serves the registry's default model.
fn init_test(cx: &mut TestAppContext) -> Arc<FakeLanguageModelProvider> {
    env_logger::try_init().ok();
    cx.update(|cx| {
        let settings_store = SettingsStore::test(cx);
        cx.set_global(settings_store);

        LanguageModelRegistry::test(cx)
    })
}

fn set_draft_and_save(
    agent: &Entity<NativeAgent>,
    acp_thread: &Entity<AcpThread>,
    thread: &Entity<Thread>,
    draft: Vec<acp_v2::ContentBlock>,
    cx: &mut TestAppContext,
) {
    acp_thread.update(cx, |acp_thread, cx| {
        acp_thread.set_draft_prompt(Some(draft), cx);
    });
    agent.update(cx, |agent, cx| {
        agent.save_thread(thread.clone(), cx);
    });
}
