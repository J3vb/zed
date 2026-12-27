use anyhow::{Result, anyhow};
use editor::{Editor, EditorEvent};
use gpui::{Context, Entity, Focusable as _, Subscription, Window, prelude::*};
use language::language_settings::SoftWrap;
use second_brain::{
    NoteDocument, PERSON, SecondBrain, SecondBrainError, WorkspaceProject, WriteNoteRequest,
    WriteNoteResult, slugify_title,
};
use ui::{Callout, ContextMenu, DropdownMenu, IconPosition, Severity, TintColor, prelude::*};

use crate::{
    second_brain_page::{SecondBrainPage, Tab},
    store::SecondBrainStore,
};

/// Where a new note goes.
#[derive(Clone, PartialEq)]
pub(crate) enum NoteTarget {
    Shared,
    Project(String),
    /// The project of the open folder, which has no notes yet.
    NewProject(WorkspaceProject),
}

/// What is being written, without the views. Kept by the store, so that opening
/// another page does not lose it.
#[derive(Clone)]
pub(crate) struct Draft {
    pub(crate) original: Option<NoteDocument>,
    pub(crate) target: NoteTarget,
    pub(crate) title: String,
    pub(crate) body: String,
}

impl Draft {
    fn is_changed(&self) -> bool {
        match &self.original {
            Some(original) => self.title != original.title || self.body != original.content,
            None => !self.title.trim().is_empty() || !self.body.trim().is_empty(),
        }
    }
}

enum Problem {
    Message(SharedString),
    Secret(SharedString),
    /// The note was changed on disk while it was open here.
    ChangedMeanwhile,
}

pub(crate) struct NoteEditor {
    pub(crate) original: Option<NoteDocument>,
    target: NoteTarget,
    title: Entity<Editor>,
    body: Entity<Editor>,
    problem: Option<Problem>,
    saving: bool,
    _subscriptions: [Subscription; 2],
}

