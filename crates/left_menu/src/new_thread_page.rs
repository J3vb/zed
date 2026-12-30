use agent_client_protocol::v2::schema as acp;
use agent_ui::{
    Agent, AgentInitialContent, AgentPanel, AgentThreadSource, CreateThreadOptions, VoiceMode,
};
use editor::Editor;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Render, Subscription, WeakEntity, Window,
    prelude::*,
};
use itertools::Itertools as _;
use language_model::LanguageModelRegistry;
use project::AgentRegistryStore;
use ui::{TintColor, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::Workspace;

use crate::page::{card, page, section_label};

const PAGE_WIDTH: Rems = rems(44.);
const LOCAL_PROVIDERS: [&str; 3] = ["llama.cpp", "ollama", "lmstudio"];

#[derive(Clone)]
struct ThreadTarget {
    agent: Agent,
    /// `provider/model-id`, for threads that run on a local model.
    model: Option<String>,
    name: SharedString,
    icon: ThreadTargetIcon,
}

#[derive(Clone)]
enum ThreadTargetIcon {
    Named(IconName),
    Svg(SharedString),
}

impl ThreadTarget {
    fn is_same(&self, other: &Self) -> bool {
        self.agent == other.agent && self.model == other.model
    }

    fn icon(&self) -> Icon {
        match &self.icon {
            ThreadTargetIcon::Named(name) => Icon::new(*name),
            ThreadTargetIcon::Svg(path) => Icon::from_external_svg(path.clone()),
        }
    }
}

/// The start page for a new thread: pick an agent, type a message, send.
pub struct NewThreadPage {
    workspace: WeakEntity<Workspace>,
    composer: Entity<Editor>,
    selected: Option<ThreadTarget>,
    _subscriptions: Vec<Subscription>,
}

impl NewThreadPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.page::<Self>().is_some() {
            return;
        }
        let weak_workspace = cx.weak_entity();
        let agent_server_store = workspace.project().read(cx).agent_server_store().clone();
        let new_thread_page = cx.new(|cx| {
            let composer = cx.new(|cx| {
                let mut editor = Editor::auto_height(4, 14, window, cx);
                editor.set_placeholder_text("Describe what you want to do…", window, cx);
                editor.set_show_indent_guides(false, cx);
                editor.set_soft_wrap();
                editor
            });
            Self {
                workspace: weak_workspace,
                _subscriptions: vec![
                    cx.observe(&composer, |_, _, cx| cx.notify()),
                    cx.observe(&agent_server_store, |_, _, cx| cx.notify()),
                    cx.observe(&LanguageModelRegistry::global(cx), |_, _, cx| cx.notify()),
                ],
                composer,
                selected: None,
            }
        });
        workspace.show_page(new_thread_page, window, cx);
    }

    fn agents(workspace: &Workspace, cx: &App) -> Vec<ThreadTarget> {
        let project = workspace.project().read(cx);
        let native_agent = ThreadTarget {
            agent: Agent::NativeAgent,
            model: None,
            name: Agent::NativeAgent.label(),
            icon: ThreadTargetIcon::Named(IconName::ZedAgent),
        };
        if project.is_via_collab() {
            return vec![native_agent];
        }

        let store = project.agent_server_store().read(cx);
        let registry = AgentRegistryStore::try_global(cx);
        let registry = registry.as_ref().map(|registry| registry.read(cx));
        let external_agents = store
            .external_agents()
            .map(|id| {
                let registry_agent = registry.and_then(|registry| registry.agent(id));
                let name = store
                    .agent_display_name(id)
                    .or_else(|| registry_agent.map(|agent| agent.name().clone()))
                    .unwrap_or_else(|| id.0.clone());
                let icon = store
                    .agent_icon(id)
                    .or_else(|| registry_agent.and_then(|agent| agent.icon_path().cloned()))
                    .map_or(
                        ThreadTargetIcon::Named(IconName::Sparkle),
                        ThreadTargetIcon::Svg,
                    );
                ThreadTarget {
                    agent: Agent::from(id.clone()),
                    model: None,
                    name,
                    icon,
                }
            })
            .sorted_unstable_by_key(|target| target.name.to_lowercase());
        std::iter::once(native_agent)
            .chain(external_agents)
            .collect()
    }

    fn local_models(cx: &App) -> Vec<ThreadTarget> {
        LanguageModelRegistry::read_global(cx)
            .available_models(cx)
            .filter(|model| LOCAL_PROVIDERS.contains(&model.provider_id.0.as_ref()))
            .map(|model| ThreadTarget {
                agent: Agent::NativeAgent,
                model: Some(format!("{}/{}", model.provider_id.0, model.id.0)),
                name: model.name.0.clone(),
                icon: ThreadTargetIcon::Named(match model.provider_id.0.as_ref() {
                    "ollama" => IconName::AiOllama,
                    "lmstudio" => IconName::AiLmStudio,
                    _ => IconName::AiLlamaCpp,
                }),
            })
            .sorted_unstable_by_key(|target| target.name.to_lowercase())
            .collect()
    }

    fn native_target() -> ThreadTarget {
        ThreadTarget {
            agent: Agent::NativeAgent,
            model: None,
            name: Agent::NativeAgent.label(),
            icon: ThreadTargetIcon::Named(IconName::ZedAgent),
        }
    }

    fn selected_target(
        &self,
        workspace: &Workspace,
        agents: &[ThreadTarget],
        cx: &App,
    ) -> ThreadTarget {
        if let Some(selected) = &self.selected {
            return selected.clone();
        }
        let last_used_agent = workspace
            .panel::<AgentPanel>(cx)
            .map(|panel| panel.read(cx).selected_agent(cx));
        agents
            .iter()
            .find(|target| Some(&target.agent) == last_used_agent.as_ref())
            .or_else(|| agents.first())
            .cloned()
            .unwrap_or_else(Self::native_target)
    }

    #[cfg(test)]
    pub(crate) fn select_for_test(&mut self, agent: Agent) {
        self.selected = Some(ThreadTarget {
            name: agent.label(),
            agent,
            model: None,
            icon: ThreadTargetIcon::Named(IconName::Sparkle),
        });
    }

    /// With a voice mode the thread opens without sending, and starts listening.
    fn start_thread(
        &mut self,
        voice: Option<VoiceMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.composer.read(cx).text(cx).trim().to_string();
        self.workspace
            .update(cx, |workspace, cx| {
                let agents = Self::agents(workspace, cx);
                let target = self.selected_target(workspace, &agents, cx);
                let Some(panel) = workspace.panel::<AgentPanel>(cx) else {
                    return;
                };
                if workspace.visible_worktrees(cx).next().is_none() {
                    return;
                }
                let initial_content = (!text.is_empty()).then(|| {
                    AgentInitialContent::ContentBlock {
                        blocks: vec![acp::ContentBlock::Text(acp::TextContent::new(text))],
                        // The model is applied once the thread has connected. Sending
                        // before that would send the message to the default model.
                        auto_submit: target.model.is_none() && voice.is_none(),
                    }
                });
                panel.update(cx, |panel, cx| {
                    let thread_id = panel.create_thread_with_options(
                        CreateThreadOptions {
                            initial_content,
                            agent: Some(target.agent.clone()),
                            model: target.model,
                            ..Default::default()
                        },
                        AgentThreadSource::AgentPanel,
                        window,
                        cx,
                    );
                    panel.load_agent_thread(
                        target.agent,
                        thread_id,
                        None,
                        None,
                        true,
                        AgentThreadSource::AgentPanel,
                        window,
                        cx,
                    );
                    if let Some(mode) = voice {
                        panel.talk_in_thread(thread_id, mode, window, cx);
                    }
                });
                workspace.focus_panel::<AgentPanel>(window, cx);
            })
            .log_err();
    }

    fn render_targets(
        &self,
        id: &'static str,
        label: &'static str,
        targets: Vec<ThreadTarget>,
        selected: &ThreadTarget,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if targets.is_empty() {
            return None;
        }
        let cards = targets
            .into_iter()
            .enumerate()
            .map(|(index, target)| {
                let is_selected = target.is_same(selected);
                let icon = target.icon().color(Color::Muted);
                let name = target.name.clone();
                card(
                    (id, index),
                    is_selected,
                    cx,
                    cx.listener(move |this, _, window, cx| {
                        this.selected = Some(target.clone());
                        this.composer.focus_handle(cx).focus(window, cx);
                        cx.notify();
                    }),
                )
                .min_w(rems(10.))
                .child(icon)
                .child(Label::new(name))
            })
            .collect::<Vec<_>>();
        Some(
            v_flex()
                .gap_2()
                .child(section_label(label))
                .child(h_flex().flex_wrap().gap_2().children(cards)),
        )
    }
}

