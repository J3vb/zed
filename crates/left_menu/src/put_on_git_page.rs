//! The page that puts a project on Git and GitHub, and the work it starts.
//! That work goes on when the page is closed.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use editor::{Editor, EditorEvent};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, Global, Render, Role, Subscription,
    Task, WeakEntity, Window, prelude::*,
};
use language::Point;
use put_on_git::{
    Account, Allowance, Failure, FolderCheck, GitHub, LeftOutFolder, NameOnGitHub, Outcome,
    Problem, ProblemKind, Progress, ProjectState, RunOptions, Step, Target, check_folder,
    check_history, name_for_folder, name_problem, project_state, unsaved_changes,
};
use ui::{Checkbox, ChoiceCard, CommonAnimationExt as _, TintColor, prelude::*};
use util::{ResultExt as _, size::format_file_size};
use workspace::{OpenOptions, Workspace, notifications::DetachAndPromptErr as _};

use crate::{
    ProjectsPage,
    page::{PAGE_WIDTH, heading, page},
};

const MAX_LISTED_FILES: usize = 300;
const MAX_LISTED_PROBLEMS: usize = 100;

#[derive(Default)]
pub(crate) struct GitRuns(HashMap<PathBuf, Entity<GitRun>>);

impl Global for GitRuns {}

impl GitRuns {
    pub fn get(path: &Path, cx: &App) -> Option<Entity<GitRun>> {
        cx.try_global::<Self>()?.0.get(path).cloned()
    }

    pub fn remove(path: &Path, cx: &mut App) {
        cx.default_global::<Self>().0.remove(path);
    }

    pub fn all(cx: &App) -> Vec<Entity<GitRun>> {
        cx.try_global::<Self>()
            .map(|runs| runs.0.values().cloned().collect())
            .unwrap_or_default()
    }
}

pub(crate) enum RunState {
    Working,
    Stopped { message: String, check_again: bool },
    Done(Outcome),
}

enum StepState {
    Waiting,
    Working(Option<u8>),
    Done(String),
    Stopped,
}

pub(crate) struct GitRun {
    pub name: SharedString,
    pub state: RunState,
    options: RunOptions,
    steps: Vec<(Step, StepState)>,
    task: Option<Task<()>>,
}

impl GitRun {
    fn start(name: SharedString, options: RunOptions, has_commits: bool, cx: &mut App) {
        let mut steps = Vec::new();
        if !has_commits {
            steps.extend([Step::MakeGitFolder, Step::SaveFirstVersion]);
        }
        if options.target.is_some() {
            steps.extend([Step::MakeProject, Step::SendFiles]);
        }
        let path = options.path.clone();
        let run = cx.new(|cx| {
            let mut run = Self {
                name,
                state: RunState::Working,
                options,
                steps: steps
                    .into_iter()
                    .map(|step| (step, StepState::Waiting))
                    .collect(),
                task: None,
            };
            run.work(cx);
            run
        });
        cx.default_global::<GitRuns>().0.insert(path, run);
    }

