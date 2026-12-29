use super::*;

#[gpui::test]
async fn save_routes_permissions_and_separate_api_prices(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().expect("Isolated profile");
    agent_ui::test_support::init_test(cx);
    cx.update(|cx| {
        language_model::LanguageModelRegistry::test(cx).forbid_requests();
        Host::install(directory.path().join("coordinator"), cx);
    });
    let (panel, cx) = cx.add_window_view(SettingsPanel::new);
    cx.run_until_parked();
    assert!(cx.debug_bounds("coordinator-settings").is_some());
    let change_slots = |cx: &mut gpui::VisualTestContext, id: &'static str, expected| {
        let point = cx.debug_bounds(id).expect("Slot control").center();
        cx.simulate_click(point, gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            panel.read_with(cx, |panel, _| panel.data.max_local_agents),
            expected
        );
    };
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.data.max_local_agents),
        2
    );
    change_slots(cx, "fewer-local-slots", 1);
    change_slots(cx, "fewer-local-slots", 1);
    change_slots(cx, "more-local-slots", 2);
    change_slots(cx, "more-local-slots", 3);
    panel.update_in(cx, |panel, window, cx| {
        assert!(panel.loaded);
        assert_eq!(panel.data.when_busy, WhenBusy::Wait);
        for action in [Action::DeleteFile, Action::PushToGitHub, Action::Merge] {
            assert_eq!(permission(panel.data.permission(action)), "Ask first");
        }
        panel
            .data
            .permissions
            .insert(Action::DeleteFile, Permission::Deny);
        panel.data.models.insert(
            Kind::HeavyWork,
            Model {
                provider: "fake".to_owned().into(),
                model: "fake".to_owned().into(),
            },
        );
        for (field, value) in panel.prices.iter().zip(["2.50", "8.00", "0.25", "3.00"]) {
            field.update(cx, |field, cx| field.set_text(value, window, cx));
        }
        panel.save(cx);
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        assert!(!panel.saving);
        assert!(
            matches!(panel.feedback, Some((_, Color::Success))),
            "{:?}",
            panel.feedback
        );
    });
    let saved = cx
        .update(|_, cx| Host::settings(cx))
        .await
        .expect("Read back settings");
    assert_eq!(saved.max_local_agents, 3);
    assert_eq!(saved.permission(Action::DeleteFile), Permission::Deny);
    assert!(saved.models.contains_key(&Kind::HeavyWork));
    let price = saved.api_prices.first().expect("Comparison price");
    assert_eq!(
        (
            price.input,
            price.output,
            price.cache_read,
            price.cache_write
        ),
        (2_500_000, 8_000_000, 250_000, 3_000_000)
    );
}

#[test]
fn rates_round_trip_without_floating_point_or_negative_values() -> Result<()> {
    for rate in [0, 1, 200_000, 2_000_000, 8_000_000, u32::MAX] {
        assert_eq!(amount(&display(rate))?, rate);
    }
    for invalid in ["", "-1", "3,2", "1.2222222", "5000", "NaN", "1e2", "$$1"] {
        assert!(amount(invalid).is_err());
    }
    Ok(())
}
