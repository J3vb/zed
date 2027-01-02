//! What happens around every task of a project on this PC.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, Entity, FontWeight, PathPromptOptions, SharedString, Subscription, Task,
    WeakEntity, Window, prelude::*,
};
use orchestrator::{TaskSetup, worktree};
use project::{DirectoryLister, Project};
use ui::prelude::*;
use util::ResultExt as _;
use workspace::{OpenPathPromptMode, Workspace};

use crate::{
    command::{self, Ran},
    manager::Orchestrator,
    parts::{Choice, field, inset, line, note, picker, side_button, spinner},
    words,
};

const TRY_CHOICES: [u32; 5] = [0, 1, 2, 3, 5];

pub(crate) struct TaskSetupPage {
    orchestrator: Entity<Orchestrator>,
    project: String,
    setup: TaskSetup,
    run_first: Entity<Editor>,
    check: Entity<Editor>,
    workspace: WeakEntity<Workspace>,
    /// Why a file was not added.
    file_problem: Option<SharedString>,
    trying: Option<Task<()>>,
    tried: Option<Result<Ran, SharedString>>,
    _subscriptions: [Subscription; 2],
}

fn tries_label(tries: u32) -> SharedString {
    match tries {
        0 => "Ask me right away".into(),
        1 => "Try again, 1 time".into(),
        tries => format!("Try again, {tries} times").into(),
    }
}

