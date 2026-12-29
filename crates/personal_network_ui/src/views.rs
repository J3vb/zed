mod connection;
mod credentials;
mod devices;
mod projects;
#[cfg(test)]
mod tests;
mod tools;

use editor::Editor;
use gpui::{App, AppContext as _, Context, Entity, Render, ScrollHandle, Window, prelude::*};
use ui::prelude::*;
use util::ResultExt as _;
use workspace::shutdown::{self, Reason};
use zeroize::Zeroizing;

use crate::{Controller, Mode, Network, SETTINGS_PATH, open_projects};

pub use projects::remote_projects;

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    Button::new(id.into(), label)
        .style(ButtonStyle::Outlined)
        .size(ButtonSize::Medium)
}

fn caption(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

fn panel(cx: &App) -> Div {
    v_flex()
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().colors().border)
}

fn input(
    placeholder: &str,
    initial: &str,
    secret: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text(placeholder, window, cx);
        if secret {
            editor.set_masked(true, cx);
        }
        if !initial.is_empty() {
            editor.set_text(initial.to_owned(), window, cx);
        }
        editor
    })
}

fn field(editor: &Entity<Editor>, cx: &App) -> Div {
    div()
        .w_full()
        .min_w_0()
        .p_2()
        .rounded_md()
        .bg(cx.theme().colors().editor_background)
        .border_1()
        .border_color(cx.theme().colors().border)
        .child(editor.clone())
}

fn time(seconds: u64) -> String {
    chrono::DateTime::from_timestamp(seconds as i64, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%d %b %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn open_settings(window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(zed_actions::OpenSettingsAt {
            path: SETTINGS_PATH.into(),
            target: Some(zed_actions::OpenSettingsAtTarget::User),
        }),
        cx,
    );
}

struct Badge;

impl Render for Badge {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = Controller::global(cx);
        let state = state.read(cx);
        let label = if let Some(host) = &state.hosting {
            let count = host.server.pending().count()
                + host
                    .jobs
                    .values()
                    .filter(|job| job.approval.is_some())
                    .count();
            if count != 0 {
                format!("{count} pending")
            } else if host.server.online() {
                "Sharing".into()
            } else {
                "Sharing paused".into()
            }
        } else if !state.desktop.hostname.is_empty() && state.preferences.mode == Mode::Client {
            if state.desktop.connected {
                state.desktop.hostname.clone()
            } else {
                format!("{} · Offline", state.desktop.hostname)
            }
        } else {
            "Laptop".into()
        };
        Button::new("personal-network-badge", label)
            .start_icon(Icon::new(IconName::Server).size(IconSize::Small))
            .on_click(|_, window, cx| open_settings(window, cx))
    }
}

pub fn title_button(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let state = cx.try_global::<Network>()?.0.clone();
    Some(
        window
            .use_keyed_state("personal-network-title", cx, |_, cx| {
                cx.observe(&state, |_, _, cx| cx.notify()).detach();
                Badge
            })
            .into_any_element(),
    )
}

pub fn settings(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(state) = cx.try_global::<Network>().map(|global| global.0.clone()) else {
        return caption("Personal networking is unavailable.").into_any_element();
    };
    let view = window.use_keyed_state("personal-network-view", cx, |window, cx| {
        Panel::new(state, window, cx)
    });
    v_flex()
        .id("personal-network-settings")
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(view)
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Connection,
    Devices,
    Log,
    Backups,
}

struct Panel {
    controller: Entity<Controller>,
    section: Section,
    address: Entity<Editor>,
    secrets: credentials::SecretFields,
    pin: Entity<Editor>,
    tools: tools::Fields,
    confirm: Option<String>,
}

