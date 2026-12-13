use super::*;
fn wave() -> WaveformAnalysisPanel {
    let tmp = tempfile::tempdir().unwrap();
    let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
    for ch in 1..=2 {
        let path = tmp.path().join(format!("bench-{ch}.csv"));
        let mut csv = format!("Time(s),CH{ch}(V)\n");
        for i in 0..1800 {
            csv.push_str(&format!(
                "{},{}\n",
                i as f64 / 10000.,
                (i as f64 * 0.02).sin() * 1.5
            ));
        }
        std::fs::write(&path, csv).unwrap();
        panel.test_load_wave_without_persisting(&path).unwrap();
    }
    panel
}

#[test]
fn ten_major_divisions_share_native_scale_at_every_height() {
    let mut panel = wave();
    let w = &mut panel.waves[1];
    for (lo, hi, scale, offset) in [
        (-2.5, 2.5, 1., 0.),
        (-1.4, 2.35, 4., -0.31),
        (1.1, 1.125, 0.5, 1.111),
    ] {
        w.y_scale = scale;
        w.y_offset = offset;
        let marks = vertical_marks((lo, hi));
        assert_eq!(marks.len(), 11);
        let per = (hi - lo) / 10. / scale;
        assert_eq!(
            format_channel_div(w, hi - lo),
            format!("{}/div", format_eng(per, "V"))
        );
        assert_eq!(
            compact_div(w, hi - lo),
            format!("{}/div", format_axis_tick(per, "V", per * 10.))
        );
        for height in [152., 480., 840.] {
            for pair in marks.windows(2) {
                let diff = plot_y_to_native(pair[1].value, scale, offset)
                    - plot_y_to_native(pair[0].value, scale, offset);
                assert!((diff - per).abs() < 1e-12);
                assert!((diff * scale * height / (hi - lo) - height / 10.).abs() < 1e-8);
            }
        }
    }
    assert!(ticks((0., 1.), 0.).is_empty());
    assert!(ticks((0., 1.), 1e-80).len() <= 512);
}

#[test]
fn visibility_and_focus_keep_readouts_on_the_visible_source() {
    let mut panel = wave();
    panel.x1 = Some(0.1);
    let before = panel.last_x_range;
    panel.workspace.inspector = Some(Inspector::Protocol);
    panel.workspace.focus = true;
    assert_eq!(panel.workspace.panes(1440., true), (false, None));
    panel.workspace.focus = false;
    assert_eq!(
        panel.workspace.panes(1440., true),
        (true, Some(Inspector::Protocol))
    );
    panel.workspace.prefer_files = false;
    assert_eq!(
        panel.workspace.panes(700., true),
        (false, Some(Inspector::Protocol))
    );
    panel.toggle_wave(1);
    assert_eq!(panel.selected, Some(0));
    assert_eq!(panel.y_measure_wave_index(), Some(0));
    panel.toggle_wave(0);
    assert_eq!(panel.y_measure_wave_index(), None);
    panel.toggle_wave(1);
    assert_eq!(panel.selected, Some(1));
    assert_eq!(panel.x1, Some(0.1));
    assert_eq!(before, panel.last_x_range);
}

#[test]
fn workspace_real_plot_width_and_pointer_focus_restore() {
    let mut panel = wave();
    for width in [1100., 1440., 1920.] {
        let ctx = egui::Context::default();
        crate::fonts::install_cjk_fonts(&ctx);
        let tokens = ui_theme::apply_theme(&ctx, false);
        let mut frame = |events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 720.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(Frame::NONE.inner_margin(2))
                        .show(ctx, |ui| panel.ui(ui, Lang::En, &tokens));
                },
            );
            ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("wave-layout-plot-rect")))
                .unwrap()
        };
        let pos = pos2(width - 44., 22.);
        let click = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        for _ in 0..3 {
            frame(vec![]);
        }
        let normal = frame(click(true));
        frame(click(false));
        let focus = frame(vec![]);
        frame(click(true));
        frame(click(false));
        let restored = frame(vec![]);
        println!("width {width} normal {normal:?} focus {focus:?} restored {restored:?}");
        assert!(normal.width() / width >= if width >= 1440. { 0.70 } else { 0.65 });
        assert!(focus.width() > normal.width() + 160.);
        if width >= 1440. {
            assert!(focus.width() / width >= 0.85);
        }
        assert!((normal.width() - restored.width()).abs() < 1.);
    }
}

