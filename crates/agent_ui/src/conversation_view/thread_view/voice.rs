//! Talking in the message box: dictating a message, or a spoken conversation
//! with the agent.

mod strip;
mod tasks;

use std::ops::Range;

use audio::MicrophoneError;
use gpui::Global;
use voice_chat::{VoiceMode, VoiceModels, VoiceSession, VoiceSessionEvent};

use super::*;
use crate::local_engine_install::{CountingClient, InstallProgress};

const CHECK_INTERVAL: Duration = Duration::from_secs(1);
const UNCLEAR_NOTICE_DURATION: Duration = Duration::from_secs(4);

/// The only chat that uses the microphone at the moment.
struct ActiveVoiceChat(WeakEntity<ThreadView>);

impl Global for ActiveVoiceChat {}

#[derive(Default)]
pub(super) struct VoiceChat {
    session: Option<Entity<VoiceSession>>,
    subscriptions: Vec<Subscription>,
    watch: Option<Task<()>>,
    notice: Option<VoiceNotice>,
    /// Shows that the last words were not understood, until this is dropped.
    unclear: Option<Task<()>>,
    download: Option<(Arc<InstallProgress>, Task<()>)>,
    /// What to start after the download or after a problem is solved.
    wanted: Option<VoiceMode>,
    spoken: SpokenWords,
    read_aloud: ReadPosition,
    tasks: tasks::SpokenTasks,
}

#[derive(Clone, Debug, PartialEq)]
enum VoiceNotice {
    Setup,
    DownloadStopped,
    NoMicrophone,
    MicrophoneBlocked,
    NoModel,
    Failed(SharedString),
}

/// The words of the current turn in the message box.
#[derive(Clone, Debug, Default)]
enum SpokenWords {
    #[default]
    None,
    At(Range<editor::Anchor>),
    /// They were deleted or sent while the person was still talking.
    Discarded,
}

/// How far the answers in the thread have been handed to the voice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ReadPosition {
    entry: usize,
    bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Unread {
    Text(String),
    EndOfAnswer,
}

impl ReadPosition {
    /// Returns what was added since the last call. Only the last entry can
    /// still grow, unless the agent is finished.
    fn take_unread(
        &mut self,
        entry_count: usize,
        is_finished: bool,
        text: impl Fn(usize) -> String,
    ) -> Vec<Unread> {
        let mut unread = Vec::new();
        while self.entry < entry_count {
            let text = text(self.entry);
            if let Some(added) = text.get(self.bytes..)
                && !added.is_empty()
            {
                unread.push(Unread::Text(added.to_string()));
                self.bytes = text.len();
            }
            if self.entry + 1 == entry_count && !is_finished {
                break;
            }
            if self.bytes > 0 {
                unread.push(Unread::EndOfAnswer);
            }
            *self = Self {
                entry: self.entry + 1,
                bytes: 0,
            };
        }
        unread
    }
}

impl crate::AgentPanel {
    /// Starts talking as soon as this thread is open.
    pub fn talk_in_thread(
        &mut self,
        thread_id: crate::ThreadId,
        mode: VoiceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const ATTEMPTS: usize = 150;
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..ATTEMPTS {
                let is_done = this.update_in(cx, |this, window, cx| {
                    if this.active_thread_id(cx) != Some(thread_id) {
                        return false;
                    }
                    let Some(view) = this.active_thread_view(cx) else {
                        return false;
                    };
                    view.update(cx, |view, cx| view.toggle_voice(mode, window, cx));
                    true
                });
                if is_done.unwrap_or(true) {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
        })
        .detach();
    }
}

/// The local providers pass on the error of the HTTP client as plain text.
fn is_connection_error(message: &str) -> bool {
    message.contains("error sending request")
}

impl ThreadView {
    fn voice_mode(&self, cx: &App) -> Option<VoiceMode> {
        Some(self.voice_chat.session.as_ref()?.read(cx).mode())
    }

    fn toggle_voice(&mut self, mode: VoiceMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_mode(cx) == Some(mode) {
            self.stop_voice(cx);
        } else {
            self.start_voice(mode, window, cx);
        }
    }

