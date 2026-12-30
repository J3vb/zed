//! A question with a short list and a few buttons.

use futures::channel::oneshot;
use gpui::{
    App, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window,
    prelude::*,
};
use ui::{CommonAnimationExt as _, prelude::*};
use workspace::{ModalView, MultiWorkspace, Workspace};

use crate::parts::{buttons, inset, main_button, note, side_button, working_color};

/// More does not fit nicely, and nobody reads it.
const MAX_ROWS: usize = 8;

pub(crate) enum RowKind {
    Working,
    Project,
    File,
}

pub(crate) struct Row {
    pub kind: RowKind,
    pub name: SharedString,
    pub state: SharedString,
}

pub(crate) struct Question {
    pub title: SharedString,
    pub text: SharedString,
    pub rows: Vec<Row>,
    /// The first one stands out. "Cancel" comes after them.
    pub buttons: Vec<SharedString>,
}

pub(crate) struct QuestionDialog {
    question: Question,
    answer: Option<oneshot::Sender<usize>>,
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for QuestionDialog {}
impl ModalView for QuestionDialog {}

impl Focusable for QuestionDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) fn workspace_of(window: &Window, cx: &App) -> Option<Entity<Workspace>> {
    let multi_workspace = window.root::<MultiWorkspace>().flatten()?;
    Some(multi_workspace.read(cx).workspace().clone())
}

/// Gives the number of the button. A dialog that is closed gives an error.
pub(crate) fn ask(
    question: Question,
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> oneshot::Receiver<usize> {
    let (sender, receiver) = oneshot::channel();
    workspace.update(cx, |workspace, cx| {
        workspace.hide_modal(window, cx);
        workspace.toggle_modal(window, cx, |_, cx| QuestionDialog {
            question,
            answer: Some(sender),
            focus_handle: cx.focus_handle(),
        });
    });
    receiver
}

/// Shows that something takes a while. Gone after [`Workspace::hide_modal`].
pub(crate) fn show_progress(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let question = Question {
        title: title.into(),
        text: SharedString::default(),
        rows: vec![Row {
            kind: RowKind::Working,
            name: text.into(),
            state: SharedString::default(),
        }],
        buttons: Vec::new(),
    };
    drop(ask(question, workspace, window, cx));
}

impl Render for QuestionDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let question = &self.question;
        let rows = question.rows.iter().take(MAX_ROWS).map(|row| {
            let icon = match row.kind {
                RowKind::Working => Icon::new(IconName::LoadCircle)
                    .size(IconSize::Small)
                    .color(working_color(cx))
                    .with_rotate_animation(2)
                    .into_any_element(),
                RowKind::Project => Icon::new(IconName::Folder)
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .into_any_element(),
                RowKind::File => Icon::new(IconName::File)
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .into_any_element(),
            };
            let is_file = matches!(row.kind, RowKind::File);
            h_flex()
                .w_full()
                .gap_2()
                .child(icon)
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(row.name.clone())
                            .when(is_file, |this| this.buffer_font(cx))
                            .truncate(),
                    ),
                )
                .child(note(row.state.clone()))
        });
        let more = question.rows.len().saturating_sub(MAX_ROWS);
        let list = inset(cx).children(rows).when(more > 0, |this| {
            this.child(note(format!("and {more} more")))
        });
        let choices = question.buttons.iter().enumerate().map(|(index, label)| {
            let button = if index == 0 {
                main_button(("answer", index), label.clone())
            } else {
                side_button(("answer", index), label.clone())
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(answer) = this.answer.take() {
                    // Only fails when nobody waits for it any more.
                    answer.send(index).ok();
                }
                cx.emit(DismissEvent);
            }))
        });
        let cancel = side_button("cancel", "Cancel")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let has_buttons = !question.buttons.is_empty();
        let actions = buttons(choices.chain([cancel]).collect::<Vec<_>>());
        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("QuestionDialog")
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .elevation_3(cx)
            .w(rems(32.))
            .p_4()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .when(has_buttons, |this| {
                        this.child(Icon::new(IconName::Warning).color(Color::Warning))
                    })
                    .child(Headline::new(question.title.clone()).size(HeadlineSize::Small)),
            )
            .when(!question.text.is_empty(), |this| {
                this.child(Label::new(question.text.clone()).color(Color::Muted))
            })
            .when(!question.rows.is_empty(), |this| this.child(list))
            .when(has_buttons, |this| this.child(actions))
    }
}
