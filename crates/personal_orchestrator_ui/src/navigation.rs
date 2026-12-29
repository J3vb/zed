use std::{collections::BTreeMap, time::Duration};

use gpui::{AnyElement, App, Entity, IntoElement, RenderOnce, WeakEntity, Window, prelude::*};
use personal_network::coordinator::{Overview, Report, View};
use personal_network_ui::coordinator::{self, Entry};
use personal_orchestrator_host::Host;
use ui::{ListItem, ListItemSpacing, prelude::*};
use util::ResultExt as _;
use workspace::Workspace;

use crate::ProjectChat;

#[derive(IntoElement)]
struct ProjectLinks {
    workspace: WeakEntity<Workspace>,
}

pub fn project_links(workspace: &Entity<Workspace>) -> AnyElement {
    ProjectLinks {
        workspace: workspace.downgrade(),
    }
    .into_any_element()
}

impl RenderOnce for ProjectLinks {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.workspace.entity_id();
        window.use_keyed_state(("coordinator-projects", id), cx, |_, cx| {
            let links = Links {
                workspace: self.workspace,
                summaries: BTreeMap::new(),
                entries: Vec::new(),
            };
            if Host::get(cx).is_some() {
                cx.spawn(async move |entity, cx| {
                    loop {
                        let entries = cx.update(|cx| coordinator::projects(cx));
                        let mut summaries = BTreeMap::new();
                        for entry in entries.iter().filter(|entry| entry.connected) {
                            if !entry.remote && !cx.update(|cx| Host::connected(&entry.id, cx)) {
                                continue;
                            }
                            let query = cx.update(|cx| entry.read(View::Summary, cx));
                            if let Ok(Report::Summary(summary)) = query.await {
                                summaries.insert(entry.id.clone(), summary);
                            }
                        }
                        if entity
                            .update(cx, |links: &mut Links, cx| {
                                if links.summaries != summaries || links.entries != entries {
                                    links.entries = entries;
                                    links.summaries = summaries;
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                        cx.background_executor().timer(Duration::from_secs(3)).await;
                    }
                })
                .detach();
            }
            links
        })
    }
}

struct Links {
    workspace: WeakEntity<Workspace>,
    entries: Vec<Entry>,
    summaries: BTreeMap<String, Overview>,
}

impl Links {
    fn row(&self, entry: Entry, active: Option<&str>) -> ListItem {
        let selected = active == Some(entry.id.as_str());
        let badge = self.summaries.get(&entry.id).and_then(|summary| {
            if summary.questions > 0 {
                let noun = if summary.questions == 1 {
                    "question"
                } else {
                    "questions"
                };
                Some(Label::new(format!("{} {noun}", summary.questions)).color(Color::Warning))
            } else if summary.working > 0 {
                Some(Label::new(format!("{} working", summary.working)).color(Color::Created))
            } else if summary.waiting > 0 {
                Some(Label::new(format!("{} waiting", summary.waiting)).color(Color::Muted))
            } else {
                None
            }
        });
        let workspace = self.workspace.clone();
        let icon = if entry.remote {
            IconName::FolderShared
        } else {
            IconName::Folder
        };
        let foreground = if entry.connected {
            Color::Default
        } else {
            Color::Disabled
        };
        let row = ListItem::new(SharedString::from(format!("project-chat-{}", entry.id)))
            .spacing(ListItemSpacing::Sparse)
            .inset(true)
            .rounded()
            .toggle_state(selected)
            .start_slot(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .debug_selector(|| "coordinator-project-link".into())
                    .child(Label::new(entry.name.clone()).color(foreground).truncate()),
            )
            .when_some(badge, |item, badge| {
                item.end_slot(badge.size(LabelSize::Small))
            });
        if !entry.connected || self.workspace.upgrade().is_none() {
            return row;
        }
        row.on_click(move |_, window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    ProjectChat::open(workspace, entry.clone(), window, cx);
                })
                .log_err();
        })
    }
}

impl Render for Links {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries = coordinator::projects(cx);
        if entries.is_empty() {
            return div().into_any_element();
        }
        let active = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).page::<ProjectChat>())
            .map(|chat| chat.read(cx).entry.id.clone());
        v_flex()
            .mt_2()
            .min_h_0()
            .child(div().px_2().pb_1().child(crate::caption("Your projects")))
            .child(
                v_flex()
                    .id("coordinator-shortcuts")
                    .max_h(rems(12.))
                    .overflow_y_scroll()
                    .children(
                        entries
                            .into_iter()
                            .map(|entry| self.row(entry, active.as_deref())),
                    ),
            )
            .into_any_element()
    }
}
