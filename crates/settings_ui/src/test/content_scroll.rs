use super::*;

#[gpui::test]
fn scroll_selection_requires_a_visible_header(cx: &mut gpui::TestAppContext) {
    let cx = cx.add_empty_window();
    let settings_window = cx.update(|window, cx| {
        register_settings(cx);
        cx.new(|cx| {
            let mut settings_window = parse("v Test\n- First*\n- Last", window, cx);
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
    draw_settings_page(&view, px(400.), px(400.), cx);
    let first_header_height = list_state.bounds_for_item(1).unwrap().size.height;
    for (height, header_top, expected_entry) in [
        (px(0.), px(22.), 1),
        (px(20.), px(22.), 1),
        (px(22.), px(22.), 1),
        (px(23.), px(22.), 2),
        (px(40.), px(24.), 2),
        (px(40.), px(25.), 1),
    ] {
        list_state.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: first_header_height - header_top,
        });
        draw_settings_page(&view, px(400.), height, cx);
        let viewport = list_state.viewport_bounds();
        let last_header = list_state.bounds_for_item(2).unwrap();
        assert_eq!(viewport.size.height, height);
        assert_eq!(last_header.top() - viewport.top(), header_top);
        settings_window.read_with(cx, |settings_window, _| {
            assert_eq!(settings_window.navbar_entry, expected_entry);
        });
    }
}

#[gpui::test]
fn scroll_selection_tracks_reflow_without_spacer_changes(cx: &mut gpui::TestAppContext) {
    let (settings_window, cx) = cx.add_window_view(|window, cx| {
        register_settings(cx);
        let setting = || {
            test_action_link(
                "Setting",
                Some("A setting with a long description. ".repeat(100)),
            )
        };
        settings_window_with_items(
            vec![
                SettingsPageItem::SectionHeader("First"),
                setting(),
                SettingsPageItem::SectionHeader("Last"),
                setting(),
            ],
            window,
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(900.), px(500.)));
    cx.run_until_parked();
    let list_state =
        settings_window.read_with(cx, |settings_window, _| settings_window.list_state.clone());
    let first_setting_height = list_state.bounds_for_item(2).unwrap().size.height;
    assert!(first_setting_height > list_state.viewport_bounds().size.height);
    settings_window.update(cx, |settings_window, cx| {
        assert_eq!(settings_window.bottom_spacer_height, px(0.));
        list_state.scroll_to(gpui::ListOffset {
            item_ix: 2,
            offset_in_item: first_setting_height - px(22.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        list_state.bounds_for_item(3).unwrap().top() - list_state.viewport_bounds().top(),
        px(22.)
    );
    settings_window.read_with(cx, |settings_window, _| {
        assert_eq!(settings_window.navbar_entry, 2);
    });

    for (width, expected_entry) in [(px(600.), 1), (px(900.), 2)] {
        cx.simulate_resize(gpui::size(width, px(500.)));
        cx.run_until_parked();
        let header_bounds = list_state.bounds_for_item(3).unwrap();
        let viewport = list_state.viewport_bounds();
        if width == px(600.) {
            assert!(header_bounds.top() > viewport.bottom());
        } else {
            assert_eq!(header_bounds.top() - viewport.top(), px(22.));
        }
        settings_window.read_with(cx, |settings_window, _| {
            assert_eq!(settings_window.bottom_spacer_height, px(0.));
            assert_eq!(settings_window.navbar_entry, expected_entry);
        });
    }

    let last_height = list_state.bounds_for_item(4).unwrap().size.height;
    settings_window.update(cx, |_, cx| {
        list_state.scroll_to(gpui::ListOffset {
            item_ix: 4,
            offset_in_item: last_height / 4.,
        });
        cx.notify();
    });
    assert_eq!(
        list_state.logical_scroll_top().offset_in_item,
        last_height / 4.
    );
    settings_window.update(cx, |settings_window, cx| {
        settings_window.pages[0].items[3] = test_action_link(
            "Setting",
            Some("A setting with a long description. ".repeat(200)),
        );
        list_state.remeasure();
        cx.notify();
    });
    let resized_height = list_state.bounds_for_item(4).unwrap().size.height;
    assert!(resized_height > last_height);
    assert_eq!(list_state.logical_scroll_top().item_ix, 4);
    assert_eq!(
        list_state.logical_scroll_top().offset_in_item,
        resized_height / 4.
    );
}

#[gpui::test]
fn tab_in_last_setting_keeps_focused_control_visible(cx: &mut gpui::TestAppContext) {
    let control_handles = Rc::new(RefCell::new(HashMap::<&'static str, FocusHandle>::new()));
    let (settings_window, cx) = cx.add_window_view(|window, cx| {
        register_settings(cx);
        let app_state = AppState::test(cx);
        AppState::set_global(app_state, cx);
        cx.default_global::<SettingFieldRenderer>()
            .add_basic_renderer::<bool>({
                let control_handles = control_handles.clone();
                move |field, file, metadata, title, description, window, cx| {
                    let focus_handle = control_handles
                        .borrow_mut()
                        .entry(title)
                        .or_insert_with(|| cx.focus_handle())
                        .clone();
                    div()
                        .id("test-switch-bounds")
                        .track_focus(&focus_handle)
                        .debug_selector(move || title.to_string())
                        .child(render_toggle_button(
                            field,
                            file,
                            metadata,
                            title,
                            description,
                            window,
                            cx,
                        ))
                        .into_any_element()
                }
            });
        let git_integration = page_data::settings_data(cx)
            .into_iter()
            .flat_map(|page| Vec::from(page.items))
            .find(|item| match item {
                SettingsPageItem::DynamicItem(item) => {
                    item.discriminant.title == "Disable Git Integration"
                }
                _ => false,
            })
            .unwrap();
        let mut settings_window = settings_window_with_items(
            vec![
                SettingsPageItem::SectionHeader("First"),
                test_action_link(
                    "Preceding setting",
                    Some("A setting with a long description. ".repeat(100)),
                ),
                SettingsPageItem::SectionHeader("Last"),
                git_integration,
                SettingsPageItem::SectionHeader("Hidden"),
            ],
            window,
            cx,
        );
        settings_window.filter_table[0][4] = false;
        settings_window.reset_list_state();
        settings_window.setup_navbar_focus_subscriptions(window, cx);
        window.activate_window();
        settings_window
    });
    let list_state = settings_window.read_with(cx, |settings_window, _| {
        assert_eq!(settings_window.visible_page_items().count(), 4);
        assert_eq!(settings_window.list_state.item_count(), 6);
        settings_window.list_state.clone()
    });
    for (height, clipped) in [(500., false), (500., true), (260., true)] {
        cx.simulate_resize(gpui::size(px(900.), px(height)));
        cx.run_until_parked();
        settings_window.update(cx, |_, cx| {
            list_state.scroll_to_reveal_item(4);
            cx.notify();
        });
        cx.run_until_parked();
        let viewport = list_state.viewport_bounds();
        if clipped {
            let status_bounds = cx.debug_bounds("Enable Git Status").unwrap();
            settings_window.update(cx, |_, cx| {
                list_state.scroll_by(status_bounds.bottom() - viewport.bottom() + px(1.));
                cx.notify();
            });
            cx.run_until_parked();
        }
        let status_handle = control_handles.borrow()["Enable Git Status"].clone();
        let diff_handle = control_handles.borrow()["Enable Git Diff"].clone();
        cx.update(|window, cx| {
            status_handle.focus(window, cx);
            window.focus_next(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| assert!(status_handle.contains_focused(window, cx)));
        let status_bounds = cx.debug_bounds("Enable Git Status").unwrap();
        let initial_row_bounds = list_state.bounds_for_item(4).unwrap();
        let initial_offset = list_state.scroll_px_offset_for_scrollbar();
        assert!(status_bounds.top() >= viewport.top());
        assert!(status_bounds.bottom() <= viewport.bottom());
        if clipped {
            assert_eq!(status_bounds.bottom(), viewport.bottom() - px(1.));
            assert!(cx.debug_bounds("Enable Git Diff").unwrap().top() > viewport.bottom());
        } else {
            assert!(initial_row_bounds.top() >= viewport.top());
            assert_eq!(initial_row_bounds.bottom(), viewport.bottom());
        }
        if height == 260. {
            assert!(initial_row_bounds.size.height > viewport.size.height);
        }

        cx.dispatch_action(menu::SelectNext);
        if !clipped {
            assert_eq!(list_state.scroll_px_offset_for_scrollbar(), initial_offset);
        }
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            cx.run_until_parked();
        }
        cx.update(|window, cx| assert!(diff_handle.contains_focused(window, cx)));
        let diff_bounds = cx.debug_bounds("Enable Git Diff").unwrap();
        assert_eq!(
            list_state.bounds_for_item(4).unwrap().bottom(),
            viewport.bottom()
        );
        assert!(diff_bounds.top() >= viewport.top());
        assert!(diff_bounds.bottom() <= viewport.bottom());
        if !clipped {
            assert_eq!(list_state.scroll_px_offset_for_scrollbar(), initial_offset);
        }
    }
}

#[gpui::test]
fn last_setting_preserves_focused_input_across_reflow(cx: &mut gpui::TestAppContext) {
    let editors = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.observe_new({
            let editors = editors.clone();
            move |_: &mut Editor, _, cx| editors.borrow_mut().push(cx.weak_entity())
        })
    });
    let (settings_window, cx) = cx.add_window_view(|window, cx| {
        register_settings(cx);
        let app_state = AppState::test(cx);
        AppState::set_global(app_state, cx);
        cx.default_global::<SettingFieldRenderer>()
            .add_basic_renderer::<String>(render_text_field);
        let setting = page_data::settings_data(cx)
            .into_iter()
            .flat_map(|page| Vec::from(page.items))
            .find(|item| match item {
                SettingsPageItem::SettingItem(item) => item.title == "Fallback Branch Name",
                _ => false,
            })
            .unwrap();
        window.activate_window();
        settings_window_with_items(
            vec![SettingsPageItem::SectionHeader("Last"), setting],
            window,
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(900.), px(500.)));
    let search_bar =
        settings_window.read_with(cx, |settings_window, _| settings_window.search_bar.clone());
    let editor = editors
        .borrow()
        .iter()
        .filter_map(WeakEntity::upgrade)
        .find(|editor| editor != &search_bar)
        .unwrap();

    editor.update_in(cx, |editor, window, cx| {
        editor.focus_handle(cx).focus(window, cx);
        editor.set_text("unsaved-branch-name", window, cx);
    });
    for (width, height) in [(600., 300.), (900., 600.), (600., 500.)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        settings_window.update(cx, |settings_window, cx| {
            settings_window.list_state.remeasure();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(editors.borrow().len(), 2);
        editor.update_in(cx, |editor, window, cx| {
            assert!(editor.is_focused(window));
            assert_eq!(editor.text(cx), "unsaved-branch-name");
        });
    }
}
