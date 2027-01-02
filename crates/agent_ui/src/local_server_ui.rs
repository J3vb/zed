use std::{path::PathBuf, sync::atomic::Ordering::Relaxed};

use gpui::{ClipboardItem, Entity, PathPromptOptions};
use language_models::provider::llama_cpp::LlamaCppLanguageModelProvider;
use settings::{LlamaCppServerSettingsContent, SettingsStore};
use ui::{Banner, Indicator, ProgressBar, Switch, SwitchColor, TintColor, ToggleState, prelude::*};
use ui_input::InputField;
use url::Url;

use crate::local_engine::{ProgramSource, generate_api_key, is_program_path, port_of};
use crate::local_engine_install::InstallProgress;
use crate::local_engines_ui::EnginesSection;
use crate::local_models::{EngineState, LocalModelStore, ModelState, update_llama_cpp_settings};

const DEFAULT_PORT: u16 = 8080;
const SLEEP_CHOICES: [(u64, &str); 4] =
    [(0, "Never"), (15, "15 min"), (30, "30 min"), (60, "1 hour")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    ThisComputer,
    OtherComputer,
}

/// The Server tab of the Local Agents page.
pub(crate) struct LocalServerSettings {
    store: Entity<LocalModelStore>,
    place: Place,
    key_editor: Entity<InputField>,
    port_editor: Entity<InputField>,
    address_editor: Entity<InputField>,
    other_key_editor: Entity<InputField>,
    shows_key: bool,
    edits_key: bool,
    engines: Entity<EnginesSection>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl LocalServerSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = LocalModelStore::global(cx);
        let api_url = store.read(cx).api_url().clone();
        let is_local = store.read(cx).is_local();
        let key_editor = cx.new(|cx| InputField::new(window, cx, "Paste a key").masked(true));
        let other_key_editor =
            cx.new(|cx| InputField::new(window, cx, "The key from the other PC").masked(true));
        let port_editor = cx.new(|cx| {
            let input = InputField::new(window, cx, "8080");
            let port = port_of(&api_url).unwrap_or(DEFAULT_PORT);
            input.set_text(&port.to_string(), window, cx);
            input
        });
        let address_editor = cx.new(|cx| {
            let input = InputField::new(window, cx, "http://192.168.0.10:8080");
            if !is_local {
                input.set_text(&api_url, window, cx);
            }
            input
        });
        let engines = cx.new(EnginesSection::new);
        let subscriptions = vec![
            cx.observe(&engines, |_, _, cx| cx.notify()),
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
        ];
        Self {
            store,
            place: if is_local {
                Place::ThisComputer
            } else {
                Place::OtherComputer
            },
            key_editor,
            port_editor,
            address_editor,
            other_key_editor,
            shows_key: false,
            edits_key: false,
            engines,
            _subscriptions: subscriptions,
        }
    }

    fn update_server(
        &self,
        cx: &App,
        update: impl FnOnce(&mut LlamaCppServerSettingsContent) + Send + 'static,
    ) {
        update_llama_cpp_settings(cx, |settings| {
            update(settings.server.get_or_insert_default())
        });
    }

    fn fail(&self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.set_error(error, cx));
    }

    fn choose_path(
        &mut self,
        folder: bool,
        save: fn(&mut LlamaCppServerSettingsContent, String),
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |this, cx| this.save_path(path, folder, save, cx))
                        .ok();
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                this.update(cx, |this, cx| this.fail(format!("{error:#}"), cx))
                    .ok();
            }
            Err(error) => {
                this.update(cx, |this, cx| this.fail(format!("{error:#}"), cx))
                    .ok();
            }
        })
        .detach();
    }

    fn save_path(
        &mut self,
        path: PathBuf,
        folder: bool,
        save: fn(&mut LlamaCppServerSettingsContent, String),
        cx: &mut Context<Self>,
    ) {
        if !folder && !is_program_path(&path) {
            self.fail("Choose the program that is called llama-server.", cx);
            return;
        }
        match path.into_os_string().into_string() {
            Ok(path) => self.update_server(cx, move |server| save(server, path)),
            Err(_) => self.fail("Zed can't store this path.", cx),
        }
    }

    fn save_key(&mut self, api_key: String, window: &mut Window, cx: &mut Context<Self>) {
        let api_key = api_key.trim().to_string();
        if api_key.is_empty() {
            return;
        }
        self.key_editor
            .update(cx, |editor, cx| editor.clear(window, cx));
        self.edits_key = false;
        self.shows_key = false;
        let stored = self
            .store
            .update(cx, |store, cx| store.set_api_key(api_key, cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = stored.await {
                this.update(cx, |this, cx| {
                    this.fail(format!("Couldn't store the API key: {error:#}"), cx)
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    pub fn set_allow_network(&mut self, allow: bool, cx: &mut Context<Self>) {
        let has_key = self
            .store
            .read(cx)
            .api_key()
            .is_some_and(|key| !key.trim().is_empty());
        let stored = (allow && !has_key).then(|| {
            self.store
                .update(cx, |store, cx| store.set_api_key(generate_api_key(), cx))
        });
        cx.spawn(async move |this, cx| {
            if let Some(stored) = stored
                && let Err(error) = stored.await
            {
                this.update(cx, |this, cx| {
                    this.fail(format!("Couldn't store the API key: {error:#}"), cx)
                })
                .ok();
                return;
            }
            this.update(cx, |this, cx| {
                this.update_server(cx, move |server| server.allow_network = Some(allow))
            })
            .ok();
        })
        .detach();
    }

    fn save_port(&mut self, cx: &mut Context<Self>) {
        let text = self.port_editor.read(cx).text(cx);
        let port = text.trim().parse::<u16>().ok().filter(|port| *port > 0);
        let Some(port) = port else {
            self.fail("The port must be a number from 1 to 65535.", cx);
            return;
        };
        self.use_this_computer(port, cx);
    }

    /// The key belongs to an address, so a new port takes the key along.
    pub fn use_this_computer(&mut self, port: u16, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let api_key = (store.is_local() && store.api_key_variable().is_none())
            .then(|| store.api_key())
            .flatten()
            .map(|api_key| api_key.to_string());
        self.connect(format!("http://localhost:{port}"), api_key, cx);
    }

    fn connect_to_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address_editor.read(cx).text(cx);
        let Some(address) = server_address(&address) else {
            self.fail("Type the address like http://192.168.0.10:8080.", cx);
            return;
        };
        let api_key = self.other_key_editor.read(cx).text(cx).trim().to_string();
        self.address_editor
            .update(cx, |editor, cx| editor.set_text(&address, window, cx));
        self.other_key_editor
            .update(cx, |editor, cx| editor.clear(window, cx));
        self.connect(address, (!api_key.is_empty()).then_some(api_key), cx);
    }

    fn connect(&mut self, api_url: String, api_key: Option<String>, cx: &mut Context<Self>) {
        let connected = self
            .store
            .update(cx, |store, cx| store.connect_to(api_url, api_key, cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = connected.await {
                this.update(cx, |this, cx| this.fail(format!("{error:#}"), cx))
                    .ok();
            }
        })
        .detach();
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let in_memory = store
            .engine()
            .entries()
            .iter()
            .filter(|entry| ModelState::of(entry) == ModelState::Loaded)
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>();
        let models = if in_memory.is_empty() {
            "No model in memory.".to_string()
        } else {
            format!("In memory: {}.", in_memory.join(", "))
        };
        let is_online = matches!(
            store.engine(),
            EngineState::Router(_) | EngineState::SingleModel(_)
        );
        let owns_engine = store.owns_engine();
        let install = store.install_progress().map(install_status);
        let is_missing = store.is_local() && store.program() == Some(ProgramSource::Missing);
        let (color, title, details) = if let Some((details, _)) = &install {
            (Color::Warning, "Installing llama.cpp", details.clone())
        } else if store.is_testing() {
            (
                Color::Warning,
                "Testing the speed",
                "The server comes back after the test.".to_string(),
            )
        } else if store.is_starting_engine() {
            (Color::Warning, "Starting…", "One moment.".to_string())
        } else if is_online && (owns_engine || !store.is_local()) {
            let title = if owns_engine { "Running" } else { "Connected" };
            let details = if owns_engine {
                format!("{models} Stops when you close Zed.")
            } else {
                models
            };
            (Color::Success, title, details)
        } else if is_online {
            (
                Color::Success,
                "Running outside Zed",
                "Another program started this server, so the settings below don't change it."
                    .to_string(),
            )
        } else {
            match store.engine() {
                EngineState::Offline(error) if !store.is_local() => {
                    (Color::Error, "Not connected", error.to_string())
                }
                EngineState::Offline(_) if is_missing => (
                    Color::Muted,
                    "llama.cpp isn't installed yet",
                    INSTALL_HINT.to_string(),
                ),
                EngineState::Offline(_) => {
                    (Color::Muted, "Stopped", "No model in memory.".to_string())
                }
                _ => (Color::Muted, "Checking…", String::new()),
            }
        };
        let needs_restart = store.needs_restart(cx);
        let can_start = store.is_local()
            && !owns_engine
            && !is_online
            && install.is_none()
            && !store.is_testing();
        let install_button = (can_start && is_missing).then(|| install_button(&self.store));
        let can_start = can_start && !is_missing;
        h_flex()
            .p_3()
            .gap_3()
            .justify_between()
            .border_1()
            .border_color(cx.theme().colors().border_variant)
            .bg(cx.theme().colors().elevated_surface_background.opacity(0.5))
            .rounded_md()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_3()
                    .child(Indicator::dot().color(color))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(Label::new(title))
                            // On the same line, so that the page doesn't move under the mouse.
                            .child(if needs_restart {
                                Label::new("Restart to use your changes.")
                                    .size(LabelSize::Small)
                                    .color(Color::Warning)
                                    .into_any_element()
                            } else {
                                hint(details).into_any_element()
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .when_some(install, |this, (_, fraction)| {
                        this.child(install_controls(&self.store, fraction, cx))
                    })
                    .children(install_button)
                    .when(needs_restart, |this| {
                        this.child(
                            Button::new("restart-local-server", "Restart")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.restart_engine(cx))
                                })),
                        )
                    })
                    .when(owns_engine, |this| {
                        this.child(
                            Button::new("stop-local-server", "Stop")
                                .style(ButtonStyle::Outlined)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.stop_engine(cx))
                                })),
                        )
                    })
                    .when(can_start, |this| {
                        this.child(
                            Button::new("start-local-server", "Start")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.start_engine(cx))
                                })),
                        )
                    }),
            )
    }

    fn render_path(
        &self,
        id: &'static str,
        path: Option<&String>,
        empty: &'static str,
        folder: bool,
        save: fn(&mut LlamaCppServerSettingsContent, String),
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .min_w_0()
            .gap_2()
            .child(
                Label::new(path.cloned().unwrap_or_else(|| empty.to_string()))
                    .size(LabelSize::Small)
                    .color(if path.is_some() {
                        Color::Default
                    } else {
                        Color::Muted
                    })
                    .truncate(),
            )
            .child(
                Button::new(format!("choose-{id}"), "Choose…")
                    .style(ButtonStyle::Outlined)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.choose_path(folder, save, cx)),
                    ),
            )
            .when(path.is_some(), |this| {
                this.child(
                    Button::new(format!("clear-{id}"), "Clear")
                        .style(ButtonStyle::OutlinedGhost)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_server(cx, move |server| save(server, String::new()))
                        })),
                )
            })
    }

    fn render_key(&self, cx: &mut Context<Self>) -> Div {
        let controls = h_flex().gap_2();
        let store = self.store.read(cx);
        if let Some(variable) = store.api_key_variable() {
            return controls.child(hint(format!("Set through {variable}")));
        }
        let api_key = store.api_key();
        let Some(api_key) = api_key.filter(|_| !self.edits_key) else {
            return controls
                .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                    let api_key = this.key_editor.read(cx).text(cx);
                    this.save_key(api_key, window, cx)
                }))
                .child(self.key_editor.clone())
                .child(
                    Button::new("generate-local-server-key", "Generate")
                        .style(ButtonStyle::Outlined)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_key(generate_api_key(), window, cx)
                        })),
                )
                .child(
                    Button::new("save-local-server-key", "Save")
                        .style(ButtonStyle::Tinted(TintColor::Accent))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let api_key = this.key_editor.read(cx).text(cx);
                            this.save_key(api_key, window, cx)
                        })),
                )
                .when(self.edits_key, |this| {
                    this.child(
                        Button::new("cancel-local-server-key", "Cancel")
                            .style(ButtonStyle::OutlinedGhost)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edits_key = false;
                                this.key_editor
                                    .update(cx, |editor, cx| editor.clear(window, cx));
                                cx.notify();
                            })),
                    )
                });
        };
        let shown = if self.shows_key {
            api_key.to_string()
        } else {
            "••••••••••••".to_string()
        };
        controls
            .min_w_0()
            .child(Label::new(shown).size(LabelSize::Small).truncate())
            .child(
                Button::new(
                    "show-local-server-key",
                    if self.shows_key { "Hide" } else { "Show" },
                )
                .style(ButtonStyle::Outlined)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.shows_key = !this.shows_key;
                    cx.notify();
                })),
            )
            .child(copy_button("copy-local-server-key", api_key.to_string()))
            .child(
                Button::new("change-local-server-key", "Change")
                    .style(ButtonStyle::Outlined)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edits_key = true;
                        cx.notify();
                    })),
            )
    }

    fn render_this_computer(&self, cx: &mut Context<Self>) -> Div {
        let is_local = self.store.read(cx).is_local();
        if !is_local {
            return v_flex().child(
                Banner::new()
                    .severity(Severity::Info)
                    .child(Label::new("Zed now uses the models on another PC."))
                    .action_slot(
                        Button::new("use-this-computer", "Use This PC")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let port = this.port_editor.read(cx).text(cx);
                                let port = port.trim().parse().unwrap_or(DEFAULT_PORT);
                                this.use_this_computer(port, cx)
                            })),
                    ),
            );
        }

        let server = LlamaCppLanguageModelProvider::settings(cx).server.clone();
        let store = self.store.read(cx);
        let port = port_of(store.api_url());
        let address = store
            .network_address()
            .zip(port)
            .map(|(address, port)| format!("http://{address}:{port}"));
        let port_changed = self.port_editor.read(cx).text(cx).trim()
            != port.map(|port| port.to_string()).unwrap_or_default();

        let starting = section("Starting", cx)
            .child(row(
                "Start with Zed",
                "When off, you press Start yourself.",
                Switch::new("start-with-zed", ToggleState::from(server.start_with_zed))
                    .color(SwitchColor::Accent)
                    .aria_label("Start with Zed")
                    .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                        let start = state.selected();
                        this.update_server(cx, move |server| server.start_with_zed = Some(start))
                    })),
                cx,
            ))
            .child(row(
                "llama.cpp program",
                "The program is called llama-server.",
                self.render_path(
                    "local-server-program",
                    server.path.as_ref(),
                    match store.program() {
                        Some(ProgramSource::InstalledByZed) => "Installed by Zed",
                        Some(ProgramSource::Missing) => "Not installed",
                        _ => "Found on the PATH",
                    },
                    false,
                    |server, path| server.path = Some(path),
                    cx,
                ),
                cx,
            ))
            .child(row(
                "Model folder",
                "Models you already have show up here too.",
                self.render_path(
                    "local-server-models",
                    server.models_dir.as_ref(),
                    "None",
                    true,
                    |server, path| server.models_dir = Some(path),
                    cx,
                ),
                cx,
            ));

        let access = section("Access", cx)
            .child(row(
                "API key",
                "Stored by your system, not in the settings file.",
                self.render_key(cx),
                cx,
            ))
            .child(row(
                "Allow other PCs",
                "Requires the key over unencrypted HTTP — enable only on a trusted private network.",
                Switch::new("allow-other-pcs", ToggleState::from(server.allow_network))
                    .color(SwitchColor::Accent)
                    .aria_label("Allow other PCs")
                    .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                        this.set_allow_network(state.selected(), cx)
                    })),
                cx,
            ))
            .when_some(address.filter(|_| server.allow_network), |this, address| {
                this.child(row(
                    "Address for the other PC",
                    "The firewall also has to let that PC in.",
                    h_flex()
                        .gap_2()
                        .child(Label::new(address.clone()).size(LabelSize::Small))
                        .child(copy_button("copy-local-server-address", address)),
                    cx,
                ))
            })
            .child(row(
                "Port",
                "Change it only if another program uses it.",
                h_flex()
                    .gap_2()
                    .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.save_port(cx)))
                    .child(self.port_editor.clone())
                    .child(
                        Button::new("save-local-server-port", "Save")
                            .style(ButtonStyle::Outlined)
                            .disabled(!port_changed)
                            .on_click(cx.listener(|this, _, _, cx| this.save_port(cx))),
                    ),
                cx,
            ));

        let memory = section("Memory", cx).child(row(
            "Sleep when not used",
            "Frees memory. Wakes up at your next message.",
            choices(
                "sleep-after",
                SLEEP_CHOICES.map(|(minutes, label)| {
                    (label.into(), server.sleep_after_minutes == minutes, minutes)
                }),
                cx,
                |this: &mut Self, minutes, _, cx| {
                    this.update_server(cx, move |server| server.sleep_after_minutes = Some(minutes))
                },
            ),
            cx,
        ))
        .child(row(
            "Remember chats after sleep",
            "Keeps what the model has read on disk, up to 20 GB, so long chats continue faster.",
            Switch::new("remember-chats", ToggleState::from(server.remember_chats))
                .color(SwitchColor::Accent)
                .aria_label("Remember chats after sleep")
                .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                    let remember = state.selected();
                    this.update_server(cx, move |server| server.remember_chats = Some(remember))
                })),
            cx,
        ));

        let speed = section("Speed", cx).child(row(
            "Guess repeated text",
            "Makes rewriting existing code faster. Turn it off if answers get slower.",
            Switch::new(
                "guess-repeated-text",
                ToggleState::from(server.guess_repeated_text),
            )
            .color(SwitchColor::Accent)
            .aria_label("Guess repeated text")
            .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                let guess = state.selected();
                this.update_server(cx, move |server| server.guess_repeated_text = Some(guess))
            })),
            cx,
        ));

        v_flex()
            .gap_5()
            .child(self.render_status(cx))
            .child(self.engines.clone())
            .child(starting)
            .child(access)
            .child(memory)
            .child(speed)
    }

    fn render_other_computer(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let is_other = !store.is_local();
        let has_key = is_other && store.api_key().is_some();
        v_flex()
            .gap_5()
            .when(is_other, |this| this.child(self.render_status(cx)))
            .child(
                section("Connection", cx)
                    .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                        this.connect_to_other(window, cx)
                    }))
                    .child(row(
                        "Address",
                        "Copy it from Zed on the other PC.",
                        div().w_72().child(self.address_editor.clone()),
                        cx,
                    ))
                    .child(row(
                        "API key",
                        if has_key {
                            "Already stored. Fill it in only to change it."
                        } else {
                            "The same key as on the other PC. Stored by your system."
                        },
                        div().w_72().child(self.other_key_editor.clone()),
                        cx,
                    ))
                    .child(row(
                        "Zed must be open on the other PC",
                        "Context size and memory are set there.",
                        Button::new("connect-other-pc", "Connect")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.connect_to_other(window, cx)
                                }),
                            ),
                        cx,
                    )),
            )
    }
}

