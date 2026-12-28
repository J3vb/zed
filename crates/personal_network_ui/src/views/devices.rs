mod grants;

use anyhow::{Context as _, Result};
use gpui::{AnyElement, Context, prelude::*};
use grants::Permission;
use personal_network::{Device, Journal, Rights};
use ui::prelude::*;
use uuid::Uuid;

use super::{Panel, button, caption, open_projects, panel, time};
use crate::{Controller, host::Hosting};

#[derive(Clone, Copy)]
enum DeviceAction {
    Allow(Uuid),
    Deny(Uuid),
    Revoke(Uuid),
    Block,
    Unblock,
    Forget,
}

impl DeviceAction {
    fn label(self) -> &'static str {
        match self {
            Self::Allow(_) => "Allow this session",
            Self::Deny(_) => "Decline",
            Self::Revoke(_) => "End session",
            Self::Block => "Block",
            Self::Unblock => "Unblock",
            Self::Forget => "Forget",
        }
    }

    fn perform(
        self,
        device: &Device,
        host: &mut Hosting,
        journal: &Journal,
        cx: &gpui::App,
    ) -> Result<()> {
        match self {
            Self::Allow(id) => host.allow(id, journal, cx),
            Self::Deny(id) => host.server.deny(id, journal),
            Self::Revoke(id) => host.server.revoke(&device.id, id, journal),
            Self::Block => host.server.block(device, journal),
            Self::Unblock => host.server.unblock(&device.id, journal),
            Self::Forget => host.server.forget(&device.id, journal),
        }
    }
}

