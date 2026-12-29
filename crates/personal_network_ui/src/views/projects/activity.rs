use gpui::{AnyElement, Context, prelude::*};
use personal_network::Phase;
use ui::prelude::*;

use super::{Desktop, Projects, Tab, button, caption};

impl Projects {
    pub(super) fn activity(&self, desktop: &Desktop, cx: &Context<Self>) -> AnyElement {
        let mut view = v_flex().gap_1();
        if let Some((version, incoming)) = desktop
            .drafts
            .get(&desktop.selection)
            .and_then(|draft| draft.incoming.as_ref())
        {
            view = view.child(caption("The laptop file changed. Compare your draft with this version before saving.").color(Color::Warning))
                .child(div().id("incoming-version").max_h_64().overflow_y_scroll().child(incoming.clone()));
            for (id, label, keep) in [
                ("keep-draft", "Keep draft for editing", true),
                ("use-laptop", "Discard draft and load laptop version", false),
            ] {
                let version = version.clone();
                let generation = desktop.generation;
                view = view.child(button(id, label).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.state.update(cx, |state, cx| {
                            state.desktop.resolve_conflict(generation, &version, keep);
                            cx.notify();
                        })
                    },
                )));
            }
        }
        if desktop.can_retry()
            && let Some(id) = desktop.pending_id()
        {
            view = view.child(button("retry-command", "Retry original command").on_click(
                cx.listener(move |view, _, _, cx| {
                    view.state.update(cx, |state, cx| {
                        if let Err(error) = state.desktop.retry(id) {
                            state.fail(error, cx);
                        }
                        cx.notify();
                    });
                }),
            ));
        }
        if desktop.can_abandon()
            && let Some(id) = desktop.pending_id()
        {
            view = view.child(button("keep-unsent", "Keep as draft").on_click(cx.listener(
                move |view, _, _, cx| {
                    view.state.update(cx, |state, cx| {
                        state.desktop.abandon(id);
                        cx.notify();
                    });
                },
            )));
        } else if desktop.waiting() {
            view = view.child(caption(if desktop.connected {
                "Checking whether the laptop received the last command."
            } else {
                "Reconnect to check the last command before trying again."
            }));
        }
        let Some(update) = desktop.last_result() else {
            return view.into_any_element();
        };
        let mut results = desktop.results().collect::<Vec<_>>();
        results.sort_unstable_by_key(|result| std::cmp::Reverse(result.sequence));
        if results.len() > 1 {
            let mut list = v_flex().id("remote-history").max_h_32().overflow_y_scroll();
            for entry in results {
                let id = entry.id;
                let label = format!(
                    "{} · {:?}",
                    id.simple().to_string().chars().take(8).collect::<String>(),
                    entry.progress.phase
                );
                list = list.child(
                    button(format!("command-{id}"), label)
                        .toggle_state(id == update.id)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.state.update(cx, |state, cx| {
                                state.desktop.show_result(id);
                                cx.notify();
                            })
                        })),
                );
            }
            view = view.child(caption("Recent commands")).child(list);
        }
        let label = match update.progress.phase {
            Phase::Unknown => {
                "Outcome unknown. Inspect the files and output before acting again.".into()
            }
            Phase::Expired => "Result expired. This command cannot be replayed.".into(),
            other => format!("Command · {other:?}"),
        };
        view = view.child(caption(label));
        let current_thread = desktop.selection.tab == Tab::Threads
            && desktop.selection.item.is_some()
            && desktop.selection.item == update.progress.thread;
        if !current_thread && !update.progress.text.is_empty() {
            view = view.child(
                div()
                    .id("remote-output")
                    .max_h_80()
                    .overflow_y_scroll()
                    .child(update.progress.text.clone()),
            );
        }
        view.into_any_element()
    }
}
