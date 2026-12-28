use super::{LocalAgentsPage, Row, VersionsState, format_size, is_hub_repository};
use crate::local_models::{EngineState, Fit, ModelState};
use crate::ui::registry::RegistryAction;
use gpui::ClickEvent;
use language_models::provider::llama_cpp::LlamaCppLanguageModelProvider;
use llama_cpp::{ModelAction, ModelEntry};
use ui::prelude::*;
use ui::{ProgressBar, TintColor, Tooltip};

impl LocalAgentsPage {
    pub(super) fn render_actions(
        &self,
        row: &Row,
        tag: Option<&str>,
        entry: Option<&ModelEntry>,
        fit: Option<Fit>,
        cx: &mut Context<Self>,
    ) -> Div {
        let actions = h_flex().flex_none().gap_2();
        let store = self.store.read(cx);
        let is_router = matches!(store.engine(), EngineState::Router(_));
        let repository = row.repository.clone();

        let Some(entry) = entry else {
            let id = format!("install-local-model-{repository}");
            let model = tag.map(|tag| format!("{repository}:{tag}"));
            let is_preparing = matches!(
                self.versions.get(&repository),
                Some(VersionsState::Loading { install: true, .. })
            ) || model
                .as_deref()
                .is_some_and(|model| store.is_pending(model));
            if is_preparing {
                return actions.child(
                    Button::new(id, "Preparing…")
                        .style(ButtonStyle::OutlinedGhost)
                        .disabled(true),
                );
            }
            // Without known versions the fit is a Q4_K_M estimate, and
            // installing may still find a smaller version that runs.
            if fit == Some(Fit::TooBig) && tag.is_some() {
                return actions.child(
                    Button::new(id, "Too Big")
                        .style(ButtonStyle::OutlinedGhost)
                        .disabled(true),
                );
            }
            return actions.child(
                RegistryAction::Install
                    .button(id)
                    .disabled(!is_router)
                    .when(!is_router, |button| {
                        button.tooltip(Tooltip::text(
                            "Needs a llama.cpp server that can switch models",
                        ))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| match &model {
                        Some(model) => this.run(ModelAction::Download, model.clone(), cx),
                        None => this.load_versions(&repository, true, cx),
                    })),
            );
        };

        let shows_settings = self.open_settings.contains(&entry.id);
        let actions = actions.when(entry.is_downloaded(), |this| {
            let model = entry.id.clone();
            this.child(
                Button::new(format!("settings-local-model-{model}"), "Settings")
                    .style(ButtonStyle::OutlinedGhost)
                    .toggle_state(shows_settings)
                    .start_icon(
                        Icon::new(IconName::Settings)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.open_settings.remove(&model) {
                            this.open_settings.insert(model.clone());
                        }
                        cx.notify();
                    })),
            )
        });

        if !is_router {
            return actions.child(
                Label::new("In memory")
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            );
        }

        let model = entry.id.clone();
        let is_pending = store.is_pending(&model);
        let button = |label: &'static str, action: ModelAction| {
            let on_click = cx.listener({
                let model = model.clone();
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.run(action, model.clone(), cx)
                }
            });
            Button::new(format!("{label}-local-model-{model}"), label)
                .style(ButtonStyle::Outlined)
                .disabled(is_pending)
                .on_click(on_click)
        };
        // llama.cpp doesn't remove a model that has its own options.
        let has_options = store.is_local()
            && is_hub_repository(&repository)
            && LlamaCppLanguageModelProvider::settings(cx)
                .server
                .models
                .get(&model)
                .is_some_and(|options| options.context_size.is_some());
        let remove = |enabled: bool| {
            let blocked = if !entry.can_remove {
                Some("Set the context size to Auto first")
            } else if !enabled {
                Some("Stop the model first")
            } else {
                None
            };
            (entry.can_remove || has_options).then(|| {
                let model = model.clone();
                RegistryAction::Remove
                    .button(format!("remove-local-model-{model}"))
                    .disabled(is_pending || blocked.is_some())
                    .when_some(blocked, |button, reason| {
                        button.tooltip(Tooltip::text(reason))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_remove(model.clone(), window, cx)
                    }))
            })
        };
        match ModelState::of(entry) {
            ModelState::Loaded => actions
                .child(
                    Label::new("In memory")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(button("Stop", ModelAction::Unload))
                .children(remove(false)),
            ModelState::Loading => actions
                .child(
                    Label::new("Starting…")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(button("Stop", ModelAction::Unload)),
            ModelState::Unloaded => actions
                .child(
                    button("Start", ModelAction::Load)
                        .style(ButtonStyle::Tinted(TintColor::Accent)),
                )
                .children(remove(true)),
            ModelState::Incomplete => actions
                .child(
                    button("Resume", ModelAction::Download)
                        .style(ButtonStyle::Tinted(TintColor::Accent)),
                )
                .children(remove(true)),
            ModelState::Downloading => {
                let progress = store
                    .download_progress(&model)
                    .filter(|progress| progress.total > 0);
                actions
                    .child(
                        Label::new(match progress {
                            Some(progress) => format!(
                                "{} of {}",
                                format_size(progress.done),
                                format_size(progress.total)
                            ),
                            None => "Downloading…".to_string(),
                        })
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    )
                    .when_some(progress, |this, progress| {
                        this.child(div().w_32().child(ProgressBar::new(
                            format!("download-local-model-{model}"),
                            progress.done as f32,
                            progress.total as f32,
                            cx,
                        )))
                    })
                    .child(button("Cancel", ModelAction::Remove))
            }
        }
    }
}
