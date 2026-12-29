use super::{Hosting, Panel, Rights, button, caption};
use anyhow::Context as _;
use gpui::{AnyElement, Context, prelude::*};
use personal_network::Pending;
use ui::prelude::*;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(super) enum Permission {
    Agent,
    Edit,
    Terminal,
    Notes,
}

impl Permission {
    pub(super) const ALL: [Self; 4] = [Self::Agent, Self::Edit, Self::Terminal, Self::Notes];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Edit => "Edit files",
            Self::Terminal => "Terminal",
            Self::Notes => "Shared notes",
        }
    }

    pub(super) fn enabled(self, rights: Rights) -> bool {
        match self {
            Self::Agent => rights.agent,
            Self::Edit => rights.edit,
            Self::Terminal => rights.terminal,
            Self::Notes => rights.notes,
        }
    }

    pub(super) fn toggle(self, rights: &mut Rights) {
        let field = match self {
            Self::Agent => &mut rights.agent,
            Self::Edit => &mut rights.edit,
            Self::Terminal => &mut rights.terminal,
            Self::Notes => &mut rights.notes,
        };
        *field = !*field;
    }
}

impl Panel {
    fn grant(&self, request: Uuid, project: &str, rights: Option<Rights>, cx: &mut Context<Self>) {
        self.controller.update(cx, |state, cx| {
            let result = state
                .hosting
                .as_mut()
                .context("Start the server first.")
                .and_then(|host| host.server.configure(request, project, rights));
            if let Err(error) = result {
                state.fail(error, cx);
            }
            cx.notify();
        });
    }

    pub(super) fn grants(
        &self,
        host: &Hosting,
        pending: &Pending,
        cx: &Context<Self>,
    ) -> AnyElement {
        let request = pending.id;
        let mut view = v_flex().gap_1().child(caption("Choose projects and permissions for this connection. Selected projects include file reading."));
        for project in host.server.shared() {
            let selected = pending.grants.get(&project.id).copied();
            let id = project.id.clone();
            let key = format!("grant-{request}-{id}");
            let include = button(key.clone(), project.name.clone())
                .toggle_state(selected.is_some())
                .on_click(cx.listener(move |panel, _, _, cx| {
                    let rights = selected.is_none().then(Rights::default);
                    panel.grant(request, &id, rights, cx);
                }));
            let mut row = h_flex().gap_1().flex_wrap().child(include);
            if let Some(rights) = selected {
                for permission in Permission::ALL {
                    if !permission.enabled(project.rights) {
                        continue;
                    }
                    let project_id = project.id.clone();
                    let title = permission.title();
                    let mut modified = rights;
                    permission.toggle(&mut modified);
                    row = row.child(
                        button(format!("{key}-{title}"), title)
                            .toggle_state(permission.enabled(rights))
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                panel.grant(request, &project_id, Some(modified), cx);
                            })),
                    );
                }
            }
            view = view.child(row);
        }
        view.into_any_element()
    }
}
