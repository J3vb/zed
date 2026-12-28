use super::*;

check_navbar_toggle!(
    navbar_basic_open,
    before: r"
        v General
        - General
        - Privacy*
        v Project
        - Project Settings
        ",
    toggle_page: "General",
    after: r"
        > General*
        v Project
        - Project Settings
        "
);

check_navbar_toggle!(
    navbar_basic_close,
    before: r"
        > General*
        - General
        - Privacy
        v Project
        - Project Settings
        ",
    toggle_page: "General",
    after: r"
        v General*
        - General
        - Privacy
        v Project
        - Project Settings
        "
);

check_navbar_toggle!(
    navbar_basic_second_root_entry_close,
    before: r"
        > General
        - General
        - Privacy
        v Project
        - Project Settings*
        ",
    toggle_page: "Project",
    after: r"
        > General
        > Project*
        "
);

check_navbar_toggle!(
    navbar_toggle_subroot,
    before: r"
        v General Page
        - General
        - Privacy
        v Project
        - Worktree Settings Content*
        v AI
        - General
        > Appearance & Behavior
        ",
    toggle_page: "Project",
    after: r"
        v General Page
        - General
        - Privacy
        > Project*
        v AI
        - General
        > Appearance & Behavior
        "
);

check_navbar_toggle!(
    navbar_toggle_close_propagates_selected_index,
    before: r"
        v General Page
        - General
        - Privacy
        v Project
        - Worktree Settings Content
        v AI
        - General*
        > Appearance & Behavior
        ",
    toggle_page: "General Page",
    after: r"
        > General Page*
        v Project
        - Worktree Settings Content
        v AI
        - General
        > Appearance & Behavior
        "
);

check_navbar_toggle!(
    navbar_toggle_expand_propagates_selected_index,
    before: r"
        > General Page
        - General
        - Privacy
        v Project
        - Worktree Settings Content
        v AI
        - General*
        > Appearance & Behavior
        ",
    toggle_page: "General Page",
    after: r"
        v General Page*
        - General
        - Privacy
        v Project
        - Worktree Settings Content
        v AI
        - General
        > Appearance & Behavior
        "
);

#[gpui::test]
fn navbar_double_click_toggle(cx: &mut gpui::TestAppContext) {
    let (settings_window, cx) = cx.add_window_view(|window, cx| {
        register_settings(cx);
        let mut settings_window = parse(
            r"
                > General*
                - General
                - Privacy
                v Project
                - Project Settings
                ",
            window,
            cx,
        );
        settings_window.build_content_handles(window, cx);
        settings_window
    });

    settings_window.update_in(cx, |settings_window, window, cx| {
        let general_idx = settings_window
            .navbar_entries
            .iter()
            .position(|entry| entry.title == "General" && entry.is_root)
            .expect("General root entry should exist");
        let privacy_idx = settings_window
            .navbar_entries
            .iter()
            .position(|entry| entry.title == "Privacy" && !entry.is_root)
            .expect("Privacy nested entry should exist");

        let click_event = |click_count| {
            gpui::ClickEvent::Mouse(gpui::MouseClickEvent {
                down: gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    click_count,
                    ..Default::default()
                },
                up: gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    click_count,
                    ..Default::default()
                },
            })
        };

        assert!(
            !settings_window.toggle_navbar_entry_on_double_click(
                general_idx,
                &click_event(1),
                window,
                cx,
            ),
            "single-clicks should use the normal navigation path"
        );
        assert!(!settings_window.navbar_entries[general_idx].expanded);

        assert!(settings_window.toggle_navbar_entry_on_double_click(
            general_idx,
            &click_event(2),
            window,
            cx,
        ));
        assert!(settings_window.navbar_entries[general_idx].expanded);

        assert!(
            !settings_window.toggle_navbar_entry_on_double_click(
                general_idx,
                &click_event(3),
                window,
                cx,
            ),
            "triple-clicks should not toggle the entry again"
        );
        assert!(settings_window.navbar_entries[general_idx].expanded);

        assert!(!settings_window.toggle_navbar_entry_on_double_click(
            privacy_idx,
            &click_event(2),
            window,
            cx,
        ));
    });
}
