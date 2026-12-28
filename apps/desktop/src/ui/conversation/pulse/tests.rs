use super::*;
use egui::{Context, Pos2, RawInput, Rect, Shape, vec2};

#[test]
fn counters_never_confuse_unreported_cache_with_a_real_zero_or_an_estimated_total() {
    let mut m = TurnMetrics::default();
    m.composition = ContextParts { question: 17, sources: 19, ..Default::default() };
    let pending = Reading::new(None, Some(m.composition));
    assert_eq!((pending.used, pending.capacity, pending.estimated), (Some(36), None, true));
    assert!(!pending.summary().contains('%'));
    m.input = Some(200);
    m.output = Some(19);
    m.context_window = Some(1000);
    let reply = Reading::new(Some(&m), None);
    assert_eq!((reply.used, reply.capacity, reply.estimated), (Some(219), Some(1000), true));
    assert_eq!(cache_label(&m), None);
    m.context_used = Some(180);
    m.cache_read = Some(0);
    let native = Reading::new(Some(&m), None);
    assert!(!native.estimated && native.summary().contains("18%"));
    assert!(cache_label(&m).unwrap().contains("0.0%"));
    m.cache_read = Some(160);
    assert!(cache_label(&m).unwrap().contains("80.0%"));
    m.cache_read = Some(650);
    assert!(cache_label(&m).is_none());
    m.input = Some(u64::MAX);
    m.context_used = None;
    assert_eq!(Reading::new(Some(&m), None).used, None);
}

#[test]
fn an_old_rate_window_is_not_displayed_as_live_remaining_credit() {
    let m = RateWindow {
        unit: LimitUnit::Percent,
        limit: 100,
        remaining: 34,
        minutes: Some(300),
        resets_at: Some(100),
    };
    assert!(window_text(&m, 99).contains("34%"));
    assert!(!window_text(&m, 100).contains("34%"));
    assert!(window_text(&m, 100).contains(tr!("Expired", "已过期")));
    assert_eq!(allowance_label(None, 50), tr!("Usage", "额度"));
    assert!(
        !window_text(
            &RateWindow {
                unit: LimitUnit::Tokens,
                limit: 2000,
                remaining: 19,
                resets_at: None,
                minutes: None
            },
            50
        )
        .contains('%')
    );
}

#[test]
fn quota_without_a_reset_time_reads_as_last_read_and_missing_never_reads_as_zero() {
    let mut m = TurnMetrics::default();
    assert_eq!(allowance_label(Some(&m), 50), tr!("Usage", "额度"));
    assert!(!allowance_label(Some(&m), 50).contains('0'));
    m.set_plan("pro");
    assert_eq!(allowance_label(Some(&m), 50), "pro");
    // A reported zero is a real zero, but without a reset time it is not live.
    m.limits.push(RateWindow {
        unit: LimitUnit::Percent,
        limit: 100,
        remaining: 0,
        minutes: None,
        resets_at: None,
    });
    let label = allowance_label(Some(&m), 50);
    assert!(
        label.contains("pro") && label.contains(tr!("last read", "上次读取")) && label.contains("0%"),
        "{label}"
    );
    let text = window_text(&m.limits[0], 50);
    assert!(text.contains(tr!("Last read", "上次读取")) && text.contains("0%"), "{text}");
    // A window that resets in the future is live and wins without the marker.
    m.limits.push(RateWindow {
        unit: LimitUnit::Percent,
        limit: 100,
        remaining: 34,
        minutes: Some(300),
        resets_at: Some(1_000),
    });
    let label = allowance_label(Some(&m), 50);
    assert!(label.contains("34%") && !label.contains(tr!("last read", "上次读取")), "{label}");
}

#[test]
fn context_breakdown_is_bounded_visible_and_contains_no_source_or_account_payload() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut metrics = TurnMetrics::default();
    metrics.input = Some(384);
    metrics.output = Some(32);
    metrics.context_used = Some(416);
    metrics.context_window = Some(2048);
    metrics.composition = ContextParts {
        system: 34,
        guidance: 13,
        question: 20,
        sources: 201,
        history_user: 44,
        history_assistant: 72,
        other: 0,
    };
    let reading = Reading::new(Some(&metrics), None);
    for width in [306., 505.] {
        let mut texts = String::new();
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 900.))),
                ..Default::default()
            },
            |ui| {
                context_details(ui, &reading);
            },
        );
        for clipped in &output.shapes {
            if let Shape::Text(text) = &clipped.shape {
                texts.push_str(text.galley.text());
                let bounds = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                assert!(bounds.right() <= width + 1., "{:?}: {}", bounds, text.galley.text());
            }
        }
        output.drop_without_applying_deltas();
        assert!(texts.contains("416") && texts.contains("2,048"));
        assert!(
            texts.contains(tr!("Source material", "参考资料"))
                && texts.contains(tr!("Earlier replies", "历史回复"))
        );
    }
}

