//! Opt-in Windows test. Exercise the real panels with local pointer events,
//! no device discovery, global input, application service or network.
use super::*;
use crate::sidebar_file_tree::view::Kind;
use egui::{Id, ViewportCommand as Cmd};
use std::{fs, path::PathBuf, time::Instant};
use winit::platform::windows::EventLoopBuilderExtWindows;

const LONG: &str = "SCP/Bench/CH1/waveform_CH1_CH2_CH3_20261213_190905.TXT";
const SCENES: [(&str, Kind, f32, bool); 4] = [
    ("serial-200-dark", Kind::Serial, 200., false),
    ("wave-200-dark", Kind::Waveform, 200., false),
    ("serial-256-light", Kind::Serial, 256., true),
    ("wave-256-light", Kind::Waveform, 256., true),
];
type Hit = (Rect, bool, bool, f32, String);
struct Capture {
    serial: SerialToolPanel,
    wave: WaveformAnalysisPanel,
    out: PathBuf,
    root: PathBuf,
    scene: usize,
    step: usize,
    pointer: Option<(Pos2, bool)>,
    steady: usize,
    sent: bool,
    start: Instant,
}
impl eframe::App for Capture {
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        raw.events
            .retain(|e| matches!(e, egui::Event::Screenshot { .. }));
        raw.dropped_files.clear();
        if let Some((pos, pressed)) = self.pointer.take() {
            raw.events.push(egui::Event::PointerMoved(pos));
            raw.events.push(egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            });
            if pressed {
                self.pointer = Some((pos, false));
            }
        } else {
            raw.events.push(egui::Event::PointerGone);
        }
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.scene == SCENES.len() || self.start.elapsed().as_secs() > 45 {
            ctx.send_viewport_cmd(Cmd::Close);
            return;
        }
        let (name, kind, width, light) = SCENES[self.scene];
        let serial = matches!(kind, Kind::Serial);
        let key = if serial {
            "serial_tool"
        } else {
            "waveform_analysis"
        };
        let path = if serial {
            "SCP/Normal.txt"
        } else {
            "SCP/Normal.isf"
        };
        let t = ui_theme::apply_theme(ctx, light);
        egui::CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(t.canvas_bg)
                    .inner_margin(if serial { 4 } else { 2 }),
            )
            .show(ctx, |ui| {
                let id = ui.make_persistent_id(("tool_sidebar_width", key));
                ctx.data_mut(|d| d.insert_temp(id, width));
                if serial {
                    self.serial.drain_events(true);
                    self.serial.ui(ui, Lang::Zh, &t);
                } else {
                    self.wave.ui(ui, Lang::Zh, &t);
                }
            });
        ctx.request_repaint();
        let hit = |rel: &str| {
            ctx.data(|d| d.get_temp::<Hit>(Id::new(("tree-hit", kind, self.root.join(rel)))))
        };
        if self.pointer.is_some() {
            return;
        }
        if self.scene < 2 && self.step < 4 {
            let target = ["SCP", "SCP/Bench", "SCP/Bench/CH1", path][self.step];
            let Some((rect, selected, open, _, _)) = hit(target) else {
                return;
            };
            // Wait for the lazy listing before targeting a sibling whose y
            // coordinate moves as the descendants arrive.
            if self.step == 3 && hit(LONG).is_none() {
                return;
            }
            if selected || open {
                return;
            }
            self.steady += 1;
            if self.steady < 3 {
                return;
            }
            self.steady = 0;
            let pos = egui::pos2(rect.right() - 3., rect.center().y);
            println!("{name} click {target} at {pos:?} row={rect:?}");
            self.pointer = Some((pos, true));
            self.step += 1;
            return;
        }
        let Some((row, true, _, _, _)) = hit(path) else {
            return;
        };
        let Some((_, _, _, _, long)) = hit(LONG) else {
            return;
        };
        self.steady += 1;
        if self.steady < 10 {
            return;
        }
        if !self.sent {
            self.sent = true;
            ctx.send_viewport_cmd(Cmd::Screenshot(Default::default()));
            return;
        }
        let snap = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = snap {
            let [panel, title, edit, browse, refresh] = ctx
                .data(|d| d.get_temp::<[Rect; 5]>(Id::new(("tree-header", kind))))
                .unwrap();
            // egui 0.31 TextEdit::show returns the text rectangle. Include
            // singleline_sized's 6 x 4 margin for comparison to painted edges.
            let edit = edit.expand2(egui::vec2(6., 4.));
            let ppp = ctx.pixels_per_point();
            let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            let buffer =
                image::RgbaImage::from_raw(img.width() as u32, img.height() as u32, bytes).unwrap();
            buffer.save(self.out.join(format!("{name}.png"))).unwrap();
            let px = |v: f32| (v * ppp).round() as u32;
            let crop = image::imageops::crop_imm(
                &buffer,
                px(panel.left()),
                px(panel.top()),
                px(width),
                px(408.),
            );
            crop.to_image()
                .save(self.out.join(format!("tree-{name}.png")))
                .unwrap();
            println!("{name} ppp={ppp} panel={panel:?} title={title:?} edit={edit:?} browse={browse:?} refresh={refresh:?} selected={row:?} suffix={long}");
            for (i, p) in ["SCP", "SCP/Bench", "SCP/Bench/CH1", LONG]
                .iter()
                .enumerate()
            {
                let (r, _, open, x, label) = hit(p).unwrap();
                println!(
                    "{name} {p} label={label} x_offset={} row={r:?} open={open}",
                    x - panel.left()
                );
                assert!((x - panel.left() - 41. - i as f32 * 14.).abs() < 0.7);
                assert!((r.height() - 24.).abs() < 0.7);
                assert!(i == 3 || open);
            }
            assert!(long.ends_with("190905.TXT"));
            assert!(
                !hit(if serial {
                    "SCP/Bench/Normal.txt"
                } else {
                    "SCP/Bench/Normal.isf"
                })
                .unwrap()
                .1
            );
            assert!((row.width() - width + 16.).abs() < 0.7);
            assert!((edit.left() - row.left()).abs() < 0.7);
            assert!((edit.right() - row.right()).abs() < 0.7);
            assert!((edit.height() - browse.height()).abs() < 0.7);
            assert!((browse.top() - refresh.top()).abs() < 0.7);
            self.scene += 1;
            self.step = 0;
            self.sent = false;
            self.steady = 0;
        }
    }
}

