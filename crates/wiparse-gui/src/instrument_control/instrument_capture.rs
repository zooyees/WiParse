//! Offline native panel replay. All input except readback screenshots is discarded.
use super::*;
use egui::ViewportCommand as Cmd;
use winit::platform::windows::EventLoopBuilderExtWindows;
const SCENES: &[&str] = &[
    "same-model",
    "selected-narrow",
    "connected",
    "overview",
    "source",
    "history",
];
struct Replay {
    panel: InstrumentControlPanel,
    idx: usize,
    frame: usize,
    out: PathBuf,
    start: Instant,
}
impl eframe::App for Replay {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        raw.events
            .retain(|e| matches!(e, egui::Event::Screenshot { .. }));
        raw.dropped_files.clear();
        let key = match (self.idx, self.frame) {
            (1, 8 | 9) => egui::Id::new(("audit.target", 1usize)),
            (2, 8 | 9) => egui::Id::new("audit.connect"),
            (5, 8 | 9) => egui::Id::new("audit.history"),
            _ => return,
        };
        let Some(rect) = ctx.data(|d| d.get_temp::<Rect>(key)) else {
            return;
        };
        let pos = rect.center();
        println!(
            "scene {} pointer {pos:?} pressed={}",
            self.idx,
            self.frame == 8
        );
        raw.events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: self.frame == 8,
                modifiers: Default::default(),
            },
        ]);
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.idx == SCENES.len() || self.start.elapsed() > Duration::from_secs(40) {
            ctx.send_viewport_cmd(Cmd::Close);
            return;
        }
        let p = &mut self.panel;
        let light = matches!(self.idx, 1 | 3 | 5);
        let t = theme::apply_theme(ctx, light);
        let lang = if matches!(self.idx, 1 | 2 | 5) {
            Lang::En
        } else {
            Lang::Zh
        };
        if self.frame == 0 {
            ctx.send_viewport_cmd(Cmd::InnerSize(if self.idx == 1 {
                egui::vec2(660., 580.)
            } else {
                egui::vec2(1100., 720.)
            }));
            match self.idx {
                0 => {
                    let mut list = vec![];
                    for r in ["DEMO::SCOPE-A", "DEMO::SCOPE-B"] {
                        list.push(upgrade_tests::fixture(
                            r,
                            Some(InstrumentKind::Oscilloscope),
                        ));
                    }
                    let mut failed = upgrade_tests::fixture("DEMO::UNKNOWN", None);
                    failed.identity = None;
                    failed.probe_error = Some("SIM · IDN timeout".into());
                    list.push(failed);
                    p.apply_discovered_resources(list);
                }
                3 => {
                    p.begin_connect_demo(InstrumentKind::DcSource, lang);
                    p.select_overview();
                }
                4 => p.select_kind(InstrumentKind::DcSource),
                5 => {
                    p.try_job(Job::Disconnect(2)).unwrap();
                    p.select_overview();
                }
                _ => {}
            }
        }
        p.pump(ctx);
        if self.idx == 3
            && p.devices.len() == 2
            && p.samples.count(2) == 0
            && !p.measurement_pending.contains(&2)
        {
            assert!(p.api_measure(&serde_json::json!({"device_id":2})).ok);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            p.ui(ui, lang, &t);
        });
        self.frame += 1;
        if self.frame == 30 {
            println!(
                "{} devices={} selected={:?} target={} rows={} status={}",
                SCENES[self.idx],
                p.devices.len(),
                p.selected_id,
                p.resource_inputs[0],
                p.samples.count(2),
                p.status
            );
            match self.idx {
                1 => assert_eq!(p.resource_inputs[0], "DEMO::SCOPE-B"),
                2 => {
                    assert_eq!(p.selected_id, Some(1));
                    assert_eq!(p.admission.aliases[&1], "DEMO::SCOPE-B");
                    assert_eq!(p.devices[0].resource, "DEMO::SCOPE-B");
                }
                3 | 4 => assert!(p.samples.count(2) > 0),
                5 => {
                    assert!(p.devices.len() == 1 && p.samples.count(2) > 0);
                    let enabled =
                        ctx.data(|d| d.get_temp::<u64>(egui::Id::new("audit.exportable")));
                    assert_eq!(enabled, Some(2));
                    println!("history CSV enabled for session {enabled:?}");
                }
                _ => {}
            }
            ctx.send_viewport_cmd(Cmd::Screenshot(Default::default()));
        }
        if let Some(img) = ctx.input(|i| {
            i.events.iter().find_map(|e| {
                if let egui::Event::Screenshot { image, .. } = e {
                    Some(image.clone())
                } else {
                    None
                }
            })
        }) {
            let rgba: Vec<_> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
            image::save_buffer(
                self.out.join(format!("{}.png", SCENES[self.idx])),
                &rgba,
                img.width() as u32,
                img.height() as u32,
                image::ColorType::Rgba8,
            )
            .unwrap();
            println!("size {}x{}", img.width(), img.height());
            self.idx += 1;
            self.frame = 0;
        }
        ctx.request_repaint();
    }
}
#[test]
#[ignore = "isolated Windows native replay"]
fn native_instrument_upgrade() {
    let out = PathBuf::from(std::env::var_os("WIPARSE_INSTRUMENT_AUDIT").unwrap());
    std::fs::create_dir(&out).unwrap();
    let dest = out.clone();
    eframe::run_native(
        "WiParse · Instruments · SIM",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1100., 720.])
                .with_active(false),
            persist_window: false,
            event_loop_builder: Some(Box::new(|b| {
                b.with_any_thread(true);
            })),
            ..Default::default()
        },
        Box::new(move |cc| {
            crate::fonts::install_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(Replay {
                panel: InstrumentControlPanel::new(&AppConfig::default()),
                idx: 0,
                frame: 0,
                out: dest,
                start: Instant::now(),
            }))
        }),
    )
    .unwrap();
    for name in SCENES {
        assert!(out.join(format!("{name}.png")).is_file());
    }
}