#[tokio::test]
async fn compact_status_keeps_usage_and_activity_reachable_and_fits_the_frame() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-pulse-").tempdir()?;
    let mut desk = Desk::new(rd_store::Store::open(temp.path())?, tokio::runtime::Handle::current())?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut crew = Crew::default();
    let mut m = TurnMetrics::default();
    m.set_reported("test-model-1");
    m.input = Some(292);
    m.output = Some(40);
    m.elapsed_ms = Some(1000);
    m.cache_read = Some(73);
    m.context_window = Some(8192);
    m.set_plan("pro");
    m.limits.push(RateWindow {
        unit: LimitUnit::Percent,
        remaining: 35,
        limit: 100,
        minutes: Some(10080),
        resets_at: None,
    });
    let key = TaskId::new();
    let folders = vec![("folder".into(), "feature/narrow-native-composer".into())];
    for w in [360., 645., 1380.] {
        let mut labels = String::new();
        let response = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, 420.))),
                ..Default::default()
            },
            |ui| {
                let data = Status {
                    key,
                    label: "Cloud · very-long-route-model-name-and-version".into(),
                    phase: Phase::Completed,
                    metrics: Some(&m),
                    preview: None,
                    started: None,
                    turns: 3,
                    sources: 2,
                    background: 1,
                };
                show(ui, &mut desk, data, &mut crew, &folders);
            },
        );
        for clipped in &response.shapes {
            if let Shape::Text(text) = &clipped.shape {
                labels.push_str(text.galley.text());
                let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                assert!(
                    rect.right() <= w + 2. && rect.bottom() <= 53.,
                    "{w} {rect:?} {}",
                    text.galley.text()
                );
            }
        }
        response.drop_without_applying_deltas();
        assert!(labels.contains("4%") && labels.contains("test-model"), "{labels}");
        if w > 1200. {
            assert!(
                labels.contains("40.0 tok/s") && labels.contains("25.0%") && labels.contains("35%"),
                "{labels}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn idle_footer_without_a_measured_request_repeats_no_setup_prompt_or_empty_counters() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-pulse-idle-").tempdir()?;
    let mut desk = Desk::new(rd_store::Store::open(temp.path())?, tokio::runtime::Handle::current())?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut crew = Crew::default();
    for w in [360., 720., 1380.] {
        let mut labels = String::new();
        let response = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, 420.))),
                ..Default::default()
            },
            |ui| {
                let data = Status {
                    key: TaskId::new(),
                    label: "".into(),
                    phase: Phase::Idle,
                    metrics: None,
                    preview: None,
                    started: None,
                    turns: 0,
                    sources: 0,
                    background: 0,
                };
                show(ui, &mut desk, data, &mut crew, &[]);
            },
        );
        for clipped in &response.shapes {
            if let Shape::Text(text) = &clipped.shape {
                labels.push_str(text.galley.text());
                let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                assert!(
                    rect.right() <= w + 2. && rect.bottom() <= 53.,
                    "{w} {rect:?} {}",
                    text.galley.text()
                );
            }
        }
        response.drop_without_applying_deltas();
        assert!(labels.contains(tr!("No model", "无模型")), "{w}: {labels}");
        assert!(!labels.contains(tr!("Set model", "设置模型")), "{w}: {labels}");
        assert!(!labels.contains("tok/s"), "{w}: {labels}");
        if w >= 660. {
            assert!(!labels.contains(tr!("Usage", "额度")), "{w}: {labels}");
            assert!(!labels.contains(tr!("Context", "上下文")), "{w}: {labels}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn idle_footer_with_a_selected_route_shows_only_that_route_until_a_request_is_measured() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-pulse-idle-route-").tempdir()?;
    let mut desk = Desk::new(rd_store::Store::open(temp.path())?, tokio::runtime::Handle::current())?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut crew = Crew::default();
    let mut labels = String::new();
    let response = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1380., 420.))),
            ..Default::default()
        },
        |ui| {
            let data = Status {
                key: TaskId::new(),
                label: "Cloud · selected-route-1".into(),
                phase: Phase::Idle,
                metrics: None,
                preview: None,
                started: None,
                turns: 0,
                sources: 0,
                background: 0,
            };
            show(ui, &mut desk, data, &mut crew, &[]);
        },
    );
    for clipped in &response.shapes {
        if let Shape::Text(text) = &clipped.shape {
            labels.push_str(text.galley.text());
        }
    }
    response.drop_without_applying_deltas();
    assert!(labels.contains("selected-route-1"), "{labels}");
    assert!(!labels.contains(tr!("Set model", "设置模型")), "{labels}");
    assert!(!labels.contains("tok/s"), "{labels}");
    assert!(!labels.contains(tr!("Usage", "额度")), "{labels}");
    Ok(())
}

#[tokio::test]
async fn completed_footer_shows_counters_without_the_previous_requests_elapsed_time() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-pulse-timing-").tempdir()?;
    let mut desk = Desk::new(rd_store::Store::open(temp.path())?, tokio::runtime::Handle::current())?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut crew = Crew::default();
    let mut m = TurnMetrics::default();
    m.set_reported("test-model-1");
    m.output = Some(40);
    m.elapsed_ms = Some(1_000);
    let mut labels = String::new();
    let response = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1380., 420.))),
            ..Default::default()
        },
        |ui| {
            let data = Status {
                key: TaskId::new(),
                label: "Cloud · test-model-1".into(),
                phase: Phase::Completed,
                metrics: Some(&m),
                preview: None,
                started: Some(Instant::now()),
                turns: 1,
                sources: 0,
                background: 0,
            };
            show(ui, &mut desk, data, &mut crew, &[]);
        },
    );
    for clipped in &response.shapes {
        if let Shape::Text(text) = &clipped.shape {
            labels.push_str(text.galley.text());
        }
    }
    response.drop_without_applying_deltas();
    assert!(labels.contains("40.0 tok/s"), "{labels}");
    assert!(!labels.contains("· 0s"), "elapsed time from a finished request leaked: {labels}");
    Ok(())
}
