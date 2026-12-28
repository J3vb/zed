use super::*;

pub(super) fn init_keymap_test(cx: &mut TestAppContext) -> Arc<AppState> {
    cx.update(|cx| {
        let app_state = AppState::test(cx);

        theme_settings::init(theme::LoadThemes::JustBase, cx);
        client::init(&app_state.client, cx);
        workspace::init(app_state.clone(), cx);
        onboarding::init(cx);
        app_state
    })
}

/// The actions the emacs keymap resolves for `keystroke` in `context`.
pub(super) fn emacs_bindings_for(
    keystroke: &str,
    context: &str,
    cx: &mut TestAppContext,
) -> Vec<String> {
    base_keymap_bindings_for(
        "keymaps/default-linux.json",
        "keymaps/linux/emacs.json",
        keystroke,
        context,
        cx,
    )
}

fn parse_context_stack(context_stack: &str) -> Vec<gpui::KeyContext> {
    context_stack
        .split(" > ")
        .map(|context| gpui::KeyContext::parse(context).unwrap())
        .collect()
}

/// The actions `base_keymap`, layered over `default_keymap`, resolves for `keystroke` in
/// `context_stack`, which lists contexts outermost first, separated by ` > `.
pub(super) fn base_keymap_bindings_for(
    default_keymap: &str,
    base_keymap: &str,
    keystroke: &str,
    context_stack: &str,
    cx: &mut TestAppContext,
) -> Vec<String> {
    cx.update(|cx| {
        let mut bindings =
            settings::KeymapFile::load_asset_allow_partial_failure(default_keymap, cx).unwrap();
        for binding in &mut bindings {
            binding.set_meta(settings::KeybindSource::Default.meta());
        }
        let mut base_bindings =
            settings::KeymapFile::load_asset_allow_partial_failure(base_keymap, cx).unwrap();
        for binding in &mut base_bindings {
            binding.set_meta(settings::KeybindSource::Base.meta());
        }
        bindings.extend(base_bindings);

        gpui::Keymap::new(bindings)
            .bindings_for_input(
                &[gpui::Keystroke::parse_with_os(keystroke, cx.platform_info().os).unwrap()],
                &parse_context_stack(context_stack),
            )
            .0
            .iter()
            .map(|binding| binding.action().name().to_string())
            .collect()
    })
}

pub(super) fn set_helix_or_vim(helix: bool, cx: &mut App) {
    SettingsStore::update_global(cx, |store, cx| {
        store.update_user_settings(cx, |settings| {
            settings.helix_mode = Some(helix);
            settings.vim_mode = Some(!helix);
        });
    });
}

pub(super) fn bound_action(keys: &str, context_stack: &str, cx: &App) -> Option<&'static str> {
    let keystrokes = keys
        .split_whitespace()
        .map(|key| gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap())
        .collect::<Vec<_>>();
    cx.key_bindings()
        .borrow()
        .bindings_for_input(&keystrokes, &parse_context_stack(context_stack))
        .0
        .first()
        .map(|binding| binding.action().name())
}

#[track_caller]
pub(super) fn assert_key_bindings_for(
    window: AnyWindowHandle,
    cx: &TestAppContext,
    actions: Vec<(&'static str, &dyn Action)>,
    line: u32,
) {
    let available_actions = cx
        .update(|cx| window.update(cx, |_, window, cx| window.available_actions(cx)))
        .unwrap();
    for (key, action) in actions {
        let bindings = cx
            .update(|cx| window.update(cx, |_, window, _| window.bindings_for_action(action)))
            .unwrap();
        // assert that...
        assert!(
            available_actions.iter().any(|bound_action| {
                // actions match...
                bound_action.partial_eq(action)
            }),
            "On {} Failed to find {}",
            line,
            action.name(),
        );
        assert!(
            // and key strokes contain the given key
            bindings
                .into_iter()
                .any(|binding| binding.keystrokes().iter().any(|k| k.key() == key)),
            "On {} Failed to find {} with key binding {}",
            line,
            action.name(),
            key
        );
    }
}
