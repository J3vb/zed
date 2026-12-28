use super::{AuthState, ConnectedServerState, ConversationView, StateChange, agent_error_markdown};
use acp_thread::{AgentConnection, AgentThreadEntry, AuthRequired, ProtocolErrorInfo};
use agent_client_protocol::v2::schema as acp_v2;
use agent_servers::GEMINI_TERMINAL_AUTH_METHOD_ID;
use anyhow::{Result, anyhow};
use futures::FutureExt as _;
use gpui::{App, Entity, Focusable, Task, Window};
use markdown::{Markdown, MarkdownFont, MarkdownStyle};
use project::Project;
use std::rc::Rc;
use std::time::Duration;
use terminal_view::terminal_panel::TerminalPanel;
use ui::prelude::*;
use ui::{Callout, CommonAnimationExt, TintColor};
use util::debug_panic;
use workspace::Workspace;

impl ConversationView {
    pub(super) fn authenticate(
        &mut self,
        method: acp_v2::AuthMethodId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let Some(connected) = self.as_connected_mut() else {
            return;
        };
        let connection = connected.connection.clone();
        if !connection.auth_methods().iter().any(|advertised| {
            advertised.method_id() == &method && acp_thread::auth_methods::is_supported(advertised)
        }) {
            return;
        }

        let AuthState::Unauthenticated {
            pending_auth_method,
            ..
        } = &mut connected.auth_state
        else {
            return;
        };

        let agent_telemetry_id = connection.telemetry_id();

        if let Some(login_task) = connection.terminal_auth_task(&method, cx) {
            pending_auth_method.replace(method.clone());

            let project = self.project.clone();
            cx.emit(StateChange);
            cx.notify();
            self.auth_task = Some(cx.spawn_in(window, {
                async move |this, cx| {
                    let result = async {
                        let login = login_task.await?;
                        this.update_in(cx, |_this, window, cx| {
                            Self::spawn_external_agent_login(
                                login,
                                workspace,
                                project,
                                method.clone(),
                                false,
                                window,
                                cx,
                            )
                        })?
                        .await
                    }
                    .await;

                    match &result {
                        Ok(_) => telemetry::event!(
                            "Authenticate Agent Succeeded",
                            agent = agent_telemetry_id
                        ),
                        Err(_) => {
                            telemetry::event!(
                                "Authenticate Agent Failed",
                                agent = agent_telemetry_id,
                            )
                        }
                    }

                    this.update_in(cx, |this, window, cx| {
                        if let Err(err) = result {
                            this.authentication_failed(err, cx);
                        } else {
                            this.authentication_succeeded(window, cx);
                        }
                        this.auth_task.take()
                    })
                    .ok();
                }
            }));
            return;
        }

        pending_auth_method.replace(method.clone());

        let authenticate = connection.authenticate(method, cx);
        cx.emit(StateChange);
        cx.notify();
        self.auth_task = Some(cx.spawn_in(window, {
            async move |this, cx| {
                let result = authenticate.await;

                match &result {
                    Ok(_) => telemetry::event!(
                        "Authenticate Agent Succeeded",
                        agent = agent_telemetry_id
                    ),
                    Err(_) => {
                        telemetry::event!("Authenticate Agent Failed", agent = agent_telemetry_id,)
                    }
                }

                this.update_in(cx, |this, window, cx| {
                    if let Err(err) = result {
                        this.authentication_failed(err, cx);
                    } else {
                        this.authentication_succeeded(window, cx);
                    }
                    this.auth_task.take()
                })
                .ok();
            }
        }));
    }

    pub(super) fn authentication_failed(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        self.cancel_request_elicitations(cx);
        let message = ProtocolErrorInfo::from_error(&error)
            .map(|info| info.message.to_owned())
            .unwrap_or_else(|| error.to_string());
        if let Some(ConnectedServerState {
            auth_state:
                AuthState::Unauthenticated {
                    pending_auth_method,
                    description,
                },
            connection,
            ..
        }) = self.as_connected_mut()
        {
            pending_auth_method.take();
            *description = Some(agent_error_markdown(
                format!("Sign-in did not complete: {message}").into(),
                connection.protocol_version(),
                cx,
            ));
            cx.emit(StateChange);
        }
        if let Some(view) = self.root_thread_view() {
            view.update(cx, |view, cx| view.handle_thread_error(error, cx));
        }
        cx.notify();
    }

