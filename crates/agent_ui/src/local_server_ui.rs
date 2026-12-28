mod connection_form;
mod controls;
mod status;
pub(crate) use controls::*;

#[cfg(test)]
use crate::local_engine_install::InstallProgress;
#[cfg(test)]
use std::sync::atomic::Ordering::Relaxed;

use std::path::PathBuf;

use gpui::{Entity, PathPromptOptions};
use settings::{LlamaCppServerSettingsContent, SettingsStore};
use ui::prelude::*;
use ui_input::InputField;

use crate::local_engine::{generate_api_key, is_program_path, port_of};
use crate::local_models::{LocalModelStore, update_llama_cpp_settings};

#[path = "local_personal_access.rs"]
mod personal_access;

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
        let subscriptions = vec![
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
        if self.store.read(cx).connection_locked() {
            self.fail("Stop the personal server in Settings → Network before allowing direct model access.", cx);
            return;
        }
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
                if !this.store.read(cx).connection_locked() {
                    this.update_server(cx, move |server| server.allow_network = Some(allow))
                }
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
}

impl Render for LocalServerSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.store.read(cx).connection_locked();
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
        let selected = if locked {
            Place::ThisComputer
        } else {
            self.place
        };
        v_flex()
            .w_full()
            .max_w(rems(54.))
            .py_4()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .child(Label::new("Models run on"))
                    .when(!locked, |this| this.child(place))
                    .when(locked, |this| this.child(hint("This PC only"))),
            )
            .child(match selected {
                Place::ThisComputer => self.render_this_computer(cx),
                Place::OtherComputer => self.render_other_computer(cx),
            })
    }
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
