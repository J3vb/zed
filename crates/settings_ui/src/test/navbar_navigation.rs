use super::*;

#[gpui::test]
fn search_navigation_reaches_last_section(cx: &mut gpui::TestAppContext) {
    let (settings_window, cx) = cx.add_window_view(|window, cx| {
        register_settings(cx);
        let mut settings_window = parse("v First*\n- One\nv Second\n- First\n- Last", window, cx);
        let setting = |title, repetitions| {
            test_action_link(
                title,
                Some("Tall content for the preceding section. ".repeat(repetitions)),
            )
        };
        settings_window.pages[0].items = vec![
            SettingsPageItem::SectionHeader("One"),
            setting("Initial setting", 100),
        ]
        .into_boxed_slice();
        settings_window.pages[1].items = vec![
            SettingsPageItem::SectionHeader("First"),
            setting("Last setting", 30),
            SettingsPageItem::SectionHeader("Last"),
            setting("Last setting", 0),
        ]
        .into_boxed_slice();
        settings_window.build_filter_table();
        settings_window.build_navbar(cx);
        settings_window.navbar_entries[2].expanded = true;
        settings_window.build_content_handles(window, cx);
        settings_window.build_search_index();
        settings_window.list_state =
            ListState::new(0, gpui::ListAlignment::Top, px(0.)).measure_all();
        settings_window.reset_list_state();
        settings_window
    });
    cx.simulate_resize(gpui::size(px(900.), px(500.)));
    cx.run_until_parked();
    settings_window.update_in(cx, |settings_window, window, cx| {
        settings_window
            .search_bar
            .update(cx, |editor, cx| editor.set_text("last", window, cx));
        settings_window.update_matches(cx);
    });
    cx.run_until_parked();
    settings_window.read_with(cx, |settings_window, _| {
        assert_eq!(settings_window.navbar_entry, 4);
        let header = settings_window.list_state.bounds_for_item(3).unwrap();
        assert_eq!(
            header.top(),
            settings_window.list_state.viewport_bounds().top()
        );
    });
}

#[gpui::test]
fn navbar_selection_follows_content_scroll(cx: &mut gpui::TestAppContext) {
    let window = cx.add_empty_window();
    window.update(|window, cx| {
        register_settings(cx);
        let mut settings_window = parse(
            r"
                > General
                - General
                v Window & Layout*
                - Status Bar
                - Title Bar
                - Tab Bar
                ",
            window,
            cx,
        );
        let setting = || test_action_link("Setting", None);
        settings_window.pages[1].items = vec![
            SettingsPageItem::SectionHeader("Status Bar"),
            setting(),
            SettingsPageItem::SectionHeader("Title Bar"),
            setting(),
            SettingsPageItem::SectionHeader("Tab Bar"),
            setting(),
        ]
        .into_boxed_slice();
        settings_window.build_filter_table();
        settings_window.build_navbar(cx);
        settings_window.navbar_entries[2].expanded = true;
        settings_window.reset_list_state();

        for (list_index, expected_entry) in [(0, 3), (2, 3), (3, 4), (4, 4), (6, 5), (1, 3)] {
            settings_window.list_state.scroll_to(gpui::ListOffset {
                item_ix: list_index,
                offset_in_item: px(0.),
            });
            settings_window.update_navbar_entry_from_scroll_position(window);
            assert_eq!(settings_window.navbar_entry, expected_entry);
        }

        settings_window.filter_table[1][..2].fill(false);
        settings_window.reset_list_state();
        settings_window.update_navbar_entry_from_scroll_position(window);
        assert_eq!(settings_window.navbar_entry, 4);

        settings_window.navbar_entries[2].expanded = false;
        settings_window.update_navbar_entry_from_scroll_position(window);
        assert_eq!(settings_window.navbar_entry, 2);

        settings_window.has_query = true;
        settings_window.update_navbar_entry_from_scroll_position(window);
        assert_eq!(settings_window.navbar_entry, 4);

        settings_window.sub_page_stack.push(SubPage::new(
            SubPageLink {
                title: "Details".into(),
                r#type: SubPageType::Other,
                description: None,
                search_aliases: &[],
                json_path: None,
                in_json: false,
                files: USER,
                render: |_, _, _, _| gpui::Empty.into_any_element(),
            },
            "Title Bar".into(),
        ));
        settings_window.list_state.scroll_to(gpui::ListOffset {
            item_ix: 3,
            offset_in_item: px(0.),
        });
        settings_window.update_navbar_entry_from_scroll_position(window);
        assert_eq!(settings_window.navbar_entry, 4);
        settings_window.sub_page_stack.clear();

        settings_window.filter_table[1].fill(false);
        settings_window.reset_list_state();
        settings_window.update_navbar_entry_from_scroll_position(window);
        assert_eq!(settings_window.navbar_entry, 2);
    });
}