impl TaskSetupPage {
    pub(crate) fn new(
        orchestrator: Entity<Orchestrator>,
        project: String,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let setup = orchestrator.read(cx).task_setup(&project);
        let mut command = |text: &str, example: &str| {
            cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(example, window, cx);
                editor.set_text(text, window, cx);
                editor
            })
        };
        let run_first = command(&setup.run_first, "No command");
        let check = command(&setup.check, "No check");
        let subscriptions = [&run_first, &check].map(|editor| {
            cx.subscribe(editor, |this, _, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.setup.run_first = this.run_first.read(cx).text(cx).trim().into();
                    let check = this.check.read(cx).text(cx);
                    if this.setup.check != check.trim() {
                        this.setup.check = check.trim().into();
                        this.trying = None;
                        this.tried = None;
                    }
                    this.save(cx);
                }
            })
        });
        Self {
            orchestrator,
            project,
            setup,
            run_first,
            check,
            workspace,
            file_problem: None,
            trying: None,
            tried: None,
            _subscriptions: subscriptions,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.orchestrator
            .update(cx, |orchestrator, _| {
                orchestrator.set_task_setup(&self.project, &self.setup)
            })
            .log_err();
        cx.notify();
    }

    fn add_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.orchestrator.read(cx).project_folder(&self.project);
        let Some(folder) = folder.log_err() else {
            return;
        };
        let choosing = self.workspace.update(cx, |workspace, cx| {
            let lister = DirectoryLister::Local(
                workspace.project().clone(),
                workspace.app_state().fs.clone(),
            );
            workspace.prompt_for_open_path(
                PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Copy for every task".into()),
                },
                lister,
                OpenPathPromptMode::SelectPath,
                window,
                cx,
            )
        });
        let Some(choosing) = choosing.log_err() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            // Nothing comes when the person closes the question.
            let Some(chosen) = choosing.await.ok().flatten() else {
                return;
            };
            let checked = cx
                .background_spawn(async move {
                    let mut files = Vec::new();
                    for path in &chosen.paths {
                        files.push(file_to_copy(&folder, path).await?);
                    }
                    anyhow::Ok(files)
                })
                .await;
            this.update(cx, |this, cx| {
                this.file_problem = None;
                match checked {
                    Ok(files) => {
                        for file in files {
                            if !this.setup.copy.contains(&file) {
                                this.setup.copy.push(file);
                            }
                        }
                        this.save(cx);
                    }
                    Err(error) => this.file_problem = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn try_check(&mut self, cx: &mut Context<Self>) {
        let ready = self
            .orchestrator
            .read(cx)
            .project_folder(&self.project)
            .and_then(|folder| {
                let project = self
                    .workspace
                    .read_with(cx, |workspace, _| workspace.project().clone())?;
                let limits = agent::command_limits(project.read(cx), None, None, cx)?;
                Ok((folder, project, limits))
            });
        self.tried = None;
        let (folder, project, limits): (PathBuf, Entity<Project>, agent::CommandLimits) =
            match ready {
                Ok(ready) => ready,
                Err(error) => {
                    self.tried = Some(Err(format!("{error:#}").into()));
                    return cx.notify();
                }
            };
        let check = self.setup.check.clone();
        self.trying = Some(cx.spawn(async move |this, cx| {
            let ran = command::run(project, folder, check, limits.shell, limits.sandbox, cx).await;
            this.update(cx, |this, cx| {
                this.tried = Some(ran.map_err(|error| format!("{error:#}").into()));
                this.trying = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn result(&self, cx: &App) -> Option<AnyElement> {
        if self.trying.is_some() {
            let row = h_flex()
                .gap_2()
                .child(spinner(cx))
                .child(note("Running in your own copy of the project"));
            return Some(row.into_any_element());
        }
        let (icon, color, text, output) = match self.tried.as_ref()? {
            Ok(ran) if ran.passed => (
                IconName::Check,
                Color::Success,
                format!("Passed, {}", words::seconds(ran.seconds)),
                "",
            ),
            Ok(ran) => (
                IconName::XCircle,
                Color::Error,
                format!("Failed after {}", words::seconds(ran.seconds)),
                ran.output.as_str(),
            ),
            Err(error) => (
                IconName::XCircle,
                Color::Error,
                "This check did not start".to_string(),
                error.as_ref(),
            ),
        };
        let result = v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(icon).size(IconSize::Small).color(color))
                    .child(Label::new(text).size(LabelSize::Small)),
            )
            .when(!output.is_empty(), |this| {
                this.child(
                    inset(cx)
                        .id("tried-output")
                        .gap_0()
                        .max_h(rems(14.))
                        .overflow_y_scroll()
                        .children(words::output_lines(output, cx)),
                )
            });
        Some(result.into_any_element())
    }

    fn file(&self, index: usize, path: &str, cx: &Context<Self>) -> Div {
        let colors = cx.theme().colors();
        h_flex()
            .h_7()
            .pl_2()
            .pr_1()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(colors.editor_background)
            .child(
                Label::new(path.to_string())
                    .size(LabelSize::Small)
                    .buffer_font(cx),
            )
            .child(
                IconButton::new(("remove-file", index), IconName::Close)
                    .icon_size(IconSize::XSmall)
                    .icon_color(Color::Muted)
                    .tooltip(ui::Tooltip::text("Do not copy this file"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if index < this.setup.copy.len() {
                            this.setup.copy.remove(index);
                            this.save(cx);
                        }
                    })),
            )
    }
}

/// The path inside the project, when Git leaves the file out.
async fn file_to_copy(folder: &Path, path: &Path) -> Result<String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let inside = match path.strip_prefix(folder) {
        Ok(inside) => inside.to_path_buf(),
        Err(_) => path
            .canonicalize()?
            .strip_prefix(folder.canonicalize()?)
            .with_context(|| format!("{name} is not in this project"))?
            .to_path_buf(),
    };
    ensure!(path.is_file(), "{name} is not a file");
    let inside = inside
        .to_str()
        .with_context(|| format!("{name} has an unusual name"))?
        .replace(std::path::MAIN_SEPARATOR, "/");
    ensure!(
        worktree::is_ignored(folder, &inside).await?,
        "{name} is not ignored by Git. A file that is in Git is already in every copy. \
         Otherwise add it to .gitignore and commit that first"
    );
    Ok(inside)
}

fn section(title: &'static str, cx: &App) -> Div {
    v_flex()
        .gap_2()
        .child(Label::new(title).weight(FontWeight::SEMIBOLD))
        .child(line(cx))
}

fn row(title: &'static str, text: &'static str, control: impl IntoElement) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .gap_6()
        .child(
            v_flex()
                .w(px(260.))
                .flex_none()
                .child(Label::new(title))
                .child(note(text)),
        )
        .child(div().flex_1().min_w_0().child(control))
}

impl Render for TaskSetupPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.orchestrator.read(cx).project_name(&self.project);
        let files = h_flex()
            .flex_wrap()
            .gap_2()
            .children(
                self.setup
                    .copy
                    .iter()
                    .enumerate()
                    .map(|(index, path)| self.file(index, path, cx)),
            )
            .child(
                side_button("add-file", "Add file")
                    .on_click(cx.listener(|this, _, window, cx| this.add_files(window, cx))),
            );
        let files = v_flex()
            .gap_2()
            .child(files)
            .children(self.file_problem.clone().map(|problem| {
                Label::new(problem)
                    .size(LabelSize::Small)
                    .color(Color::Error)
            }));
        let check = h_flex()
            .gap_2()
            .child(field(cx).child(self.check.clone()))
            .child(if self.trying.is_some() {
                side_button("stop-check", "Stop").on_click(cx.listener(|this, _, _, cx| {
                    this.trying = None;
                    cx.notify();
                }))
            } else {
                side_button("try-check", "Try now")
                    .disabled(self.setup.check.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.try_check(cx)))
            });
        let check = v_flex().gap_2().child(check).children(self.result(cx));
        let this = cx.weak_entity();
        let tries: AnyElement = picker(
            "check-tries",
            tries_label(self.setup.tries),
            TRY_CHOICES
                .map(|tries| {
                    let this = this.clone();
                    Choice::new(
                        tries_label(tries),
                        tries == self.setup.tries,
                        move |_, cx| {
                            this.update(cx, |this, cx| {
                                this.setup.tries = tries;
                                this.save(cx);
                            })
                            .ok();
                        },
                    )
                })
                .into(),
        );
        v_flex()
            .id("task-setup")
            .size_full()
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(820.))
                    .gap_8()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(Headline::new("Task setup").size(HeadlineSize::Medium))
                            .child(
                                Label::new(format!(
                                    "For every task of {name} on this PC. \
                                     Kept on this PC, not in the project."
                                ))
                                .color(Color::Muted),
                            ),
                    )
                    .child(
                        section("Before a task starts", cx)
                            .child(
                                row(
                                    "Copy these files",
                                    "Files that are not in Git, such as settings. \
                                     They never go to GitHub.",
                                    files,
                                )
                                .pt_2(),
                            )
                            .child(
                                row(
                                    "Run this first",
                                    "For example to install packages. \
                                     The task starts when it is done.",
                                    field(cx).child(self.run_first.clone()),
                                )
                                .pt_3(),
                            ),
                    )
                    .child(
                        section("Before Ready for review", cx)
                            .child(row("Check", "Must pass before you have to look.", check).pt_2())
                            .child(
                                row(
                                    "When the check fails",
                                    "The agent gets the error and fixes it. \
                                     After that, Zed asks you.",
                                    tries,
                                )
                                .pt_3(),
                            ),
                    ),
            )
    }
}
