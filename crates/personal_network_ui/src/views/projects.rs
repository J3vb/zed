mod activity;
mod voice;

use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Render, Subscription, Window, prelude::*,
};
use personal_network::{Action, MAX_VISIBLE_ENTRIES, Rights};
use ui::prelude::*;

use super::{button, caption, field, input, open_settings, panel, time};
use crate::{
    Controller, Mode, Network,
    desktop::{Desktop, Draft, Selection, Tab},
};

pub fn remote_projects(
    search: Entity<Editor>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let state = cx.try_global::<Network>()?.0.clone();
    if state.read(cx).preferences.mode != Mode::Client {
        return None;
    }
    Some(
        window
            .use_keyed_state("personal-projects", cx, |window, cx| {
                cx.observe(&state, |view: &mut Projects, _, cx| {
                    view.update_voice_chat(cx);
                    cx.notify();
                })
                .detach();
                cx.observe(&search, |_, _, cx| cx.notify()).detach();
                Projects {
                    state,
                    search,
                    query: input(
                        "Search threads, files or shared notes",
                        "",
                        false,
                        window,
                        cx,
                    ),
                    composer: None,
                    voice_chat: voice::VoiceChat::default(),
                }
            })
            .into_any_element(),
    )
}

struct Composer {
    generation: u64,
    text: Entity<Editor>,
    title: Entity<Editor>,
    _subscriptions: Vec<Subscription>,
}

struct Projects {
    state: Entity<Controller>,
    search: Entity<Editor>,
    query: Entity<Editor>,
    composer: Option<Composer>,
    voice_chat: voice::VoiceChat,
}