#[gpui::test]
fn settings_content_keeps_a_visible_viewport(cx: &mut gpui::TestAppContext) {
    let cx = cx.add_empty_window();
    let settings_window = cx.update(|window, cx| {
        register_settings(cx);
        cx.new(|cx| {
            settings_window_with_items(
                vec![
                    SettingsPageItem::SectionHeader("First"),
                    SettingsPageItem::SectionHeader("Last"),
                    test_action_link(
                        "Last setting",
                        Some(
                            "A long setting description that wraps as the window narrows. "
                                .repeat(8),
                        ),
                    ),
                ],
                window,
                cx,
            )
        })
    });
    let list_state =
        settings_window.read_with(cx, |settings_window, _| settings_window.list_state.clone());
    let view = cx.update(|_, cx| cx.new(|_| TestSettingsPage(settings_window.clone())));
    draw_settings_page(&view, px(400.), px(700.), cx);
    let last_height = list_state.bounds_for_item(3).unwrap().size.height;
    draw_settings_page(&view, px(400.), px(600.) + last_height * 2., cx);
    list_state.scroll_to(gpui::ListOffset {
        item_ix: 3,
        offset_in_item: px(0.),
    });
    draw_settings_page(&view, px(400.), px(600.) + last_height * 2., cx);
    draw_settings_page(&view, px(400.), px(600.) + last_height, cx);
    cx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.), px(100.)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), -last_height)),
        ..gpui::ScrollEvent::default()
    });
    draw_settings_page(&view, px(400.), px(600.), cx);
    let viewport = list_state.viewport_bounds();
    let last_item = list_state.bounds_for_item(3).unwrap();
    assert_eq!(last_item.top(), viewport.top());
    assert_eq!(last_item.size.height, last_height);
    assert_eq!(
        list_state.bounds_for_item(4).unwrap().bottom(),
        viewport.bottom()
    );
    list_state.scroll_to(gpui::ListOffset::default());

    for (width, height) in [
        (px(400.), px(400.)),
        (px(400.), px(250.)),
        (px(400.), px(600.)),
        (px(200.), px(250.)),
        (px(900.), px(600.)),
    ] {
        draw_settings_page(&view, width, height, cx);
        let viewport = list_state.viewport_bounds();
        assert_eq!(viewport.top(), px(40.));
        assert_eq!(viewport.size.height, height);
        let count = list_state.item_count();
        let last_item = list_state.bounds_for_item(count - 2).unwrap();
        let spacer = list_state.bounds_for_item(count - 1).unwrap();
        assert_eq!(
            spacer.size.height,
            (viewport.size.height - last_item.size.height).max(px(0.))
        );
        if width == px(200.) {
            assert_eq!(spacer.size.height, px(0.));
        } else if width == px(900.) {
            assert!(spacer.size.height > px(0.));
        }
        list_state.scroll_to(gpui::ListOffset {
            item_ix: count - 1,
            offset_in_item: px(0.),
        });
        draw_settings_page(&view, width, height, cx);
        assert_eq!(
            list_state.bounds_for_item(count - 2).unwrap().bottom() + spacer.size.height,
            viewport.bottom(),
        );
        list_state.scroll_to(gpui::ListOffset::default());
    }

    draw_settings_page(&view, px(400.), px(1.), cx);
    let last_item = list_state.bounds_for_item(3).unwrap();
    assert!(last_item.top() > list_state.viewport_bounds().bottom());
    settings_window.update(cx, |settings_window, _| {
        settings_window.pages[0].items[2] = test_action_link(
            "Last setting",
            Some("A long setting description that wraps as the window narrows. ".repeat(16)),
        );
    });
    draw_settings_page(&view, px(400.), px(1.), cx);
    assert!(list_state.bounds_for_item(3).unwrap().size.height > last_item.size.height);
}

