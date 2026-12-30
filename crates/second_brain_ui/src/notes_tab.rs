use std::ops::Range;

use collections::BTreeMap;
use gpui::{Context, HighlightStyle, StyledText, Window, prelude::*};
use markdown::{MarkdownElement, MarkdownFont, MarkdownStyle};
use second_brain::{MoveNoteRequest, NoteDocument, NoteSummary, PERSON, SearchHit};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use time_format::{TimestampFormat, format_localized_timestamp};
use ui::{ContextMenu, DropdownMenu, IconPosition, prelude::*};

use crate::{
    note_editor::NoteTarget,
    pc_views::in_sentence,
    second_brain_page::{Filter, MAX_LISTED_NOTES, SecondBrainPage},
};

/// A stored UTC time, in the time zone of this PC.
pub(crate) fn relative_time(timestamp: &str) -> Option<String> {
    let timestamp = OffsetDateTime::parse(timestamp, &Rfc3339).ok()?;
    let timezone = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    Some(format_localized_timestamp(
        timestamp,
        OffsetDateTime::now_utc(),
        timezone,
        TimestampFormat::Relative,
    ))
}

/// Turns the `[match]` marks of the search index into highlights. Brackets that
/// belong to the note itself stay.
pub(crate) fn highlight_matches(snippet: &str, query: &str) -> (String, Vec<Range<usize>>) {
    let terms = query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    let mut text = String::with_capacity(snippet.len());
    let mut ranges = Vec::new();
    let mut rest = snippet;
    while let Some(open) = rest.find('[') {
        text.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let marked = after.find(']').map(|close| &after[..close]).filter(|word| {
            let word = word.to_lowercase();
            terms.iter().any(|term| word.starts_with(term.as_str()))
        });
        if let Some(word) = marked {
            let start = text.len();
            text.push_str(word);
            ranges.push(start..text.len());
            rest = &after[word.len() + 1..];
        } else {
            text.push('[');
            rest = after;
        }
    }
    text.push_str(rest);
    // One line per note: a snippet can hold line breaks, which are one byte too.
    (text.replace(['\n', '\r', '\t'], " "), ranges)
}

impl SecondBrainPage {
    pub(crate) fn render_notes(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let content = match (&self.editor, &self.data.document) {
            (Some(editor), _) => self.render_editor(editor, window, cx).into_any_element(),
            (None, Some(_)) if let Some(texts) = &self.data.conflict => {
                self.render_conflict(texts, cx).into_any_element()
            }
            (None, Some(document)) => self
                .render_document(document, window, cx)
                .into_any_element(),
            (None, None) => self.render_nothing_selected(cx).into_any_element(),
        };
        h_flex()
            .size_full()
            .items_start()
            .child(self.render_note_list(window, cx))
            .child(
                div()
                    .id("second-brain-note")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .px_8()
                    .py_6()
                    .child(content),
            )
    }

    fn render_note_list(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let border = cx.theme().colors().border;
        let list = match &self.data.hits {
            Some((query, hits)) => self.render_hits(query, hits, cx).into_any_element(),
            None => self.render_groups(cx).into_any_element(),
        };
        v_flex()
            .w(rems(20.5))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(border)
            .child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_between()
                            .child(self.render_filter(window, cx))
                            .child(
                                Button::new("new-note", "New note")
                                    .style(ButtonStyle::Outlined)
                                    .start_icon(Icon::new(IconName::Plus).size(IconSize::Small))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.new_note(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .h_8()
                            .px_2()
                            .gap_2()
                            .border_1()
                            .border_color(border)
                            .rounded_md()
                            .child(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(div().flex_1().min_w_0().child(self.search.clone())),
                    ),
            )
            .child(
                div()
                    .id("second-brain-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .child(list),
            )
    }

    fn render_filter(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut filters = vec![(SharedString::from("All projects"), Filter::All)];
        filters.extend(self.data.projects.iter().map(|project| {
            (
                project.name.clone().into(),
                Filter::Project(project.slug.clone()),
            )
        }));
        filters.push(("Shared".into(), Filter::Shared));

        let selected = self.filter.clone().unwrap_or(Filter::All);
        let label = filters
            .iter()
            .find(|(_, filter)| *filter == selected)
            .map_or_else(|| "All projects".into(), |(name, _)| name.clone());
        let page = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            for (name, filter) in filters {
                let page = page.clone();
                let is_selected = filter == selected;
                menu = menu.toggleable_entry(
                    name,
                    is_selected,
                    IconPosition::Start,
                    None,
                    move |_, cx| {
                        page.update(cx, |page, cx| {
                            page.filter = Some(filter.clone());
                            page.selected_path = None;
                            page.reload(cx);
                        })
                        .ok();
                    },
                );
            }
            menu
        });
        DropdownMenu::new("second-brain-filter", label, menu)
    }