impl Projects {
    fn composer(
        &mut self,
        generation: u64,
        selection: Selection,
        draft: Draft,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = cx.new(|cx| {
            let mut editor = Editor::auto_height(3, 18, window, cx);
            editor.set_placeholder_text(
                match selection.tab {
                    Tab::Threads => "Send a message to the laptop agent…",
                    Tab::Files => "File contents",
                    Tab::Terminal => "Command to review on the laptop",
                    Tab::Notes => "Write a shared note…",
                },
                window,
                cx,
            );
            editor.set_text(draft.text, window, cx);
            editor.set_read_only(read_only);
            editor
        });
        let title = input("Note title", &draft.title, false, window, cx);
        let mut subscriptions = Vec::new();
        for (is_title, editor) in [(true, &title), (false, &text)] {
            let selection = selection.clone();
            subscriptions.push(cx.subscribe(editor, move |view, editor, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    let text = editor.read(cx).text(cx);
                    view.state.update(cx, |state, _| {
                        if state.desktop.selection != selection
                            || state.desktop.generation != generation
                        {
                            return;
                        }
                        let draft = state.desktop.drafts.entry(selection.clone()).or_default();
                        if is_title {
                            draft.title = text;
                        } else {
                            draft.text = text;
                        }
                    });
                }
            }));
        }
        self.composer = Some(Composer {
            generation,
            text,
            title,
            _subscriptions: subscriptions,
        });
    }

    fn select(&mut self, selection: Selection, window: &mut Window, cx: &mut Context<Self>) {
        self.query
            .update(cx, |query, cx| query.set_text(String::new(), window, cx));
        self.state.update(cx, |state, cx| {
            state.desktop.select(selection);
            cx.notify();
        });
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        self.voice_chat_sends();
        let Some(composer) = &self.composer else {
            return;
        };
        self.state.update(cx, |state, cx| {
            let desktop = &mut state.desktop;
            if desktop.generation != composer.generation {
                return;
            }
            let mut draft = desktop.draft();
            draft.text = composer.text.read(cx).text(cx);
            draft.title = composer.title.read(cx).text(cx);
            desktop
                .drafts
                .insert(desktop.selection.clone(), draft.clone());
            let text = draft.text.clone();
            let item = desktop.selection.item.clone();
            let action = match desktop.selection.tab {
                Tab::Threads => Action::Prompt { thread: item, text },
                Tab::Terminal => Action::Terminal { command: text },
                Tab::Files => {
                    let Some(path) = item else { return };
                    if draft.version.is_empty() {
                        return;
                    }
                    Action::Edit {
                        path,
                        version: draft.version.clone(),
                        text,
                    }
                }
                Tab::Notes => Action::CreateNote {
                    title: draft.title.clone(),
                    text,
                },
            };
            if let Err(error) = desktop.submit(action, draft) {
                desktop.error = Some(error.to_string());
            }
            cx.notify();
        });
    }

    fn navigation(&self, desktop: &Desktop, rights: Rights, cx: &Context<Self>) -> AnyElement {
        let mut row = h_flex().flex_wrap().gap_1();
        for (tab, label, allowed) in [
            (Tab::Threads, "Threads", rights.agent),
            (Tab::Files, "Files", true),
            (Tab::Terminal, "Terminal", rights.terminal),
            (Tab::Notes, "Second Brain", rights.notes),
        ] {
            if !allowed {
                continue;
            }
            let project = desktop.selection.project.clone();
            row = row.child(
                button(format!("remote-{label}"), label)
                    .toggle_state(tab == desktop.selection.tab)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select(
                            Selection {
                                project: project.clone(),
                                tab,
                                item: None,
                            },
                            window,
                            cx,
                        );
                    })),
            );
        }
        if desktop.selection.item.is_some() {
            let mut selection = desktop.selection.clone();
            selection.item = None;
            row = row.child(button("remote-list", "Back to list").on_click(
                cx.listener(move |view, _, window, cx| view.select(selection.clone(), window, cx)),
            ));
        }
        row.child(
            button("remote-refresh", "Refresh")
                .disabled(!desktop.connected)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.update(cx, |state, _| state.desktop.refresh())
                })),
        )
        .into_any_element()
    }

    fn content(&self, desktop: &Desktop, rights: Rights, cx: &Context<Self>) -> AnyElement {
        let current = &desktop.selection;
        let mut view = v_flex().gap_2().child(self.navigation(desktop, rights, cx));
        if current.item.is_none() && current.tab != Tab::Terminal {
            view = view.child(field(&self.query, cx)).child(
                button("search-shared", "Search").on_click(cx.listener(|view, _, _, cx| {
                    let query = view.query.read(cx).text(cx);
                    view.state.update(cx, |state, cx| {
                        state.desktop.search = query;
                        state.desktop.refresh();
                        cx.notify();
                    });
                })),
            );
            let filter = desktop.search.trim().to_lowercase();
            let entries = desktop.entries.iter().filter(|(_, name)| {
                current.tab != Tab::Threads
                    || filter.is_empty()
                    || name.to_lowercase().contains(&filter)
            });
            let mut list = v_flex().id("remote-items").max_h_64().overflow_y_scroll();
            let mut entries = entries.enumerate();
            for (index, (id, name)) in entries.by_ref().take(MAX_VISIBLE_ENTRIES) {
                let selection = Selection {
                    item: Some(id.clone()),
                    ..current.clone()
                };
                list = list.child(
                    button(format!("remote-item-{index}"), name.clone()).on_click(cx.listener(
                        move |view, _, window, cx| view.select(selection.clone(), window, cx),
                    )),
                );
            }
            view = view.child(list);
            if entries.next().is_some() {
                view = view.child(caption(format!(
                    "Showing {MAX_VISIBLE_ENTRIES} items. Narrow your search to see more."
                )));
            }
        }
        if let Some(thread) = &desktop.thread {
            view = view
                .child(caption(format!("Agent · {:?}", thread.phase)))
                .child(
                    div()
                        .id("shared-thread")
                        .max_h_96()
                        .overflow_y_scroll()
                        .child(thread.text.clone()),
                );
            if let (Some(question), Some(id)) = (&thread.question, &thread.thread) {
                view = view.child(Label::new(question.title.clone()).color(Color::Warning));
                if question.options.is_empty() {
                    view = view.child(caption("Answer this request on the laptop."));
                }
                for (index, (option, label)) in question.options.iter().enumerate() {
                    let action = Action::Decision {
                        thread: id.clone(),
                        question: question.id.clone(),
                        option: option.clone(),
                    };
                    view = view.child(
                        button(format!("decision-{index}"), label.clone())
                            .disabled(!desktop.connected || desktop.waiting())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.state.update(cx, |state, cx| {
                                    if let Err(error) =
                                        state.desktop.submit(action.clone(), Draft::default())
                                    {
                                        state.fail(error, cx);
                                    }
                                    cx.notify();
                                });
                            })),
                    );
                }
            }
        }
        if let Some(note) = &desktop.note {
            view = view.child(div().child(note.clone()));
        }
        let can_compose = match current.tab {
            Tab::Terminal => rights.terminal,
            Tab::Threads => rights.agent,
            Tab::Files => {
                current.item.is_some()
                    && desktop
                        .drafts
                        .get(current)
                        .is_some_and(|draft| !draft.version.is_empty())
            }
            Tab::Notes => rights.notes && current.item.is_none(),
        };
        if can_compose && let Some(composer) = &self.composer {
            if current.tab == Tab::Notes {
                view = view.child(field(&composer.title, cx));
            }
            view = view.child(field(&composer.text, cx));
            let label = match current.tab {
                Tab::Files if !rights.edit => "Read only",
                Tab::Files => "Save on laptop",
                Tab::Terminal => "Request terminal approval",
                Tab::Notes => "Create shared note",
                Tab::Threads if current.item.is_none() => "Start thread",
                Tab::Threads => "Send",
            };
            if current.tab == Tab::Threads
                && let Some(bar) = self.voice_bar(cx)
            {
                view = view.child(bar);
            }
            view = view
                .child(h_flex().gap_2().child(
                    button("remote-send", label)
                        .disabled(
                            !desktop.connected
                                || desktop.waiting()
                                || desktop.executing_selection()
                                || desktop.awaiting_file_version()
                                || (current.tab == Tab::Files
                                    && (!rights.edit
                                        || desktop
                                            .drafts
                                            .get(current)
                                            .is_some_and(|draft| draft.incoming.is_some()))),
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.send(cx))),
                    )
                    .when(current.tab == Tab::Threads, |this| {
                        this.child(self.voice_button(desktop, cx))
                    }),
                )
                .child(caption(
                    "Unsent drafts stay in memory on this desktop until you quit. The laptop backup excludes them.",
                ));
        }
        view.child(self.activity(desktop, cx)).into_any_element()
    }
}