    fn start_voice(&mut self, mode: VoiceMode, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_voice(cx);
        self.voice_chat.wanted = Some(mode);
        if self.voice_chat.download.is_some() {
            return;
        }
        if !VoiceModels::in_data_dir().is_installed() {
            self.voice_chat.notice = Some(VoiceNotice::Setup);
            return;
        }

        let this = cx.weak_entity();
        if let Some(active) = cx.try_global::<ActiveVoiceChat>()
            && active.0 != this
        {
            let previous = active.0.clone();
            if let Err(error) = previous.update(cx, |previous, cx| previous.stop_voice(cx)) {
                log::debug!("the previous voice chat is gone: {error:#}");
            }
        }

        let session = cx.new(|cx| VoiceSession::new(mode, VoiceModels::in_data_dir(), cx));
        if let Err(error) = session.update(cx, |session, cx| session.start(cx)) {
            self.voice_chat.notice = Some(VoiceNotice::Failed(format!("{error:#}").into()));
            return;
        }
        self.use_voice_session(session, window, cx);
        if mode == VoiceMode::Conversation {
            self.follow_voice_tasks(window, cx);
        }
        cx.set_global(ActiveVoiceChat(this));
    }

    fn use_voice_session(
        &mut self,
        session: Entity<VoiceSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.skip_unread_answers(cx);
        self.voice_chat.subscriptions = vec![
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe_in(&session, window, Self::handle_voice_event),
            cx.subscribe(&self.thread, |this, _, event, cx| match event {
                AcpThreadEvent::NewEntry | AcpThreadEvent::EntryUpdated(_) => {
                    this.read_answer_aloud(false, cx)
                }
                AcpThreadEvent::Stopped { .. } => this.read_answer_aloud(true, cx),
                _ => {}
            }),
        ];
        self.voice_chat.session = Some(session);
        self.voice_chat.watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHECK_INTERVAL).await;
                let is_running = this.update(cx, |this, cx| {
                    let is_shown = this.is_shown_in_agent_panel(cx);
                    if !is_shown {
                        this.stop_voice(cx);
                    } else if this.is_busy(cx)
                        && let Some(session) = &this.voice_chat.session
                    {
                        session.update(cx, |session, cx| session.stay_on(cx));
                    }
                    is_shown
                });
                if !is_running.unwrap_or(false) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Closes the microphone and the strip above the message box. Words that are
    /// in the message box stay.
    fn stop_voice(&mut self, cx: &mut Context<Self>) {
        self.voice_chat.session = None;
        self.voice_chat.subscriptions.clear();
        self.voice_chat.watch = None;
        self.voice_chat.notice = None;
        self.voice_chat.unclear = None;
        self.voice_chat.wanted = None;
        self.voice_chat.spoken = SpokenWords::None;
        self.voice_chat.tasks = Default::default();
        cx.notify();
    }

    fn stop_voice_with_notice(&mut self, notice: VoiceNotice, cx: &mut Context<Self>) {
        let mode = self.voice_mode(cx);
        self.stop_voice(cx);
        self.voice_chat.wanted = mode;
        self.voice_chat.notice = Some(notice);
    }

    fn is_busy(&self, cx: &App) -> bool {
        self.thread.read(cx).status() != ThreadStatus::Idle
    }