    fn authentication_succeeded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(connected) = self.as_connected_mut() {
            connected.connection.refresh_auth_status(cx);
            if let Some(deferred) = &mut connected.deferred_start {
                if let Some(signed_in) = deferred.signed_in.take() {
                    signed_in.send(()).ok();
                }
                return;
            }
        }
        // Rebuilding the view can drop receipt records and unsent input.
        // Refreshing credentials must not act as a retry.
        if let Some(view) = self
            .root_thread_view()
            .filter(|view| view.read(cx).thread.read(cx).uses_reported_activity())
        {
            if let Some(connected) = self.as_connected_mut() {
                connected.auth_state = AuthState::Ok;
            }
            view.update(cx, |view, cx| view.clear_thread_error(cx));
            cx.emit(StateChange);
            cx.notify();
        } else {
            self.reset(window, cx);
        }
    }

    fn spawn_external_agent_login(
        login: task::SpawnInTerminal,
        workspace: Entity<Workspace>,
        project: Entity<Project>,
        method: acp_v2::AuthMethodId,
        previous_attempt: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some(terminal_panel) = workspace.read(cx).panel::<TerminalPanel>(cx) else {
            return Task::ready(Err(anyhow!("Terminal panel is unavailable")));
        };

        window.spawn(cx, async move |cx| {
            let mut task = project
                .update(cx, |project, cx| {
                    project.agent_server_store().update(cx, |store, cx| {
                        store.prepare_login_command(login.clone(), cx)
                    })
                })
                .await?;
            task.shell = task::Shell::WithArguments {
                program: task.command.take().expect("login command should be set"),
                args: std::mem::take(&mut task.args),
                title_override: None,
            };

            let terminal = terminal_panel
                .update_in(cx, |terminal_panel, window, cx| {
                    terminal_panel.spawn_task(&task, window, cx)
                })?
                .await?;

            let success_patterns = match method.0.as_ref() {
                "claude-login" | GEMINI_TERMINAL_AUTH_METHOD_ID => vec![
                    "Login successful".to_string(),
                    "Type your message".to_string(),
                ],
                _ => Vec::new(),
            };
            if success_patterns.is_empty() {
                // No success patterns specified: wait for the process to exit and check exit code
                let exit_status = terminal
                    .read_with(cx, |terminal, cx| terminal.wait_for_completed_task(cx))?
                    .await;

                match exit_status {
                    Some(status) if status.success() => Ok(()),
                    Some(status) => Err(anyhow!(
                        "Login command failed with exit code: {:?}",
                        status.code()
                    )),
                    None => Err(anyhow!("Login command terminated without exit status")),
                }
            } else {
                // Look for specific output patterns to detect successful login
                let mut exit_status = terminal
                    .read_with(cx, |terminal, cx| terminal.wait_for_completed_task(cx))?
                    .fuse();

                let logged_in = cx
                    .spawn({
                        let terminal = terminal.clone();
                        async move |cx| {
                            loop {
                                cx.background_executor().timer(Duration::from_secs(1)).await;
                                let content =
                                    terminal.update(cx, |terminal, _cx| terminal.get_content())?;
                                if success_patterns
                                    .iter()
                                    .any(|pattern| content.contains(pattern))
                                {
                                    return anyhow::Ok(());
                                }
                            }
                        }
                    })
                    .fuse();
                futures::pin_mut!(logged_in);
                futures::select_biased! {
                    result = logged_in => {
                        if let Err(e) = result {
                            log::error!("{e}");
                            return Err(anyhow!("exited before logging in"));
                        }
                    }
                    _ = exit_status => {
                        if !previous_attempt
                            && project.read_with(cx, |project, _| project.is_via_remote_server())
                            && method.0.as_ref() == GEMINI_TERMINAL_AUTH_METHOD_ID
                        {
                            return cx
                                .update(|window, cx| {
                                    Self::spawn_external_agent_login(
                                        login,
                                        workspace,
                                        project.clone(),
                                        method,
                                        true,
                                        window,
                                        cx,
                                    )
                                })?
                                .await;
                        }
                        return Err(anyhow!("exited before logging in"));
                    }
                }
                terminal.update(cx, |terminal, _| terminal.kill_active_task())?;
                Ok(())
            }
        })
    }

    pub fn has_user_submitted_prompt(&self, cx: &App) -> bool {
        self.root_thread_view().is_some_and(|active| {
            active
                .read(cx)
                .thread
                .read(cx)
                .entries()
                .iter()
                .any(|entry| matches!(entry, AgentThreadEntry::UserMessage(_)))
        })
    }

    pub(super) fn render_auth_required_state(
        &self,
        connection: &Rc<dyn AgentConnection>,
        description: Option<&Entity<Markdown>>,
        pending_auth_method: Option<&acp_v2::AuthMethodId>,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let auth_methods = connection
            .auth_methods()
            .iter()
            .filter(|method| acp_thread::auth_methods::is_supported(method))
            .collect::<Vec<_>>();

        let agent_display_name = self.agent_display_name(connection.as_ref(), cx);

        let show_fallback_description =
            auth_methods.len() > 1 && description.is_none() && pending_auth_method.is_none();

        let auth_buttons = || {
            h_flex().justify_end().flex_wrap().gap_1().children(
                auth_methods.iter().enumerate().rev().map(|(ix, method)| {
                    let (method_id, name) = (method.method_id().clone(), method.name().to_string());
                    let agent_telemetry_id = connection.telemetry_id();

                    Button::new(method_id.0.clone(), name)
                        .label_size(LabelSize::Small)
                        .map(|this| {
                            if ix == 0 {
                                this.style(ButtonStyle::Tinted(TintColor::Accent))
                            } else {
                                this.style(ButtonStyle::Outlined)
                            }
                        })
                        .when_some(method.description(), |this, description| {
                            this.tooltip(crate::ui::description_tooltip(
                                description.into(),
                                connection.description_format(),
                            ))
                        })
                        .on_click({
                            cx.listener(move |this, _, window, cx| {
                                telemetry::event!(
                                    "Authenticate Agent Started",
                                    agent = agent_telemetry_id,
                                    method = method_id.0
                                );

                                this.authenticate(method_id.clone(), window, cx)
                            })
                        })
                }),
            )
        };

        if pending_auth_method.is_some() {
            return Callout::new()
                .icon(IconName::Info)
                .title(format!("Authenticating to {}…", agent_display_name))
                .actions_slot(
                    Icon::new(IconName::ArrowCircle)
                        .size(IconSize::Small)
                        .color(Color::Muted)
                        .with_rotate_animation(2)
                        .into_any_element(),
                )
                .into_any_element();
        }

        Callout::new()
            .icon(IconName::Info)
            .title(format!("Authenticate to {}", agent_display_name))
            .when(auth_methods.len() == 1, |this| {
                this.actions_slot(auth_buttons())
            })
            .description_slot(
                v_flex()
                    .text_ui(cx)
                    .map(|this| {
                        if show_fallback_description {
                            this.child(
                                Label::new("Choose one of the following authentication options:")
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        } else {
                            this.children(description.map(|desc| {
                                self.render_markdown(
                                    desc.clone(),
                                    MarkdownStyle::themed(MarkdownFont::Agent, window, cx),
                                    cx,
                                )
                            }))
                        }
                    })
                    .when(auth_methods.len() > 1, |this| {
                        this.gap_1().child(auth_buttons())
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn reauthenticate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_request_elicitations(cx);
        if let Some(active) = self.root_thread_view() {
            active.update(cx, |active, cx| active.clear_thread_error(cx));
        }
        let this = cx.weak_entity();
        let Some(connection) = self.as_connected().map(|c| c.connection.clone()) else {
            debug_panic!("This should not be possible");
            return;
        };
        window.defer(cx, |window, cx| {
            Self::handle_auth_required(this, AuthRequired::new(), connection, None, window, cx);
        })
    }

    pub(crate) fn logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.supports_logout() {
            return;
        }

        if let Some(active) = self.root_thread_view() {
            active.update(cx, |active, cx| active.clear_thread_error(cx));
        }
        let Some(connection) = self
            .as_connected()
            .map(|connected| connected.connection.clone())
        else {
            return;
        };
        let logout = connection.logout(cx);
        self.auth_task = Some(cx.spawn_in(window, {
            async move |this, cx| {
                let result = logout.await;
                this.update_in(cx, |this, window, cx| {
                    if let Err(err) = result {
                        if let Some(active) = this.root_thread_view() {
                            active.update(cx, |active, cx| active.handle_thread_error(err, cx));
                        }
                    } else {
                        this.cancel_request_elicitations(cx);
                        if let Some(connected) = this.as_connected_mut() {
                            connected.connection.refresh_auth_status(cx);
                            connected.auth_state = AuthState::Unauthenticated {
                                description: None,
                                pending_auth_method: None,
                            };
                            cx.emit(StateChange);
                            if let Some(view) = connected.active_view()
                                && view
                                    .read(cx)
                                    .message_editor
                                    .focus_handle(cx)
                                    .is_focused(window)
                            {
                                this.focus_handle.focus(window, cx)
                            }
                            cx.notify();
                        }
                    }
                    drop(this.auth_task.take());
                })
                .ok();
            }
        }));
    }
}