impl Focusable for NewThreadPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl Render for NewThreadPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let workspace = workspace.read(cx);
        let project_name = workspace
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).root_name_str().to_string());
        let agents = Self::agents(workspace, cx);
        let selected = self.selected_target(workspace, &agents, cx);
        let local_models = Self::local_models(cx);
        let has_project = project_name.is_some();
        let title = match &project_name {
            Some(name) => format!("What do you want to do in {name}?"),
            None => "Open a project to start a thread".to_string(),
        };
        let send_label = if self.composer.read(cx).is_empty(cx) || selected.model.is_some() {
            "Open thread"
        } else {
            "Start"
        };

        let voice_buttons = [
            ("dictate", IconName::Mic, "Dictate", VoiceMode::Dictation),
            (
                "voice-chat",
                IconName::VoiceChat,
                "Voice Chat",
                VoiceMode::Conversation,
            ),
        ]
        .map(|(id, icon, tooltip, mode)| {
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .disabled(!has_project)
                .tooltip(Tooltip::text(tooltip))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_thread(Some(mode), window, cx);
                }))
        });

        let colors = cx.theme().colors();
        let composer = v_flex()
            .w_full()
            .p_3()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.editor_background)
            .key_context("menu")
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                this.start_thread(None, window, cx);
            }))
            .child(self.composer.clone())
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(selected.icon().size(IconSize::Small).color(Color::Muted))
                            .child(section_label(selected.name.clone())),
                    )
                    .child(
                        h_flex().gap_1().children(voice_buttons).child(
                            Button::new("start-thread", send_label)
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .disabled(!has_project)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_thread(None, window, cx);
                                })),
                        ),
                    ),
            );

        page(
            "new-thread-page",
            PAGE_WIDTH,
            v_flex()
                .pt(rems(6.))
                .gap_6()
                .child(
                    h_flex()
                        .justify_center()
                        .child(Headline::new(title).size(HeadlineSize::Large)),
                )
                .child(composer)
                .when(!has_project, |this| {
                    this.child(
                        h_flex().justify_center().child(
                            Button::new("choose-project", "Choose a project")
                                .style(ButtonStyle::Outlined)
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(crate::OpenProjects), cx);
                                }),
                        ),
                    )
                })
                .children(self.render_targets("agent", "Agents", agents, &selected, cx))
                .children(self.render_targets(
                    "local-agent",
                    "Local Agents",
                    local_models,
                    &selected,
                    cx,
                )),
        )
        .into_any_element()
    }
}