    /// The last thing the agent did since the last message, such as editing a
    /// file. `None` when it only talks.
    pub(in crate::conversation_view) fn current_work(&self, cx: &App) -> Option<SharedString> {
        let thread = self.thread.read(cx);
        let tool_call = thread
            .entries()
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry, AgentThreadEntry::UserMessage(_)))
            .find_map(|entry| match entry {
                AgentThreadEntry::ToolCall(tool_call) => Some(tool_call),
                _ => None,
            })?;
        let label = tool_call.label.read(cx).source();
        Some(voice_chat::without_markup(label.lines().next().unwrap_or_default()).into())
    }

    /// The local model that did not answer. Zed never switches to a paid model by
    /// itself, so the person has to choose.
    pub(super) fn unreachable_voice_model(&self, cx: &App) -> Option<SharedString> {
        let is_connection_error = match &self.thread_error {
            Some(ThreadError::StreamError { .. }) => true,
            Some(ThreadError::Other { message, .. }) => is_connection_error(message),
            _ => false,
        };
        if self.voice_mode(cx) != Some(VoiceMode::Conversation) || !is_connection_error {
            return None;
        }
        let thread = self.as_native_thread(cx)?;
        let model = thread.read(cx).model()?;
        crate::thread_target::is_local_provider(model.provider_id().0.as_ref())
            .then(|| model.name().0)
    }

    fn has_no_model(&self, cx: &App) -> bool {
        self.as_native_thread(cx)
            .is_some_and(|thread| thread.read(cx).model().is_none())
    }

    /// The microphone must not stay on for a chat nobody is looking at.
    fn is_shown_in_agent_panel(&self, cx: &Context<Self>) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };
        // A page of the left menu covers the chat while its panel stays open.
        !workspace.read(cx).has_page()
            && crate::AgentPanel::is_visible(&workspace, cx)
            && workspace
                .read(cx)
                .panel::<crate::AgentPanel>(cx)
                .and_then(|panel| panel.read(cx).active_thread_view(cx))
                .is_some_and(|view| view.entity_id() == cx.entity_id())
    }

    fn handle_voice_event(
        &mut self,
        session: &Entity<VoiceSession>,
        event: &VoiceSessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            VoiceSessionEvent::Hearing(text) => {
                self.voice_chat.unclear = None;
                self.show_spoken_words(text, window, cx);
            }
            VoiceSessionEvent::Said { text, interrupted } => {
                let mode = session.read(cx).mode();
                self.receive_spoken_message(text, mode, *interrupted, window, cx)
            }
            VoiceSessionEvent::Unclear { was_speech } => {
                self.show_spoken_words("", window, cx);
                self.voice_chat.spoken = SpokenWords::None;
                if *was_speech {
                    self.voice_chat.unclear = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(UNCLEAR_NOTICE_DURATION)
                            .await;
                        this.update(cx, |this, cx| {
                            this.voice_chat.unclear = None;
                            cx.notify();
                        })
                        .log_err();
                    }));
                }
            }
            VoiceSessionEvent::Silent => self.stop_voice(cx),
            VoiceSessionEvent::NoMicrophone(error) => self.stop_voice_with_notice(
                match error {
                    MicrophoneError::NotFound => VoiceNotice::NoMicrophone,
                    MicrophoneError::Blocked => VoiceNotice::MicrophoneBlocked,
                    MicrophoneError::Other(error) => VoiceNotice::Failed(error.clone().into()),
                },
                cx,
            ),
            VoiceSessionEvent::Failed(error) => {
                self.stop_voice_with_notice(VoiceNotice::Failed(error.clone()), cx)
            }
        }
        cx.notify();
    }

    /// Shows what was heard so far in the message box. Later guesses can change
    /// earlier words.
    fn show_spoken_words(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let previous = match std::mem::take(&mut self.voice_chat.spoken) {
            SpokenWords::None if text.is_empty() => return,
            SpokenWords::None => None,
            SpokenWords::At(range) => Some(range),
            SpokenWords::Discarded => {
                self.voice_chat.spoken = SpokenWords::Discarded;
                return;
            }
        };
        let range = self.message_editor.update(cx, |editor, cx| {
            editor.replace_spoken_text(previous, text, window, cx)
        });
        self.voice_chat.spoken = range.map_or(SpokenWords::Discarded, SpokenWords::At);
    }

    pub(crate) fn receive_spoken_message(
        &mut self,
        text: &str,
        mode: VoiceMode,
        interrupted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_conversation = mode == VoiceMode::Conversation;
        let is_about_task = is_conversation && self.hear_about_task(text, window, cx);
        let is_stop = is_conversation && !is_about_task && voice_chat::is_stop_command(text);
        let is_message = !is_stop && !is_about_task;
        self.show_spoken_words(if is_message { text } else { "" }, window, cx);
        let spoken = std::mem::take(&mut self.voice_chat.spoken);
        if mode == VoiceMode::Dictation {
            return;
        }
        if interrupted || is_stop {
            // The rest of the answer that was talked through stays silent.
            self.stop_reading_aloud(cx);
        }
        if is_stop && self.is_busy(cx) {
            self.cancel_generation(cx);
        }
        if !is_message {
            return;
        }
        if matches!(spoken, SpokenWords::Discarded) {
            return;
        }
        if self.has_no_model(cx) {
            self.stop_voice_with_notice(VoiceNotice::NoModel, cx);
            return;
        }
        // Talking through an answer replaces it, but work in progress is only
        // stopped when the person asks for that. The message then waits in line.
        if interrupted && self.current_work(cx).is_none() {
            self.interrupt_and_send(window, cx);
        } else {
            self.send(window, cx);
        }
    }

    fn stop_reading_aloud(&mut self, cx: &mut Context<Self>) {
        self.skip_unread_answers(cx);
        if let Some(session) = &self.voice_chat.session {
            session.update(cx, |session, cx| session.stop_speaking(cx));
        }
    }

    fn skip_unread_answers(&mut self, cx: &App) {
        self.voice_chat.read_aloud = ReadPosition {
            entry: self.thread.read(cx).entries().len(),
            bytes: 0,
        };
    }

    fn read_answer_aloud(&mut self, is_finished: bool, cx: &mut Context<Self>) {
        let Some(session) = self.voice_chat.session.clone() else {
            return;
        };
        let thread = self.thread.read(cx);
        let entries = thread.entries();
        let unread = self
            .voice_chat
            .read_aloud
            .take_unread(entries.len(), is_finished, |index| {
                entries
                    .get(index)
                    .map(|entry| spoken_text(entry, cx))
                    .unwrap_or_default()
            });
        session.update(cx, |session, cx| {
            for piece in unread {
                match piece {
                    Unread::Text(text) => session.answer(&text, cx),
                    Unread::EndOfAnswer => session.finish_answer(cx),
                }
            }
        });
    }

    fn download_voice_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let progress = Arc::new(InstallProgress::default());
        let http_client = Arc::new(CountingClient {
            http_client: cx.http_client(),
            progress: progress.clone(),
        });
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let install = VoiceModels::in_data_dir();
            let install = install.install(http_client, executor).fuse();
            futures::pin_mut!(install);
            let result = loop {
                let refresh = cx
                    .background_executor()
                    .timer(Duration::from_millis(250))
                    .fuse();
                futures::pin_mut!(refresh);
                futures::select_biased! {
                    result = install => break result,
                    _ = refresh => {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.voice_chat.download = None;
                match result {
                    Ok(()) => this.start_wanted_voice(window, cx),
                    Err(error) => {
                        log::error!("voice: {error:#}");
                        this.voice_chat.notice = Some(VoiceNotice::DownloadStopped);
                    }
                }
                cx.notify();
            })
            .log_err();
        });
        self.voice_chat.notice = None;
        self.voice_chat.download = Some((progress, task));
        cx.notify();
    }

    fn start_wanted_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.voice_chat.wanted.unwrap_or(VoiceMode::Dictation);
        self.start_voice(mode, window, cx);
    }

    #[cfg(test)]
    pub(in crate::conversation_view) fn has_no_model_notice(&self) -> bool {
        self.voice_chat.notice == Some(VoiceNotice::NoModel)
    }
}

