use gpui::{AnyElement, FontWeight, Window, prelude::*};
use personal_network::coordinator::{Section, TASK_PAGE_SIZE, TaskKind, TaskRow};
use personal_orchestrator::{Model, WhenBusy};
use personal_orchestrator_host::{Host, available_models};
use ui::prelude::*;
use util::ResultExt as _;

use crate::{ProjectChat, caption, dropdown, heading, usage::remaining};

const GROUPS: [(Section, &str, Color, IconName); 5] = [
    (
        Section::NeedsInput,
        "Needs your input",
        Color::Warning,
        IconName::CircleHelp,
    ),
    (
        Section::ReadyForReview,
        "Ready for review",
        Color::Accent,
        IconName::Eye,
    ),
    (
        Section::Working,
        "Working",
        Color::Created,
        IconName::LoadCircle,
    ),
    (Section::Waiting, "Waiting", Color::Muted, IconName::Clock),
    (Section::Done, "Done", Color::Success, IconName::Check),
];

pub(crate) fn busy_choices(models: &[Model]) -> Vec<(String, WhenBusy)> {
    let mut choices = vec![("Wait".to_owned(), WhenBusy::Wait)];
    choices.extend(
        models
            .iter()
            .filter(|model| !model.is_local())
            .map(|model| {
                (
                    format!("Use {}", model.label()),
                    WhenBusy::Cloud(model.clone()),
                )
            }),
    );
    choices
}

