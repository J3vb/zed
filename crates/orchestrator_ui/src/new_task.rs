//! The dialog for a task that the person makes without the coordinator.

use editor::Editor;
use gpui::{
    AnyElement, App, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    WeakEntity, Window, prelude::*,
};
use orchestrator::{Group, Kind, Model, NewTask, State, TaskId};
use pc_link::PcKind;
use ui::prelude::*;
use workspace::{ModalView, Workspace};

use crate::{
    manager::Orchestrator,
    models,
    parts::{Choice, field, main_button, note, picker, side_button},
    words,
};

const LET_COORDINATOR_CHOOSE: &str = "Let the coordinator choose";

pub(crate) struct NewTaskDialog {
    orchestrator: Entity<Orchestrator>,
    project: String,
    prompt: Entity<Editor>,
    model: Option<Model>,
    pc: PcKind,
    start_after: Option<TaskId>,
    error: Option<SharedString>,
    is_starting: bool,
}

impl EventEmitter<DismissEvent> for NewTaskDialog {}
impl ModalView for NewTaskDialog {}

impl Focusable for NewTaskDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.prompt.focus_handle(cx)
    }
}

pub(crate) fn open(
    orchestrator: Entity<Orchestrator>,
    project: String,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = workspace.upgrade() else {
        return;
    };
    workspace.update(cx, |workspace, cx| {
        workspace.toggle_modal(window, cx, |window, cx| {
            let prompt = cx.new(|cx| {
                let mut editor = Editor::auto_height(4, 14, window, cx);
                editor.set_placeholder_text("Describe the result you want", window, cx);
                editor
            });
            NewTaskDialog {
                pc: orchestrator.read(cx).default_pc(cx),
                orchestrator,
                project,
                prompt,
                model: None,
                start_after: None,
                error: None,
                is_starting: false,
            }
        });
    });
}

impl NewTaskDialog {
    fn start(&mut self, cx: &mut Context<Self>) {
        let prompt = self.prompt.read(cx).text(cx);
        if prompt.trim().is_empty() {
            self.error = Some("Say what should be done first".into());
            cx.notify();
            return;
        }
        if self.is_starting {
            return;
        }
        let new = NewTask {
            project: self.project.clone(),
            title: String::new(),
            prompt,
            kind: Kind::Code,
            model_allowed: self.model.is_some(),
            model: self.model.clone(),
            start_after: self.start_after,
            request: None,
            may: None,
            context: None,
        };
        let pc = self.pc;
        let adding = self
            .orchestrator
            .update(cx, |orchestrator, cx| orchestrator.add(new, pc, cx));
        self.is_starting = true;
        cx.spawn(async move |this, cx| {
            let result = adding.await;
            this.update(cx, |this, cx| {
                this.is_starting = false;
                match result {
                    Ok(_) => cx.emit(DismissEvent),
                    Err(error) => {
                        this.error = Some(format!("{error:#}").into());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn choose(
        &self,
        change: impl Fn(&mut Self) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        move |_, cx| {
            this.update(cx, |this, cx| {
                change(this);
                this.error = None;
                cx.notify();
            })
            .ok();
        }
    }
}

fn row(label: &'static str, picker: AnyElement, text: Option<SharedString>) -> Div {
    v_flex()
        .gap_1()
        .child(note(label))
        .child(picker)
        .children(text.map(note))
}

impl Render for NewTaskDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let orchestrator = self.orchestrator.read(cx);
        let mut choices = vec![Choice::new(
            LET_COORDINATOR_CHOOSE,
            self.model.is_none(),
            self.choose(|this| this.model = None, cx),
        )];
        choices.extend(orchestrator.models(self.pc, cx).into_iter().map(|model| {
            Choice::new(
                models::full_name(&model),
                self.model.as_ref() == Some(&model),
                self.choose(move |this| this.model = Some(model.clone()), cx),
            )
        }));
        let model = picker(
            "task-model",
            self.model
                .as_ref()
                .map_or_else(|| LET_COORDINATOR_CHOOSE.into(), models::full_name),
            choices,
        );

        let first = self
            .start_after
            .and_then(|first| orchestrator.task(first, cx));
        let runs_on = orchestrator.is_paired(cx).then(|| {
            let choices = [PcKind::Desktop, PcKind::Laptop]
                .map(|pc| {
                    Choice::new(
                        pc.label(),
                        self.pc == pc,
                        self.choose(
                            move |this| {
                                if this.pc != pc {
                                    // The other PC can have other models.
                                    this.model = None;
                                    this.start_after = None;
                                }
                                this.pc = pc;
                            },
                            cx,
                        ),
                    )
                })
                .into();
            row(
                "Runs on",
                picker("task-pc", self.pc.label().to_string(), choices),
                my_pcs_ui::when_off(self.pc, cx).map(Into::into),
            )
        });

        let mut choices = vec![Choice::new(
            "Nothing",
            self.start_after.is_none(),
            self.choose(|this| this.start_after = None, cx),
        )];
        choices.extend(
            orchestrator
                .tasks(&self.project, cx)
                .into_iter()
                .filter(|shown| {
                    words::group(shown) != Group::Done
                        && !matches!(shown.row.task.state, State::Done(_))
                })
                .map(|shown| {
                    let id = shown.row.task.id;
                    let pc = shown.pc;
                    Choice::new(
                        shown.row.task.title,
                        self.start_after == Some(id),
                        self.choose(
                            move |this| {
                                this.start_after = Some(id);
                                if this.pc != pc {
                                    this.model = None;
                                }
                                this.pc = pc;
                            },
                            cx,
                        ),
                    )
                }),
        );
        let start_after = picker(
            "task-start-after",
            first.map_or_else(|| "Nothing".into(), |first| first.row.task.title),
            choices,
        );

        v_flex()
            .key_context("NewTaskDialog")
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.start(cx)))
            .elevation_3(cx)
            .w(rems(34.))
            .p_4()
            .gap_4()
            .child(Headline::new("New task").size(HeadlineSize::Small))
            .child(
                v_flex()
                    .gap_1()
                    .child(note("What should be done?"))
                    .child(field(cx).child(self.prompt.clone())),
            )
            .child(row("Model", model, None))
            .children(runs_on)
            .child(row(
                "Start after",
                start_after,
                self.start_after.map(|_| {
                    "Starts when that task is done, with its code. Both run on the same PC.".into()
                }),
            ))
            .children(
                self.error
                    .clone()
                    .map(|error| Label::new(error).size(LabelSize::Small).color(Color::Error)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        main_button("start-task", "Start task")
                            .disabled(self.is_starting)
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    )
                    .child(
                        side_button("cancel", "Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    ),
            )
    }
}
