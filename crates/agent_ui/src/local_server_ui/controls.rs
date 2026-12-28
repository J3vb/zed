use crate::local_engine_install::InstallProgress;
use crate::local_models::LocalModelStore;
use gpui::{ClipboardItem, Entity};
use std::sync::atomic::Ordering::Relaxed;
use ui::prelude::*;
use ui::{ProgressBar, TintColor};
use url::Url;

/// Keeps the scheme, host and port, because Zed adds the paths itself.
pub(super) fn server_address(text: &str) -> Option<String> {
    let text = text.trim();
    let text = if text.contains("://") {
        text.to_string()
    } else {
        format!("http://{text}")
    };
    let url = Url::parse(&text).ok()?;
    let is_plain = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none();
    url.host_str().filter(|_| is_plain)?;
    Some(url.origin().ascii_serialization())
}

pub(super) fn copy_button(id: &'static str, text: String) -> Button {
    Button::new(id, "Copy")
        .style(ButtonStyle::Outlined)
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

pub(crate) const INSTALL_HINT: &str =
    "Zed can download the official version from GitHub and start it.";

pub(crate) fn install_button(store: &Entity<LocalModelStore>) -> Button {
    let store = store.clone();
    Button::new("install-local-engine", "Install llama.cpp")
        .style(ButtonStyle::Tinted(TintColor::Accent))
        .on_click(move |_, _, cx| store.update(cx, |store, cx| store.install_engine(cx)))
}

pub(crate) fn install_controls(
    store: &Entity<LocalModelStore>,
    fraction: Option<f32>,
    cx: &App,
) -> Div {
    let store = store.clone();
    h_flex()
        .gap_2()
        .when_some(fraction, |this, fraction| {
            this.child(div().w_32().child(ProgressBar::new(
                "install-local-engine-progress",
                fraction,
                1.,
                cx,
            )))
        })
        .child(
            Button::new("cancel-local-engine-install", "Cancel")
                .style(ButtonStyle::Outlined)
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.cancel_install(cx))),
        )
}

/// What to tell about the installation, and how far the current file is.
pub(crate) fn install_status(progress: &InstallProgress) -> (String, Option<f32>) {
    let received = progress.received.load(Relaxed);
    let total = progress.total.load(Relaxed);
    let file_index = progress.file_index.load(Relaxed);
    let file_count = progress.file_count.load(Relaxed);
    let megabytes = |bytes: u64| bytes / 1_000_000;
    let step = if file_count > 1 && file_index > 0 {
        format!(" ({file_index} of {file_count})")
    } else {
        String::new()
    };
    if file_count == 0 && total == 0 && received == 0 {
        ("Looking up the latest version…".into(), None)
    } else if total == 0 && received == 0 {
        (format!("Starting download{step}…"), None)
    } else if total == 0 {
        (format!("{} MB downloaded{step}", megabytes(received)), None)
    } else if received >= total {
        (format!("Verifying and unpacking{step}…"), Some(1.))
    } else {
        (
            format!("{} of {} MB{step}", megabytes(received), megabytes(total)),
            Some(received as f32 / total as f32),
        )
    }
}

pub(crate) fn hint(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

pub(super) fn section(title: &'static str, _: &App) -> Div {
    v_flex().child(
        div()
            .pb_1p5()
            .child(Headline::new(title).size(HeadlineSize::XSmall)),
    )
}

pub(crate) fn row(
    title: &'static str,
    description: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .py_3()
        .gap_x_6()
        .gap_y_2()
        .flex_wrap()
        .justify_between()
        .border_t_1()
        .border_color(cx.theme().colors().border_variant)
        .child(
            v_flex()
                .flex_none()
                .child(Label::new(title))
                .child(hint(description)),
        )
        .child(control)
}

/// Buttons of which one is chosen, for lists that are only known while running.
pub(crate) fn choices<V: 'static, T: Clone + 'static>(
    id: &'static str,
    options: impl IntoIterator<Item = (SharedString, bool, T)>,
    cx: &mut Context<V>,
    on_pick: fn(&mut V, T, &mut Window, &mut Context<V>),
) -> Div {
    h_flex()
        .p_0p5()
        .gap_0p5()
        .border_1()
        .border_color(cx.theme().colors().border)
        .rounded_md()
        .children(
            options
                .into_iter()
                .map(|(label, selected, value)| {
                    Button::new(SharedString::from(format!("{id}-{label}")), label)
                        .toggle_state(selected)
                        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            on_pick(this, value.clone(), window, cx)
                        }))
                })
                .collect::<Vec<_>>(),
        )
}
