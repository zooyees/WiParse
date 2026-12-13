//! Offline visual audit. Ignore physical input and do not dispatch lifecycle calls.
use super::*;
use egui::ViewportCommand as Cmd;
use winit::platform::windows::EventLoopBuilderExtWindows;

use super::hub_tests::*;
const SCENES: &[&str] = &[
    "empty-en-dark",
    "smoke-zh-light",
    "fpga-en-dark",
    "summary-zh-light",
    "sheet-zh-light",
    "linked-zh-light",
    "returned-zh-light",
    "report-zh-light",
    "evidence-zh-dark",
    "missing-en-light",
    "paths-zh-dark",
    "ai-zh-light",
    "narrow-en-dark",
    "narrowback-en-dark",
    "narrowreturn-en-dark",
];
fn fixture(name: &str, out: &Path) -> TestReportPanel {
    let mut root = out.join(name);
    let mut q = request(&root);
    if name.starts_with("smoke") {
        root = PathBuf::from(std::env::var_os("WIPARSE_SMOKE_DATA").unwrap());
        q.root = root.clone();
        q.test = "ExampleSmoke".into();
        q.plugin = "example-smoke".into();
    } else if name.starts_with("fpga") || name.starts_with("narrowback") {
        root = PathBuf::from(std::env::var_os("WIPARSE_FPGA_DATA").unwrap());
        let f: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("fpga-ui-workspace.json")).unwrap())
                .unwrap();
        let d = &f["details"];
        let a = d["result_ref"].as_str().unwrap().to_owned();
        q.root = root.clone();
        q.test = "FpgaFirmwareTest".into();
        q.plugin = "fpga-firmware-test".into();
        q.host = None;
        q.stamp = a.split('/').nth(3).unwrap().into();
        q.reference = Some(a.clone());
        q.matrix_run = d["run_id"].as_str().unwrap().into();
        q.result_guard = Some((a, d["result_sha256"].as_str().unwrap().into()));
    } else if name.starts_with("empty") {
        fs::create_dir_all(&root).unwrap();
    } else {
        hub_tests::fixture(&root, !name.starts_with("missing"));
    }
    let mut p = TestReportPanel::new(&AppConfig::default());
    p.rebuild_index(&root, &[]);
    if !name.starts_with("empty") {
        p.follow(
            q,
            &root,
            "default",
            if name.contains("-zh-") {
                Lang::Zh
            } else {
                Lang::En
            },
        );
        if !name.starts_with("missing") {
            assert!(p.selected.is_some(), "{}", p.status);
        }
        if name.starts_with("narrow-") {
            let file = p
                .active_result()
                .unwrap()
                .markdown_reports()
                .into_iter()
                .find(|f| f.name.starts_with("第二"))
                .unwrap()
                .path
                .clone();
            p.open_markdown(file, Lang::En);
        }
        if name.starts_with("fpga") {
            assert!(!p.nav.historic);
        }
        p.nav.drawer |= name.starts_with("evidence");
    }
    p
}
struct Capture {
    panel: Option<TestReportPanel>,
    assistant: crate::ai::report::ReportAssistant,
    out: PathBuf,
    idx: usize,
    frames: usize,
    start: Instant,
}
impl eframe::App for Capture {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        raw.events
            .retain(|e| matches!(e, egui::Event::Screenshot { .. }));
        raw.dropped_files.clear();
        let Some(name) = SCENES.get(self.idx) else {
            return;
        };
        let button = if name.starts_with("paths") {
            Some("report.paths.rect")
        } else if name.starts_with("summary")
            || name.starts_with("returned")
            || name.starts_with("narrowreturn")
        {
            Some("report.back.rect")
        } else if name.starts_with("linked") {
            Some("report.link.rect")
        } else {
            None
        };
        if let Some(id) = button.filter(|_| matches!(self.frames, 3 | 4)) {
            let rect = if id == "report.link.rect" {
                let (rect, path) = ctx
                    .data(|d| d.get_temp::<(egui::Rect, PathBuf)>(egui::Id::new(id)))
                    .expect("visible result link");
                assert!(
                    path.to_string_lossy().contains("fpga_01_pll_clock"),
                    "{path:?}"
                );
                rect
            } else {
                ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(id)))
                    .unwrap()
            };
            let pos = rect.center();
            if self.frames == 3 {
                println!("click {name} {id} {pos:?}");
            }
            raw.events.push(egui::Event::PointerMoved(pos));
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: self.frames == 3,
                modifiers: egui::Modifiers::default(),
            });
        }
        if name.starts_with("ai") && self.frames < 2 {
            raw.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: self.frames == 0,
                repeat: false,
                modifiers: Default::default(),
            });
            raw.events.push(egui::Event::PointerGone);
        }
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.idx == SCENES.len() || self.start.elapsed().as_secs() > 60 {
            ctx.send_viewport_cmd(Cmd::Close);
            return;
        }
        let name = SCENES[self.idx];
        if self.frames == 0 {
            if !matches!(
                name.split('-').next().unwrap(),
                "summary" | "sheet" | "linked" | "returned" | "narrowreturn"
            ) {
                self.panel = Some(fixture(name, &self.out));
            }
            if name.starts_with("sheet") {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("report.capture.offset"), 455f32));
            }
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
        let root = p.project_root.clone().unwrap();
        if name.starts_with("ai") {
            let cfg = wiparse_core::ai::AiConfig::default();
            if self.frames == 0 {
                ctx.data_mut(|d| {
                    d.insert_temp(
                        egui::Id::new("wiparse-global-ai"),
                        wiparse_core::ai::AiService::new(cfg.clone()),
                    )
                });
            }
            self.assistant.open = true;
            p.ai_state = (true, false);
            self.assistant
                .ui(ctx, lang, &t, &cfg, &p.agent_selected_label(lang));
            assert!(!self.assistant.session.busy());
        }
        ctx.data_mut(|d| d.remove::<(egui::Rect, PathBuf)>(egui::Id::new("report.link.rect")));
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(t.canvas_bg).inner_margin(4))
            .show(ctx, |ui| {
                p.ui(ui, lang, &t, &root, &[], None, "default", 0, None)
            });
        self.frames += 1;
        if self.frames == 12 {
            println!(
                "selected {} · item {:?}",
                p.preview_title,
                p.nav.item.as_ref().map(|i| (&i.id, i.attempt))
            );
            match name.split('-').next().unwrap() {
                "linked" | "fpga" | "narrowback" => {
                    assert!(p
                        .selected
                        .as_ref()
                        .is_some_and(|x| x.ends_with("result.json")));
                    assert_eq!(p.nav.item.as_ref().unwrap().id, "fpga_01_pll_clock");
                    assert!(p
                        .return_report
                        .as_ref()
                        .is_some_and(|x| x.ends_with("summary.md")));
                }
                "summary" | "sheet" | "returned" | "narrowreturn" => {
                    assert!(p
                        .selected
                        .as_ref()
                        .is_some_and(|x| x.ends_with("summary.md")));
                    assert!(p.nav.item.is_none());
                    if name.starts_with("sheet") {
                        assert!(p
                            .image_textures
                            .values()
                            .any(|v| matches!(v, ImagePreview::Ready(_))));
                    }
                }
                _ => {}
            }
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
fn native_report_capture() {
    let out = PathBuf::from(std::env::var_os("WIPARSE_REPORT_AUDIT").unwrap());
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
        "WiParse Report Audit",
        options,
        Box::new(move |cc| {
            crate::fonts::install_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(Capture {
                panel: None,
                assistant: Default::default(),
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

#[test]
#[ignore="isolated global UI audit"]
fn global_native(){
    struct Window{data:crate::data_analysis::DataAnalysisPanel,report:TestReportPanel,calc:crate::calculator::CalculatorPanel,out:PathBuf,idx:usize,n:usize}
    impl eframe::App for Window{
        fn raw_input_hook(&mut self,_:&egui::Context,raw:&mut egui::RawInput){raw.events.retain(|e|matches!(e,egui::Event::Screenshot{..}));}
        fn update(&mut self,ctx:&egui::Context,_:&mut eframe::Frame){
            let t=crate::theme::apply_theme(ctx,self.idx==1);
            egui::CentralPanel::default().show(ctx,|ui|match self.idx{
                0=>self.data.ui(ui,Lang::Zh,&t),
                1=>{self.report.ui(ui,Lang::Zh,&t,&self.out,&[],None,"default",0,None);},
                _=>self.calc.ui(ui,Lang::Zh,&t)
            });
            self.n+=1;
            if self.n==24{ctx.send_viewport_cmd(Cmd::Screenshot(Default::default()));}
            if let Some(img)=ctx.input(|i|i.events.iter().find_map(|e|if let egui::Event::Screenshot{image,..}=e{Some(image.clone())}else{None})){
                let bytes=img.pixels.iter().flat_map(|c|c.to_array()).collect();
                let name=["data.png","report.png","stale.png"][self.idx];
                image::RgbaImage::from_raw(img.width() as u32,img.height() as u32,bytes).unwrap().save(self.out.join(name)).unwrap();
                self.idx+=1;self.n=0;
            }
            if self.idx>=3||self.n>120{ctx.send_viewport_cmd(Cmd::Close);}
            ctx.request_repaint();
        }
    }
    let out=PathBuf::from(std::env::var_os("WIPARSE_REPORT_AUDIT").unwrap());
    assert_eq!(wiparse_core::paths::app_root(),out);
    fs::create_dir(&out).unwrap();hub_tests::fixture(&out,true);
    fs::create_dir(out.join("logs")).unwrap();fs::create_dir(out.join("logs/bench")).unwrap();
    fs::write(out.join("logs/input.csv"),"VIN=5\n").unwrap();
    let mut cfg=AppConfig::default();cfg.apps.data_analysis.browser_dir="logs".into();
    let data=crate::data_analysis::DataAnalysisPanel::new(&cfg);
    let mut report=TestReportPanel::new(&cfg);report.rebuild_index(&out,&[]);report.follow(hub_tests::request(&out),&out,"default",Lang::Zh);
    let mut calc=crate::calculator::CalculatorPanel::new();calc.global_dirty();
    let dest=out.clone();
    let options=eframe::NativeOptions{viewport:egui::ViewportBuilder::default().with_inner_size([1120.,760.]).with_active(false),persist_window:false,event_loop_builder:Some(Box::new(|b|{b.with_any_thread(true);})),..Default::default()};
    eframe::run_native("WiParse offline global audit",options,Box::new(move|cc|{
        crate::fonts::install_cjk_fonts(&cc.egui_ctx);Ok(Box::new(Window{data,report,calc,out:dest,idx:0,n:0}))
    })).unwrap();
    assert!(out.join("stale.png").is_file());
}