impl Panel {
    pub(super) fn shares(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let projects = open_projects(cx);
        let mut section = panel(cx)
            .child(Label::new("Shared projects"))
            .child(caption(
                "Only selected folders are visible. File access starts read-only.",
            ));
        if projects.is_empty() {
            section = section.child(caption("Open a local folder on this laptop first."));
        }
        for (index, (id, project)) in projects.iter().enumerate() {
            let rights = state.preferences.shares.get(id).copied();
            let project_id = id.clone();
            let mut row = v_flex().gap_1().child(
                h_flex()
                    .justify_between()
                    .child(Label::new(project.name.clone()).truncate())
                    .child(
                        button(
                            format!("share-{index}"),
                            if rights.is_some() {
                                "Stop sharing"
                            } else {
                                "Share"
                            },
                        )
                        .disabled(state.busy)
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.controller.update(cx, |state, cx| {
                                if state.preferences.shares.remove(&project_id).is_none() {
                                    state
                                        .preferences
                                        .shares
                                        .insert(project_id.clone(), Rights::default());
                                }
                                state.save(cx);
                            })
                        })),
                    ),
            );
            for root in &project.roots {
                row = row.child(caption(root.display().to_string()).truncate());
            }
            if let Some(rights) = rights {
                let mut options = h_flex().flex_wrap().gap_1();
                for permission in Permission::ALL {
                    let id = id.clone();
                    let title = permission.title();
                    options = options.child(
                        button(format!("share-{index}-{title}"), title)
                            .toggle_state(permission.enabled(rights))
                            .disabled(state.busy)
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                panel.controller.update(cx, |state, cx| {
                                    if let Some(rights) = state.preferences.shares.get_mut(&id) {
                                        permission.toggle(rights);
                                        state.save(cx);
                                    }
                                })
                            })),
                    );
                }
                row = row.child(options);
                if rights.terminal || rights.agent {
                    row = row.child(
                        caption("Agent tools and terminal commands run with your Windows account permissions.")
                            .color(Color::Warning),
                    );
                }
            }
            section = section.child(row);
        }
        let missing: Vec<_> = state
            .preferences
            .shares
            .keys()
            .filter(|id| !projects.contains_key(*id))
            .cloned()
            .collect();
        if !missing.is_empty() {
            section = section.child(
                button(
                    "remove-closed",
                    format!("Remove {} closed projects from sharing", missing.len()),
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.controller.update(cx, |state, cx| {
                        for id in &missing {
                            state.preferences.shares.remove(id);
                        }
                        state.save(cx);
                    });
                })),
            );
        }
        section.into_any_element()
    }

    pub(super) fn energy(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let preferences = &state.preferences;
        let auto_start = button("auto-start", "Start with Zed")
            .toggle_state(preferences.auto_start)
            .disabled(state.busy)
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.controller.update(cx, |state, cx| {
                    state.preferences.auto_start = !state.preferences.auto_start;
                    state.save(cx);
                })
            }));
        let battery = button("battery", "Keep awake on battery")
            .toggle_state(preferences.battery)
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.controller.update(cx, |state, cx| {
                    state.preferences.battery = !state.preferences.battery;
                    state.save(cx);
                })
            }));
        let mut section = panel(cx)
            .child(Label::new("Startup and power"))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(auto_start)
                    .child(battery),
            )
            .child(caption(
                "On AC power, Zed postpones automatic sleep during active work.",
            ))
            .child(caption("Waiting for approval lets the laptop sleep."));
        if let Some(status) = state.hosting.as_ref().and_then(|host| host.power_status) {
            section = section.child(caption(format!(
                "{:?} · {}",
                status.source,
                if status.keeping_awake {
                    "Keeping the system awake"
                } else {
                    "Windows power policy applies"
                }
            )));
        }
        section.into_any_element()
    }

    fn device_button(&self, device: &Device, action: DeviceAction, cx: &Context<Self>) -> Button {
        let key = format!("{}-{}", action.label(), device.id);
        let confirm = self.confirm.as_ref() == Some(&key);
        let label = if confirm {
            format!("Confirm {} · {}", action.label(), device.label())
        } else {
            action.label().to_string()
        };
        let device = device.clone();
        button(key.clone(), label).on_click(cx.listener(move |panel, _, _, cx| {
            if !confirm
                && matches!(
                    action,
                    DeviceAction::Block | DeviceAction::Unblock | DeviceAction::Forget
                )
            {
                panel.confirm = Some(key.clone());
                cx.notify();
                return;
            }
            panel.confirm = None;
            panel.controller.update(cx, |state, cx| {
                let result = (|| {
                    let host = state.hosting.as_mut().context("Start the server first.")?;
                    let journal = state
                        .journal
                        .as_ref()
                        .context("Connection log unavailable.")?;
                    action.perform(&device, host, journal, cx)
                })();
                if let Err(error) = result {
                    state.fail(error, cx);
                }
                cx.notify();
            });
        }))
    }

    pub(super) fn devices(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let Some(host) = state.hosting.as_ref() else {
            return caption("Start the server on this laptop to manage devices.")
                .into_any_element();
        };
        let mut view = v_flex().gap_3();
        for pending in host.server.pending() {
            let device = &pending.device;
            view = view.child(
                panel(cx)
                    .child(Label::new(format!("{} wants to connect", device.name)))
                    .child(caption(format!(
                        "{} · {} · {}",
                        if pending.known {
                            "Known device"
                        } else {
                            "New device"
                        },
                        device.label(),
                        pending.address
                    )))
                    .child(caption(
                        "Compare the short ID on the desktop before allowing access.",
                    ))
                    .child(self.grants(host, pending, cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(self.device_button(device, DeviceAction::Deny(pending.id), cx))
                            .child(
                                self.device_button(device, DeviceAction::Allow(pending.id), cx)
                                    .disabled(pending.grants.is_empty()),
                            )
                            .child(self.device_button(device, DeviceAction::Block, cx)),
                    ),
            );
        }
        let devices = match host.server.registry().devices() {
            Ok(devices) => devices,
            Err(error) => {
                return Label::new(error.to_string())
                    .color(Color::Error)
                    .into_any_element();
            }
        };
        for blocked in [false, true] {
            let mut group = panel(cx).child(Label::new(if blocked {
                "Blocked devices"
            } else {
                "Devices"
            }));
            let mut empty = true;
            for device in devices
                .iter()
                .filter(|device| device.blocked.is_some() == blocked)
            {
                empty = false;
                let status = if let Some(date) = device.blocked {
                    format!("Blocked {}", time(date))
                } else if host.server.connected(&device.id) {
                    "Connected".into()
                } else {
                    "Offline".into()
                };
                let mut row = v_flex()
                    .gap_1()
                    .child(Label::new(device.name.clone()))
                    .child(caption(format!(
                        "{status} · {} · Last seen {}",
                        device.id.chars().take(12).collect::<String>(),
                        time(device.last_seen)
                    )));
                if let Some(refused) = device.refused {
                    row = row.child(caption(format!("Last refused {}", time(refused))));
                }
                if blocked {
                    row = row.child(self.device_button(device, DeviceAction::Unblock, cx));
                } else {
                    row = row.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .when_some(host.server.connection_id(&device.id), |row, connection| {
                                row.child(self.device_button(
                                    device,
                                    DeviceAction::Revoke(connection),
                                    cx,
                                ))
                            })
                            .child(self.device_button(device, DeviceAction::Forget, cx))
                            .when(
                                !host
                                    .server
                                    .pending()
                                    .any(|request| request.device.id == device.id),
                                |row| {
                                    row.child(self.device_button(device, DeviceAction::Block, cx))
                                },
                            ),
                    );
                }
                group = group.child(row);
            }
            view = view.child(group.when(empty, |group| group.child(caption("No devices."))));
        }
        for (&id, job) in host.jobs.iter().rev() {
            let name = devices
                .iter()
                .find(|device| device.id == job.origin.device())
                .map(Device::label)
                .unwrap_or_else(|| "Forgotten device".into());
            let mut row = panel(cx)
                .child(Label::new(format!("{} · {name}", job.name)))
                .child(caption(format!("{:?}", job.progress.phase)));
            if let Some(command) = &job.approval {
                row = row
                    .child(
                        Label::new("Run this terminal command with your Windows account?")
                            .color(Color::Warning),
                    )
                    .child(div().child(command.clone()));
                for allow in [false, true] {
                    row = row.child(
                        button(
                            format!("terminal-{id}-{allow}"),
                            if allow { "Run once" } else { "Decline" },
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.controller.update(cx, |state, cx| {
                                if let (Some(host), Some(journal)) =
                                    (&mut state.hosting, &state.journal)
                                    && let Err(error) = host.terminal(id, allow, journal, cx)
                                {
                                    state.fail(error, cx);
                                }
                                cx.notify();
                            });
                        })),
                    );
                }
            } else {
                row = row.child(div().child(job.progress.text.clone()));
            }
            view = view.child(row);
        }
        view.into_any_element()
    }
}
