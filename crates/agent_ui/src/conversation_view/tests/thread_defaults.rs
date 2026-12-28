use super::*;

#[gpui::test]
async fn test_picking_profile_saves_it_unless_the_thread_is_thread_only(cx: &mut TestAppContext) {
    let (_conversation_view, native_thread, _fake_provider, cx) = setup_native_thread(cx).await;
    let settings_fs = write_agent_settings(&native_thread, json!({}), cx).await;

    for (profile, thread_only, expected_default_profile, expected_thread_only) in [
        ("ask", false, "ask", false),
        ("minimal", true, "ask", true),
        ("write", false, "ask", true),
    ] {
        cx.update(|_window, cx| {
            native_thread.pick_profile(AgentProfileId(profile.into()), thread_only, cx);
        });
        cx.run_until_parked();

        assert_eq!(
            saved_agent_settings(&settings_fs).await["default_profile"],
            expected_default_profile
        );
        native_thread.read_with(cx, |thread, _cx| {
            assert_eq!(thread.is_thread_only(), expected_thread_only);
            assert_eq!(thread.profile().as_str(), profile);
        });
    }
}

#[gpui::test]
async fn test_picking_thinking_effort_saves_it_unless_the_thread_is_thread_only(
    cx: &mut TestAppContext,
) {
    let (conversation_view, native_thread, _fake_provider, cx) = setup_native_thread(cx).await;
    let model = thread_model_selection(&native_thread, cx);
    let settings_fs = write_agent_settings(
        &native_thread,
        json!({ "default_model": model, "favorite_models": [model] }),
        cx,
    )
    .await;
    let thread_view = active_thread(&conversation_view, cx);

    for (effort, thread_only, expected_saved_effort, expected_thread_only) in [
        ("high", false, "high", false),
        ("low", true, "high", true),
        ("medium", false, "high", true),
    ] {
        thread_view.update(cx, |view, cx| {
            view.pick_native_agent_thinking_effort(effort.to_string(), thread_only, cx);
        });
        cx.run_until_parked();

        let settings = saved_agent_settings(&settings_fs).await;
        assert_eq!(settings["default_model"]["effort"], expected_saved_effort);
        assert_eq!(
            settings["favorite_models"][0]["effort"],
            expected_saved_effort
        );
        native_thread.read_with(cx, |thread, _cx| {
            assert_eq!(thread.is_thread_only(), expected_thread_only);
            assert_eq!(thread.thinking_effort().map(String::as_str), Some(effort));
        });
    }
}

#[gpui::test]
async fn test_picking_thinking_effort_leaves_a_different_default_model_untouched(
    cx: &mut TestAppContext,
) {
    let (conversation_view, native_thread, _fake_provider, cx) = setup_native_thread(cx).await;
    let thread_model = thread_model_selection(&native_thread, cx);
    let mut default_model = thread_model.clone();
    default_model["model"] = json!("not-the-thread-model");
    let settings_fs = write_agent_settings(
        &native_thread,
        json!({ "default_model": default_model, "favorite_models": [thread_model] }),
        cx,
    )
    .await;
    let thread_view = active_thread(&conversation_view, cx);

    thread_view.update(cx, |view, cx| {
        view.pick_native_agent_thinking_effort("high".to_string(), false, cx);
    });
    cx.run_until_parked();

    let settings = saved_agent_settings(&settings_fs).await;
    assert_eq!(settings["default_model"], default_model);
    assert_eq!(settings["favorite_models"][0]["effort"], "high");
    native_thread.read_with(cx, |thread, _cx| assert!(!thread.is_thread_only()));
}