    fn work(&mut self, cx: &mut Context<Self>) {
        self.state = RunState::Working;
        for (_, state) in &mut self.steps {
            *state = StepState::Waiting;
        }
        let (sender, mut receiver) = mpsc::unbounded();
        let work = cx.background_spawn(put_on_git::run(self.options.clone(), sender));
        self.task = Some(cx.spawn(async move |this, cx| {
            while let Some(progress) = receiver.next().await {
                this.update(cx, |this, cx| this.show_progress(progress, cx))
                    .log_err();
            }
            let result = work.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(outcome) => this.state = RunState::Done(outcome),
                    Err(Failure::CheckAgain) => this.show_stopped(
                        "Files changed since you looked at them. Nothing was sent.".into(),
                        true,
                    ),
                    Err(Failure::Error(error)) => this.show_stopped(format!("{error:#}"), false),
                }
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn show_progress(&mut self, progress: Progress, cx: &mut Context<Self>) {
        let (step, new_state) = match progress {
            Progress::Started(step) => (step, StepState::Working(None)),
            Progress::Percent(step, percent) => (step, StepState::Working(Some(percent))),
            Progress::Finished(step, detail) => {
                if step == Step::MakeProject
                    && let Some(target) = &mut self.options.target
                {
                    target.exists = true;
                }
                (step, StepState::Done(detail))
            }
        };
        if let Some((_, state)) = self.steps.iter_mut().find(|(other, _)| *other == step) {
            *state = new_state;
        }
        cx.notify();
    }

    fn show_stopped(&mut self, message: String, check_again: bool) {
        if let Some((_, state)) = self
            .steps
            .iter_mut()
            .find(|(_, state)| !matches!(state, StepState::Done(_)))
        {
            *state = StepState::Stopped;
        }
        self.state = RunState::Stopped {
            message,
            check_again,
        };
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.show_stopped("You stopped it.".into(), false);
        cx.notify();
    }

    pub fn is_private(&self) -> bool {
        self.options
            .target
            .as_ref()
            .is_none_or(|target| target.private)
    }

    pub fn path(&self) -> &Path {
        &self.options.path
    }
}

enum Loaded<T> {
    Loading,
    Ready(T),
    Failed(SharedString),
}

enum Notice {
    Empty { private: bool },
    HasFiles,
    Error(SharedString),
}

struct Findings {
    has_commits: bool,
    unsaved_changes: usize,
    folder: FolderCheck,
}

pub struct PutOnGitPage {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    path: PathBuf,
    project_name: SharedString,
    github: GitHub,
    name: Entity<Editor>,
    on_github: bool,
    private: bool,
    account: Loaded<Option<Account>>,
    findings: Loaded<Findings>,
    kept_folders: HashSet<LeftOutFolder>,
    left_out_files: BTreeSet<String>,
    allowances: HashSet<Allowance>,
    notice: Option<Notice>,
    is_busy: bool,
    show_files: bool,
    show_folders: bool,
    check_task: Option<Task<()>>,
    account_task: Option<Task<()>>,
    run: Option<(Entity<GitRun>, Subscription)>,
    _name_subscription: Subscription,
}

impl PutOnGitPage {
    pub fn open(
        workspace: &mut Workspace,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let weak_workspace = cx.weak_entity();
        let page = cx.new(|cx| Self::new(weak_workspace, path, window, cx));
        workspace.show_page(page, window, cx);
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text(name_for_folder(&path), window, cx);
            editor
        });
        let name_subscription = cx.subscribe(&name, |this: &mut Self, _, event, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                this.notice = None;
                cx.notify();
            }
        });
        let mut this = Self {
            workspace,
            focus_handle: cx.focus_handle(),
            project_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
            github: GitHub::new(cx.http_client()),
            path,
            name,
            on_github: true,
            private: true,
            account: Loaded::Loading,
            findings: Loaded::Loading,
            kept_folders: HashSet::new(),
            left_out_files: BTreeSet::new(),
            allowances: HashSet::new(),
            notice: None,
            is_busy: false,
            show_files: false,
            show_folders: false,
            check_task: None,
            account_task: None,
            run: None,
            _name_subscription: name_subscription,
        };
        let is_done = GitRuns::get(&this.path, cx)
            .is_some_and(|run| matches!(run.read(cx).state, RunState::Done(_)));
        if is_done {
            GitRuns::remove(&this.path, cx);
        }
        this.follow_run(window, cx);
        if this.run.is_none() {
            this.load(cx);
        }
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.check(cx);
        self.account = Loaded::Loading;
        let github = self.github.clone();
        let account = cx.background_spawn(async move { github.account().await });
        self.account_task = Some(cx.spawn(async move |this, cx| {
            let account = account.await;
            this.update(cx, |this, cx| {
                this.account = loaded(account);
                cx.notify();
            })
            .log_err();
        }));
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        self.findings = Loaded::Loading;
        let path = self.path.clone();
        let kept_folders = self.kept_folders.clone();
        let findings = cx.background_spawn(async move {
            let has_commits = match project_state(path.clone()).await? {
                ProjectState::NoGit => false,
                ProjectState::OnlyLocal { has_commits, .. } => has_commits,
                ProjectState::InsideOther(folder) => anyhow::bail!(
                    "This folder is already part of the Git folder {}.",
                    folder.display()
                ),
                ProjectState::OnGitHub { .. } => {
                    anyhow::bail!("This project is already on GitHub.")
                }
                ProjectState::OtherRemote { .. } => {
                    anyhow::bail!("This project already goes to another Git server.")
                }
            };
            if !has_commits {
                return Ok(Findings {
                    has_commits,
                    unsaved_changes: 0,
                    folder: check_folder(path, kept_folders).await?,
                });
            }
            Ok(Findings {
                has_commits,
                unsaved_changes: unsaved_changes(path.clone()).await?,
                folder: FolderCheck {
                    problems: check_history(path, "HEAD".into()).await?,
                    ..Default::default()
                },
            })
        });
        self.check_task = Some(cx.spawn(async move |this, cx| {
            let findings = findings.await;
            this.update(cx, |this, cx| {
                this.findings = loaded(findings);
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn follow_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run = GitRuns::get(&self.path, cx).map(|run| {
            let subscription = cx.observe_in(&run, window, |this, run, window, cx| {
                if matches!(run.read(cx).state, RunState::Done(_)) {
                    this.show_projects(window, cx);
                }
                cx.notify();
            });
            (run, subscription)
        });
        cx.notify();
    }

    fn show_projects(&self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    ProjectsPage::open(workspace, window, cx)
                })
                .log_err();
        });
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        self.is_busy = true;
        self.notice = None;
        let github = self.github.clone();
        let account = cx.background_spawn(async move { github.sign_in().await });
        self.account_task = Some(cx.spawn(async move |this, cx| {
            let account = account.await;
            this.update(cx, |this, cx| {
                this.is_busy = false;
                match account {
                    Ok(account) => this.account = Loaded::Ready(Some(account)),
                    Err(error) => this.notice = Some(Notice::Error(format!("{error:#}").into())),
                }
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn is_open(&self, problem: &Problem) -> bool {
        if self.left_out_files.contains(&problem.path) {
            return false;
        }
        let has_commits = matches!(&self.findings, Loaded::Ready(findings) if findings.has_commits);
        if !has_commits && !problem.needs_choice() {
            return false;
        }
        problem
            .allowance()
            .is_none_or(|allowance| !self.allowances.contains(allowance))
    }

    fn chosen_name(&self, cx: &App) -> String {
        self.name.read(cx).text(cx).trim().to_string()
    }

    fn goes_to_github(&self) -> bool {
        self.on_github || matches!(&self.findings, Loaded::Ready(findings) if findings.has_commits)
    }

    /// Looks whether the name is free, and only then starts.
    fn put(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.goes_to_github() {
            self.start(None, window, cx);
            return;
        }
        let Loaded::Ready(Some(account)) = &self.account else {
            return;
        };
        let name = self.chosen_name(cx);
        let target = Target {
            github: self.github.clone(),
            account: account.clone(),
            name: name.clone(),
            private: self.private,
            exists: false,
        };
        self.is_busy = true;
        self.notice = None;
        let github = self.github.clone();
        let look_up = cx.background_spawn({
            let account = account.clone();
            async move { github.look_up(&account, &name).await }
        });
        self.account_task = Some(cx.spawn_in(window, async move |this, cx| {
            let found = look_up.await;
            this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match found {
                    Ok(NameOnGitHub::Free) => this.start(Some(target), window, cx),
                    Ok(NameOnGitHub::Empty { private }) => {
                        this.notice = Some(Notice::Empty { private })
                    }
                    Ok(NameOnGitHub::HasFiles) => this.notice = Some(Notice::HasFiles),
                    Err(error) => this.notice = Some(Notice::Error(format!("{error:#}").into())),
                }
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    fn use_empty_project(&mut self, private: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Loaded::Ready(Some(account)) = &self.account else {
            return;
        };
        let target = Target {
            github: self.github.clone(),
            account: account.clone(),
            name: self.chosen_name(cx),
            private,
            exists: true,
        };
        self.start(Some(target), window, cx);
    }

    fn start(&mut self, target: Option<Target>, window: &mut Window, cx: &mut Context<Self>) {
        let Loaded::Ready(findings) = &self.findings else {
            return;
        };
        let account = match &self.account {
            Loaded::Ready(account) => account.clone(),
            _ => None,
        };
        let options = RunOptions {
            path: self.path.clone(),
            fallback_branch: "main".into(),
            left_out_files: self.left_out_files.clone(),
            kept_folders: self.kept_folders.clone(),
            allowances: self.allowances.clone(),
            account,
            target,
        };
        GitRun::start(self.project_name.clone(), options, findings.has_commits, cx);
        self.follow_run(window, cx);
    }

    fn open_file(&mut self, file: &str, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.join(file);
        let Some(open) = self
            .workspace
            .update(cx, |workspace, cx| {
                workspace.open_abs_path(path, OpenOptions::default(), window, cx)
            })
            .log_err()
        else {
            return;
        };
        window
            .spawn(cx, async move |cx| {
                let item = open.await?;
                if let Some(editor) = item.downcast::<Editor>() {
                    let row = u32::try_from(line.saturating_sub(1))?;
                    editor.update_in(cx, |editor, window, cx| {
                        editor.go_to_singleton_buffer_point(Point::new(row, 0), window, cx);
                    })?;
                }
                anyhow::Ok(())
            })
            .detach_and_prompt_err("Failed to open the file", window, cx, |_, _, _| None);
    }

    fn render_setup(&self, cx: &mut Context<Self>) -> AnyElement {
        let findings = match &self.findings {
            Loaded::Ready(findings) => findings,
            Loaded::Loading => {
                return h_flex()
                    .gap_2()
                    .child(spinner())
                    .child(Label::new("Looking through the files…").color(Color::Muted))
                    .into_any_element();
            }
            Loaded::Failed(message) => {
                return v_flex()
                    .gap_4()
                    .child(Label::new(message.clone()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                side_button("check-again", "Check again")
                                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                            )
                            .child(self.cancel_button("Close", cx)),
                    )
                    .into_any_element();
            }
        };
        let goes_to_github = self.goes_to_github();
        v_flex()
            .gap_6()
            .when(!findings.has_commits, |this| {
                this.child(
                    h_flex()
                        .gap_3()
                        .child(Checkbox::new("on-github", self.on_github.into()).on_click(
                            cx.listener(|this, state: &ToggleState, _, cx| {
                                this.on_github = state.selected();
                                this.notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            v_flex()
                                .child(Label::new("Also put it on GitHub"))
                                .child(note("Off: the folder gets Git on this PC only.")),
                        ),
                )
            })
            .when(goes_to_github, |this| {
                this.child(self.render_name(cx))
                    .child(self.render_privacy(cx))
            })
            .child(self.render_files(findings, cx))
            .child(self.render_actions(findings, cx))
            .into_any_element()
    }

    fn render_name(&self, cx: &App) -> impl IntoElement {
        let login = match &self.account {
            Loaded::Ready(Some(account)) => account.login.clone(),
            _ => "…".to_string(),
        };
        let problem = name_problem(&self.chosen_name(cx));
        v_flex()
            .gap_2()
            .child(title("Name on GitHub"))
            .child(
                h_flex()
                    .gap_2()
                    .child(Label::new(format!("github.com / {login} /")).color(Color::Muted))
                    .child(
                        h_flex()
                            .h_8()
                            .w(rems(20.))
                            .px_2()
                            .border_1()
                            .border_color(if problem.is_some() {
                                cx.theme().status().error_border
                            } else {
                                cx.theme().colors().border
                            })
                            .rounded_md()
                            .bg(cx.theme().colors().editor_background)
                            .child(self.name.clone()),
                    ),
            )
            .children(problem.map(|problem| {
                Label::new(problem)
                    .size(LabelSize::Small)
                    .color(Color::Error)
            }))
    }

    fn render_privacy(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = |id: &'static str, label, description, private: bool, this: &Self| {
            div().flex_1().child(
                ChoiceCard::radio(id, label, this.private == private)
                    .description(description)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.private = private;
                        cx.notify();
                    })),
            )
        };
        v_flex().gap_2().child(title("Who can see it")).child(
            h_flex()
                .id("who-can-see-it")
                .role(Role::RadioGroup)
                .gap_2()
                .child(choice("private", "Private", "Only you", true, self))
                .child(choice(
                    "public",
                    "Public",
                    "Everyone on the internet",
                    false,
                    self,
                )),
        )
    }

    fn render_files(&self, findings: &Findings, cx: &mut Context<Self>) -> impl IntoElement {
        let folder = &findings.folder;
        let listed = self.listed_problems(&folder.problems);
        let open_count = folder
            .problems
            .iter()
            .filter(|problem| self.is_open(problem))
            .count();
        let files = folder
            .files
            .iter()
            .filter(|file| !self.left_out_files.contains(*file))
            .collect::<Vec<_>>();
        let result = if open_count > 0 {
            "Look at the files below first.".to_string()
        } else if folder.not_looked_through > 0 {
            format!(
                "No other passwords or keys found. {} could not be checked, because of the size.",
                count(folder.not_looked_through, "large file")
            )
        } else if folder.problems.is_empty() {
            "No passwords or keys found.".to_string()
        } else {
            "No other passwords or keys found.".to_string()
        };

        v_flex()
            .child(title("Files"))
            .when(findings.has_commits, |this| {
                this.child(row(
                    status_icon(open_count == 0),
                    "Everything you committed",
                    if findings.unsaved_changes > 0 {
                        format!(
                            "{result} {} without a commit will stay on this PC.",
                            count(findings.unsaved_changes, "changed file")
                        )
                    } else {
                        result.clone()
                    },
                    None,
                    cx,
                ))
            })
            .when(!findings.has_commits, |this| {
                this.child(row(
                    status_icon(open_count == 0),
                    format!(
                        "{}, {}",
                        count(files.len(), "file"),
                        format_file_size(folder.size, true)
                    ),
                    result,
                    Some(
                        side_button(
                            "show-files",
                            if self.show_files {
                                "Hide files"
                            } else {
                                "Show files"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_files = !this.show_files;
                            cx.notify();
                        }))
                        .into_any_element(),
                    ),
                    cx,
                ))
            })
            .when(self.show_files && !findings.has_commits, |this| {
                this.child(
                    v_flex()
                        .id("files")
                        .max_h(rems(18.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded_md()
                        .bg(cx.theme().colors().editor_background)
                        .children(files.iter().take(MAX_LISTED_FILES).map(|file| {
                            Label::new(file.to_string())
                                .size(LabelSize::Small)
                                .buffer_font(cx)
                        }))
                        .when(files.len() > MAX_LISTED_FILES, |this| {
                            this.child(note(format!("And {} more", files.len() - MAX_LISTED_FILES)))
                        }),
                )
            })
            .when(!folder.folders.is_empty(), |this| {
                this.child(self.render_folders(&folder.folders, cx))
            })
            .children(listed.iter().map(|(index, problem)| {
                self.render_problem(*index, problem, findings.has_commits, cx)
            }))
            .when(folder.problems.len() > listed.len(), |this| {
                this.child(note(format!(
                    "And {} more",
                    folder.problems.len() - listed.len()
                )))
            })
    }

    /// Open problems after the first ones move up as others are decided, because
    /// each of them must get its buttons at some point.
    fn listed_problems<'a>(&self, problems: &'a [Problem]) -> Vec<(usize, &'a Problem)> {
        problems
            .iter()
            .enumerate()
            .filter(|(index, problem)| *index < MAX_LISTED_PROBLEMS || self.is_open(problem))
            .take(2 * MAX_LISTED_PROBLEMS)
            .collect()
    }

    fn render_folders(
        &self,
        folders: &[LeftOutFolder],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let left_out = folders
            .iter()
            .filter(|folder| !self.kept_folders.contains(folder))
            .map(LeftOutFolder::label)
            .collect::<Vec<_>>();
        let label = if left_out.is_empty() {
            "No folders left out".to_string()
        } else {
            format!("Left out: {}", left_out.join(", "))
        };
        v_flex()
            .child(row(
                status_icon(true),
                label,
                "Downloaded or made by tools. Zed writes this in a file called .gitignore.",
                Some(
                    side_button(
                        "change-folders",
                        if self.show_folders { "Done" } else { "Change" },
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_folders = !this.show_folders;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
                cx,
            ))
            .when(self.show_folders, |this| {
                this.child(
                    v_flex()
                        .gap_1()
                        .py_2()
                        .pl_8()
                        .children(folders.iter().enumerate().map(|(index, folder)| {
                            let is_left_out = !self.kept_folders.contains(folder);
                            let folder = folder.clone();
                            Checkbox::new(("folder", index), is_left_out.into())
                                .label(format!("Leave out {}", folder.label()))
                                .on_click(cx.listener(move |this, state: &ToggleState, _, cx| {
                                    if state.selected() {
                                        this.kept_folders.remove(&folder);
                                    } else {
                                        this.kept_folders.insert(folder.clone());
                                    }
                                    this.check(cx);
                                }))
                        })),
                )
            })
    }

    fn render_problem(
        &self,
        index: usize,
        problem: &Problem,
        in_history: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.is_open(problem);
        let (label, description) = match &problem.kind {
            ProblemKind::SecretFile { .. } => (
                problem.path.clone(),
                "Made for passwords and keys.".to_string(),
            ),
            ProblemKind::PossibleSecret { line, name, .. } => (
                format!("{}, line {line}", problem.path),
                match name {
                    Some(name) => format!("This looks like a password or key: {name} = ••••••••"),
                    None => "This looks like a password or key.".to_string(),
                },
            ),
            ProblemKind::TooLarge { size } => (
                format!("{}, {}", problem.path, format_file_size(*size, true)),
                "GitHub takes files up to 100 MB.".to_string(),
            ),
            ProblemKind::Unreadable => (
                problem.path.clone(),
                "It can't be read. Maybe another program has it open.".to_string(),
            ),
            ProblemKind::OtherGitFolder => (
                problem.path.clone(),
                "This folder already has its own Git.".to_string(),
            ),
        };
        let description = if in_history {
            format!("{description} It is in an earlier version, and all versions go to GitHub.")
        } else if !problem.needs_choice() {
            format!("{description} It stays on this PC.")
        } else {
            description
        };

        let is_left_out =
            self.left_out_files.contains(&problem.path) || (!in_history && !problem.needs_choice());
        let allowance = problem.allowance().cloned();
        let is_allowed = allowance
            .as_ref()
            .is_some_and(|allowance| self.allowances.contains(allowance));
        let can_undo = problem.needs_choice() || in_history;
        let actions = h_flex()
            .flex_none()
            .gap_2()
            .when(is_left_out || is_allowed, |this| {
                this.child(
                    Label::new(if is_left_out { "Left out" } else { "Not a key" })
                        .size(LabelSize::Small)
                        .color(Color::Success),
                )
                .when(can_undo, |this| {
                    let path = problem.path.clone();
                    let allowance = allowance.clone();
                    this.child(side_button(("undo", index), "Undo").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.left_out_files.remove(&path);
                            if let Some(allowance) = &allowance {
                                this.allowances.remove(allowance);
                            }
                            cx.notify();
                        },
                    )))
                })
            })
            .when(is_open, |this| {
                let path = problem.path.clone();
                this.when(!in_history, |this| {
                    let line = match problem.kind {
                        ProblemKind::PossibleSecret { line, .. } => line,
                        _ => 1,
                    };
                    let file = path.clone();
                    this.child(side_button(("open-file", index), "Open file").on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_file(&file, line, window, cx)
                        }),
                    ))
                    .child(
                        side_button(("leave-out", index), "Leave out").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.left_out_files.insert(path.clone());
                                cx.notify();
                            },
                        )),
                    )
                })
                .children(allowance.map(|allowance| {
                    side_button(("not-a-key", index), "Not a key").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.allowances.insert(allowance.clone());
                            cx.notify();
                        },
                    ))
                }))
            });
        row(
            status_icon(!is_open),
            label,
            description,
            Some(actions.into_any_element()),
            cx,
        )
        .into_any_element()
    }

    fn render_actions(&self, findings: &Findings, cx: &mut Context<Self>) -> AnyElement {
        let goes_to_github = self.goes_to_github();
        if goes_to_github {
            if let Some(notice) = &self.notice
                && let Some(panel) = self.render_notice(notice, cx)
            {
                return panel;
            }
            if let Loaded::Ready(None) = &self.account {
                return panel(
                    Icon::new(IconName::Lock).color(Color::Accent),
                    "Sign in to GitHub first",
                    if self.is_busy {
                        "Go on in your browser."
                    } else {
                        "Your browser opens. Windows keeps the sign-in, not your project. Once per PC."
                    },
                    h_flex()
                        .gap_2()
                        .child(
                            main_button("sign-in", "Sign in")
                                .loading(self.is_busy)
                                .disabled(self.is_busy)
                                .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))),
                        )
                        .child(self.cancel_button("Cancel", cx)),
                    cx,
                )
                .into_any_element();
            }
        }

        let first_open = findings
            .folder
            .problems
            .iter()
            .find(|problem| self.is_open(problem));
        let has_files = findings.has_commits
            || findings
                .folder
                .files
                .iter()
                .any(|file| !self.left_out_files.contains(file));
        let account_is_ready = !goes_to_github || matches!(self.account, Loaded::Ready(Some(_)));
        let name_is_fine = !goes_to_github || name_problem(&self.chosen_name(cx)).is_none();
        let message: SharedString = if let Some(problem) = first_open {
            format!("First choose what to do with {}.", problem.path).into()
        } else if !has_files {
            "There are no files to put in Git yet.".into()
        } else if !goes_to_github {
            "You can put it on GitHub later.".into()
        } else {
            match &self.account {
                Loaded::Loading => "Looking for your GitHub sign-in…".into(),
                Loaded::Failed(message) => message.clone(),
                Loaded::Ready(Some(account)) => {
                    format!("Signed in to GitHub as {}", account.login).into()
                }
                Loaded::Ready(None) => SharedString::default(),
            }
        };
        let can_start =
            first_open.is_none() && has_files && account_is_ready && name_is_fine && !self.is_busy;
        h_flex()
            .gap_2()
            .child(
                main_button(
                    "put-on-git",
                    if goes_to_github {
                        "Put on GitHub"
                    } else {
                        "Make it a Git folder"
                    },
                )
                .loading(self.is_busy)
                .disabled(!can_start)
                .on_click(cx.listener(|this, _, window, cx| this.put(window, cx))),
            )
            .when(
                first_open.is_some() || matches!(self.account, Loaded::Failed(_)),
                |this| {
                    this.child(
                        side_button("check-again", "Check again")
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                    )
                },
            )
            .child(self.cancel_button("Cancel", cx))
            .child(div().min_w_0().child(note(message)))
            .into_any_element()
    }

    fn render_notice(&self, notice: &Notice, cx: &mut Context<Self>) -> Option<AnyElement> {
        let name = self.chosen_name(cx);
        let other_name = |id: &'static str, is_main: bool| {
            if is_main {
                main_button(id, "Choose another name")
            } else {
                side_button(id, "Choose another name")
            }
            .on_click(cx.listener(|this, _, window, cx| {
                this.notice = None;
                let focus_handle = this.name.focus_handle(cx);
                this.name.update(cx, |name, cx| {
                    name.select_all(&Default::default(), window, cx)
                });
                focus_handle.focus(window, cx);
                cx.notify();
            }))
        };
        let warning = Icon::new(IconName::Warning).color(Color::Warning);
        let element = match notice {
            Notice::Empty { private } => {
                let private = *private;
                panel(
                    warning,
                    format!("You already have {name} on GitHub, and it is empty"),
                    if private {
                        "Zed can put your files in it. It is private and stays private."
                    } else {
                        "Zed can put your files in it. It is public: everyone can see your files."
                    },
                    h_flex()
                        .gap_2()
                        .child(
                            main_button("use-empty", "Use that one").on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.use_empty_project(private, window, cx)
                                },
                            )),
                        )
                        .child(other_name("other-name", false)),
                    cx,
                )
            }
            Notice::HasFiles => {
                let Loaded::Ready(Some(account)) = &self.account else {
                    return None;
                };
                let url = self.github.page(&account.login, &name);
                panel(
                    warning,
                    format!("You already have {name} on GitHub, with files in it"),
                    "Zed never writes over them. Choose another name.",
                    h_flex()
                        .gap_2()
                        .child(other_name("other-name", true))
                        .child(
                            side_button("open-existing", "Open on GitHub")
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        ),
                    cx,
                )
            }
            Notice::Error(message) => panel(
                warning,
                "That did not work",
                message.clone(),
                h_flex()
                    .gap_2()
                    .child(side_button("try-again", "OK").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        },
                    )))
                    .child(self.cancel_button("Cancel", cx)),
                cx,
            ),
        };
        Some(element.into_any_element())
    }

    fn cancel_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        side_button("cancel", label)
            .on_click(cx.listener(|this, _, window, cx| this.show_projects(window, cx)))
    }

    fn render_run(&self, run: &Entity<GitRun>, cx: &mut Context<Self>) -> AnyElement {
        let GitRun { state, steps, .. } = run.read(cx);
        let error = match state {
            RunState::Stopped { message, .. } => Some(message.clone()),
            _ => None,
        };
        let steps = steps
            .iter()
            .map(|(step, state)| {
                let label = match (step, state) {
                    (Step::MakeGitFolder, StepState::Done(_)) => "Git folder made",
                    (Step::MakeGitFolder, _) => "Making the Git folder",
                    (Step::SaveFirstVersion, StepState::Done(_)) => "First version saved",
                    (Step::SaveFirstVersion, _) => "Saving the first version",
                    (Step::MakeProject, StepState::Done(_)) => "Project on GitHub is ready",
                    (Step::MakeProject, _) => "Making the project on GitHub",
                    (Step::SendFiles, StepState::Done(_)) => "Files sent",
                    (Step::SendFiles, StepState::Stopped) => "Files not sent",
                    (Step::SendFiles, _) => "Sending the files",
                };
                let (icon, detail) = match state {
                    StepState::Waiting => (
                        Icon::new(IconName::Circle)
                            .size(IconSize::Small)
                            .color(Color::Muted)
                            .into_any_element(),
                        String::new(),
                    ),
                    StepState::Working(percent) => (
                        spinner(),
                        percent
                            .map(|percent| format!("{percent}%"))
                            .unwrap_or_default(),
                    ),
                    StepState::Done(detail) => (status_icon(true), detail.clone()),
                    StepState::Stopped => (status_icon(false), error.clone().unwrap_or_default()),
                };
                row(icon, label, detail, None, cx)
            })
            .collect::<Vec<_>>();
        let run = run.clone();
        let actions =
            match state {
                RunState::Working => h_flex()
                    .gap_2()
                    .child(side_button("stop", "Stop").on_click(move |_, _, cx| {
                        run.update(cx, |run, cx| run.stop(cx));
                    }))
                    .child(note("You can keep working in Zed.")),
                RunState::Stopped { check_again, .. } => h_flex()
                    .gap_2()
                    .child(if *check_again {
                        main_button("check-again", "Check again").on_click(cx.listener(
                            |this, _, _, cx| {
                                GitRuns::remove(&this.path, cx);
                                this.run = None;
                                this.load(cx);
                            },
                        ))
                    } else {
                        main_button("try-again", "Try again")
                            .on_click(move |_, _, cx| run.update(cx, |run, cx| run.work(cx)))
                    })
                    .when(!check_again, |this| {
                        this.child(side_button("start-over", "Change choices").on_click(
                            cx.listener(|this, _, _, cx| {
                                GitRuns::remove(&this.path, cx);
                                this.run = None;
                                this.load(cx);
                            }),
                        ))
                    })
                    .child(self.cancel_button("Close", cx))
                    .child(note("Your files are all still here.")),
                RunState::Done(_) => h_flex().child(self.cancel_button("Close", cx)),
            };
        v_flex()
            .gap_6()
            .child(
                v_flex()
                    .px_4()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().colors().border_variant)
                    .children(steps),
            )
            .child(actions)
            .into_any_element()
    }
}

