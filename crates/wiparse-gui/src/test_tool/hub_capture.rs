//! Offline visual audit. Ignore physical input and do not dispatch lifecycle calls.
use super::*;
use egui::ViewportCommand as Cmd;
use winit::platform::windows::EventLoopBuilderExtWindows;

const SCENES: &[&str] = &[
    "ready-zh-dark",
    "scope-en-light",
    "invalid-zh-dark",
    "filter-zh-light",
    "empty-en-dark",
    "diagnostic-zh-light",
    "matrix-zh-light",
    "market-en-dark",
    "history-zh-dark",
    "narrow-en-dark",
];

fn fixture(name: &str, root: &Path) -> TestToolPanel {
    if name.starts_with("matrix") {
        let mut p = workspace::tests::matrix_capture();
        p.marketplace_enabled = false;
        return p;
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut cfg = AppConfig::default();
    let t = &mut cfg.apps.test_tool;
    t.marketplace.enabled = false;
    t.data_root = root.display().to_string();
    t.marketplace.install_dir = root.join("market").display().to_string();
    t.plugins_dir = if name.starts_with("empty") {
        root.join("empty")
    } else if name.starts_with("diagnostic") {
        let broken = root.join("scan").join("faulty");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("plugin.json"), b"{").unwrap();
        root.join("scan")
    } else {
        repo.join("test-tools/plugins")
    }
    .display()
    .to_string();
    t.cli_path = repo.join("target/debug/wiparse.exe").display().to_string();
    let mut p = TestToolPanel::new(&cfg);
    p.prepare_layout_audit();
    if !p.plugins.is_empty() {
        let id = match name.split('-').next().unwrap() {
            "scope" | "narrow" => "scope-serial-monitor",
            "invalid" => "wiparse-uart-bridge",
            _ => "example-smoke",
        };
        p.select_plugin(id.into());
        assert!(p.selected_plugin().is_some());
    }
    if name.starts_with("invalid") {
        p.param_touched.insert("baud".into());
        p.param_values.insert("baud".into(), "NaN".into());
    }
    if name.starts_with("filter") {
        p.type_filter = "no-match".into();
    }
    if name.starts_with("market") {
        p.hub_mode = HubMode::Market;
    }
    if name.starts_with("history") {
        let plugin = p.selected_plugin().unwrap().clone();
        p.bind_output(&plugin, "demo");
        p.append_log(LogKind::System, "[离线示例] 运行输出与市场操作分开显示。\n");
        p.select_plugin("wiparse-i2c-rpc".into());
    }
    p
}
struct Capture {
    panel: Option<TestToolPanel>,
    out: PathBuf,
    idx: usize,
    frames: usize,
    start: Instant,
}
impl eframe::App for Capture {
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        raw.events
            .retain(|e| matches!(e, egui::Event::Screenshot { .. }));
        raw.dropped_files.clear();
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.idx == SCENES.len() || self.start.elapsed().as_secs() > 60 {
            ctx.send_viewport_cmd(Cmd::Close);
            return;
        }
        let name = SCENES[self.idx];
        if self.frames == 0 {
            self.panel = Some(fixture(name, &self.out));
            if name.starts_with("narrow") {
                ctx.send_viewport_cmd(Cmd::InnerSize(egui::vec2(660., 580.)));
            }
        }
        let p = self.panel.as_mut().unwrap();
        let t = ui_theme::apply_theme(ctx, name.ends_with("light"));
        let lang = if name.contains("-zh-") {
            Lang::Zh
        } else {
            Lang::En
        };
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(t.canvas_bg).inner_margin(4))
            .show(ctx, |ui| p.ui(ui, lang, &t, &[]));
        assert!(p.market_job.is_none() && p.job.is_none() && p.workspace.rx.is_none());
        self.frames += 1;
        if self.frames == 8 {
            ctx.send_viewport_cmd(Cmd::Screenshot(Default::default()));
        }
        if let Some(img) = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        }) {
            let rgba: Vec<_> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
            image::save_buffer(
                self.out.join(format!("{name}.png")),
                &rgba,
                img.width() as u32,
                img.height() as u32,
                image::ColorType::Rgba8,
            )
            .unwrap();
            println!("captured {name} {} x {}", img.width(), img.height());
            self.idx += 1;
            self.frames = 0;
        }
        ctx.request_repaint();
    }
}
#[test]
#[ignore = "Opt-in Windows offline window audit"]
fn native_hub_capture() {
    let out = PathBuf::from(std::env::var_os("WIPARSE_HUB_AUDIT").unwrap());
    fs::create_dir(&out).unwrap();
    fs::create_dir(out.join("empty")).unwrap();
    let dest = out.clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100., 720.])
            .with_active(false),
        persist_window: false,
        event_loop_builder: Some(Box::new(|b| {
            b.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "WiParse Testing Hub Audit",
        options,
        Box::new(move |cc| {
            crate::fonts::install_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(Capture {
                panel: None,
                out: dest,
                idx: 0,
                frames: 0,
                start: Instant::now(),
            }))
        }),
    )
    .unwrap();
    for name in SCENES {
        assert!(out.join(format!("{name}.png")).is_file());
    }
}