impl ProjectChat {
    pub(crate) fn tasks(&self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().colors().border;
        let mut list = v_flex()
            .id("coordinator-groups")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_1();
        for (index, (section, name, color, icon)) in GROUPS.into_iter().enumerate() {
            let tasks = self
                .board
                .tasks
                .iter()
                .filter(|task| task.section == section);
            let archived = self.board.archived.count(section);
            let count = archived as usize
                + tasks
                    .clone()
                    .filter(|task| {
                        !task.failed
                            && !matches!(task.section, Section::Done | Section::ReadyForReview)
                    })
                    .count();
            let closed = self.collapsed.contains(&section);
            let toggle = if closed {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            };
            list = list.child(
                h_flex()
                    .id(("task-group", index))
                    .debug_selector(move || name.into())
                    .flex_none()
                    .px_1p5()
                    .py_2()
                    .mt_1()
                    .gap_1p5()
                    .cursor_pointer()
                    .rounded_sm()
                    .hover(|style| style.bg(cx.theme().colors().element_hover))
                    .child(Icon::new(toggle).size(IconSize::XSmall).color(Color::Muted))
                    .child(Label::new(name).color(color).weight(FontWeight::SEMIBOLD))
                    .child(caption(count.to_string()))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if !page.collapsed.remove(&section) {
                            page.collapsed.insert(section);
                        }
                        cx.notify();
                    })),
            );
            if !closed {
                list = list.children(tasks.map(|task| self.row(task, icon, color, cx)));
                if archived > TASK_PAGE_SIZE {
                    let page = self.board.pages.count(section);
                    let pages = archived.div_ceil(TASK_PAGE_SIZE);
                    let control = |label: &'static str, target: u32| {
                        Button::new(SharedString::from(format!("{label}-{index}")), label)
                            .disabled(page == target || target >= pages)
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.pages.set(section, target);
                                state.refresh(cx);
                            }))
                    };
                    list = list.child(
                        h_flex()
                            .flex_none()
                            .justify_between()
                            .child(control("Newer", page.saturating_sub(1)))
                            .child(caption(format!("{} of {pages}", page + 1)))
                            .child(control("Older", page + 1)),
                    );
                }
            }
        }
        let slots = self.board.slots;
        let left = self.board.occupied;
        let waiting = self.board.waiting;
        let plans = self.board.plans;
        let slot_status = if slots == 0 {
            personal_quota::UNAVAILABLE.to_owned()
        } else {
            format!("{left} of {slots} in use, {waiting} waiting")
        };
        let meter = h_flex()
            .w_full()
            .gap_0p5()
            .children((0..slots).map(|index| {
                let color = if u32::from(index) < left {
                    Color::Created.color(cx)
                } else {
                    cx.theme().colors().element_background
                };
                div().h_1p5().rounded_full().flex_1().bg(color)
            }));
        let footer = v_flex()
            .flex_none()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(border)
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(Label::new("Local slots"))
                    .child(caption(slot_status)),
            )
            .child(meter)
            .child(
                v_flex()
                    .id("weekly-limit-left")
                    .debug_selector(|| "weekly-usage".into())
                    .gap_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(cx.theme().colors().element_hover))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(Label::new("Weekly limit left"))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            ),
                    )
                    .children(
                        [("Claude", plans.claude), ("ChatGPT", plans.chatgpt)]
                            .into_iter()
                            .map(|(name, plan)| {
                                h_flex()
                                    .justify_between()
                                    .child(caption(name))
                                    .child(caption(remaining(plan.weekly)))
                            }),
                    )
                    .on_click(cx.listener(|page, _, window, cx| page.open_usage(window, cx))),
            );
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h_12()
                    .px_3()
                    .flex_none()
                    .justify_between()
                    .border_b_1()
                    .border_color(border)
                    .child(heading("Tasks"))
                    .child(
                        Button::new("new-task", "New task")
                            .style(ButtonStyle::Outlined)
                            .disabled(self.sending || self.connection_error.is_some())
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.select(None, Some(TaskKind::Research), window, cx)
                            })),
                    ),
            )
            .child(list)
            .child(footer)
    }

    fn row(&self, task: &TaskRow, icon: IconName, color: Color, cx: &Context<Self>) -> AnyElement {
        let id = task.id;
        let colors = cx.theme().colors();
        let selected = self.selected == Some(id);
        h_flex()
            .id(SharedString::from(format!("task-{id}")))
            .gap_2()
            .px_2()
            .py_2()
            .flex_none()
            .debug_selector(|| "coordinator-task-row".into())
            .items_start()
            .cursor_pointer()
            .rounded_md()
            .when(task.section == Section::NeedsInput, |row| {
                row.bg(color.color(cx).opacity(0.10))
            })
            .when(selected, |row| row.bg(colors.element_selected))
            .hover(|style| style.bg(colors.element_hover))
            .child(Icon::new(icon).size(IconSize::Small).color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(Label::new(task.title.clone()).truncate())
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_between()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .child(caption(task.detail.clone()).truncate()),
                            )
                            .child(
                                div()
                                    .max_w(relative(0.48))
                                    .overflow_hidden()
                                    .child(caption(task.model.clone()).truncate_middle()),
                            ),
                    ),
            )
            .on_click(
                cx.listener(move |page, _, window, cx| page.select(Some(id), None, window, cx)),
            )
            .into_any_element()
    }

    pub(crate) fn details(
        &self,
        task: &TaskRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let project = self.entry.id.clone();
        let id = task.id;
        let models = available_models(cx);
        let editable = !self.entry.remote && !task.local_only && !self.sending && !task.failed;
        let model = if editable {
            let mut options = vec![("Follow the task rule".to_owned(), None)];
            options.extend(
                models
                    .iter()
                    .map(|model| (model.label(), Some(model.clone()))),
            );
            let handle = cx.weak_entity();
            let project = project.clone();
            dropdown(
                "task-model",
                task.next_model.clone(),
                options,
                window,
                cx,
                move |model, window, cx| {
                    let save = Host::set_route(&project, id, model, None, cx);
                    handle
                        .update(cx, |page, cx| page.finish(save, false, window, cx))
                        .log_err();
                },
            )
            .full_width(true)
            .into_any_element()
        } else {
            Label::new(task.model.clone()).truncate().into_any_element()
        };
        let label = task.when_busy.clone().unwrap_or_else(|| "Wait".to_owned());
        let busy = if editable {
            let handle = cx.weak_entity();
            dropdown(
                "task-when-busy",
                label,
                busy_choices(&models),
                window,
                cx,
                move |busy, window, cx| {
                    let save = Host::set_route(&project, id, None, Some(busy), cx);
                    handle
                        .update(cx, |page, cx| page.finish(save, false, window, cx))
                        .log_err();
                },
            )
            .full_width(true)
            .into_any_element()
        } else {
            Label::new(label).truncate().into_any_element()
        };
        let path = task.directory.clone();
        let worktree = h_flex()
            .gap_1()
            .min_w_0()
            .child(
                Icon::new(IconName::Folder)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(div().min_w_0().flex_1().overflow_hidden().child(
                Label::new(path.clone().unwrap_or_else(|| "Read only".into())).truncate_start(),
            ))
            .when_some(path.filter(|_| !self.entry.remote), |row, path| {
                row.child(
                    IconButton::new("show-task-worktree", IconName::ArrowUpRight)
                        .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&path))),
                )
            });
        let field = |name: &'static str, value: AnyElement| {
            v_flex()
                .min_w_0()
                .flex_1()
                .gap_1()
                .child(caption(name))
                .child(value)
        };
        v_flex()
            .flex_none()
            .px_5()
            .py_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .debug_selector(|| "coordinator-task-details".into())
            .child(
                h_flex()
                    .gap_5()
                    .child(field(
                        "Branch",
                        h_flex()
                            .gap_1()
                            .child(Icon::new(IconName::GitBranch).size(IconSize::Small))
                            .child(
                                Label::new(
                                    task.branch.clone().unwrap_or_else(|| "No branch".into()),
                                )
                                .truncate_middle(),
                            )
                            .into_any_element(),
                    ))
                    .child(field("Own worktree", worktree.into_any_element())),
            )
            .child(
                h_flex()
                    .gap_5()
                    .child(field("Model for this task", model))
                    .child(field("When local slots are full", busy)),
            )
            .when(task.local_only, |section| {
                section.child(caption("Desktop requests use the managed local model."))
            })
    }
}