#[cfg(test)]
impl PutOnGitPage {
    pub fn is_checked_for_test(&self) -> bool {
        matches!(self.findings, Loaded::Ready(_))
    }

    /// Says "Not a key" to everything on the page. Returns how many were still open.
    pub fn allow_listed_for_test(&mut self) -> usize {
        let Loaded::Ready(findings) = &self.findings else {
            return 0;
        };
        let allowances = self
            .listed_problems(&findings.folder.problems)
            .into_iter()
            .filter(|(_, problem)| self.is_open(problem))
            .filter_map(|(_, problem)| problem.allowance().cloned())
            .collect::<Vec<_>>();
        let count = allowances.len();
        self.allowances.extend(allowances);
        count
    }

    pub fn make_git_folder_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_github = false;
        self.put(window, cx);
    }
}

impl Focusable for PutOnGitPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PutOnGitPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let place = match &self.findings {
            Loaded::Ready(findings) if findings.has_commits => "GitHub",
            _ => "Git",
        };
        let content = match &self.run {
            Some((run, _)) => self.render_run(run, cx),
            None => self.render_setup(cx),
        };
        page(
            "put-on-git-page",
            PAGE_WIDTH,
            v_flex()
                .gap_6()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            IconButton::new("back", IconName::ArrowLeft)
                                .tooltip(ui::Tooltip::text("Projects"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_projects(window, cx)
                                })),
                        )
                        .child(heading(format!("Put {} on {place}", self.project_name))),
                )
                .child(content),
        )
        .track_focus(&self.focus_handle)
    }
}

