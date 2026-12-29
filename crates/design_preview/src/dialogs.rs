use gpui::{
    Context, DismissEvent, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window,
};
use ui::{CommonAnimationExt, prelude::*};
use workspace::{ModalView, Workspace};

use crate::{
    names,
    parts::{buttons, inset, main_button, note, side_button},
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

impl Render for PreviewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, text, list, actions) = match self.name.as_ref() {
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
                                .color(Color::Accent)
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
                    .child(Icon::new(IconName::Warning).color(Color::Warning))
                    .child(Headline::new(title).size(HeadlineSize::Small)),
            )
            .child(Label::new(text).color(Color::Muted))
            .child(list)
            .child(buttons(actions))
    }
}
