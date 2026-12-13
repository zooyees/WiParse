use super::*;
use crate::ai::workbench::{self as wb, Card, Owner, Phase, Totals};
use wiparse_core::ai::skills;
impl SerialToolPanel {
    pub(crate) fn serial_card(&self, approval: bool, test: bool) -> Card {
        let mut c = self.ai_chat.task_card();
        c.testing = test;
        if approval {
            c.phase = Phase::Approval;
        } else if test && matches!(c.phase, Phase::Idle | Phase::Results) {
            c.phase = Phase::Test;
        }
        c
    }
    pub(crate) fn show_workbench(&mut self, p: Phase) {
        let chat = &mut self.ai_chat;
        chat.open = true;
        chat.mode = if p == Phase::Monitor
            || (p == Phase::Paused
                && chat.watch.as_ref().is_some_and(|w| w.ai_paused)
                && chat.messages.is_empty())
            || chat.pending.as_ref().is_some_and(|p| p.automatic)
        {
            Mode::Monitor
        } else {
            Mode::Analyse
        };
        chat.outbound_focus_pending = p == Phase::Outbound;
    }
}
impl SerialAiChat {
    fn task_card(&self) -> Card {
        let run = self.run.as_ref();
        let phase = if self
            .pending
            .as_ref()
            .is_some_and(|p| p.task.awaiting_outbound_review())
        {
            Phase::Outbound
        } else if self.control_approval.is_some() {
            Phase::Approval
        } else if run.is_some_and(|r| r.pending_readback.is_some() || !r.uncertain.is_empty()) {
            Phase::Unknown
        } else if self.pending.is_some() {
            Phase::Model
        } else if self.working() {
            Phase::Host
        } else if self.queue_paused && !self.messages.is_empty() {
            Phase::Paused
        } else if self.awaiting_connection.is_some()
            || run.is_some_and(|r| r.phase == "needs_input")
        {
            Phase::Input
        } else if self.status_error {
            Phase::Blocked
        } else if !self.messages.is_empty() {
            Phase::Queued
        } else if self.watch.as_ref().is_some_and(|w| w.ai_paused) {
            Phase::Paused
        } else if self.monitoring_active() {
            Phase::Monitor
        } else if run.is_some_and(|r| r.phase == "partial") {
            Phase::Partial
        } else if run.is_some() {
            Phase::Results
        } else {
            Phase::Idle
        };
        let mut c = Card::new(Owner::Serial, phase);
        c.queue = self.messages.len();
        c.monitor = self.watch.as_ref().is_some_and(|w| !w.ai_paused);
        c.route = self.channel;
        if let Some(r) = run {
            c.steps = r.evidence_sequence as usize;
            c.first = r.first_evidence_ms;
            c.elapsed = r
                .duration
                .or_else(|| Some(r.started.elapsed().as_millis() as u64));
            c.usage = r.usage.clone();
        }
        c
    }
    pub(super) fn workbench_ui(&mut self, ui: &mut egui::Ui, l: Lang, state: &Snapshot) {
        ui.add_enabled_ui(!self.working(),|ui|{
 ui.menu_button(label(l,"目标与计划","Goals & plan"),|ui|wb::goal_menu(ui,l,"serial",true,&mut self.prompt));
 ui.weak(label(l,"可编辑步骤。审阅快照需实时来源、当前或行范围和外发审阅。","Edit steps before sending. Review needs a live source, current or line range, and outbound review."));
 let methods:Vec<_>=skills::BUILTINS.iter().flat_map(|s|s.tools.iter().copied()).filter(|m|library::is_local(m)&&self.scope!=DataScope::None||crate::ai::broker::supports(m)&&wiparse_core::engineering_agent::tool(m).is_some_and(|t|self.allow_automation&&!state.automation_locked||!matches!(t.effect,wiparse_core::engineering_agent::Effect::Device|wiparse_core::engineering_agent::Effect::Test))).collect();
 let sources=skills::RouteSources{log:Some(self.scope!=DataScope::None&&!state.source_title.is_empty()&&(self.scope!=DataScope::Selection||state.selected_bytes>0)),..Default::default()};
 let rows=wb::preflight(&self.prompt,"serial",sources,Some(!state.binding.project.is_empty()),None,&methods);
 let proposed=wb::automatic(&self.prompt,&rows);
 for row in &rows{
 wb::plan_row(ui,l,row,!self.auto_selected_skill&&self.selected_skills.iter().any(|id|id==row.skill.id),self.auto_skill_route&&(self.selected_skills.is_empty()||self.auto_selected_skill)&&proposed.iter().any(|id|id==row.skill.id));
 }
 });
        let mut totals = Totals::default();
        let mut rows = vec![];
        if let Some(r) = &self.run {
            for v in self.tool_results.iter().rev() {
                let id = v["evidence_id"].as_str().unwrap_or("?");
                let current = r.source_binding.as_ref() == Some(&state.binding);
                let method = v["method"].as_str().unwrap_or("?");
                if method.starts_with("agent.") {
                    continue;
                }
                let result = if v["result"].is_object() {
                    &v["result"]
                } else {
                    v
                };
                let status = totals.add(l, result, current);
                rows.push((format!("{id} · {method} · {status}"), result));
            }
        }
        self.task_card().controls(ui, l, &totals);
        egui::ScrollArea::vertical()
            .max_height(180.)
            .show(ui, |ui| {
                for (title, v) in rows {
                    ui.collapsing(title, |ui| {
                        ui.add(egui::Label::new(v.to_string()).wrap());
                    });
                }
            });
    }
}

