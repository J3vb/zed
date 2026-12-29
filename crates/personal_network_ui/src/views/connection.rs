use gpui::{AnyElement, ClipboardItem, Context, prelude::*};
use ui::prelude::*;

use super::{Controller, Mode, Panel, button, caption, field, panel};

impl Panel {
    pub(super) fn connection(&self, state: &Controller, cx: &Context<Self>) -> AnyElement {
        let preferences = &state.preferences;
        let server = preferences.mode == Mode::Server;
        if preferences.mode == Mode::Standalone {
            return panel(cx)
                .child(Label::new("Standalone"))
                .child(caption(
                    "Work locally. Choose Server on the laptop, then Client on the desktop.",
                ))
                .into_any_element();
        }
        let mut content = v_flex().gap_3();
        if let Some(host) = &state.hosting {
            let pin = host.pin.clone();
            let online = host.server.online();
            let status = if online {
                "Server online"
            } else {
                "Sharing paused"
            };
            let actions = h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    button("copy-fingerprint", "Copy fingerprint").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(pin.clone()))
                    }),
                )
                .when(!online, |row| {
                    row.child(
                        button("network-resume", "Resume sharing")
                            .disabled(state.busy)
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel
                                    .controller
                                    .update(cx, |state, cx| state.resume(false, cx))
                            })),
                    )
                })
                .child(
                    button("network-restart", "Restart")
                        .disabled(state.busy)
                        .on_click(cx.listener(|panel, _, window, cx| panel.stop(true, window, cx))),
                )
                .child(
                    button("network-stop", "Stop server")
                        .disabled(state.busy)
                        .on_click(
                            cx.listener(|panel, _, window, cx| panel.stop(false, window, cx)),
                        ),
                );
            content = content.child(panel(cx)
                .child(h_flex().justify_between().child(Label::new(status))
                    .child(caption(preferences.address.clone())))
                .child(caption("Server fingerprint · Compare the entire value on the desktop."))
                .child(Label::new(host.pin.clone()).size(LabelSize::Small))
                .child(actions)
                .children(host.notice.as_ref().map(|message|Label::new(message.clone()).color(Color::Warning)))
                .child(caption("Stop sharing before changing project access or replacing the server password.")));
        } else if state.desktop.connection.is_some() {
            content = content.child(
                panel(cx)
                    .child(Label::new(state.desktop.status.clone()))
                    .child(caption(format!(
                        "{} · {}",
                        crate::machine_name(),
                        state.desktop.device_id.chars().take(12).collect::<String>()
                    )))
                    .child(button("disconnect", "Disconnect").on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.controller.update(cx, |state, cx| {
                                if let Err(error) = state.desktop.disconnect(state.journal.as_ref())
                                {
                                    state.fail(error, cx);
                                }
                                cx.notify();
                            });
                        },
                    ))),
            );
        } else {
            content = content.child(
                panel(cx)
                    .child(Label::new(if server {
                        "Laptop address"
                    } else {
                        "Connect to the laptop"
                    }))
                    .child(caption(
                        "Use a private network address and a port, for example 192.168.1.5:7443.",
                    ))
                    .child(field(&self.address, cx))
                    .when(!server, |view| {
                        view.child(caption("Paste the full fingerprint shown on the laptop."))
                            .child(field(&self.pin, cx))
                    })
                    .child(caption(if server {
                        "Enter a new server password or leave blank to keep the current one."
                    } else {
                        "Each connection needs fresh approval on the laptop."
                    }))
                    .child(field(&self.secrets.password, cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                button(
                                    "start-or-connect",
                                    if server {
                                        "Start server"
                                    } else if state.desktop.last_seen.is_some() {
                                        "Reconnect"
                                    } else {
                                        "Connect"
                                    },
                                )
                                .disabled(state.busy || state.backups.running)
                                .on_click(
                                    cx.listener(|panel, _, window, cx| panel.submit(window, cx)),
                                ),
                            )
                            .when(!server, |row| {
                                row.child(
                                    button("remember-device", "Remember device")
                                        .toggle_state(preferences.remember)
                                        .disabled(state.busy || state.desktop.waiting())
                                        .on_click(cx.listener(|panel, _, _, cx| {
                                            panel.controller.update(cx, |state, cx| {
                                                state.preferences.remember =
                                                    !state.preferences.remember;
                                                state.save(cx);
                                            })
                                        })),
                                )
                            }),
                    ),
            );
            if server {
                content = content.child(self.shares(state, cx));
            }
        }
        if server {
            content = content
                .child(caption(
                    "Server mode pauses Git sync for Second Brain, even when sharing is stopped.",
                ))
                .child(self.energy(state, cx));
            if preferences.backup.as_os_str().is_empty() {
                content = content.child(caption("No backup folder selected. Set one in Backups before sharing to create a recovery point.").color(Color::Warning));
            } else if preferences.checkpoint_before_share {
                content = content.child(caption("Starting will first create and verify an encrypted recovery point in the configured backup folder."));
            }
        }
        content.into_any_element()
    }
}