#[gpui::test]
async fn test_resetting_thread_only_thread_restores_defaults_in_place(cx: &mut TestAppContext) {
    let (conversation_view, native_thread, fake_provider, cx) = setup_native_thread(cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let session_id =
        thread_view.read_with(cx, |view, cx| view.thread.read(cx).session_id().clone());
    let message_editor = thread_view.read_with(cx, |view, _cx| view.message_editor.clone());
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Keep this prompt", window, cx);
    });

    let model_options = |thread: &agent::Thread| {
        (
            thread.profile().clone(),
            thread.model().map(|model| model.id().0.to_string()),
            thread.thinking_enabled(),
            thread.thinking_effort().cloned(),
            thread.speed(),
        )
    };
    let selector_model = |cx: &mut VisualTestContext| {
        thread_view.read_with(cx, |view, cx| {
            view.model_selector
                .as_ref()
                .and_then(|selector| selector.read(cx).active_model(cx))
                .map(|model| model.id.clone())
        })
    };
    let defaults = native_thread.read_with(cx, |thread, _cx| model_options(thread));
    let default_selector_model = selector_model(cx);
    assert!(default_selector_model.is_some());
    native_thread.update(cx, |thread, cx| {
        thread.set_profile(agent_settings::AgentProfileId("ask".into()), cx);
        thread.set_model(fake_provider.model("other"), cx);
        thread.set_thinking_enabled(!defaults.2, cx);
        thread.set_thinking_effort(Some("high".to_string()), cx);
        thread.set_speed(Some(language_model::Speed::Fast), cx);
        thread.mark_thread_only(cx);
    });
    cx.run_until_parked();
    assert_ne!(
        native_thread.read_with(cx, |thread, _cx| model_options(thread)),
        defaults
    );
    assert_ne!(selector_model(cx), default_selector_model);

    native_thread.update(cx, |thread, cx| thread.reset_to_defaults(cx));
    cx.run_until_parked();

    native_thread.read_with(cx, |thread, _cx| {
        assert_eq!(model_options(thread), defaults);
        assert!(!thread.is_thread_only());
    });
    assert_eq!(selector_model(cx), default_selector_model);
    thread_view.read_with(cx, |view, cx| {
        assert_eq!(view.thread.read(cx).session_id(), &session_id);
        assert_eq!(view.message_editor.read(cx).text(cx), "Keep this prompt");
    });

    thread_view.update(cx, |view, cx| {
        view.thread.update(cx, |thread, cx| {
            thread.push_user_content_block(None, "Hello".into(), cx);
        });
    });
    let change_options = |thread: &mut agent::Thread, cx: &mut Context<agent::Thread>| {
        thread.set_model(fake_provider.model("other"), cx);
        thread.set_thinking_effort(Some("high".to_string()), cx);
        thread.mark_thread_only(cx);
    };
    native_thread.update(cx, change_options);
    native_thread.update(cx, |thread, cx| thread.reset_to_defaults(cx));
    cx.run_until_parked();
    native_thread.read_with(cx, |thread, _cx| {
        assert_eq!(model_options(thread), defaults);
        assert!(!thread.is_thread_only());
    });
    thread_view.read_with(cx, |view, cx| {
        assert_eq!(view.thread.read(cx).session_id(), &session_id);
    });

    cx.update(|_window, cx| {
        language_model::LanguageModelRegistry::global(cx)
            .update(cx, |registry, cx| registry.set_default_model(None, cx));
    });
    native_thread.update(cx, change_options);
    let thread_only_options = native_thread.read_with(cx, |thread, _cx| model_options(thread));
    native_thread.update(cx, |thread, cx| thread.reset_to_defaults(cx));
    cx.run_until_parked();
    native_thread.read_with(cx, |thread, _cx| {
        assert_eq!(model_options(thread), thread_only_options);
        assert!(thread.is_thread_only());
    });
}

