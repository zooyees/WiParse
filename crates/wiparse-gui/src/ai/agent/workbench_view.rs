use super::*;
use crate::ai::workbench::{self as wb, Card, Owner, Phase, Totals};
use wiparse_core::ai::skills;
impl Session {
    pub(crate) fn focus_pending(&mut self) {
        self.outbound_focus_pending = self
            .model
            .as_ref()
            .is_some_and(|t| t.awaiting_outbound_review());
        self.approval_focus_pending = self.approval.is_some();
    }
    pub(crate) fn card(&self, owner: Owner) -> Card {
        let phase = if self
            .model
            .as_ref()
            .is_some_and(|t| t.awaiting_outbound_review())
        {
            Phase::Outbound
        } else if self.approval.is_some() {
            Phase::Approval
        } else if !self.uncertain.is_empty() {
            Phase::Unknown
        } else if self.model.is_some() {
            Phase::Model
        } else if self.busy() {
            Phase::Host
        } else if self.tracking_test() {
            Phase::Test
        } else if self.queue_paused && !self.questions.is_empty() {
            Phase::Paused
        } else if self.awaiting_input {
            Phase::Input
        } else if self.error {
            Phase::Blocked
        } else if !self.questions.is_empty() {
            Phase::Queued
        } else if self.task.is_empty() || self.messages.is_empty() && self.steps.is_empty() {
            Phase::Idle
        } else if !self.gaps.is_empty() || self.workflow.partially_completed() {
            Phase::Partial
        } else {
            Phase::Results
        };
        let mut c = Card::new(owner, phase);
        c.testing = self.tracking_test();
        c.steps = self.evidence_sequence as usize;
        c.queue = self.questions.len();
        c.route = self.channel;
        c.first = self.first_evidence_ms;
        c.elapsed = self
            .started
            .map(|x| x.elapsed().as_millis() as u64)
            .or(self.duration);
        c.page = self.context.as_ref().map(|c| c.page.clone());
        c.usage = self.usage.clone();
        c
    }
    fn assessment(&self, q: &str) -> Vec<skills::RouteCandidate> {
        let Some(c) = &self.context else {
            return vec![];
        };
        let methods: Vec<_> = contract::TOOLS
            .iter()
            .filter(|t| {
                (self.cross_tools || matches!(t.page, "any" | "current") || t.page == c.page)
                    && (self.read_data || t.effect == Effect::LocalCompute)
                    && (self.application || t.effect != Effect::Application)
            })
            .map(|t| t.method)
            .collect();
        wb::preflight(
            q,
            &c.page,
            route_sources(c),
            Some(!c.project.is_empty()),
            capture_device_available(c, q),
            &methods,
        )
    }
    pub(super) fn request_gaps(&self, q: &str) -> Vec<String> {
        self.assessment(q)
            .into_iter()
            .filter(|r| {
                !r.missing.is_empty()
                    || !self.selected_skills.is_empty() && !self.selected_skill(r.skill.id)
            })
            .map(|r| r.skill.id.to_owned())
            .collect()
    }
    pub(super) fn workbench_ui(&mut self, ui: &mut egui::Ui, l: Lang, report: bool) {
        let card = self.card(if report {
            Owner::Report
        } else {
            Owner::Engineering
        });
        let page = card.page.as_deref().unwrap_or("");
        ui.horizontal_wrapped(|ui|{
 ui.add_enabled_ui(!self.busy(),|ui|{
 let _goals=ui.menu_button(text(l,"目标与计划","Goals & plan"),|ui|{
 ui.set_max_width(320.);
 ui.weak(text(l,"填入草稿，编辑步骤后再发送。快照需开启读取与外发审阅。","Edit the inserted steps before sending. Snapshots require read and review."));
 wb::goal_menu(ui,l,page,false,&mut self.prompt);
 });
 #[cfg(test)] ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new("audit.goals"),_goals.response.rect));
 });
 ui.weak(text(l,"计划可在输入框编辑 · 不自动授权","Edit the plan in the draft · no permissions granted"));
 });
        if page=="test_report" || report{
            ui.small(text(l,"预览只覆盖已载入片段 · 核对全文请使用报告全文搜索","Preview covers loaded fragments only · search the full report for coverage"));
            ui.weak(text(l,"报告文件可能在外部变化，无法逐次审阅。可改用手动固定的摘要文本。","External reports cannot be pinned for review. Use a fixed text summary for review."));
        }
        if !self.prompt.trim().is_empty() && !self.busy() {
            if wb::no_tools(&self.prompt) {
                ui.weak(text(l, "仅文本 · 不使用工具", "Text only · tools disabled"));
            }
            let rows = self.assessment(&self.prompt);
            let proposed = wb::automatic(&self.prompt, &rows);
            for row in rows {
                let chosen = self.selected_skill(row.skill.id) && !self.auto_selected_skill;
                let routed = self.auto_skill_route
                    && (self.selected_skills.is_empty() || self.auto_selected_skill)
                    && proposed.iter().any(|id| id == row.skill.id);
                wb::plan_row(ui, l, &row, chosen, routed);
            }
            if self.prompt.starts_with("联合取证\n")
                || self.prompt.starts_with("Correlate sources\n")
            {
                ui.weak(text(l,"连续预读需开启读取、跨工具和自动路由，或手动勾选所需技能。","For sequential reads enable reading, cross-tool access and auto-routing or select skills manually."));
            }
        }
        let mut totals = Totals::default();
        let active_binding = self
            .context
            .as_ref()
            .and_then(|c| serde_json::from_str::<Value>(&c.binding).ok());
        let mut rows = vec![];
        for step in self
            .steps
            .iter()
            .rev()
            .filter(|s| !s.call.method.starts_with("agent."))
        {
            let p = match contract::tool(&step.call.method).map(|t| t.page) {
                None | Some("current" | "any") => step.scope.page.as_str(),
                Some(p) => p,
            };
            let current = step.task == self.task
                && self.evidence_allowed(&step.call.method)
                && self.context.as_ref().is_some_and(|c| {
                    c.project == step.scope.project
                        && (c.binding == step.scope.binding
                            || active_binding
                                .as_ref()
                                .and_then(|b| b[p].as_str())
                                .is_some_and(|b| b == binding_for(&step.scope, p)))
                });
            let status = totals.add(l, &step.data, current);
            rows.push((step, p, current, status));
        }
        if !matches!(card.phase, Phase::Idle) || report {
            card.controls(ui, l, &totals);
        } else {
            ui.collapsing(text(l, "诊断", "Diagnostics"), |ui| {
                card.controls(ui, l, &totals)
            });
        }
        if !self.gaps.is_empty() {
            let names = self
                .gaps
                .iter()
                .filter_map(|id| skills::BUILTINS.iter().find(|s| s.id == id))
                .map(|s| {
                    if l == Lang::Zh {
                        s.title
                    } else {
                        skills::english_title(s.id)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            ui.label(format!(
                "{} {names}",
                text(
                    l,
                    "缺少证据 · 核对来源、技能和权限后重查",
                    "Missing evidence · check source, skill selection and access"
                )
            ));
        }
        if !rows.is_empty() {
            egui::CollapsingHeader::new(text(l, "证据与来源", "Evidence & sources"))
                .default_open(rows.len() <= 3)
                .id_salt(("sources", report))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("receipts")
                        .max_height(220.)
                        .show(ui, |ui| {
                            for (step, p, current, status) in rows {
                                ui.push_id((&step.task, &step.id), |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(format!(
                                            "{} · {} · {} · {}",
                                            step.id,
                                            step.call.method,
                                            wb::page_label(p, l),
                                            status
                                        ));
                                        if current
                                            && ui.small_button(text(l, "定位", "Locate")).clicked()
                                        {
                                            let mut c = step.scope.clone();
                                            c.page = p.to_owned();
                                            self.navigation = Some(c);
                                        }
                                    });
                                    ui.collapsing(text(l, "查看回执", "Receipt"), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                serde_json::to_string_pretty(&step.data)
                                                    .unwrap_or_default(),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                            }
                        });
                });
        }
    }
}