fn loaded<T>(result: anyhow::Result<T>) -> Loaded<T> {
    match result {
        Ok(value) => Loaded::Ready(value),
        Err(error) => Loaded::Failed(format!("{error:#}").into()),
    }
}

fn count(number: usize, noun: &str) -> String {
    if number == 1 {
        format!("1 {noun}")
    } else {
        format!("{number} {noun}s")
    }
}

fn title(text: &'static str) -> Label {
    Label::new(text).weight(gpui::FontWeight::SEMIBOLD)
}

fn note(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

fn main_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Tinted(TintColor::Accent))
}

fn side_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Outlined)
}

fn spinner() -> AnyElement {
    Icon::new(IconName::LoadCircle)
        .size(IconSize::Small)
        .color(Color::Accent)
        .with_rotate_animation(2)
        .into_any_element()
}

fn status_icon(is_fine: bool) -> AnyElement {
    if is_fine {
        Icon::new(IconName::Check).color(Color::Success)
    } else {
        Icon::new(IconName::Warning).color(Color::Warning)
    }
    .size(IconSize::Small)
    .into_any_element()
}

fn row(
    icon: AnyElement,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    actions: Option<AnyElement>,
    cx: &App,
) -> Div {
    let description = description.into();
    h_flex()
        .w_full()
        .py_2p5()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().colors().border_variant)
        .child(div().flex_none().child(icon))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(label))
                .when(!description.is_empty(), |this| {
                    this.child(note(description))
                }),
        )
        .children(actions)
}

pub(crate) fn panel(
    icon: Icon,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    actions: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .w_full()
        .p_4()
        .gap_3()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().colors().border_variant)
        .bg(cx.theme().colors().elevated_surface_background)
        .child(div().flex_none().child(icon))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(label).weight(gpui::FontWeight::SEMIBOLD))
                .child(note(description)),
        )
        .child(div().flex_none().child(actions))
}

/// Starts from the folder that is open, for the button in the Git panel.
/// Zed's own way stays for projects that the page can't handle.
pub(crate) fn put_open_project_on_git(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let project = workspace.project().read(cx);
    let folders = project
        .visible_worktrees(cx)
        .filter(|worktree| !worktree.read(cx).is_single_file())
        .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
        .collect::<Vec<_>>();
    if let [folder] = folders.as_slice()
        && project.is_local()
    {
        PutOnGitPage::open(workspace, folder.clone(), window, cx);
    } else {
        window.dispatch_action(Box::new(git::Init), cx);
    }
}