impl Render for LocalServerSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let place = choices(
            "models-run-on",
            [
                (Place::ThisComputer, "This PC"),
                (Place::OtherComputer, "Another PC"),
            ]
            .map(|(place, label)| (label.into(), self.place == place, place)),
            cx,
            |this: &mut Self, place, _, cx| {
                this.place = place;
                cx.notify();
            },
        );
        let page = v_flex().w_full().max_w(rems(54.)).py_4().gap_4();
        if self.engines.read(cx).shows_basalt() {
            return page.child(self.engines.clone());
        }
        page.child(
            h_flex()
                .gap_3()
                .child(Label::new("Models run on"))
                .child(place),
        )
        .child(match self.place {
            Place::ThisComputer => self.render_this_computer(cx),
            Place::OtherComputer => self.render_other_computer(cx),
        })
    }
}

/// Keeps the scheme, host and port, because Zed adds the paths itself.
fn server_address(text: &str) -> Option<String> {
    let text = text.trim();
    let text = if text.contains("://") {
        text.to_string()
    } else {
        format!("http://{text}")
    };
    let url = Url::parse(&text).ok()?;
    let is_plain = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none();
    url.host_str().filter(|_| is_plain)?;
    Some(url.origin().ascii_serialization())
}

fn copy_button(id: &'static str, text: String) -> Button {
    Button::new(id, "Copy")
        .style(ButtonStyle::Outlined)
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

pub(crate) const INSTALL_HINT: &str =
    "Zed can download the official version from GitHub and start it.";

pub(crate) fn install_button(store: &Entity<LocalModelStore>) -> Button {
    let store = store.clone();
    Button::new("install-local-engine", "Install llama.cpp")
        .style(ButtonStyle::Tinted(TintColor::Accent))
        .on_click(move |_, _, cx| store.update(cx, |store, cx| store.install_engine(cx)))
}

pub(crate) fn install_controls(
    store: &Entity<LocalModelStore>,
    fraction: Option<f32>,
    cx: &App,
) -> Div {
    let store = store.clone();
    h_flex()
        .gap_2()
        .when_some(fraction, |this, fraction| {
            this.child(div().w_32().child(ProgressBar::new(
                "install-local-engine-progress",
                fraction,
                1.,
                cx,
            )))
        })
        .child(
            Button::new("cancel-local-engine-install", "Cancel")
                .style(ButtonStyle::Outlined)
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.cancel_install(cx))),
        )
}