    /// Per kind for one project, and per project when all are shown.
    fn groups(&self) -> Vec<(SharedString, Vec<&NoteSummary>)> {
        let mut groups = BTreeMap::<(u8, SharedString), Vec<&NoteSummary>>::default();
        for note in &self.data.notes {
            let key = match (&self.filter, &note.project) {
                (Some(Filter::Project(_)), None) => (4, "Shared by all projects".into()),
                (Some(Filter::All) | None, None) => (1, "Shared by all projects".into()),
                (Some(Filter::All) | None, Some(slug)) => (0, self.project_name(Some(slug))),
                _ => match note.folder.as_str() {
                    "memory" => (0, "Memory".into()),
                    "journal" => (2, "Journal".into()),
                    "inbox" => (3, "Inbox".into()),
                    _ => (1, "Notes".into()),
                },
            };
            groups.entry(key).or_default().push(note);
        }
        groups
            .into_iter()
            .map(|((_, name), notes)| (name, notes))
            .collect()
    }

    fn render_groups(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut index = 0;
        let mut groups = Vec::new();
        for (name, notes) in self.groups() {
            let mut group = v_flex().pt_2().gap_0p5().child(
                div()
                    .px_2()
                    .py_1()
                    .child(Label::new(name).size(LabelSize::Small).color(Color::Muted)),
            );
            for note in notes {
                let place = self.note_place(
                    &note.path,
                    note.updated_on.as_deref(),
                    note.updated.as_deref(),
                    cx,
                );
                let (details, color) = place.unwrap_or_else(|| {
                    let author = author(note.updated_by.as_deref());
                    let details = match note.updated.as_deref().and_then(relative_time) {
                        Some(time) => format!("{author} · {time}"),
                        None => author.to_string(),
                    };
                    (details, Color::Muted)
                });
                group = group.child(
                    self.render_row(index, &note.path, note.title.clone(), cx)
                        .child(
                            Label::new(details)
                                .size(LabelSize::Small)
                                .color(color)
                                .truncate(),
                        ),
                );
                index += 1;
            }
            groups.push(group);
        }
        v_flex()
            .children(groups)
            .when(self.data.notes.len() >= MAX_LISTED_NOTES, |this| {
                this.child(
                    div().p_2().child(
                        Label::new(format!(
                            "Showing {MAX_LISTED_NOTES} notes. Use the search to find the others."
                        ))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    ),
                )
            })
            .when(self.data.notes.is_empty(), |this| {
                this.child(
                    div()
                        .p_2()
                        .child(Label::new("No notes here yet.").color(Color::Muted)),
                )
            })
    }

    fn render_hits(
        &self,
        query: &str,
        hits: &[SearchHit],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let count = match hits.len() {
            0 => "Nothing found".to_string(),
            1 => "1 note".to_string(),
            count => format!("{count} notes"),
        };
        let highlight = HighlightStyle {
            background_color: Some(cx.theme().colors().search_match_background),
            color: Some(cx.theme().colors().text),
            ..Default::default()
        };
        let rows = hits
            .iter()
            .enumerate()
            .map(|(index, hit)| {
                let (snippet, ranges) = highlight_matches(&hit.snippet, query);
                let highlights = ranges.into_iter().map(|range| (range, highlight));
                self.render_row(index, &hit.path, hit.title.clone(), cx)
                    .child(
                        Label::new(self.project_name(hit.project.as_deref()))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(
                        div()
                            .text_ui_sm(cx)
                            .text_color(cx.theme().colors().text_muted)
                            .line_clamp(3)
                            .child(StyledText::new(snippet).with_highlights(highlights)),
                    )
            })
            .collect::<Vec<_>>();
        v_flex()
            .gap_0p5()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .child(Label::new(count).size(LabelSize::Small).color(Color::Muted)),
            )
            .children(rows)
    }

