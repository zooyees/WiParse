use super::*;
use crate::ai::workbench::{Owner, Phase};
use egui::ViewportCommand as Cmd;
use std::{fs, path::PathBuf};
use winit::platform::windows::EventLoopBuilderExtWindows;
const SCENES: &[&str] = &[
    "goals",
    "working",
    "evidence",
    "review",
    "tasks",
    "report",
    "serial-narrow",
];
fn config() -> AiConfig {
    AiConfig {
        enabled: true,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "offline".into(),
        api_key_env: String::new(),
        ..Default::default()
    }
}
struct Capture {
    panel: AiPanel,
    serial: crate::serial_tool::SerialToolPanel,
    assistant: crate::ai::report::ReportAssistant,
    out: PathBuf,
    idx: usize,
    frames: usize,
    start: Instant,
    selected: Option<usize>,
}
impl eframe::App for Capture {
    fn raw_input_hook(&mut self, ctx: &Context, raw: &mut egui::RawInput) {
        raw.events
            .retain(|e| matches!(e, egui::Event::Screenshot { .. }));
        raw.dropped_files.clear();
        let id = match (self.idx, self.frames) {
            (0, 4 | 5) => "audit.goals",
            (0, 9 | 10) => "audit.goal",
            (4, 4 | 5) => "audit.tasks",
            (5, 3 | 4) => "audit.report",
            _ => return,
        };
        let Some(rect) = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(id))) else {
            return;
        };
        let pos = rect.center();
        println!("pointer {id} {pos:?}");
        raw.events.push(egui::Event::PointerMoved(pos));
        raw.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: matches!((self.idx, self.frames), (0, 4 | 9) | (4, 4) | (5, 3)),
            modifiers: Default::default(),
        });
    }
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        if self.idx == SCENES.len() || self.start.elapsed().as_secs() > 55 {
            ctx.send_viewport_cmd(Cmd::Close);
            return;
        }
        let name = SCENES[self.idx];
        let light = matches!(self.idx, 2 | 3 | 6);
        let l = if matches!(self.idx, 1 | 6) {
            Lang::En
        } else {
            Lang::Zh
        };
        let t = ui_theme::apply_theme(ctx, light);
        self.panel.install(ctx);
        if self.frames == 0 {
            match self.idx {
                0 => {
                    self.panel
                        .agent
                        .set_context(super::workbench_tests::context());
                    self.panel.agent.cross_tools = true;
                    self.panel.agent.auto_skill_route = true;
                }
                1 => {
                    self.panel.agent.language = l;
                    self.panel.agent.start(&self.panel.service);
                }
                2 => {
                    self.panel.agent.cancel_task("end pending fixture");
                    self.panel.agent = super::workbench_tests::mixed_session();
                    for step in &mut self.panel.agent.steps {
                        step.data["simulation_only"] = json!(true);
                    }
                }
                3 => {
                    self.panel.sync_summary(
                        "root".into(),
                        "default".into(),
                        "test_report",
                        "demo".into(),
                    );
                    self.panel.prompt = "复核模拟摘要".into();
                    self.panel.context = "offline, synthetic 5 V".into();
                    self.panel.summary.review = true;
                    self.panel.send_prompt(
                        "复核模拟摘要".into(),
                        "offline, synthetic 5 V".into(),
                        "fixture".into(),
                    );
                }
                4 => {
                    self.assistant
                        .session
                        .set_report_context(super::workbench_tests::context());
                    self.assistant.session.prompt = "复核测试报告的异常来源".into();
                }
                6 => {
                    ctx.send_viewport_cmd(Cmd::InnerSize(egui::vec2(660., 580.)));
                }
                _ => {}
            }
        }
        let cards = [
            self.panel.agent.card(Owner::Engineering),
            self.panel.summary_card(),
            self.assistant.session.card(Owner::Report),
            self.serial.serial_card(false, false),
        ];
        egui::TopBottomPanel::top("nav").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("WiParse   ·   OFFLINE");
                if let Some(i) = crate::app::workbench::task_picker(ui, l, &cards) {
                    self.selected = Some(i);
                    if i == 2 {
                        self.assistant.open = true;
                    }
                }
            });
        });
        if self.assistant.open && self.idx == 5 {
            self.assistant
                .ui(ctx, l, &t, &config(), "offline / summary.md");
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.idx == 6 {
                ui.set_width(355.);
                self.serial.audit_chat(ui, l, &t, &config());
                return;
            }
            if self.idx == 5 {
                ui.heading("测试报告 · 模拟样本");
                return;
            }
            egui::ScrollArea::vertical().id_salt(name).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match self.idx {
                    3 => {
                        self.panel.summary_controls(ui, l);
                    }
                    4 => {
                        ui.heading("跨页任务 · 离线审阅");
                    }
                    _ => {
                        self.panel
                            .agent
                            .ui(ui, ctx, l, &t, &self.panel.service, true);
                    }
                }
            });
        });
        self.frames += 1;
        if self.frames == 16 {
            println!(
                "{name} {:?}",
                cards.iter().map(|c| c.phase).collect::<Vec<_>>()
            );
            match self.idx {
                0 => assert!(
                    self.panel.agent.prompt.starts_with("联合取证") && !self.panel.agent.busy()
                ),
                1 => assert!(matches!(cards[0].phase, Phase::Host)),
                2 => assert!(matches!(cards[0].phase, Phase::Partial)),
                3 => {
                    assert_eq!(cards[1].phase, Phase::Outbound);
                    assert_eq!(
                        self.panel.summary_counts(),
                        (0, 0, "offline, synthetic 5 V".len())
                    );
                }
                5 => {
                    assert_eq!(self.selected, Some(2));
                    assert_eq!(cards[1].phase, Phase::Outbound);
                    assert!(!self.assistant.session.busy());
                    self.panel.close_summary_review();
                    self.panel.invalidate_summary();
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
fn native_workbench_capture() {
    let out = PathBuf::from(std::env::var_os("WIPARSE_AGENT_AUDIT").unwrap());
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
        "WiParse Agent Audit",
        options,
        Box::new(move |cc| {
            crate::fonts::install_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(Capture {
                panel: AiPanel::new(&config()),
                serial: crate::serial_tool::SerialToolPanel::new(
                    &wiparse_core::config::AppConfig::default(),
                    Lang::Zh,
                ),
                selected: None,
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
