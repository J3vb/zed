//! The form to change what a skill says.

use editor::Editor;

use gpui::{Context, Entity, EventEmitter, Render, Window, prelude::*};
use my_pcs_ui::{buttons, main_button, note, side_button};
use settings::SoftWrap;
use ui::prelude::*;

use crate::{learn::has_secret, store::Content};

pub(crate) enum EditEvent {
    Save(Content),
    Cancel,
}

pub(crate) struct EditSkill {
    title: SharedString,
    /// Of a file of the person, only the steps.
    has_only_steps: bool,
    before: Content,
    description: Entity<Editor>,
    when: Entity<Editor>,
    steps: Entity<Editor>,
    problem: Option<SharedString>,
}

impl EventEmitter<EditEvent> for EditSkill {}

impl EditSkill {
    pub fn new(
        title: String,
        content: Content,
        has_only_steps: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor = |text: &str, min: usize, max: usize, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut editor = Editor::auto_height(min, max, window, cx);
                editor.set_soft_wrap_mode(SoftWrap::EditorWidth, cx);
                editor.set_text(text, window, cx);
                editor
            })
        };
        Self {
            title: format!("Edit {title}").into(),
            has_only_steps,
            description: editor(&content.description, 1, 4, cx),
            when: editor(&content.when, 1, 4, cx),
            steps: editor(&content.steps, 6, 30, cx),
            before: content,
            problem: None,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let text = |editor: &Entity<Editor>, cx: &Context<Self>| {
            editor.read(cx).text(cx).trim().to_string()
        };
        let mut content = Content {
            description: text(&self.description, cx),
            when: text(&self.when, cx),
            steps: text(&self.steps, cx),
        };
        if self.has_only_steps {
            content.description = self.before.description.clone();
            content.when = self.before.when.clone();
        }
        self.problem = if content.steps.is_empty() {
            Some("Write what agents have to do.".into())
        } else if content.description.is_empty() && !self.has_only_steps {
            Some("Write what this skill does, in one sentence.".into())
        } else if has_secret(&[&content.description, &content.when, &content.steps]) {
            Some("This looks like it has a password or key in it. Take that out first.".into())
        } else {
            cx.emit(EditEvent::Save(content));
            None
        };
        cx.notify();
    }

    fn field(&self, label: &'static str, editor: &Entity<Editor>, cx: &Context<Self>) -> Div {
        let colors = cx.theme().colors();
        v_flex().gap_1().child(note(label)).child(
            div()
                .w_full()
                .px_2()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .bg(colors.editor_background)
                .child(editor.clone()),
        )
    }
}

impl Render for EditSkill {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_6()
            .child(Headline::new(self.title.clone()).size(HeadlineSize::Large))
            .when(!self.has_only_steps, |this| {
                this.child(self.field("What it does", &self.description, cx))
                    .child(self.field("When agents use it", &self.when, cx))
            })
            .child(self.field("What they do", &self.steps, cx))
            .children(
                self.problem
                    .clone()
                    .map(|problem| Label::new(problem).color(Color::Error)),
            )
            .child(buttons([
                main_button("save-skill", "Save")
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                side_button("cancel-edit", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(EditEvent::Cancel))),
            ]))
    }
}