impl Panel {
    fn new(controller: Entity<Controller>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&controller, |_, _, cx| cx.notify()).detach();
        let preferences = controller.read(cx).preferences.clone();
        let tools = tools::Fields::new(&preferences, window, cx);
        let address = input(
            "Private IPv4 address and port",
            &preferences.address,
            false,
            window,
            cx,
        );
        let pin = input("Server fingerprint", &preferences.pin, false, window, cx);
        let secrets = credentials::SecretFields::new(preferences.mode, window, cx);
        let pending = controller.read(cx).hosting.as_ref().is_some_and(|host| {
            host.server.pending().next().is_some()
                || host.jobs.values().any(|job| job.approval.is_some())
        });
        Self {
            controller,
            section: if pending {
                Section::Devices
            } else {
                Section::Connection
            },
            address,
            secrets,
            pin,
            tools,
            confirm: None,
        }
    }

    fn mode(&self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.clone();
        let previous = controller.read(cx).preferences.mode;
        if previous == mode || controller.read(cx).busy || controller.read(cx).backups.running {
            return;
        }
        let confirmation = shutdown::confirm_and_stop(Reason::ChangeMode, window, cx);
        cx.spawn(async move |this, cx| {
            if !confirmation.await {
                return;
            }
            controller.update(cx, |state, cx| {
                if state.preferences.mode != previous || state.hosting.is_some() {
                    return;
                }
                let mut preferences = state.preferences.clone();
                preferences.mode = mode;
                preferences.checkpoint_before_share = mode == Mode::Server;
                preferences.auto_start = false;
                if let Err(error) = preferences.save(&state.directory) {
                    return state.fail(error, cx);
                }
                if previous == Mode::Client {
                    state.park_desktop();
                }
                second_brain_ui::SecondBrainStore::global(cx).update(cx, |store, cx| {
                    store.set_server_mode(mode == Mode::Server, cx)
                });
                state.preferences = preferences;
                state.error = None;
                state.update_backup_timer(cx);
                cx.notify();
            });
            this.update(cx, |panel, cx| {
                panel.section = Section::Connection;
                panel.confirm = None;
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = Zeroizing::new(self.secrets.password.read(cx).text(cx));
        self.secrets.password = input("Server password", "", true, window, cx);
        let address = self.address.read(cx).text(cx);
        let pin = self.pin.read(cx).text(cx);
        self.controller.update(cx, |state, cx| {
            state.preferences.address = address.trim().into();
            match state.preferences.mode {
                Mode::Server => state.start(password, cx),
                Mode::Client => {
                    state.preferences.pin = pin.trim().into();
                    state.connect(password, cx);
                }
                Mode::Standalone => {}
            }
        });
        cx.notify();
    }

    fn stop(&self, restart: bool, window: &mut Window, cx: &mut Context<Self>) {
        let reason = if restart {
            Reason::RestartServer
        } else {
            Reason::StopServer
        };
        let confirmation = shutdown::confirm_and_stop(reason, window, cx);
        let state = self.controller.clone();
        cx.spawn(async move |_, cx| {
            if confirmation.await {
                state.update(cx, |state, cx| {
                    if restart {
                        state.start(Zeroizing::new(String::new()), cx);
                    } else {
                        state.preferences.auto_start = false;
                        state.save(cx);
                    }
                });
            }
        })
        .detach();
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.controller.read(cx).preferences.mode;
        if self.secrets.mode != mode {
            self.cancel_log_preview();
            self.secrets = credentials::SecretFields::new(mode, window, cx);
            self.section = Section::Connection;
            self.confirm = None;
        }
        if self.section == Section::Backups {
            self.tools
                .ensure_project_fields(&self.controller, window, cx);
        }
        let state = self.controller.read(cx);
        let pending = state
            .hosting
            .as_ref()
            .map(|host| {
                host.server.pending().count()
                    + host
                        .jobs
                        .values()
                        .filter(|job| job.approval.is_some())
                        .count()
            })
            .unwrap_or_default();
        v_flex()
            .w_full()
            .gap_3()
            .child(Label::new("Server & Client").size(LabelSize::Large))
            .when(cfg!(windows), |panel| {
                let arm64 = cfg!(target_arch = "aarch64")
                    || std::env::var("PROCESSOR_ARCHITEW6432")
                        .is_ok_and(|value| value.eq_ignore_ascii_case("ARM64"));
                let architecture = if arm64 { "arm64" } else { "x64" };
                panel.child(
                    button(
                        "personal-windows-builds",
                        format!("Manual updates · Zed-Personal-windows-{architecture}"),
                    )
                    .on_click(|_, _, cx| {
                        cx.open_url(
                            "https://github.com/J3vb/zed/actions/workflows/windows_release.yml",
                        )
                    }),
                )
            })
            .child(caption(format!(
                "Personal network protocol {} · Both devices need compatible builds.",
                personal_transport::PROTOCOL_VERSION
            )))
            .child(
                h_flex().gap_2().flex_wrap().children(
                    [
                        (Mode::Standalone, "Standalone"),
                        (Mode::Server, "Server"),
                        (Mode::Client, "Client"),
                    ]
                    .into_iter()
                    .map(|(value, label)| {
                        button(label, label)
                            .toggle_state(value == mode)
                            .disabled(state.busy || state.backups.running)
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                panel.mode(value, window, cx)
                            }))
                    }),
                ),
            )
            .child(
                h_flex().gap_2().flex_wrap().children(
                    [
                        (Section::Connection, "Connection"),
                        (Section::Devices, "Devices"),
                        (Section::Log, "Log"),
                        (Section::Backups, "Backups"),
                    ]
                    .into_iter()
                    .filter(|(section, _)| mode == Mode::Server || *section != Section::Devices)
                    .map(|(section, label)| {
                        let title = if section == Section::Devices && pending > 0 {
                            format!("Devices ({pending})")
                        } else {
                            label.into()
                        };
                        button(label, title)
                            .toggle_state(section == self.section)
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                if panel.section != section {
                                    panel.secrets =
                                        credentials::SecretFields::new(mode, window, cx);
                                }
                                panel.section = section;
                                panel.confirm = None;
                                panel.cancel_log_preview();
                                if section == Section::Log {
                                    panel.refresh_log(cx);
                                }
                                cx.notify();
                            }))
                    }),
                ),
            )
            .when(state.busy, |view| {
                view.child(caption("Checking this computer…"))
            })
            .children(
                state
                    .error
                    .as_ref()
                    .or(state.desktop.error.as_ref())
                    .map(|message| Label::new(message.clone()).color(Color::Error)),
            )
            .child(match self.section {
                Section::Connection => self.connection(state, cx),
                Section::Devices => self.devices(state, cx),
                Section::Log => self.log(state, cx),
                Section::Backups => self.backups(state, cx),
            })
    }
}
