use super::*;

pub(super) async fn setup_conversation_view_with_initial_content(
    agent: impl AgentServer + 'static,
    initial_content: AgentInitialContent,
    cx: &mut TestAppContext,
) -> (Entity<ConversationView>, &mut VisualTestContext) {
    setup_conversation_view_with_initial_content_opt(agent, Some(initial_content), cx).await
}

pub(super) async fn setup_conversation_view_with_initial_content_opt(
    agent: impl AgentServer + 'static,
    initial_content: Option<AgentInitialContent>,
    cx: &mut TestAppContext,
) -> (Entity<ConversationView>, &mut VisualTestContext) {
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));

    let agent_key = Agent::Custom { id: "Test".into() };

    let conversation_view = cx.update(|window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                Rc::new(agent),
                connection_store.clone(),
                agent_key.clone(),
                None,
                None,
                None,
                None,
                initial_content,
                workspace.downgrade(),
                project,
                Some(thread_store),
                AgentThreadSource::AgentPanel,
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();

    (conversation_view, cx)
}

pub(super) fn add_to_workspace(
    conversation_view: Entity<ConversationView>,
    cx: &mut VisualTestContext,
) {
    add_to_workspace_with_size(conversation_view, false, cx);
}

pub(super) fn add_to_workspace_with_size(
    conversation_view: Entity<ConversationView>,
    fill_space: bool,
    cx: &mut VisualTestContext,
) {
    let workspace =
        conversation_view.read_with(cx, |thread_view, _cx| thread_view.workspace.clone());

    workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(
                Box::new(cx.new(|_| ThreadViewItem {
                    conversation_view: conversation_view.clone(),
                    fill_space,
                })),
                None,
                true,
                window,
                cx,
            );
        })
        .unwrap();
}

struct ThreadViewItem {
    conversation_view: Entity<ConversationView>,
    fill_space: bool,
}

impl Item for ThreadViewItem {
    type Event = ();

    fn include_in_nav_history() -> bool {
        false
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "Test".into()
    }
}

impl EventEmitter<()> for ThreadViewItem {}

impl Focusable for ThreadViewItem {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.conversation_view.read(cx).focus_handle(cx)
    }
}

impl Render for ThreadViewItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Render the title editor in the element tree too. In the real app
        // it is part of the agent panel
        let title_editor = self
            .conversation_view
            .read(cx)
            .active_thread()
            .map(|t| t.read(cx).title_editor.clone());

        v_flex()
            .when(self.fill_space, |this| this.size_full())
            .children(title_editor)
            .child(self.conversation_view.clone())
    }
}

pub(super) fn build_test_thread(
    connection: Rc<dyn AgentConnection>,
    project: Entity<Project>,
    name: &'static str,
    session_id: acp_v2::SessionId,
    cx: &mut App,
) -> Entity<AcpThread> {
    let action_log = cx.new(|_| ActionLog::new(project.clone()));
    cx.new(|cx| {
        AcpThread::new(
            None,
            Some(name.into()),
            None,
            connection,
            project,
            action_log,
            session_id,
            watch::Receiver::constant(
                acp_v2::PromptCapabilities::new()
                    .image(acp_v2::PromptImageCapabilities::new())
                    .audio(acp_v2::PromptAudioCapabilities::new())
                    .embedded_context(acp_v2::PromptEmbeddedContextCapabilities::new()),
            ),
            cx,
        )
    })
}