/// The answer itself, without the agent's thoughts, tools or subagents.
fn spoken_text(entry: &AgentThreadEntry, cx: &App) -> String {
    let AgentThreadEntry::AssistantMessage(message) = entry else {
        return String::new();
    };
    if message.is_subagent_output {
        return String::new();
    }
    message
        .chunks
        .iter()
        .filter_map(|chunk| match chunk {
            AssistantMessageChunk::Message { block, .. } => Some(block),
            AssistantMessageChunk::Thought { .. } => None,
        })
        .flat_map(|block| block.markdowns())
        .map(|markdown| markdown.read(cx).source().to_string())
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_part_of_an_answer_once() {
        let mut position = ReadPosition { entry: 1, bytes: 0 };
        let mut read = |entries: &[&str], is_finished| {
            position.take_unread(entries.len(), is_finished, |index| {
                entries[index].to_string()
            })
        };
        let text = |text: &str| Unread::Text(text.to_string());

        assert_eq!(read(&["Old answer"], false), []);
        assert_eq!(read(&["Old answer", "Ik kijk"], false), [text("Ik kijk")]);
        assert_eq!(read(&["Old answer", "Ik kijk"], false), []);
        assert_eq!(
            read(&["Old answer", "Ik kijk even.", "", "Klaar"], false),
            [text(" even."), Unread::EndOfAnswer, text("Klaar")]
        );
        assert_eq!(
            read(&["Old answer", "Ik kijk even.", "", "Klaar."], true),
            [text("."), Unread::EndOfAnswer]
        );
        assert_eq!(
            read(&["Old answer", "Ik kijk even.", "", "Klaar."], true),
            []
        );
    }
}