#[test]
#[ignore = "requires a new WIPARSE_TREE_AUDIT path and isolated project and config"]
fn native_tree_parity() {
    let out = PathBuf::from(std::env::var_os("WIPARSE_TREE_AUDIT").unwrap());
    assert!(out.is_absolute());
    assert_eq!(wiparse_core::paths::app_root(), out);
    assert_eq!(wiparse_core::paths::config_file(), out.join("config.json"));
    fs::create_dir(&out).unwrap();
    let root = out.join("Samples");
    fs::create_dir_all(root.join("SCP/Bench/CH1")).unwrap();
    fs::create_dir_all(root.join("USB PD")).unwrap();
    for p in [
        LONG,
        "SCP/Bench/CH1/实时报文_20261213_190842.txt",
        "SCP/Bench/Normal.txt",
        "SCP/Normal.txt",
        "SCP/实测数据_20261213_201552.txt",
        "USB PD/Normal.txt",
    ] {
        fs::write(root.join(p), "Time(s),CH1(V)\n0,0\n0.001,1\n0.002,2\n").unwrap();
    }
    for p in ["SCP/Normal.isf", "SCP/Bench/Normal.isf"] {
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/ddsss_vctx.isf"),
            root.join(p),
        )
        .unwrap();
    }
    let mut cfg = AppConfig::default();
    cfg.log_monitor.save_live_to_disk = false;
    cfg.log_monitor.open_log_files.clear();
    cfg.log_monitor.log_browser_dir = "Samples".into();
    cfg.apps.instruments.waveform_browser_dir = "Samples".into();
    cfg.update.enabled = false;
    cfg.apps.test_tool.marketplace.enabled = false;
    save_config(&cfg).unwrap();
    let dest = out.clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100., 740.])
            .with_active(false),
        persist_window: false,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "WiParse Directory Audit",
        options,
        Box::new(move |cc| {
            crate::fonts::install_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(Capture {
                serial: SerialToolPanel::new(&cfg, Lang::Zh),
                wave: WaveformAnalysisPanel::new(&cfg),
                root,
                out: dest,
                scene: 0,
                step: 0,
                pointer: None,
                steady: 0,
                sent: false,
                start: Instant::now(),
            }))
        }),
    )
    .unwrap();
    for theme in ["200-dark", "256-light"] {
        let read = |tool: &str| {
            image::open(out.join(format!("tree-{tool}-{theme}.png")))
                .unwrap()
                .into_rgba8()
        };
        let a = read("serial");
        let b = read("wave");
        assert_eq!(a.dimensions(), b.dimensions());
        let mut pair = image::RgbaImage::new(2 * a.width() + 4, a.height());
        image::imageops::replace(&mut pair, &a, 0, 0);
        image::imageops::replace(&mut pair, &b, i64::from(a.width()) + 4, 0);
        pair.save(out.join(format!("pair-{theme}.png"))).unwrap();
    }
}
