use gpui::{
    Context, DismissEvent, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window,
};
use ui::{CommonAnimationExt, prelude::*};
use workspace::{ModalView, Workspace};

use crate::{
    names,
    parts::{
        buttons, inset, main_button, note, side_button, text_area, wide_picker, working_color,
    },
};

pub(crate) struct PreviewDialog {
    name: SharedString,
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for PreviewDialog {}
impl ModalView for PreviewDialog {}

impl Focusable for PreviewDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) fn open(
    name: SharedString,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    workspace.toggle_modal(window, cx, |_, cx| PreviewDialog {
        name,
        focus_handle: cx.focus_handle(),
    });
}

pub(crate) fn close(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(dialog) = workspace.active_modal::<PreviewDialog>(cx) {
        dialog.update(cx, |_, cx| cx.emit(DismissEvent));
    }
}

fn list_row(icon: IconName, name: &'static str, state: &'static str, code: bool, cx: &App) -> Div {
    h_flex()
        .w_full()
        .gap_2()
        .child(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
        .child(
            div()
                .flex_1()
                .child(Label::new(name).when(code, |this| this.buffer_font(cx))),
        )
        .child(note(state))
}

impl PreviewDialog {
    fn shell(&self, title: &'static str, warning: bool, cx: &mut Context<Self>) -> Div {
        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("DesignPreviewDialog")
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .elevation_3(cx)
            .w(rems(32.))
            .p_4()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .when(warning, |this| {
                        this.child(Icon::new(IconName::Warning).color(Color::Warning))
                    })
                    .child(Headline::new(title).size(HeadlineSize::Small)),
            )
    }

    fn new_task(&self, cx: &mut Context<Self>) -> Div {
        let choice = |label: &'static str, value: &'static str, explanation: &'static str| {
            v_flex()
                .gap_1()
                .child(note(label))
                .child(wide_picker(value, cx))
                .when(!explanation.is_empty(), |this| {
                    this.child(note(explanation))
                })
        };
        let fields = [
            choice("Model", "Let the coordinator choose", ""),
            choice("Runs on", "Desktop", "Stops when this PC is off."),
            choice(
                "Start after",
                "Add author filter",
                "Starts when that task is done, with its code. Both run on the same PC.",
            ),
        ];
        let description = v_flex()
            .gap_1()
            .child(note("What should be done?"))
            .child(text_area("Write tests for the author filter.", cx));
        self.shell("New task", false, cx)
            .child(description)
            .children(fields)
            .child(buttons([
                main_button("start-task", "Start task"),
                side_button("cancel", "Cancel"),
            ]))
    }
}

impl Render for PreviewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.name == "new_task" {
            return self.new_task(cx).into_any_element();
        }
        if self.name == "discard_task" {
            return self
                .shell("Discard these changes?", true, cx)
                .child(
                    Label::new(
                        "The changes in 4 files are deleted from the laptop. You cannot undo \
                         this. The chat of this task stays.",
                    )
                    .color(Color::Muted),
                )
                .child(buttons([
                    side_button("discard-changes", "Discard changes").color(Color::Error),
                    side_button("cancel", "Cancel"),
                ]))
                .into_any_element();
        }
        let (title, text, list, actions) = match self.name.as_ref() {
            "close_tasks" => (
                "2 tasks still work on this PC",
                "They stop when you close Zed. On the laptop they can go on, together with this \
                 chat. Zed first commits and pushes their own branches, so the laptop has the \
                 files.",
                inset(cx).children(
                    [
                        ("Find duplicate books", "Qwen4 35B"),
                        ("Add author filter", "ChatGPT"),
                    ]
                    .map(|(task, model)| {
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(IconName::LoadCircle)
                                    .size(IconSize::Small)
                                    .color(working_color(cx))
                                    .with_rotate_animation(2),
                            )
                            .child(div().flex_1().child(Label::new(task)))
                            .child(note(model))
                    }),
                ),
                [
                    main_button("push-and-move", "Commit, push and move"),
                    side_button("stop", "Stop them and close"),
                    side_button("cancel", "Cancel"),
                ],
            ),
            "busy" => (
                "This chat is still working",
                "Move it to the laptop now, or when the task is done? If some files are not in \
                 Git by then, Zed asks about them first.",
                inset(cx).child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::LoadCircle)
                                .size(IconSize::Small)
                                .color(working_color(cx))
                                .with_rotate_animation(2),
                        )
                        .child(Label::new("Running the tests on the desktop")),
                ),
                [
                    main_button("when-done", "Move when done"),
                    side_button("now", "Stop and move now"),
                    side_button("cancel", "Cancel"),
                ],
            ),
            "close" => (
                "Close Zed?",
                "You still have files that are not in Git. Your other PC cannot see them.",
                inset(cx)
                    .child(list_row(
                        IconName::Folder,
                        "zed",
                        "3 files, branch dev",
                        false,
                        cx,
                    ))
                    .child(list_row(
                        IconName::Folder,
                        names::CHAT_PROJECT,
                        "1 commit not pushed",
                        false,
                        cx,
                    )),
                [
                    main_button("push", "Commit and push"),
                    side_button("close", "Close anyway"),
                    side_button("cancel", "Cancel"),
                ],
            ),
            _ => (
                "Move this chat to the laptop?",
                "3 files in zed are not in Git yet, so the laptop does not have them.",
                inset(cx)
                    .child(list_row(
                        IconName::File,
                        "export_button.rs",
                        "changed",
                        true,
                        cx,
                    ))
                    .child(list_row(IconName::File, "export.rs", "changed", true, cx))
                    .child(list_row(IconName::File, "export_tests.rs", "new", true, cx)),
                [
                    main_button("push-and-move", "Commit, push and move"),
                    side_button("move", "Move without them"),
                    side_button("cancel", "Cancel"),
                ],
            ),
        };
        self.shell(title, true, cx)
            .child(Label::new(text).color(Color::Muted))
            .child(list)
            .child(buttons(actions))
            .into_any_element()
    }
}
