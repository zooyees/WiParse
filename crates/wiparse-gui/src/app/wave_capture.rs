//! Opt-in local visual regression. Uses eframe's native framebuffer, not desktop input.
use super::*;
use egui::ViewportCommand as Cmd;
use std::path::PathBuf;
use winit::platform::windows::EventLoopBuilderExtWindows;

const SCENES: &[&str] = &[
    "empty", "single", "edge", "focus", "restore", "measure", "protocol", "dark", "min", "wide",
    "multi", "flat", "uart",
];
struct Capture {
    app: WiParseApp,
    dir: PathBuf,
    out: PathBuf,
    scene: usize,
    frames: usize,
    sent: bool,
    started: std::time::Instant,
}
impl Capture {
    fn prepare(&mut self, ctx: &egui::Context, name: &str) {
        let dark = matches!(name, "dark" | "min" | "uart");
        self.app.cfg.ui.theme = if dark { "dark" } else { "light" }.into();
        self.app.lang = if dark { Lang::En } else { Lang::Zh };
        let size = match name {
            "min" => [1100., 720.],
            "wide" => [1600., 940.],
            _ => [1440., 900.],
        };
        ctx.send_viewport_cmd(Cmd::InnerSize(size.into()));
        let wave = &mut self.app.waveform;
        let lang = self.app.lang;
        wave.capture_layout(name);
        if name == "single" {
            wave.open_path(&self.dir.join("bench.csv"), lang).unwrap();
        }
        if name == "dark" {
            let _ = wave.api_close(lang);
            wave.open_path(&self.dir.join("bench.csv"), lang).unwrap();
        }
        if name == "wide" {
            wave.capture_directory(&self.dir);
        }
        if name == "multi" {
            wave.capture_directory(std::path::Path::new(""));
            wave.open_path(
                &self
                    .dir
                    .join("bench-temperature-long-name-thermocouple-calibration-B.csv"),
                lang,
            )
            .unwrap();
            let _ = wave.api_bus(&serde_json::json!({"kind":"uart","uart":0}));
        }
        if name == "flat" || name == "uart" {
            let _ = wave.api_close(lang);
            wave.open_path(&self.dir.join(format!("{name}.csv")), lang)
                .unwrap();
            let _ = wave.api_bus(&serde_json::json!({"kind":"uart","uart":0,"baud":9600.0}));
        }
    }
}
impl eframe::App for Capture {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if SCENES.get(self.scene) == Some(&"edge") {
            if let Some(r) =
                ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("wave-layout-plot-rect")))
            {
                raw.events.push(egui::Event::PointerMoved(egui::pos2(
                    r.right() - r.width() * 0.039,
                    r.center().y,
                )));
            }
        } else {
            raw.events.push(egui::Event::PointerGone);
        }
    }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.scene == SCENES.len() || self.started.elapsed().as_secs() > 85 {
            ctx.send_viewport_cmd(Cmd::Close);
            return;
        }
        let name = SCENES[self.scene];
        if self.frames == 0 {
            self.prepare(ctx, name);
        }
        self.app.update(ctx, frame);
        self.frames += 1;
        ctx.request_repaint();
        if self.frames > 8 && !self.sent && self.app.waveform.capture_ready() {
            self.sent = true;
            ctx.send_viewport_cmd(Cmd::Screenshot(Default::default()));
            return;
        }
        let snap = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = snap {
            let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            image::save_buffer(
                self.out.join(format!("{name}.png")),
                &bytes,
                img.width() as u32,
                img.height() as u32,
                image::ColorType::Rgba8,
            )
            .unwrap();
            let plot = ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("wave-layout-plot-rect")));
            let (count, error) = self.app.waveform.capture_frames();
            println!("WAVE {name} {}x{} ppp={} plot={plot:?} width={:.2}% frames={count} error={error:?}",img.width(),img.height(),ctx.pixels_per_point(),plot.map_or(0.,|r|100.*r.width()/ctx.screen_rect().width()));
            if name == "uart" {
                assert!(count > 0 && error.is_none());
            }
            if name == "flat" {
                assert!(count == 0 && error.is_some());
            }
            self.scene += 1;
            self.frames = 0;
            self.sent = false;
        }
    }
}

#[test]
#[ignore = "isolated native Windows visual audit; set WIPARSE_WAVE_AUDIT to a new directory"]
fn native_workspace_capture() {
    let out = PathBuf::from(std::env::var_os("WIPARSE_WAVE_AUDIT").unwrap());
    std::fs::create_dir(&out).unwrap();
    let dir = out.join("fixtures");
    std::fs::create_dir(&dir).unwrap();
    for (name, ch) in [
        ("bench", 1),
        ("bench-temperature-long-name-thermocouple-calibration-B", 2),
        ("flat", 1),
        ("uart", 1),
    ] {
        let mut csv = format!("Time(s),CH{ch}(V)\n");
        for i in 0..1800 {
            let t = i as f64;
            let (x, y) = match name {
                "flat" => (t / 10000., 0.),
                "uart" => {
                    let bit = (i / 12) % 14;
                    let high = match bit {
                        2 => false,
                        3..=10 => 0x55 & (1 << (bit - 3)) != 0,
                        _ => true,
                    };
                    (t / (9600. * 12.), if high { 3.3 } else { 0. })
                }
                "bench" => (t / 10000., (t * 0.02).sin() * 1.5),
                _ => (t / 10000., -0.005 * (1. + (t * 0.05).sin())),
            };
            csv.push_str(&format!("{x},{y}\n"));
        }
        std::fs::write(dir.join(format!("{name}.csv")), csv).unwrap();
    }
    let nested = dir.join("Bench").join("Scope").join("CH1");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::copy(dir.join("bench.csv"), nested.join("capture.csv")).unwrap();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440., 900.])
            .with_active(false),
        persist_window: false,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_any_thread(true);
        })),
        ..Default::default()
    };
    let dest = out.clone();
    eframe::run_native(
        "WiParse Wave UI Audit",
        options,
        Box::new(move |cc| {
            crate::fonts::install_cjk_fonts(&cc.egui_ctx);
            let mut cfg = AppConfig::default();
            cfg.update.enabled = false;
            cfg.apps.test_tool.marketplace.enabled = false;
            let mut app = WiParseApp::new_without_api_for_test(cfg);
            app.update_startup_checked = true;
            app.active = MainTab::Waveform;
            Ok(Box::new(Capture {
                app,
                out: dest,
                dir,
                scene: 0,
                frames: 0,
                sent: false,
                started: std::time::Instant::now(),
            }))
        }),
    )
    .unwrap();
    for name in SCENES {
        assert!(out.join(format!("{name}.png")).is_file(), "{name}");
    }
}