#[test]
fn ground_rows_pick_the_drawn_channel_for_click_wheel_and_drag() {
    let mut panel = wave();
    let rail = Rect::from_min_size(pos2(0., 0.), vec2(60., 300.));
    let ctx = egui::Context::default();
    let tokens = ui_theme::apply_theme(&ctx, false);
    let frame = |panel: &mut WaveformAnalysisPanel, events: Vec<egui::Event>| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rail),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        panel.channel_offset_axes(ui, &tokens, Lang::En, -2.5, 2.5);
                    });
            },
        );
    };
    for offset in [0., 0.03, -0.03, 2.5, -2.5, 4., -4.] {
        panel.waves[0].y_offset = offset;
        panel.waves[1].y_offset = offset + 0.01;
        let rows = ground_handles(&panel.waves, panel.selected, -2.5, 5., rail);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].hit.intersects(rows[1].hit));
        for h in &rows {
            assert!(rail.contains_rect(h.hit));
            assert_eq!(
                h.ground,
                channel_gnd_screen_y(panel.waves[h.index].y_offset, -2.5, 5., rail).0
            );
        }
    }
    for w in &mut panel.waves {
        w.y_offset = 0.;
        w.y_scale = 1.;
    }
    let rows = ground_handles(&panel.waves, panel.selected, -2.5, 5., rail);
    let p = |i: usize| pos2(14., rows[i].y);
    let click = |i, pressed| {
        vec![
            egui::Event::PointerMoved(p(i)),
            egui::Event::PointerButton {
                pos: p(i),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    frame(&mut panel, vec![]);
    frame(&mut panel, click(0, true));
    frame(&mut panel, click(0, false));
    assert_eq!(panel.selected, Some(0));
    frame(
        &mut panel,
        vec![
            egui::Event::PointerMoved(p(1)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 30.),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    assert_eq!(panel.selected, Some(1));
    assert_eq!(panel.waves[0].y_scale, 1.);
    assert!(panel.waves[1].y_scale > 1.);
    frame(&mut panel, click(0, true));
    frame(&mut panel, vec![egui::Event::PointerMoved(p(1))]);
    assert_eq!(panel.dragging_channel_offset, Some(0));
    assert_ne!(panel.waves[0].y_offset, 0.);
    assert_eq!(panel.waves[1].y_offset, 0.);
    panel.toggle_wave(0);
    assert_eq!(panel.dragging_channel_offset, None);
    let rows = ground_handles(&panel.waves, panel.selected, -2.5, 5., rail);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].index, 1);
    assert_eq!(rows[0].y, rail.center().y);
    assert_eq!(short_channel_label("温度探头一号"), "温度探头一…");
}

#[test]
fn embedded_report_waveform_keeps_the_plot_inside_its_host() {
    let mut panel = wave();
    let ctx = egui::Context::default();
    let tokens = ui_theme::apply_theme(&ctx, false);
    for width in [640., 980.] {
        let host = Rect::from_min_size(pos2(0., 0.), vec2(width, 540.));
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(host),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(Frame::NONE)
                        .show(ctx, |ui| panel.ui_embedded(ui, Lang::En, &tokens));
                },
            );
        }
        let plot = ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::new("wave-layout-plot-rect")))
            .unwrap();
        assert!(host.contains_rect(plot) && plot.width() > width * 0.6 && plot.height() > 160.);
    }
}