#[cfg(test)]
impl SerialToolPanel {
    pub(crate) fn audit_chat(
        &mut self,
        ui: &mut egui::Ui,
        l: Lang,
        t: &crate::theme::Tokens,
        config: &AiConfig,
    ) {
        let state = self.ai_state("offline", false);
        self.ai_chat.set_context("offline".into(), config);
        self.ai_chat.open = true;
        self.ai_chat.prompt = "Inspect the serial log and identify missing records.".into();
        self.ai_chat.ui(ui, l, t, &state);
    }
}

#[test]
fn serial_no_tools_rejects_valid_json_before_host_dispatch() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let config = AiConfig {
        enabled: true,
        base_url: format!("http://{}/v1", server.server_addr()),
        model: "mock".into(),
        api_key_env: String::new(),
        tool_mode: wiparse_core::ai::AiToolMode::Json,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    crate::ai::AiPanel::new(&config).install(&ctx);
    let mut p = SerialToolPanel::new(&AppConfig::default(), Lang::Zh);
    p.open_ai_window();
    p.tick_ai(&ctx, Lang::Zh, "offline".into(), &config, false);
    let mut chat = p.take_ai_chat();
    let snapshot = p.ai_state("offline", false);
    chat.allow_automation = true;
    chat.auto_skill_route = false;
    p.begin_manual_agent(
        &ctx,
        &mut chat,
        &snapshot,
        "不要调用工具，解释串口日志".into(),
    )
    .unwrap();
    p.ai_chat = chat;
    let req = server
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let answer = serde_json::json!({"reply":"scan","actions":[{"type":"platform.call","method":"log.analyze","params":{"discover":true}}],"status":"working"});
    assert_eq!(protocol::parse(&answer.to_string()).actions.len(), 1);
    req.respond(tiny_http::Response::from_string(serde_json::json!({"model":"mock","choices":[{"message":{"content":answer.to_string()},"finish_reason":"stop"}]}).to_string()).with_header(tiny_http::Header::from_bytes("Content-Type","application/json").unwrap())).unwrap();
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while p.ai_chat.working() && Instant::now() < deadline {
        p.tick_ai(&ctx, Lang::Zh, "offline".into(), &config, false);
        assert!(p.ai_chat.tool.is_none() && p.ai_chat.control_approval.is_none());
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    assert!(
        p.ai_chat.status.contains("TOOLS_DISABLED"),
        "{}",
        p.ai_chat.status
    );
    assert!(p.ai_chat.tool_results.is_empty());
}
