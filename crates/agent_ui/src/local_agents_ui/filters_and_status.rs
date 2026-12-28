use super::{HubState, LocalAgentsPage, LocalFilter, MemoryMeter, memory_meters};
use crate::local_engine::ProgramSource;
use crate::local_models::EngineState;
use crate::local_server_ui::{INSTALL_HINT, install_button, install_controls, install_status};
use crate::ui::registry;
use std::time::Duration;
use ui::prelude::*;
use ui::{
    Banner, ContextMenu, ContextMenuEntry, DropdownMenu, DropdownStyle, ProgressBar, TintColor,
    ToggleButtonGroup, ToggleButtonGroupSize, ToggleButtonGroupStyle, ToggleButtonSimple, Tooltip,
};

impl LocalAgentsPage {
    pub(super) fn render_filters(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let buttons = [
            (LocalFilter::All, "All"),
            (LocalFilter::Installed, "Installed"),
            (LocalFilter::NotInstalled, "Not Installed"),
            (LocalFilter::Fits, "Fits"),
        ]
        .map(|(filter, label)| {
            ToggleButtonSimple::new(
                label,
                cx.listener(move |this, _, _, cx| {
                    this.filter = filter;
                    this.scroll_handle.set_offset(Default::default());
                    cx.notify();
                }),
            )
        });
        let engine_menu = ContextMenu::build(window, cx, |menu, _, _| {
            menu.item(
                ContextMenuEntry::new("llama.cpp")
                    .icon(IconName::AiLlamaCpp)
                    .toggle(IconPosition::End, true),
            )
            .item(
                ContextMenuEntry::new("Ollama (later)")
                    .icon(IconName::AiOllama)
                    .disabled(true),
            )
            .item(
                ContextMenuEntry::new("LM Studio (later)")
                    .icon(IconName::AiLmStudio)
                    .disabled(true),
            )
        });
        h_flex()
            .gap_2()
            .child(
                ToggleButtonGroup::single_row("local-agents-filter-buttons", buttons)
                    .style(ToggleButtonGroupStyle::Outlined)
                    .size(ToggleButtonGroupSize::Custom(rems_from_px(30_f32)))
                    .label_size(LabelSize::Default)
                    .auto_width()
                    .selected_index(self.filter as usize),
            )
            .child(
                DropdownMenu::new("local-agents-engine", "Engine: llama.cpp", engine_menu)
                    .style(DropdownStyle::Outlined)
                    .trigger_size(ButtonSize::Medium),
            )
    }

    pub(super) fn render_memory(&self, cx: &App) -> Option<Div> {
        let store = self.store.read(cx);
        let line = h_flex().flex_none().pt_4().gap_3();
        if !store.is_local() {
            return Some(
                line.child(
                    Label::new(
                        "llama.cpp runs on another computer, so Zed can't tell which models fit.",
                    )
                    .size(LabelSize::Small)
                    .color(Color::Muted),
                ),
            );
        }
        let hardware = store.hardware()?;
        let (gpu_name, meters) = memory_meters(hardware);
        let meter = |meter: MemoryMeter| {
            h_flex()
                .gap_2()
                .child(div().w_32().child(ProgressBar::new(
                    meter.id,
                    meter.used as f32,
                    meter.total.max(1) as f32,
                    cx,
                )))
                .child(
                    Label::new(meter.label)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
        };
        let mut meters = meters.into_iter();
        let first = meters.next()?;
        let second = meters.next();
        Some(
            line.flex_wrap()
                .child(
                    h_flex()
                        .gap_2()
                        .children(gpu_name.map(|name| Label::new(name).size(LabelSize::Small)))
                        .child(meter(first)),
                )
                .when_some(second, |this, second| {
                    this.child(Label::new("·").size(LabelSize::Small).color(Color::Muted))
                        .child(meter(second))
                }),
        )
    }

    pub(super) fn render_engine_notice(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let store = self.store.read(cx);
        match store.engine() {
            EngineState::Connecting | EngineState::Router(_) => None,
            EngineState::SingleModel(_) => Some(
                Banner::new()
                    .severity(Severity::Info)
                    .child(Label::new(
                        "This llama.cpp server runs one fixed model. To download and switch models here, stop it and start llama.cpp on the Server tab.",
                    )),
            ),
            EngineState::Offline(_) if store.is_starting_engine() => Some(
                Banner::new()
                    .severity(Severity::Info)
                    .child(Label::new("Starting llama.cpp…")),
            ),
            EngineState::Offline(_) if store.is_local() && store.install_progress().is_some() => {
                let (details, fraction) = install_status(store.install_progress()?);
                Some(
                    Banner::new()
                        .severity(Severity::Info)
                        .child(
                            v_flex()
                                .child(Label::new("Installing llama.cpp"))
                                .child(
                                    Label::new(details)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .action_slot(install_controls(&self.store, fraction, cx)),
                )
            }
            EngineState::Offline(_)
                if store.is_local() && store.program() == Some(ProgramSource::Missing) =>
            {
                Some(
                    Banner::new()
                        .severity(Severity::Warning)
                        .child(
                            v_flex()
                                .child(Label::new("llama.cpp isn't installed yet."))
                                .child(
                                    Label::new(INSTALL_HINT)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .action_slot(install_button(&self.store)),
                )
            }
            EngineState::Offline(error) => {
                let is_local = store.is_local();
                Some(
                    Banner::new()
                        .severity(Severity::Warning)
                        .child(
                            v_flex()
                                .child(Label::new("Couldn't connect to llama.cpp."))
                                .child(
                                    Label::new(error.clone())
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .action_slot(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("retry-local-engine", "Retry").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.store.update(cx, |store, cx| store.retry(cx))
                                        }),
                                    ),
                                )
                                .when(is_local, |this| {
                                    this.child(
                                        Button::new("start-local-engine", "Start llama.cpp")
                                            .style(ButtonStyle::Tinted(TintColor::Accent))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.store.update(cx, |store, cx| {
                                                    store.start_engine(cx)
                                                })
                                            })),
                                    )
                                }),
                        ),
                )
            }
        }
    }

    pub(super) fn render_error(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let error = self.store.read(cx).error()?.clone();
        Some(
            Banner::new()
                .severity(Severity::Error)
                .child(Label::new(error))
                .action_slot(
                    IconButton::new("dismiss-local-agents-error", IconName::Close)
                        .icon_size(IconSize::Small)
                        .tooltip(Tooltip::text("Dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |store, cx| store.dismiss_error(cx))
                        })),
                ),
        )
    }

    pub(super) fn render_empty_state(&self, has_rows: bool, cx: &mut Context<Self>) -> Option<Div> {
        let (message, error) = match &self.hub {
            HubState::Loading => ("Loading models…", None),
            HubState::Failed(error) => (
                "Failed to load models from Hugging Face. Please check your connection and try again.",
                Some(error.clone()),
            ),
            HubState::Loaded(_) if has_rows => return None,
            HubState::Loaded(_) => match self.filter {
                LocalFilter::All | LocalFilter::NotInstalled => ("No models found.", None),
                LocalFilter::Installed => ("No installed models.", None),
                LocalFilter::Fits => ("No models that surely fit this computer.", None),
            },
        };
        Some(registry::empty_state(
            message,
            error,
            cx.listener(|this, _, _, cx| this.search(Duration::ZERO, cx)),
        ))
    }
}