    fn render_row(
        &self,
        index: usize,
        path: &str,
        title: String,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let colors = cx.theme().colors();
        let is_selected = self.selected_path.as_deref() == Some(path);
        let path = path.to_string();
        v_flex()
            .id(("second-brain-note-row", index))
            .w_full()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .when(is_selected, |this| this.bg(colors.element_selected))
            .when(!is_selected, |this| {
                this.hover(|style| style.bg(colors.element_hover))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_note(path.clone(), cx);
            }))
            .child(Label::new(title).truncate())
    }

    fn render_document(
        &self,
        document: &NoteDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let project = self.project_name(document.project.as_deref());
        let details = match document.updated.as_deref().and_then(relative_time) {
            Some(time)
                if let Some(pc @ ("laptop" | "desktop")) = document.updated_on.as_deref() =>
            {
                format!(
                    "{project}, last changed on the {pc}, {}",
                    in_sentence(&time)
                )
            }
            Some(time) => format!(
                "{project} · last changed by {}, {time}",
                author(document.updated_by.as_deref())
            ),
            None => project.to_string(),
        };
        v_flex()
            .w_full()
            .max_w(rems(42.5))
            .gap_4()
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(Headline::new(document.title.clone()).size(HeadlineSize::Large))
                            .child(
                                Label::new(details)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .children(self.render_move_menu(document, window, cx))
                            .child(
                                Button::new("edit-note", "Edit")
                                    .style(ButtonStyle::Outlined)
                                    .size(ButtonSize::Medium)
                                    .start_icon(Icon::new(IconName::Pencil).size(IconSize::Small))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.edit_selected(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                MarkdownElement::new(
                    self.body.clone(),
                    MarkdownStyle::themed(MarkdownFont::Preview, window, cx),
                )
                .on_url_click(|raw_url, _, cx| {
                    if let Ok(parsed) = url::Url::parse(raw_url.as_ref())
                        && matches!(parsed.scheme(), "https" | "http" | "mailto")
                    {
                        cx.open_url(raw_url.as_ref());
                    }
                }),
            )
    }

    fn render_move_menu(
        &self,
        document: &NoteDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let current = match &document.project {
            Some(slug) => NoteTarget::Project(slug.clone()),
            None => NoteTarget::Shared,
        };
        let targets = self
            .targets()
            .into_iter()
            .filter(|(_, target)| *target != current)
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return None;
        }
        let source_path = document.path.clone();
        let page = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            for (name, target) in targets {
                let page = page.clone();
                let source_path = source_path.clone();
                menu = menu.entry(name, None, move |_, cx| {
                    page.update(cx, |page, cx| {
                        page.move_note_to(source_path.clone(), target.clone(), cx);
                    })
                    .ok();
                });
            }
            menu
        });
        Some(DropdownMenu::new("move-note", "Move", menu))
    }

    pub(crate) fn move_note_to(
        &mut self,
        source_path: String,
        target: NoteTarget,
        cx: &mut Context<Self>,
    ) {
        let work = self.store.update(cx, |store, cx| {
            store.run(cx, move |opened| {
                let target_project = match target {
                    NoteTarget::Shared => None,
                    NoteTarget::Project(slug) => Some(slug),
                    NoteTarget::NewProject(project) => {
                        Some(opened.brain.connect_workspace_project(&project)?.slug)
                    }
                };
                let moved = opened.brain.move_note(MoveNoteRequest {
                    source_path,
                    target_project,
                    target_folder: None,
                    updated_by: Some(PERSON.to_string()),
                })?;
                Ok(moved.destination_path)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| match result {
                Ok(destination_path) => {
                    this.error = None;
                    this.show_saved_note(destination_path);
                    this.reload(cx);
                }
                Err(error) => {
                    this.error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn render_nothing_selected(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_search = self.data.hits.is_some();
        v_flex()
            .max_w(rems(42.5))
            .gap_3()
            .items_start()
            .child(Label::new(if is_search {
                "Nothing found. Try another word, or search in all projects."
            } else {
                "Your notes show up here. Agents add short facts by themselves, and you can write \
                 your own notes."
            }))
            .when(!is_search, |this| {
                this.child(
                    Button::new("first-note", "Write a note")
                        .style(ButtonStyle::Outlined)
                        .size(ButtonSize::Medium)
                        .on_click(cx.listener(|this, _, window, cx| this.new_note(window, cx))),
                )
            })
    }
}

fn author(updated_by: Option<&str>) -> &str {
    match updated_by {
        Some("second-brain") => "Zed",
        Some(author) => author,
        None => PERSON,
    }
}
