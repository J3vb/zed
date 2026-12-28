use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
fn test_helix_space_w_window_bindings(cx: &mut TestAppContext) {
    init_keymap_test(cx);
    let panel = "Workspace > Dock > ProjectPanel menu not_editing";
    let helix_bindings = [
        ("space w left", "workspace::ActivatePaneLeft"),
        ("space w right", "workspace::ActivatePaneRight"),
        ("space w up", "workspace::ActivatePaneUp"),
        ("space w down", "workspace::ActivatePaneDown"),
        ("space w shift-h", "workspace::SwapPaneLeft"),
        ("space w shift-j", "workspace::SwapPaneDown"),
        ("space w shift-k", "workspace::SwapPaneUp"),
        ("space w shift-l", "workspace::SwapPaneRight"),
        ("space w w", "workspace::ActivateNextPane"),
        ("ctrl-w shift-h", "workspace::SwapPaneLeft"),
        ("ctrl-w shift-j", "workspace::SwapPaneDown"),
        ("ctrl-w shift-k", "workspace::SwapPaneUp"),
        ("ctrl-w shift-l", "workspace::SwapPaneRight"),
    ];
    cx.update(|cx| {
        set_helix_or_vim(true, cx);
        load_default_keymap(cx);
        for context in [
            "Workspace Pane Editor VimControl vim_mode=helix_normal",
            panel,
        ] {
            for (keys, action) in helix_bindings {
                assert_eq!(
                    bound_action(keys, context, cx),
                    Some(action),
                    "{keys} in {context}"
                );
            }
        }

        let operator = "Workspace Pane Editor VimControl vim_mode=operator";
        assert_eq!(
            bound_action("ctrl-w shift-h", operator, cx),
            Some("workspace::SwapPaneLeft")
        );

        set_helix_or_vim(false, cx);
        cx.clear_key_bindings();
        load_default_keymap(cx);
        for context in ["Workspace Pane Editor VimControl vim_mode=normal", panel] {
            assert_eq!(
                bound_action("ctrl-w shift-h", context, cx),
                Some("workspace::MovePaneLeft")
            );
            assert_eq!(
                bound_action("ctrl-w shift-l", context, cx),
                Some("workspace::MovePaneRight")
            );
            assert_eq!(bound_action("space w shift-h", context, cx), None);
        }
    });
}

#[gpui::test]
fn test_switch_modes_with_malformed_keymap(cx: &mut TestAppContext) {
    let _app_state = init_keymap_test(cx);
    let (sender, receiver) = mpsc::unbounded();
    cx.update(|cx| {
        set_helix_or_vim(true, cx);
        handle_keymap_file_changes(receiver, gpui::Task::ready(()), cx);
        assert_eq!(
            bound_action("secondary-/", "Editor", cx),
            Some("editor::ToggleComments")
        );
    });

    // GPUI's test platform has a fixed keyboard layout. Change the mapping of
    // "secondary" to detect reuse of bindings resolved before the switch.
    let platform = cx.read(|cx| cx.platform_info());
    let mut other_platform = platform;
    other_platform.os = if platform.os == gpui::OperatingSystem::Mac {
        gpui::OperatingSystem::Linux
    } else {
        gpui::OperatingSystem::Mac
    };
    cx.set_platform_info(other_platform);
    sender
        .unbounded_send(
            r#"[{
                    "context": "Editor",
                    "use_key_equivalents": true,
                    "bindings": {"ctrl-w shift-l": "test_only::ActionA", "secondary-/": null}
                }]"#
            .into(),
        )
        .unwrap();
    cx.run_until_parked();
    sender.unbounded_send("[".into()).unwrap();
    cx.run_until_parked();
    cx.set_platform_info(platform);

    for (helix, mode, action) in [
        (false, "normal", "workspace::MovePaneLeft"),
        (true, "helix_normal", "workspace::SwapPaneLeft"),
    ] {
        cx.update(|cx| set_helix_or_vim(helix, cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let editor = format!("Workspace Pane Editor VimControl vim_mode={mode}");
            assert_eq!(bound_action("ctrl-w shift-h", &editor, cx), Some(action));
            assert_eq!(bound_action("secondary-/", &editor, cx), None);
            assert_eq!(
                bound_action("ctrl-w shift-l", &editor, cx),
                Some("test_only::ActionA")
            );
        });
    }
}