#[gpui::test]
fn navbar_navigation_reaches_last_section(cx: &mut gpui::TestAppContext) {
    enum ScrollInput {
        Wheel,
        Scrollbar,
        Keyboard,
    }

    let cx = cx.add_empty_window();
    let settings_window = cx.update(|window, cx| {
        register_settings(cx);
        cx.new(|cx| {
            let mut settings_window =
                parse("v First*\n- One\nv Second\n- First\n- Last", window, cx);
            settings_window.build_content_handles(window, cx);
            settings_window.list_state =
                ListState::new(0, gpui::ListAlignment::Top, px(0.)).measure_all();
            settings_window.reset_list_state();
            settings_window
        })
    });
    let list_state =
        settings_window.read_with(cx, |settings_window, _| settings_window.list_state.clone());
    let view = cx.update(|_, cx| cx.new(|_| TestSettingsPage(settings_window.clone())));
    for target in [4, 1, 4] {
        settings_window.update_in(cx, |settings_window, window, cx| {
            settings_window.open_and_scroll_to_navbar_entry(target, None, false, window, cx);
        });
        draw_settings_page(&view, px(400.), px(400.), cx);
        settings_window.read_with(cx, |settings_window, _| {
            assert_eq!(settings_window.navbar_entry, target);
            if target == 4 {
                let header = list_state.bounds_for_item(2).unwrap();
                assert_eq!(header.top(), list_state.viewport_bounds().top());
            }
        });
    }
    for input in [
        ScrollInput::Wheel,
        ScrollInput::Scrollbar,
        ScrollInput::Keyboard,
    ] {
        list_state.scroll_to(gpui::ListOffset::default());
        draw_settings_page(&view, px(400.), px(400.), cx);
        settings_window.update_in(cx, |settings_window, window, cx| {
            settings_window.scroll_to_content_item(1, window, cx);
        });
        let expected_offset = match input {
            ScrollInput::Wheel => {
                cx.simulate_event(gpui::ScrollEvent {
                    position: point(px(200.), px(100.)),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-32.))),
                    ..gpui::ScrollEvent::default()
                });
                px(-32.)
            }
            ScrollInput::Scrollbar => {
                list_state.set_offset_from_scrollbar(point(px(0.), px(-32.)));
                px(-32.)
            }
            ScrollInput::Keyboard => {
                list_state.scroll_to_reveal_item(0);
                px(0.)
            }
        };
        assert_eq!(
            list_state.scroll_px_offset_for_scrollbar().y,
            expected_offset
        );
        draw_settings_page(&view, px(400.), px(500.), cx);
        assert_eq!(
            list_state.scroll_px_offset_for_scrollbar().y,
            expected_offset
        );
    }
    settings_window.read_with(cx, |settings_window, _| {
        assert_eq!(settings_window.navbar_entry, 3)
    });
}

#[gpui::test]
fn navbar_focus_navigation_reaches_last_section(cx: &mut gpui::TestAppContext) {
    let (settings_window, cx) = cx.add_window_view(|window, cx| {
        register_settings(cx);
        let mut this = parse("v First*\n- One\nv Second\n- First\n- Last", window, cx);
        this.pages[0].items = vec![
            SettingsPageItem::SectionHeader("One"),
            test_action_link(
                "Tall final row",
                Some("A setting with a long description. ".repeat(8)),
            ),
        ]
        .into_boxed_slice();
        this.build_filter_table();
        this.build_content_handles(window, cx);
        this.list_state = ListState::new(0, gpui::ListAlignment::Top, px(0.)).measure_all();
        this.reset_list_state();
        this.setup_navbar_focus_subscriptions(window, cx);
        window.activate_window();
        this
    });
    cx.simulate_resize(gpui::size(px(900.), px(500.)));
    cx.run_until_parked();
    for target in [4, 1, 4] {
        settings_window.update_in(cx, |settings_window, window, cx| {
            settings_window.navbar_entries[target]
                .focus_handle
                .focus(window, cx);
        });
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            cx.run_until_parked();
        }
        settings_window.read_with(cx, |settings_window, _| {
            assert_eq!(settings_window.navbar_entry, target);
            if target == 4 {
                let header = settings_window.list_state.bounds_for_item(2).unwrap();
                assert_eq!(
                    header.top(),
                    settings_window.list_state.viewport_bounds().top()
                );
            }
        });
    }
}
