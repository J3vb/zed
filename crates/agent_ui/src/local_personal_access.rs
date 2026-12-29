use super::{LocalServerSettings, generate_api_key, hint, port_of, row};
use gpui::{PromptLevel, TaskExt as _};
use ui::prelude::*;

impl LocalServerSettings {
    pub fn confirm_private_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if !store.can_replace_shared_key() {
            return;
        }
        let address = store.api_url().clone();
        let Some(port) = port_of(&address) else {
            return;
        };
        let direct_address = store
            .network_address()
            .map(|host| format!("http://{host}:{port}"))
            .unwrap_or_else(|| format!("port {port} on this laptop"));
        let answer = window.prompt(
            PromptLevel::Warning,
            "Turn off direct access and replace the model key?",
            Some(&format!(
                "Other PCs will lose direct access to {direct_address}. Zed will save a new key in the system keychain. Press Start afterwards, then check the connection in Settings → Network."
            )),
            &["Cancel", "Turn Off and Replace Key"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(1) {
                this.update(cx, |this, cx| {
                    this.shows_key = false;
                    this.edits_key = false;
                    this.store.update(cx, |store, cx| {
                        store.replace_shared_key(address, generate_api_key(), cx)
                    });
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    pub(super) fn render_private_access(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        if store.key_replaced() {
            let message = "Direct access is off and the key was replaced. Press Start, then check Settings → Network.";
            return Some(hint(message).into_any_element());
        }
        let can_replace = store.can_replace_shared_key();
        if store.connection_locked()
            || !(store.direct_access(cx) || can_replace && store.api_key().is_some())
        {
            return None;
        }
        let help = if store.api_key_variable().is_some() {
            "Remove the model key from the environment, then restart Zed."
        } else if can_replace {
            "After replacing the key, press Start and check Settings → Network."
        } else if store.owns_engine() {
            "Let all work finish on every PC, then press Stop above."
        } else {
            "Stop the external model server yourself, then press Retry."
        };
        Some(
            row(
                "Prepare for personal server mode",
                help,
                Button::new("private-local-model", "Turn Off and Replace Key…")
                    .style(ButtonStyle::Outlined)
                    .disabled(!can_replace)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.confirm_private_access(window, cx)),
                    ),
                cx,
            )
            .into_any_element(),
        )
    }
}
