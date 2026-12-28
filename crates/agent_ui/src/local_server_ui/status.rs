use super::{
    INSTALL_HINT, LocalServerSettings, hint, install_button, install_controls, install_status,
};
use crate::local_engine::ProgramSource;
use crate::local_models::{EngineState, ModelState};
use ui::prelude::*;
use ui::{Indicator, TintColor};

impl LocalServerSettings {
    pub(super) fn render_status(&self, cx: &mut Context<Self>) -> Div {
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
        let locked = store.connection_locked();
        let can_start = store.is_local() && !owns_engine && !is_online && install.is_none();
        let install_button = (can_start && is_missing).then(|| install_button(&self.store));
        let can_start = can_start && !is_missing && !locked;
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
                    .when(needs_restart && !locked, |this| {
                        this.child(
                            Button::new("restart-local-server", "Restart")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.restart_engine(cx))
                                })),
                        )
                    })
                    .when(owns_engine && !locked, |this| {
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
}
