use super::*;

#[test]
fn actions_fit_narrow_cards_and_preserve_enabled_state() {
    for lang in [Lang::Zh, Lang::En] {
        for width in [120., 150., 174., 220., 320.] {
            let ctx = egui::Context::default();
            crate::fonts::install_cjk_fonts(&ctx);
            let t = ui_theme::apply_theme(&ctx, false);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(width);
                    let left = ui.cursor().left();
                    let (a, b) = action_pair(
                        ui,
                        &t,
                        width,
                        &tr(lang, "btn.browse_dir"),
                        &tr(lang, "btn.open_log"),
                        false,
                    );
                    for response in [&a, &b] {
                        assert!(response.rect.left() >= left - 0.1);
                        assert!(
                            response.rect.right() <= left + width + 0.1,
                            "{lang:?} {width}: {:?}",
                            response.rect
                        );
                        assert!((response.rect.height() - ui_theme::CTRL_H).abs() < 0.1);
                    }
                    assert!(a.enabled());
                    assert!(!b.enabled());
                    if width <= 174. {
                        assert!(b.rect.top() >= a.rect.bottom());
                        assert_eq!(a.rect.width(), b.rect.width());
                    } else if width == 320. {
                        assert_eq!(a.rect.top(), b.rect.top());
                    }
                });
            });
        }
    }
}

#[test]
fn serial_sidebar_expanded_recording_controls_stay_inside_cards() {
    for lang in [Lang::Zh, Lang::En] {
        for width in [200., 240., 320.] {
            for light in [false, true] {
                let ctx = egui::Context::default();
                crate::fonts::install_cjk_fonts(&ctx);
                let t = ui_theme::apply_theme(&ctx, light);
                let mut config = AppConfig::default();
                config.log_monitor.save_live_to_disk = false;
                config.log_monitor.open_log_files.clear();
                let mut panel = SerialToolPanel::new(&config, lang);
                panel.recording_settings_open = true;
                panel.browser_dir.clear();
                let size = egui::vec2(1000., 1000.);
                let mut out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let id = ui.make_persistent_id(("tool_sidebar_width", "serial_tool"));
                            ui.ctx().data_mut(|d| d.insert_temp(id, width));
                            panel.ui(ui, lang, &t);
                        });
                    },
                );
                let mut count = 0;
                for shape in &out.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        if ["btn.refresh_browser", "btn.clear", "btn.new"]
                            .iter()
                            .any(|key| text.galley.text() == tr(lang, key))
                            || text.galley.text() == if lang == Lang::Zh { "选择保存目录" } else { "Choose save folder" }
                        {
                            count += 1;
                            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                            assert!(
                                rect.right() <= shape.clip_rect.right() + 0.5,
                                "{lang:?} {width}: {} {rect:?} {:?}",
                                text.galley.text(),
                                shape.clip_rect
                            );
                            assert!(
                                rect.right() <= width + 8.,
                                "Control expanded sidebar: {rect:?}"
                            );
                        }
                    }
                }
                assert_eq!(count, 4);
                if lang == Lang::Zh && width == 200. {
                    out.textures_delta
                        .set
                        .retain(|(id, _)| *id != egui::TextureId::Managed(0));
                    out.textures_delta.set.push((
                        egui::TextureId::Managed(0),
                        egui::epaint::ImageDelta::full(
                            ctx.fonts(|f| f.image()),
                            egui::TextureOptions::LINEAR,
                        ),
                    ));
                    crate::ui_audit::export_frame(
                        &ctx,
                        out,
                        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                            .join("../../tmp/serial-sidebar-fit-ui"),
                        if light {
                            "sidebar-200-light"
                        } else {
                            "sidebar-200-dark"
                        },
                        size,
                    );
                }
            }
        }
    }
}

#[test]
fn compact_serial_toolbar_keeps_file_and_ai_actions_beside_the_tabs() {
    for lang in [Lang::Zh, Lang::En] {
        for (width, light, with_ai) in [(1100., false, true), (1440., true, false)] {
            let ctx = egui::Context::default();
            crate::fonts::install_cjk_fonts(&ctx);
            let t = ui_theme::apply_theme(&ctx, light);
            let mut cfg = AppConfig::default();
            cfg.log_monitor.save_live_to_disk = false;
            cfg.log_monitor.open_log_files.clear();
            let mut panel = SerialToolPanel::new(&cfg, lang);
            panel.ai_chat.open = with_ai;
            panel.tabs[0].append_lines(vec!["VIN=9000 mV".to_owned()], true);
            for i in 1..=8 {
                panel.tabs.push(LogTabPage::file_tab_empty(format!("capture-{i}-long-name.log")));
            }
            let size = egui::vec2(width, 720.);
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| panel.ui(ui, lang, &t));
            });
            let bounds = |label: &str| {
                output.shapes.iter().find_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else {return None};
                    if text.galley.text() != label {return None}
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    assert!(shape.clip_rect.expand(1.).contains_rect(rect), "{label} {rect:?}");
                    Some(rect)
                }).unwrap_or_else(|| panic!("missing {label}"))
            };
            let open = bounds(if lang==Lang::Zh { "打开文件" } else { "Open file" });
            let ai = bounds(if lang==Lang::Zh { "AI 窗口" } else { "AI window" });
            let jump = bounds(&tr(lang,"log.goto"));
            assert!(open.right() < ai.left());
            assert!((open.center().y - ai.center().y).abs() < 1.0);
            assert!(jump.top() > open.bottom());
            assert!(jump.bottom() < 110., "toolbar too tall at {width}");
            let refresh = bounds("⟳");
            let start = bounds(if lang == Lang::Zh { "开始采集" } else { "Start capture" });
            let new = bounds(&tr(lang, "btn.new"));
            let clear = bounds(&tr(lang, "btn.clear"));
            assert!((new.center().y-clear.center().y).abs()<1.);
            assert!((start.center().x - (new.center().x + clear.center().x) / 2.).abs() < 1.);
            assert!((refresh.center().x - start.center().x - 86.).abs() < 1.5);
            assert!(bounds(&tr(lang, "log.browser_dir")).top() - new.bottom() < 61.);
        }
    }
}