/// What to tell about the installation, and how far the current file is.
pub(crate) fn install_status(progress: &InstallProgress) -> (String, Option<f32>) {
    let received = progress.received.load(Relaxed);
    let total = progress.total.load(Relaxed);
    let file_index = progress.file_index.load(Relaxed);
    let file_count = progress.file_count.load(Relaxed);
    let megabytes = |bytes: u64| bytes / 1_000_000;
    let step = if file_count > 1 && file_index > 0 {
        format!(" ({file_index} of {file_count})")
    } else {
        String::new()
    };
    if file_count == 0 && total == 0 && received == 0 {
        ("Looking up the latest version…".into(), None)
    } else if total == 0 && received == 0 {
        (format!("Starting download{step}…"), None)
    } else if total == 0 {
        (format!("{} MB downloaded{step}", megabytes(received)), None)
    } else if received >= total {
        (format!("Verifying and unpacking{step}…"), Some(1.))
    } else {
        (
            format!("{} of {} MB{step}", megabytes(received), megabytes(total)),
            Some(received as f32 / total as f32),
        )
    }
}

pub(crate) fn hint(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

pub(crate) fn section(title: &'static str, _: &App) -> Div {
    v_flex().child(
        div()
            .pb_1p5()
            .child(Headline::new(title).size(HeadlineSize::XSmall)),
    )
}

pub(crate) fn row(
    title: &'static str,
    description: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .py_3()
        .gap_x_6()
        .gap_y_2()
        .flex_wrap()
        .justify_between()
        .border_t_1()
        .border_color(cx.theme().colors().border_variant)
        .child(
            v_flex()
                .flex_none()
                .child(Label::new(title))
                .child(hint(description)),
        )
        .child(control)
}

/// Buttons of which one is chosen, for lists that are only known while running.
pub(crate) fn choices<V: 'static, T: Clone + 'static>(
    id: &'static str,
    options: impl IntoIterator<Item = (SharedString, bool, T)>,
    cx: &mut Context<V>,
    on_pick: fn(&mut V, T, &mut Window, &mut Context<V>),
) -> Div {
    h_flex()
        .p_0p5()
        .gap_0p5()
        .border_1()
        .border_color(cx.theme().colors().border)
        .rounded_md()
        .children(
            options
                .into_iter()
                .map(|(label, selected, value)| {
                    Button::new(SharedString::from(format!("{id}-{label}")), label)
                        .toggle_state(selected)
                        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            on_pick(this, value.clone(), window, cx)
                        }))
                })
                .collect::<Vec<_>>(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_keep_only_the_server() {
        for (typed, expected) in [
            ("192.168.0.10:18080", Some("http://192.168.0.10:18080")),
            (" http://laptop:18080/v1 ", Some("http://laptop:18080")),
            ("https://models.example", Some("https://models.example")),
            ("http://user:pass@laptop:1", None),
            ("file:///models", None),
            ("", None),
        ] {
            assert_eq!(server_address(typed).as_deref(), expected, "{typed}");
        }
    }

    #[test]
    fn generated_keys_are_long_and_differ() {
        assert_eq!(generate_api_key().len(), 64);
        assert_ne!(generate_api_key(), generate_api_key());
    }

    #[test]
    fn install_status_describes_every_step() {
        let progress = InstallProgress::default();
        assert_eq!(
            install_status(&progress),
            ("Looking up the latest version…".into(), None)
        );

        progress.file_count.store(2, Relaxed);
        progress.file_index.store(1, Relaxed);
        assert_eq!(
            install_status(&progress),
            ("Starting download (1 of 2)…".into(), None)
        );

        progress.received.store(25_000_000, Relaxed);
        assert_eq!(
            install_status(&progress),
            ("25 MB downloaded (1 of 2)".into(), None)
        );

        progress.total.store(100_000_000, Relaxed);
        assert_eq!(
            install_status(&progress),
            ("25 of 100 MB (1 of 2)".into(), Some(0.25))
        );

        progress.received.store(100_000_000, Relaxed);
        assert_eq!(
            install_status(&progress),
            ("Verifying and unpacking (1 of 2)…".into(), Some(1.))
        );
    }
}