#[gpui::test]
async fn test_reset_thread_to_defaults_action_only_resets_thread_only_threads(
    cx: &mut TestAppContext,
) {
    let (conversation_view, native_thread, fake_provider, cx) = setup_native_thread(cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let message_editor = thread_view.read_with(cx, |view, _cx| view.message_editor.clone());
    cx.focus(&message_editor);

    let model_options = |thread: &agent::Thread| {
        (
            thread.model().map(|model| model.id().0.to_string()),
            thread.thinking_effort().cloned(),
        )
    };
    let defaults = native_thread.read_with(cx, |thread, _cx| model_options(thread));
    native_thread.update(cx, |thread, cx| {
        thread.set_model(fake_provider.model("other"), cx);
        thread.set_thinking_effort(Some("high".to_string()), cx);
    });
    let changed = native_thread.read_with(cx, |thread, _cx| model_options(thread));
    assert_ne!(changed, defaults);

    cx.dispatch_action(ResetThreadToDefaults);
    cx.run_until_parked();
    native_thread.read_with(cx, |thread, _cx| {
        assert_eq!(model_options(thread), changed);
    });

    native_thread.update(cx, |thread, cx| thread.mark_thread_only(cx));
    cx.dispatch_action(ResetThreadToDefaults);
    cx.run_until_parked();
    native_thread.read_with(cx, |thread, _cx| {
        assert_eq!(model_options(thread), defaults);
        assert!(!thread.is_thread_only());
    });
}

#[gpui::test]
async fn test_save_thread_as_defaults_action_only_saves_thread_only_threads(
    cx: &mut TestAppContext,
) {
    let (conversation_view, native_thread, fake_provider, cx) = setup_native_thread(cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let message_editor = thread_view.read_with(cx, |view, _cx| view.message_editor.clone());
    cx.focus(&message_editor);

    let default_model = thread_model_selection(&native_thread, cx);
    let mut favorite_model = default_model.clone();
    favorite_model["model"] = json!("other");
    let saved_settings = json!({
        "default_profile": "write",
        "default_model": default_model,
        "favorite_models": [favorite_model],
    });
    let settings_fs = write_agent_settings(&native_thread, saved_settings.clone(), cx).await;
    native_thread.update(cx, |thread, cx| {
        thread.set_profile(AgentProfileId("ask".into()), cx);
        thread.set_model(fake_provider.model("other"), cx);
        thread.set_thinking_effort(Some("high".to_string()), cx);
    });

    cx.dispatch_action(SaveThreadAsDefaults);
    cx.run_until_parked();
    assert_eq!(saved_agent_settings(&settings_fs).await, saved_settings);

    native_thread.update(cx, |thread, cx| thread.mark_thread_only(cx));
    cx.dispatch_action(SaveThreadAsDefaults);
    cx.run_until_parked();
    let settings = saved_agent_settings(&settings_fs).await;
    assert_eq!(settings["default_profile"], "ask");
    assert_eq!(settings["default_model"]["model"], "other");
    assert_eq!(settings["default_model"]["effort"], "high");
    assert_eq!(settings["favorite_models"][0]["effort"], "high");
    native_thread.read_with(cx, |thread, _cx| assert!(!thread.is_thread_only()));
}

#[gpui::test]
async fn test_secondary_confirm_in_selectors_makes_thread_thread_only(cx: &mut TestAppContext) {
    use settings::KeybindSource;

    fn bind_keymap(path: &'static str, source: KeybindSource, cx: &mut App) {
        let mut bindings =
            settings::KeymapFile::load_asset_allow_partial_failure(path, cx).unwrap();
        for binding in &mut bindings {
            binding.set_meta(source.meta());
        }
        cx.bind_keys(bindings);
    }

    // A popover takes focus two frames after it opens, which tests don't drive,
    // so remember each menu's focus handle to focus it directly.
    fn latest_focus_handle<T: Focusable>(cx: &mut App) -> Rc<RefCell<Option<FocusHandle>>> {
        let focus_handle = Rc::new(RefCell::new(None));
        cx.observe_new({
            let focus_handle = focus_handle.clone();
            move |menu: &mut T, _window, cx| {
                *focus_handle.borrow_mut() = Some(menu.focus_handle(cx));
            }
        })
        .detach();
        focus_handle
    }

    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let (server, model_selector_focus, context_menu_focus) = cx.update(|cx| {
        let model_selector_focus = latest_focus_handle::<crate::ModelSelector>(cx);
        let context_menu_focus = latest_focus_handle::<ui::ContextMenu>(cx);

        let fake_provider = language_model::LanguageModelRegistry::test(cx);
        let model = fake_provider.update_model("fake", |model| {
            model.supports_tools = true;
            model.supports_thinking = true;
            model.supports_disabling_thinking = false;
            model.supported_effort_levels = [language_model::LanguageModelEffortLevel {
                name: "Low".into(),
                value: "low".into(),
                is_default: true,
                supports_disabling_thinking: None,
            }]
            .into();
        });
        language_model::LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.set_default_model(Some(model), cx)
        });
        <dyn fs::Fs>::set_global(fs.clone(), cx);
        let thread_store = cx.new(|cx| ThreadStore::new(cx));
        let server = NativeAgentServer::new(fs, thread_store);
        (server, model_selector_focus, context_menu_focus)
    });
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let native_thread = conversation_view
        .read_with(cx, |view, cx| view.as_native_thread(cx))
        .expect("native thread");
    let thread_view = active_thread(&conversation_view, cx);
    let message_editor = thread_view.read_with(cx, |view, _cx| view.message_editor.clone());

    // A plain pick would change every value saved here.
    let saved_settings = json!({
        "agent": {
            "default_profile": "write",
            "default_model": { "provider": "fake", "model": "fake", "effort": "high" },
        }
    })
    .to_string();
    let settings_fs =
        native_thread.read_with(cx, |thread, cx| thread.project().read(cx).fs().clone());
    settings_fs
        .create_dir(paths::settings_file().parent().unwrap())
        .await
        .unwrap();
    settings_fs
        .write(paths::settings_file(), saved_settings.as_bytes())
        .await
        .unwrap();

    // The JetBrains keymap rebinds keys in editors, so try with and without it.
    for (default_keymap, jetbrains_keymap, keystroke) in [
        ("keymaps/default-linux.json", None, "ctrl-enter"),
        (
            "keymaps/default-linux.json",
            Some("keymaps/linux/jetbrains.json"),
            "ctrl-enter",
        ),
        ("keymaps/default-macos.json", None, "cmd-enter"),
        (
            "keymaps/default-macos.json",
            Some("keymaps/macos/jetbrains.json"),
            "cmd-enter",
        ),
    ] {
        cx.update(|_window, cx| {
            cx.clear_key_bindings();
            bind_keymap(default_keymap, KeybindSource::Default, cx);
            if let Some(jetbrains_keymap) = jetbrains_keymap {
                bind_keymap(jetbrains_keymap, KeybindSource::Base, cx);
            }
        });
        for selector in ["model", "profile", "thinking effort"] {
            cx.focus(&message_editor);
            let menu_focus = match selector {
                "model" => {
                    cx.dispatch_action(ToggleModelSelector);
                    model_selector_focus.borrow().clone()
                }
                "profile" => {
                    cx.dispatch_action(ToggleProfileSelector);
                    thread_view.read_with(cx, |view, cx| {
                        let profile_selector = view.profile_selector.as_ref()?;
                        Some(profile_selector.focus_handle(cx))
                    })
                }
                _ => {
                    cx.dispatch_action(ToggleThinkingEffortMenu);
                    context_menu_focus.borrow().clone()
                }
            }
            .expect("menu should be built");
            cx.update(|window, cx| window.focus(&menu_focus, cx));
            cx.simulate_keystrokes("down");
            cx.simulate_keystrokes(keystroke);
            cx.run_until_parked();

            let case = format!("{selector} selector, {default_keymap}, {jetbrains_keymap:?}");
            let thread_only = native_thread.read_with(cx, |thread, _| thread.is_thread_only());
            assert!(thread_only, "{case}");
            let settings = settings_fs.load(paths::settings_file()).await.unwrap();
            assert_eq!(settings, saved_settings, "{case}");

            native_thread.update(cx, |thread, cx| thread.reset_to_defaults(cx));
            assert!(!native_thread.read_with(cx, |thread, _cx| thread.is_thread_only()));
        }
    }
}
