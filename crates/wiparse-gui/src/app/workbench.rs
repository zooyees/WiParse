use super::*;
use crate::ai::workbench::{Card, Owner, Phase};
impl WiParseApp {
    fn reveal_page(&mut self, page: &str) {
        if let Some(tab) = MainTab::from_id(page) {
            self.active = tab;
            match tab {
                MainTab::Serial => self.show_serial = true,
                MainTab::TestReport => self.show_test_report = true,
                MainTab::TestTool => self.show_test_tool = true,
                MainTab::Waveform => self.show_waveform = true,
                MainTab::DataAnalysis => self.show_data_analysis = true,
                MainTab::Calculator => self.show_calculator = true,
                MainTab::Instruments => self.show_instruments = true,
            }
        }
    }
    pub(super) fn locate_evidence(&mut self, source: &crate::ai::agent::ContextState) {
        if source.project != self.test_tool.current_project_id() {
            return;
        }
        let binding =
            serde_json::from_str::<serde_json::Value>(&source.binding).unwrap_or_default();
        if binding[&source.page].as_str()
            == Some(&self.page_identity(&source.page, &source.project))
        {
            self.reveal_page(&source.page);
        }
    }
    fn resume_panel(&mut self, c: &Card) {
        match c.owner {
            Owner::Engineering => {
                if self.ai.agent.busy() {
                    if let Some(page) = &c.page {
                        self.reveal_page(page);
                    }
                }
                self.ai.show_chat(true);
            }
            Owner::Summary => self.ai.show_chat(false),
            Owner::Report => {
                self.ai.hide_overlay();
                self.reveal_page("test_report");
                self.report_ai.open = true;
                self.report_ai.session.focus_pending();
            }
            Owner::Serial => {
                self.ai.hide_overlay();
                self.reveal_page("serial");
                self.serial.show_workbench(c.phase);
            }
        }
    }
    pub(super) fn task_menu(&mut self, ui: &mut egui::Ui) {
        let cards = [
            self.ai.agent.card(Owner::Engineering),
            self.ai.summary_card(),
            self.report_ai.session.card(Owner::Report),
            self.serial.serial_card(
                self.serial_agent.awaiting_action(),
                self.serial_agent.tracking(),
            ),
        ];
        if let Some(index) = task_picker(ui, self.lang, &cards) {
            self.resume_panel(&cards[index]);
        }
    }
}
pub(crate) fn task_picker(ui: &mut egui::Ui, l: Lang, cards: &[Card]) -> Option<usize> {
    let n = cards.iter().filter(|c| c.phase.attention()).count();
    let busy = cards
        .iter()
        .filter(|c| {
            matches!(
                c.phase,
                Phase::Model | Phase::Host | Phase::Monitor | Phase::Test | Phase::Queued
            )
        })
        .count();
    let name = if l == Lang::Zh { "任务" } else { "Tasks" };
    let label = if n > 0 {
        format!("{name} !{n}")
    } else if busy > 0 {
        format!("{name} · {busy}")
    } else {
        name.into()
    };
    let mut clicked = None;
    let _picker = ui.menu_button(label, |ui| {
        ui.set_max_width(360.);
        for (i, c) in cards.iter().enumerate() {
            let response = ui.add(egui::Button::new(c.line(l)).wrap());
            #[cfg(test)]
            if c.owner == Owner::Report {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(egui::Id::new("audit.report"), response.rect));
            }
            if response.clicked() {
                clicked = Some(i);
                ui.close_menu();
            }
        }
    });
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("audit.tasks"), _picker.response.rect));
    clicked
}

#[test]
fn host_resume_preserves_other_sessions_and_does_not_dispatch() {
    let mut app = WiParseApp::new_without_api_for_test(AppConfig::default());
    let mut card = app.ai.agent.card(Owner::Engineering);
    app.resume_panel(&card);
    assert!(app.ai.open);
    card.owner = Owner::Report;
    app.resume_panel(&card);
    assert!(app.report_ai.open && app.active == MainTab::TestReport);
    card.owner = Owner::Serial;
    app.resume_panel(&card);
    assert!(app.active == MainTab::Serial && app.report_ai.open);
    card.owner = Owner::Summary;
    app.resume_panel(&card);
    assert!(app.active == MainTab::Serial && app.ai.open && app.report_ai.open);
    assert!(
        app.ai.agent.take_request().is_none() && app.report_ai.session.take_request().is_none()
    );
    assert_eq!(app.serial.serial_card(false, false).phase, Phase::Idle);
}