/// `editor::MoveDown` and `editor::MoveUp` propagate when the cursor doesn't move, which at the
/// ends of a buffer let `ctrl-n` and `ctrl-p` fall through to the default bindings and open a
/// new file / the file finder.
#[gpui::test]
fn test_emacs_cursor_keys_do_not_fall_back_to_default_bindings(cx: &mut TestAppContext) {
    init_keymap_test(cx);

    let ctrl_n = emacs_bindings_for("ctrl-n", "Workspace Editor", cx);
    assert!(
        ctrl_n.contains(&"editor::MoveDown".to_string()),
        "ctrl-n should still move down, got {ctrl_n:?}"
    );
    assert!(
        !ctrl_n.contains(&"workspace::NewFile".to_string()),
        "ctrl-n should not fall through to workspace::NewFile, got {ctrl_n:?}"
    );

    let ctrl_p = emacs_bindings_for("ctrl-p", "Workspace Editor", cx);
    assert!(
        ctrl_p.contains(&"editor::MoveUp".to_string()),
        "ctrl-p should still move up, got {ctrl_p:?}"
    );
    assert!(
        !ctrl_p.contains(&"file_finder::Toggle".to_string()),
        "ctrl-p should not fall through to file_finder::Toggle, got {ctrl_p:?}"
    );
}

/// The unbind above only targets `workspace::NewFile` / `file_finder::Toggle`, so the narrower
/// `ctrl-n` and `ctrl-p` bindings still win where they apply.
#[gpui::test]
fn test_emacs_cursor_keys_keep_narrower_bindings(cx: &mut TestAppContext) {
    init_keymap_test(cx);

    let completions = "Workspace Editor showing_completions";
    assert_eq!(
        emacs_bindings_for("ctrl-n", completions, cx).first(),
        Some(&"editor::ContextMenuNext".to_string())
    );
    assert_eq!(
        emacs_bindings_for("ctrl-p", completions, cx).first(),
        Some(&"editor::ContextMenuPrevious".to_string())
    );

    let selection_mode = "Workspace Editor selection_mode";
    assert_eq!(
        emacs_bindings_for("ctrl-n", selection_mode, cx).first(),
        Some(&"editor::SelectDown".to_string())
    );
    assert_eq!(
        emacs_bindings_for("ctrl-p", selection_mode, cx).first(),
        Some(&"editor::SelectUp".to_string())
    );
}

/// The jetbrains keymap's `"shift-escape": null` has no context, so it matches at the focused
/// element and hides any binding that only matches an ancestor, such as the panel around a
/// focused child.
#[gpui::test]
fn test_jetbrains_shift_escape_closes_active_dock(cx: &mut TestAppContext) {
    init_keymap_test(cx);

    for (default_keymap, jetbrains_keymap) in [
        ("keymaps/default-linux.json", "keymaps/linux/jetbrains.json"),
        ("keymaps/default-macos.json", "keymaps/macos/jetbrains.json"),
    ] {
        for context_stack in [
            "Workspace > Dock > ProjectPanel",
            "Workspace > Dock > GitPanel",
            "Workspace > Dock > GitPanel CommitEditor > Editor",
            "Workspace > Dock > DebugPanel > DebugSessionItem > Pane > DebugConsole > Editor",
            "Workspace > Dock > DebugPanel > DebugSessionItem > Pane > VariableList",
        ] {
            let bindings = base_keymap_bindings_for(
                default_keymap,
                jetbrains_keymap,
                "shift-escape",
                context_stack,
                cx,
            );
            assert_eq!(
                bindings,
                ["workspace::CloseActiveDock"],
                "{jetbrains_keymap} in {context_stack}"
            );
        }
    }
}