impl Render for Projects {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controller = self.state.clone();
        let state = controller.read(cx);
        if state.preferences.mode != Mode::Client {
            self.composer = None;
            return div().into_any_element();
        }
        let desktop = &state.desktop;
        let filter = self.search.read(cx).text(cx).to_lowercase();
        let mut view = panel(cx)
            .child(
                h_flex()
                    .justify_between()
                    .child(Label::new(if desktop.hostname.is_empty() {
                        "Laptop".into()
                    } else {
                        desktop.hostname.clone()
                    }))
                    .child(
                        button(
                            "laptop-connection",
                            if desktop.connected {
                                "Connection"
                            } else {
                                "Reconnect"
                            },
                        )
                        .on_click(|_, window, cx| open_settings(window, cx)),
                    ),
            )
            .child(caption(desktop.status.clone()));
        if !desktop.connected
            && let Some(last) = desktop.last_seen
        {
            view = view.child(
                caption(format!("Offline · Last confirmed {}", time(last))).color(Color::Warning),
            );
        }
        if let Some(error) = desktop.error.as_ref() {
            view = view.child(Label::new(error.clone()).color(Color::Error));
        }
        for (index, project) in desktop.projects.iter().enumerate() {
            if !project.name.to_lowercase().contains(&filter) {
                continue;
            }
            let selection = Selection {
                project: project.id.clone(),
                tab: if project.rights.agent {
                    Tab::Threads
                } else {
                    Tab::Files
                },
                item: None,
            };
            view = view.child(
                button(format!("shared-project-{index}"), project.name.clone())
                    .toggle_state(desktop.selection.project == project.id)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select(selection.clone(), window, cx)
                    })),
            );
        }
        let selected = desktop
            .projects
            .iter()
            .find(|project| desktop.selection.project == project.id)
            .map(|project| project.rights);
        if let Some(rights) = selected {
            let generation = desktop.generation;
            if self
                .composer
                .as_ref()
                .is_none_or(|composer| composer.generation != generation)
            {
                let selection = desktop.selection.clone();
                let draft = desktop.draft();
                let read_only = selection.tab == Tab::Files && !rights.edit;
                self.composer(generation, selection, draft, read_only, window, cx);
            }
            view = view.child(self.content(&controller.read(cx).desktop, rights, cx));
        } else {
            self.composer = None;
            if desktop.waiting() {
                view = view.child(self.activity(desktop, cx));
            }
        }
        view.into_any_element()
    }
}
