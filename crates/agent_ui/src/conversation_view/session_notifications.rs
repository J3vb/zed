use super::*;

impl ConversationView {
    pub(super) fn notify_with_sound(
        &mut self,
        caption: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "audio")]
        self.play_notification_sound(window, cx);
        self.show_notification(caption, window, cx);
    }

    pub(super) fn notify_for_action(
        &mut self,
        caption: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_notification = self.notification_tag.is_some();
        self.notify_with_sound(caption, window, cx);
        if !had_notification && self.notification_tag.is_some() {
            self.notification_for_action = true;
        }
    }

    pub(super) fn is_visible(
        &self,
        multi_workspace: &Entity<MultiWorkspace>,
        cx: &Context<Self>,
    ) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };

        let multi_workspace = multi_workspace.read(cx);
        multi_workspace.sidebar_open() && multi_workspace.is_threads_list_view_active(cx)
            || multi_workspace.workspace() == &workspace
                && self.is_visible_in_agent_panel(&workspace, cx)
    }

    fn is_visible_in_agent_panel(&self, workspace: &Entity<Workspace>, cx: &Context<Self>) -> bool {
        AgentPanel::is_visible(workspace, cx)
            && workspace
                .read(cx)
                .panel::<AgentPanel>(cx)
                .is_some_and(|panel| {
                    panel
                        .read(cx)
                        .visible_conversation_view()
                        .map(|conversation_view| conversation_view.entity_id())
                        == Some(cx.entity_id())
                })
    }

    fn agent_status_visible(&self, window: &Window, cx: &Context<Self>) -> bool {
        if !window.is_window_active() {
            return false;
        }

        if let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() {
            self.is_visible(&multi_workspace, cx)
        } else {
            self.workspace
                .upgrade()
                .is_some_and(|workspace| self.is_visible_in_agent_panel(&workspace, cx))
        }
    }

    #[cfg(feature = "audio")]
    fn play_notification_sound(&self, window: &Window, cx: &mut Context<Self>) {
        let visible = window.is_window_active()
            && if let Some(mw) = window.root::<MultiWorkspace>().flatten() {
                self.is_visible(&mw, cx)
            } else {
                self.workspace
                    .upgrade()
                    .is_some_and(|workspace| self.is_visible_in_agent_panel(&workspace, cx))
            };
        let settings = AgentSettings::get_global(cx);
        if settings.play_sound_when_agent_done.should_play(visible) {
            Audio::play_sound(Sound::AgentDone, cx);
        }
    }

    pub(super) fn show_notification(
        &mut self,
        caption: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.notification_tag.is_some() {
            return;
        }

        let settings = AgentSettings::get_global(cx);

        let should_notify = !self.agent_status_visible(window, cx);

        if !should_notify {
            return;
        }

        let Some(root_thread) = self.root_thread_view() else {
            return;
        };
        let root_thread = root_thread.read(cx).thread.read(cx);
        let root_thread_id = self.thread_id;
        let root_work_dirs = root_thread.work_dirs().cloned();
        let root_title = self.title_override(cx).or_else(|| root_thread.title());

        let title = root_title
            .clone()
            .unwrap_or_else(|| self.agent.agent_id().0);

        if settings.notify_when_agent_waiting != NotifyWhenAgentWaiting::Never {
            window.request_attention();
            self.post_system_notification(
                caption.into(),
                title,
                root_thread_id,
                root_work_dirs,
                root_title,
                window,
                cx,
            );
        }
    }

    pub(super) fn dismiss_notification_if_resumed(
        &mut self,
        request_resolved: bool,
        cx: &mut Context<Self>,
    ) {
        if self.notification_tag.is_none() {
            return;
        }
        let Some(connected) = self.as_connected() else {
            return;
        };
        let root_state = self.root_session_id.as_ref().and_then(|session_id| {
            connected.threads.get(session_id).map(|view| {
                let thread = view.read(cx).thread.read(cx);
                (
                    thread.foreground_activity(),
                    thread.uses_reported_activity(),
                )
            })
        });
        // Local permission settlement can complete the turn without exposing a Running
        // transition. A reported RequiresAction state, however, remains authoritative
        // until the agent reports progress.
        if !matches!(root_state, Some((ForegroundActivity::Running, _)))
            && !(request_resolved
                && self.notification_for_action
                && matches!(
                    root_state,
                    Some((ForegroundActivity::Idle, _))
                        | Some((ForegroundActivity::RequiresAction, false))
                ))
        {
            return;
        }
        let still_waiting = connected.threads.values().any(|view| {
            let thread = view.read(cx).thread.read(cx);
            thread.uses_reported_activity()
                && thread.foreground_activity() == ForegroundActivity::RequiresAction
                || thread.pending_permission_requests().next().is_some()
                || thread.entries().iter().any(|entry| {
                    let AgentThreadEntry::Elicitation(id) = entry else {
                        return false;
                    };
                    thread.elicitation(id).is_some_and(|(_, elicitation)| {
                        matches!(elicitation.status, ElicitationStatus::Pending { .. })
                    })
                })
        });
        if !still_waiting {
            self.dismiss_notifications(cx);
        }
    }

    fn post_system_notification(
        &mut self,
        caption: SharedString,
        title: SharedString,
        root_thread_id: ThreadId,
        root_work_dirs: Option<PathList>,
        root_title: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tag = NotificationTag::new(format!("agent-thread-{:?}", cx.entity_id()));
        let workspace = self.workspace.clone();
        let agent = self.connection_key.clone();
        let view = cx.weak_entity();
        let handle = window.window_handle().downcast::<MultiWorkspace>();
        let project_name = workspace.upgrade().and_then(|workspace| {
            workspace
                .read(cx)
                .project()
                .read(cx)
                .visible_worktrees(cx)
                .next()
                .map(|worktree| worktree.read(cx).root_name_str().to_string())
        });
        let body = match project_name {
            Some(project_name) => format!("{caption} · {project_name}").into(),
            None => caption,
        };
        super::super::system_notifications::show(cx, tag.clone(), title, body, move |cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |view, cx| {
                    view.dismiss_notifications(cx);
                });
            }
            let Some(handle) = handle else { return };
            cx.activate(true);
            handle
                .update(cx, |multi_workspace, window, cx| {
                    window.activate_window();
                    if let Some(workspace) = workspace.upgrade() {
                        multi_workspace.activate(workspace.clone(), None, window, cx);
                        workspace.update(cx, |workspace, cx| {
                            workspace.reveal_panel::<AgentPanel>(window, cx);
                            if let Some(panel) = workspace.panel::<AgentPanel>(cx) {
                                panel.update(cx, |panel, cx| {
                                    panel.load_agent_thread(
                                        agent,
                                        root_thread_id,
                                        root_work_dirs,
                                        root_title,
                                        true,
                                        AgentThreadSource::AgentPanel,
                                        window,
                                        cx,
                                    );
                                });
                            }
                            workspace.focus_panel::<AgentPanel>(window, cx);
                        });
                    }
                })
                .log_err();
        });
        self.notification_tag = Some(tag);
        let dismiss_if_visible =
            |this: &mut ConversationView,
             window: &mut Window,
             cx: &mut Context<ConversationView>| {
                if this.agent_status_visible(window, cx) {
                    this.dismiss_notifications(cx);
                }
            };
        self.notification_subscriptions
            .push(cx.observe_window_activation(window, dismiss_if_visible));
        if let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() {
            self.notification_subscriptions.push(cx.observe_in(
                &multi_workspace,
                window,
                move |this, _, window, cx| dismiss_if_visible(this, window, cx),
            ));
        }
        if let Some(panel) = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).panel::<AgentPanel>(cx))
        {
            self.notification_subscriptions.push(cx.subscribe_in(
                &panel,
                window,
                move |this, _, event: &AgentPanelEvent, window, cx| {
                    if matches!(
                        event,
                        AgentPanelEvent::ActiveViewChanged | AgentPanelEvent::ActiveViewFocused
                    ) {
                        dismiss_if_visible(this, window, cx);
                    }
                },
            ));
        }
    }

    pub(crate) fn dismiss_notifications(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tag) = self.notification_tag.take() else {
            return false;
        };
        self.notification_for_action = false;
        super::super::system_notifications::dismiss(cx, &tag);
        self.notification_subscriptions.clear();
        true
    }
}
