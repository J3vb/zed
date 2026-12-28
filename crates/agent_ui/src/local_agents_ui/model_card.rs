use super::{
    CONTEXT_CHOICES, LocalAgentsPage, Row, USUAL_MAX_CONTEXT, VersionsState, describe,
    display_name, fit_label, format_count, format_size, is_hub_repository, local_language_model,
    max_context, tag_of, update_model_options,
};
use crate::local_models::HubModel;
use crate::local_server_ui::{choices, hint, row as settings_row};
use crate::ui::registry;
use language_model::LanguageModel;
use language_models::provider::llama_cpp::LlamaCppLanguageModelProvider;
use llama_cpp::ModelEntry;
use ui::TintColor;
use ui::prelude::*;

impl LocalAgentsPage {
    pub(super) fn render_card(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let hardware = store.hardware();
        let repository = SharedString::from(row.repository.clone());
        let tag = self.selected_tag(row, hardware);
        let entry = row
            .installed
            .iter()
            .find(|entry| tag_of(&entry.id) == tag.as_deref());
        let size = self.size_of(row, tag.as_deref());
        let fit = size
            .zip(hardware)
            .map(|((size, _), hardware)| hardware.fit(size));
        let failed = entry
            .and_then(|entry| entry.status.as_ref())
            .is_some_and(|status| status.failed);
        let gated = row.hub_model.as_ref().is_some_and(HubModel::is_gated);
        let is_expanded = self.expanded.contains(&row.repository);
        let from_hub = is_hub_repository(&row.repository);

        let title = h_flex()
            .min_w_0()
            .gap_2()
            .child(
                Icon::new(IconName::AiLlamaCpp)
                    .size(IconSize::Medium)
                    .color(Color::Muted),
            )
            .child(Headline::new(display_name(&row.repository)).size(HeadlineSize::Small))
            .when_some(size, |this, (size, estimated)| {
                let size = format_size(size);
                this.child(
                    Label::new(if estimated { format!("~{size}") } else { size })
                        .color(Color::Muted),
                )
            })
            .when_some(fit, |this, fit| this.child(fit_label(fit)))
            .when(failed, |this| {
                this.child(
                    Label::new("Couldn't start")
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            })
            .when(gated, |this| {
                this.child(
                    Label::new("Needs a Hugging Face token")
                        .size(LabelSize::Small)
                        .color(Color::Warning),
                )
            });

        let links = h_flex()
            .gap_1()
            .child(
                Label::new(format!("ID: {repository}"))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .truncate(),
            )
            .when(from_hub, |this| {
                this.child(registry::link_button(
                    format!("local-model-page-{repository}"),
                    IconName::Link,
                    "View on Hugging Face",
                    &format!("https://huggingface.co/{repository}").into(),
                ))
            });

        registry::card_frame(cx)
            .id(SharedString::from(format!("local-model-card-{repository}")))
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(title)
                    .child(self.render_actions(row, tag.as_deref(), entry, fit, cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(Label::new(describe(row)).size(LabelSize::Small).truncate())
                    .child(links),
            )
            .when_some(
                entry.filter(|entry| self.open_settings.contains(&entry.id)),
                |this, entry| this.child(self.render_model_settings(row, entry, cx)),
            )
            .when(from_hub, |this| {
                let label = match &tag {
                    Some(tag) => format!("Version: {tag}"),
                    None => "Versions".to_string(),
                };
                this.child(
                    h_flex().child(
                        Button::new(format!("local-model-versions-{repository}"), label)
                            .label_size(LabelSize::Small)
                            .color(Color::Muted)
                            .end_icon(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                            )
                            .on_click(cx.listener({
                                let repository = repository.to_string();
                                move |this, _, _, cx| {
                                    if !this.expanded.remove(&repository) {
                                        this.expanded.insert(repository.clone());
                                        this.load_versions(&repository, false, cx);
                                    }
                                    cx.notify();
                                }
                            })),
                    ),
                )
                .when(is_expanded, |this| {
                    this.child(self.render_versions(row, tag.as_deref(), cx))
                })
            })
            .into_any_element()
    }

    fn render_model_settings(&self, row: &Row, entry: &ModelEntry, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let runs_here = store.is_local();
        let needs_restart = store.needs_restart_for(&entry.id, cx);
        let options = LlamaCppLanguageModelProvider::settings(cx)
            .server
            .models
            .get(&entry.id)
            .cloned()
            .unwrap_or_default();
        let model = SharedString::from(entry.id.clone());
        let language_model = local_language_model(&entry.id, cx);

        let context_size = runs_here.then(|| {
            let largest = max_context(row, entry).unwrap_or(USUAL_MAX_CONTEXT);
            let chosen = options.context_size;
            let auto = ("Auto".into(), chosen.is_none(), (model.clone(), None));
            let known = CONTEXT_CHOICES
                .iter()
                .any(|(size, _)| chosen == Some(*size));
            let custom = chosen.filter(|_| !known).map(|size| {
                let label = format_count(size).into();
                (label, true, (model.clone(), Some(size)))
            });
            let sizes = CONTEXT_CHOICES
                .into_iter()
                .filter(|(size, _)| *size <= largest || chosen == Some(*size))
                .map(|(size, label)| {
                    let selected = chosen == Some(size);
                    (label.into(), selected, (model.clone(), Some(size)))
                });
            settings_row(
                "Context size",
                "How much the model can read at once. More uses more memory.",
                choices(
                    "context-size",
                    std::iter::once(auto).chain(custom).chain(sizes),
                    cx,
                    |_: &mut Self, (model, size), _, cx| {
                        update_model_options(model, cx, move |options| options.context_size = size)
                    },
                ),
                cx,
            )
        });

        let thinking = language_model.filter(LanguageModel::supports_thinking).map(
            |language_model| {
                let chosen = options.thinking.as_deref();
                let levels = language_model.supported_effort_levels();
                let mut levels_shown = vec![
                    (SharedString::from("Default"), None),
                    ("Off".into(), Some(SharedString::from("off"))),
                ];
                if levels.is_empty() {
                    levels_shown.push(("On".into(), Some("on".into())));
                }
                levels_shown.extend(
                    levels
                        .into_iter()
                        .filter(|level| level.value != "off")
                        .map(|level| (level.name, Some(level.value))),
                );
                settings_row(
                    "Thinking",
                    "Used for new chats from the Local Agents menu. You can change it per chat.",
                    choices(
                        "thinking",
                        levels_shown.into_iter().map(|(label, level)| {
                            let selected = chosen == level.as_deref();
                            (label, selected, (model.clone(), level))
                        }),
                        cx,
                        |_: &mut Self, (model, level), _, cx| {
                            update_model_options(model, cx, move |options| {
                                options.thinking = level.map(|level| level.to_string())
                            })
                        },
                    ),
                    cx,
                )
            },
        );
        let is_empty = context_size.is_none() && thinking.is_none();
        v_flex()
            .children(context_size)
            .children(thinking)
            .when(is_empty, |this| {
                this.child(hint("Start the model once to see its settings."))
            })
            .when(needs_restart, |this| {
                this.child(
                    h_flex()
                        .pt_2()
                        .gap_3()
                        .justify_end()
                        .child(hint("llama.cpp restarts to use this."))
                        .child(
                            Button::new("apply-model-settings", "Apply and Restart")
                                .disabled(self.store.read(cx).connection_locked())
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.restart_engine(cx))
                                })),
                        ),
                )
            })
    }

    fn render_versions(&self, row: &Row, selected: Option<&str>, cx: &mut Context<Self>) -> Div {
        let list = v_flex().w_full().gap_0p5();
        let versions = match self.versions.get(&row.repository) {
            None | Some(VersionsState::Loading { .. }) => {
                return list.child(Label::new("Loading versions…").color(Color::Muted));
            }
            Some(VersionsState::Failed(error)) => {
                let repository = row.repository.clone();
                return list.child(registry::empty_state(
                    "Failed to load the versions.",
                    Some(error.clone()),
                    cx.listener(move |this, _, _, cx| this.load_versions(&repository, false, cx)),
                ));
            }
            Some(VersionsState::Loaded(versions)) if versions.is_empty() => {
                return list.child(
                    Label::new("This model has no version that llama.cpp can run.")
                        .color(Color::Muted),
                );
            }
            Some(VersionsState::Loaded(versions)) => versions,
        };
        let hardware = self.store.read(cx).hardware();
        list.children(versions.iter().map(|version| {
            let is_selected = selected == Some(version.tag.as_str());
            let is_installed = row.installed.iter().any(|entry| {
                entry.is_downloaded() && tag_of(&entry.id) == Some(version.tag.as_str())
            });
            let repository = row.repository.clone();
            let tag = version.tag.clone();
            ui::ListItem::new(SharedString::from(format!(
                "local-model-version-{repository}-{tag}"
            )))
            .inset(true)
            .toggle_state(is_selected)
            .child(
                h_flex()
                    .gap_3()
                    .child(Label::new(version.tag.clone()).size(LabelSize::Small))
                    .child(
                        Label::new(format_size(version.size))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .children(hardware.map(|hardware| fit_label(hardware.fit(version.size))))
                    .when(is_installed, |this| {
                        this.child(
                            Label::new("Installed")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_tags.insert(repository.clone(), tag.clone());
                cx.notify();
            }))
        }))
    }
}
