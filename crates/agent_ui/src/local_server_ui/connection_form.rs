use super::{
    DEFAULT_PORT, LocalServerSettings, SLEEP_CHOICES, choices, copy_button, generate_api_key, hint,
    row, section,
};
use crate::local_engine::{ProgramSource, port_of};
use language_models::provider::llama_cpp::LlamaCppLanguageModelProvider;
use settings::LlamaCppServerSettingsContent;
use ui::prelude::*;
use ui::{Banner, Switch, SwitchColor, TintColor, ToggleState};

impl LocalServerSettings {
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
        if store.connection_locked() {
            return controls.child(hint("The model connection is locked."));
        }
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

    pub(super) fn render_this_computer(&self, cx: &mut Context<Self>) -> Div {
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
        let locked = store.connection_locked();
        let direct = store.direct_access(cx);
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
                "The engine that runs your models: llama-server.",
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
                if locked {
                    "Direct model access is disabled during personal server mode."
                } else {
                    "Requires the key over unencrypted HTTP — enable only on a trusted private network."
                },
                Switch::new("allow-other-pcs", ToggleState::from(server.allow_network))
                    .disabled(locked)
                    .color(SwitchColor::Accent)
                    .aria_label("Allow other PCs")
                    .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                        this.set_allow_network(state.selected(), cx)
                    })),
                cx,
            ))
            .children(self.render_private_access(cx))
            .when_some(address.filter(|_| direct && !locked), |this, address| {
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
                            .disabled(locked || !port_changed)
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
        ));

        v_flex()
            .gap_5()
            .child(self.render_status(cx))
            .child(starting)
            .child(access)
            .child(memory)
    }

    pub(super) fn render_other_computer(&self, cx: &mut Context<Self>) -> Div {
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