impl NoteEditor {
    pub(crate) fn new(
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<SecondBrainPage>,
    ) -> Self {
        let title = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Title", window, cx);
            editor.set_text(draft.title, window, cx);
            editor
        });
        let body = cx.new(|cx| {
            let mut editor = Editor::auto_height_unbounded(12, window, cx);
            editor.set_placeholder_text("Write in Markdown…", window, cx);
            editor.set_soft_wrap_mode(SoftWrap::EditorWidth, cx);
            editor.set_text(draft.body, window, cx);
            editor
        });
        let keep_draft = |page: &mut SecondBrainPage,
                          _: Entity<Editor>,
                          event: &EditorEvent,
                          cx: &mut Context<SecondBrainPage>| {
            if matches!(event, EditorEvent::BufferEdited) {
                page.keep_draft(cx);
            }
        };
        let subscriptions = [
            cx.subscribe(&title, keep_draft),
            cx.subscribe(&body, keep_draft),
        ];
        let focus_handle = if draft.original.is_some() {
            body.focus_handle(cx)
        } else {
            title.focus_handle(cx)
        };
        focus_handle.focus(window, cx);
        Self {
            original: draft.original,
            target: draft.target,
            title,
            body,
            problem: None,
            saving: false,
            _subscriptions: subscriptions,
        }
    }

    fn draft(&self, cx: &App) -> Draft {
        Draft {
            original: self.original.clone(),
            target: self.target.clone(),
            title: self.title.read(cx).text(cx),
            body: self.body.read(cx).text(cx),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_text(&self, title: &str, body: &str, window: &mut Window, cx: &mut App) {
        self.title
            .update(cx, |editor, cx| editor.set_text(title, window, cx));
        self.body
            .update(cx, |editor, cx| editor.set_text(body, window, cx));
    }

    pub(crate) fn is_changed(&self, cx: &App) -> bool {
        self.draft(cx).is_changed()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SaveMode {
    Normal,
    /// Next to the version on disk, as a note of its own.
    AsCopy,
    /// Over the version on disk, chosen after seeing that it changed.
    Replace,
}

enum SaveOutcome {
    Saved { path: String },
    ChangedMeanwhile,
    Secret(String),
}

fn save_draft(brain: &SecondBrain, draft: Draft, mode: SaveMode) -> Result<SaveOutcome> {
    let title = match draft.title.trim() {
        "" => return Err(anyhow!("Give the note a title first.")),
        title => title.to_string(),
    };
    let original = draft.original.filter(|_| mode != SaveMode::AsCopy);
    let title = if mode == SaveMode::AsCopy {
        format!("{title} (my version)")
    } else {
        title
    };

    let (path, project, tags, expected_revision) = match original {
        Some(original) => {
            let revision = if mode == SaveMode::Replace {
                brain.read_note(&original.path, Some(0))?.revision
            } else {
                original.revision
            };
            (
                original.path,
                original.project,
                original.tags,
                Some(revision),
            )
        }
        None => {
            let project = match draft.target {
                NoteTarget::Shared => None,
                NoteTarget::Project(slug) => Some(slug),
                NoteTarget::NewProject(project) => {
                    Some(brain.connect_workspace_project(&project)?.slug)
                }
            };
            let path = unused_path(brain, project.as_deref(), &title)?;
            (path, project, Vec::new(), None)
        }
    };

    let result = brain.write_note(WriteNoteRequest {
        path,
        title,
        tags,
        content: draft.body,
        project,
        expected_revision,
        updated_by: Some(PERSON.to_string()),
        active_project: None,
    });
    match result {
        Ok(WriteNoteResult::Written { path, .. }) => Ok(SaveOutcome::Saved { path }),
        Ok(WriteNoteResult::RevisionConflict { .. }) => Ok(SaveOutcome::ChangedMeanwhile),
        Err(SecondBrainError::SecretDetected { findings }) => {
            let findings = findings
                .iter()
                .map(|finding| match finding.line {
                    0 => finding.description.clone(),
                    line => format!("line {line}: {}", finding.description),
                })
                .collect::<Vec<_>>();
            Ok(SaveOutcome::Secret(findings.join(", ")))
        }
        Err(error) => Err(error.into()),
    }
}

fn unused_path(brain: &SecondBrain, project: Option<&str>, title: &str) -> Result<String> {
    let folder = match project {
        Some(slug) => format!("projects/{slug}/notes"),
        None => "shared/notes".to_string(),
    };
    let name = slugify_title(title);
    for number in 1..1000 {
        let path = match number {
            1 => format!("{folder}/{name}.md"),
            number => format!("{folder}/{name}-{number}.md"),
        };
        if !brain.resolve_absolute_path(&path)?.exists() {
            return Ok(path);
        }
    }
    Err(anyhow!("There are too many notes with this title."))
}

impl SecondBrainPage {
    fn keep_draft(&mut self, cx: &mut Context<Self>) {
        let draft = self
            .editor
            .as_ref()
            .map(|editor| editor.draft(cx))
            .filter(|draft| draft.is_changed());
        self.store.update(cx, |store, _| store.draft = draft);
    }

    pub(crate) fn start_editing(
        &mut self,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab = Tab::Notes;
        self.editor = Some(NoteEditor::new(draft, window, cx));
        cx.notify();
    }

    pub(crate) fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.keeps_unsaved_text(cx) {
            return;
        }
        let target = self.default_target();
        self.start_editing(
            Draft {
                original: None,
                target,
                title: String::new(),
                body: String::new(),
            },
            window,
            cx,
        );
    }

    /// Returns whether there is unsaved text, and then says so on the page.
    pub(crate) fn keeps_unsaved_text(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(editor) = &mut self.editor else {
            return false;
        };
        if !editor.is_changed(cx) {
            return false;
        }
        editor.problem = Some(Problem::Message(
            "This text is not saved yet. Save it or cancel first.".into(),
        ));
        self.tab = Tab::Notes;
        cx.notify();
        true
    }

    pub(crate) fn stop_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = None;
        self.store.update(cx, |store, _| store.draft = None);
        self.focus_handle.focus(window, cx);
        self.reload(cx);
    }

    fn save(&mut self, mode: SaveMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if editor.saving {
            return;
        }
        editor.saving = true;
        editor.problem = None;
        editor
            .title
            .update(cx, |title, _| title.set_read_only(true));
        editor.body.update(cx, |body, _| body.set_read_only(true));
        let draft = editor.draft(cx);
        let store: Entity<SecondBrainStore> = self.store.clone();
        let work = store.update(cx, |store, cx| {
            store.run(cx, move |opened| save_draft(&opened.brain, draft, mode))
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = work.await;
            if matches!(outcome, Ok(SaveOutcome::Saved { .. })) {
                store.update(cx, |store, _| store.draft = None);
            }
            this.update_in(cx, |this, window, cx| {
                let Some(editor) = &mut this.editor else {
                    return;
                };
                editor.saving = false;
                editor
                    .title
                    .update(cx, |title, _| title.set_read_only(false));
                editor.body.update(cx, |body, _| body.set_read_only(false));
                editor.problem = match outcome {
                    Ok(SaveOutcome::Saved { path }) => {
                        this.show_saved_note(path);
                        this.stop_editing(window, cx);
                        return;
                    }
                    Ok(SaveOutcome::ChangedMeanwhile) => Some(Problem::ChangedMeanwhile),
                    Ok(SaveOutcome::Secret(findings)) => Some(Problem::Secret(findings.into())),
                    Err(error) => Some(Problem::Message(error.to_string().into())),
                };
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    #[cfg(test)]
    pub(crate) fn save_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(SaveMode::Normal, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn keep_both_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(SaveMode::AsCopy, window, cx);
    }

    pub(crate) fn render_editor(
        &self,
        editor: &NoteEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let border = cx.theme().colors().border;
        let field = |content: Entity<Editor>| {
            div()
                .w_full()
                .px_2()
                .py_1p5()
                .border_1()
                .border_color(border)
                .rounded_md()
                .child(content)
        };
        let label =
            |text: &'static str| Label::new(text).size(LabelSize::Small).color(Color::Muted);
        let project = match &editor.original {
            Some(original) => {
                Label::new(self.project_name(original.project.as_deref())).into_any_element()
            }
            None => self
                .render_target_picker(editor.target.clone(), window, cx)
                .into_any_element(),
        };

        v_flex()
            .w_full()
            .max_w(rems(42.5))
            .gap_4()
            .children(self.render_problem(editor, cx))
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Title"))
                    .child(field(editor.title.clone())),
            )
            .child(
                v_flex()
                    .gap_1()
                    .items_start()
                    .child(label("Project"))
                    .child(project),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Text"))
                    .child(field(editor.body.clone())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-note", if editor.saving { "Saving…" } else { "Save" })
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .size(ButtonSize::Medium)
                            .disabled(editor.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(SaveMode::Normal, window, cx);
                            })),
                    )
                    .child(
                        Button::new("cancel-note", "Cancel")
                            .size(ButtonSize::Medium)
                            .disabled(editor.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.stop_editing(window, cx);
                            })),
                    ),
            )
    }

    fn render_target_picker(
        &self,
        selected: NoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let page = cx.weak_entity();
        let targets = self.targets();
        let selected_name = targets
            .iter()
            .find(|(_, target)| *target == selected)
            .map_or_else(|| "Shared".into(), |(name, _)| name.clone());
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            for (name, target) in targets {
                let page = page.clone();
                let is_selected = target == selected;
                menu = menu.toggleable_entry(
                    name,
                    is_selected,
                    IconPosition::Start,
                    None,
                    move |_, cx| {
                        page.update(cx, |page, cx| {
                            if let Some(editor) = &mut page.editor {
                                editor.target = target.clone();
                            }
                            page.keep_draft(cx);
                            cx.notify();
                        })
                        .ok();
                    },
                );
            }
            menu
        });
        DropdownMenu::new("note-target", selected_name, menu)
    }

    fn render_problem(
        &self,
        editor: &NoteEditor,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let callout = match editor.problem.as_ref()? {
            Problem::Message(message) => Callout::new()
                .severity(Severity::Warning)
                .icon(IconName::Warning)
                .title(message.clone()),
            Problem::Secret(findings) => Callout::new()
                .severity(Severity::Error)
                .icon(IconName::Warning)
                .title("This looks like a password or key, so nothing was saved")
                .description(format!(
                    "Found in {findings}. Take it out and save again. This check can miss things, \
                     so never put passwords in a note."
                )),
            Problem::ChangedMeanwhile => Callout::new()
                .severity(Severity::Warning)
                .icon(IconName::Warning)
                .title("This note was changed while you were writing")
                .description(
                    "Your text is not saved yet. Keeping both saves your text as a separate note.",
                )
                .actions_slot(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("keep-both", "Keep both")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(SaveMode::AsCopy, window, cx);
                                })),
                        )
                        .child(Button::new("keep-mine", "Keep mine").on_click(cx.listener(
                            |this, _, window, cx| this.save(SaveMode::Replace, window, cx),
                        )))
                        .child(Button::new("keep-other", "Keep the other").on_click(
                            cx.listener(|this, _, window, cx| this.stop_editing(window, cx)),
                        )),
                ),
        };
        Some(callout)
    }
}
