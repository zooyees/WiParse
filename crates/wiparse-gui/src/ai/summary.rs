use super::*;
#[derive(Default)]
pub(super) struct Summary {
    scope: Option<(std::path::PathBuf, String, String, String, Option<usize>)>,
    pub(super) lease: wiparse_core::ai::source_lease::SourceLease,
    pub(super) review: bool,
    pub(super) sent_counts: (usize, usize, usize),
    single: bool,
    changed: bool,
    saved: Option<String>,
    pub(super) suggestion: Option<String>,
}
impl AiPanel {
    pub(crate) fn summary_active(&self) -> bool {
        self.open
            || self.pending.is_some()
            || self.failed_prompt.is_some()
            || !self.context.is_empty()
            || !self.turns.is_empty()
            || !self.prompt.is_empty()
    }
    pub(crate) fn summary_card(&self) -> workbench::Card {
        use workbench::{Card, Owner, Phase, Route};
        let mut c = Card::new(
            Owner::Summary,
            if self
                .pending
                .as_ref()
                .is_some_and(AiTask::awaiting_outbound_review)
            {
                Phase::Outbound
            } else if self.pending.is_some() {
                Phase::Model
            } else if self.status_error {
                Phase::Blocked
            } else if self.turns.is_empty() {
                Phase::Idle
            } else {
                Phase::Results
            },
        );
        c.steps = self.turns.len();
        c.route = Route::Text;
        c.elapsed = self.started.map(|v| v.elapsed().as_millis() as u64);
        c.page = self.summary.scope.as_ref().map(|v| v.2.clone());
        for t in &self.turns {
            c.usage.record(&t.reply.usage);
        }
        c
    }
    pub(crate) fn show_chat(&mut self, agent: bool) {
        self.open_assistant();
        self.agent_mode = agent;
        if agent {
            self.agent.focus_pending();
        }
    }
    pub(crate) fn hide_overlay(&mut self) {
        self.open = false;
    }
    pub(crate) fn sync_summary(
        &mut self,
        root: std::path::PathBuf,
        project: String,
        page: &str,
        source: String,
    ) {
        let key = (
            root,
            project,
            page.to_owned(),
            source,
            self.service.revision_for_config(&self.applied),
        );
        if self.summary.scope.as_ref() != Some(&key) {
            if self.summary.scope.is_some() {
                self.invalidate_summary();
            }
            self.summary.scope = Some(key);
        }
    }
    pub(super) fn invalidate_summary(&mut self) {
        self.summary.lease.mutate_always(|| ());
        if !self.testing {
            if let Some(task) = self.pending.take() {
                task.cancel();
            }
            self.started = None;
            self.status.clear();
            self.status_error = false;
            self.details.clear();
        }
        if !self.prompt.is_empty()
            && self
                .failed_prompt
                .as_ref()
                .is_none_or(|(q, _)| q != &self.prompt)
            && self.summary.suggestion.as_ref() != Some(&self.prompt)
        {
            self.summary.saved = Some(std::mem::take(&mut self.prompt));
        }
        self.summary.suggestion = None;
        self.turns.clear();
        self.context.clear();
        self.prompt.clear();
        self.reply.clear();
        self.failed_prompt = None;
        self.active_prompt = None;
        self.summary.changed = true;
    }
    pub(super) fn close_summary_review(&mut self) {
        if !self.testing && self.summary.review {
            if let Some(task) = &self.pending {
                task.cancel_outbound_before_dispatch();
            }
        }
    }
    fn history_pairs(&self) -> (usize, usize) {
        if self.summary.single {
            return (0, 0);
        }
        let mut bytes = 0;
        let mut pairs = 0;
        for turn in self.turns.iter().rev().take(10) {
            let overhead = if turn.context.is_empty() {
                0
            } else {
                prompt_with_context("", "x").len() - 1
            };
            let n = turn.question.len() + turn.context.len() + overhead + turn.reply.text.len();
            if bytes + n > 128 * 1024 {
                break;
            }
            bytes += n;
            pairs += 1;
        }
        (pairs, bytes)
    }
    pub(super) fn summary_history(&self) -> (Vec<AiMessage>, usize) {
        let (count, bytes) = self.history_pairs();
        (
            self.turns
                .iter()
                .rev()
                .take(count)
                .rev()
                .flat_map(|t| {
                    [
                        AiMessage::User(prompt_with_context(&t.question, &t.context)),
                        AiMessage::Assistant(t.reply.text.clone()),
                    ]
                })
                .collect(),
            bytes,
        )
    }
    pub(super) fn summary_counts(&self) -> (usize, usize, usize) {
        if self.active_prompt.is_some() {
            return self.summary.sent_counts;
        }
        let (count, bytes) = self.history_pairs();
        (count, bytes, self.context.len())
    }
    pub(super) fn summary_controls(&mut self, ui: &mut egui::Ui, l: Lang) {
        if let Some((_, project, page, _, _)) = &self.summary.scope {
            ui.label(format!(
                "{} · {project} · {}",
                text(l, "当前工程", "Project"),
                workbench::page_label(page, l)
            ));
        }
        if self.summary.saved.is_some() {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.prompt.is_empty(),
                        egui::Button::new(text(
                            l,
                            "取回上一范围的未发文字",
                            "Restore previous unsent text",
                        )),
                    )
                    .clicked()
                {
                    self.prompt = self.summary.saved.take().unwrap_or_default();
                }
                if ui.small_button(text(l, "丢弃", "Discard")).clicked() {
                    self.summary.saved = None;
                }
            });
        }
        self.summary_card().controls(ui, l, &Default::default());
        if self.summary.changed {
            ui.horizontal_wrapped(|ui| {
                ui.weak(text(
                    l,
                    "范围已变更，旧摘要、草稿和历史已隔离。",
                    "Scope changed. Prior drafts, summaries and history cleared.",
                ));
                if ui.small_button("×").clicked() {
                    self.summary.changed = false;
                }
            });
        }
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut self.summary.single,
                    text(l, "仅本次", "This turn only"),
                );
                ui.checkbox(
                    &mut self.summary.review,
                    text(l, "逐次审阅外发", "Review each request"),
                );
            });
        });
        let (pairs, bytes, attachment) = self.summary_counts();
        if self.active_prompt.is_some() {
            ui.weak(text(
                l,
                "以下为在途请求，编辑草稿不会改变本次内容。",
                "In-flight request. Draft edits do not change it.",
            ));
        }
        let endpoint = self.applied.endpoint().unwrap_or_default();
        let host = endpoint
            .split_once("://")
            .map(|(_, v)| {
                v.split(['/', '?', '#'])
                    .next()
                    .unwrap_or("")
                    .rsplit('@')
                    .next()
                    .unwrap_or("")
            })
            .unwrap_or("");
        ui.label(format!(
            "{:?} · {} · {:?}  |  {} {} ({} B) · {} {} B",
            self.applied.provider,
            host,
            self.applied.protocol,
            text(l, "历史轮次", "Prior turns"),
            pairs,
            bytes,
            text(l, "固定文本附件", "Fixed text attachment"),
            attachment
        ));
        if let Some(task) = self
            .pending
            .as_ref()
            .filter(|_| !self.testing && self.summary.review)
        {
            if let Some(p) = task.outbound_preview() {
                ui.strong(text(
                    l,
                    "仅发送下列固定文本，不调用工具",
                    "Fixed request only · no tools",
                ));
                ui.label(p.endpoint);
                egui::ScrollArea::vertical()
                    .id_salt("summary-review")
                    .max_height((ui.available_height() * 0.60).clamp(160., 320.))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                serde_json::to_string_pretty(&p.body).unwrap_or_default(),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
                ui.horizontal(|ui| {
                    if ui.button(text(l, "拒绝", "Reject")).clicked() {
                        task.reject_outbound();
                    }
                    if ui
                        .button(text(l, "仅发送这一份", "Send this request"))
                        .clicked()
                    {
                        task.approve_outbound();
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_summary_aba_draft_and_retry_are_isolated_zero_dispatch() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let mut panel = AiPanel::new(&AiConfig {
            enabled: true,
            base_url: format!("http://{}/v1", server.server_addr()),
            model: "fixture".into(),
            api_key_env: String::new(),
            ..Default::default()
        });
        let scope = |p: &mut AiPanel, page: &str, project: &str, source: &str| {
            p.sync_summary("root".into(), project.into(), page, source.into())
        };
        scope(&mut panel, "serial", "A", "one");
        panel.summary.review = true;
        panel.send_prompt("ask".into(), "old attachment".into(), "ask".into());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while panel
            .pending
            .as_ref()
            .and_then(|p| p.outbound_preview())
            .is_none()
        {
            assert!(std::time::Instant::now() < deadline, "{}", panel.status);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.context = "changed during review".into();
        assert_eq!(panel.summary_counts(), (0, 0, "old attachment".len()));
        let task = panel.pending.as_ref().unwrap();
        assert!(task
            .outbound_preview()
            .unwrap()
            .body
            .to_string()
            .contains("old attachment"));
        assert!(task.reject_outbound());
        panel.context = "old".into();
        panel.prompt = "written".into();
        panel.failed_prompt = Some(("retry".into(), "old".into()));
        scope(&mut panel, "serial", "A", "two");
        scope(&mut panel, "serial", "A", "one");
        assert!(
            panel.prompt.is_empty()
                && panel.active_prompt.is_none()
                && panel.pending.is_none()
                && panel.failed_prompt.is_none()
                && panel.context.is_empty()
        );
        assert_eq!(panel.summary.saved.as_deref(), Some("written"));
        panel.context = "private".into();
        scope(&mut panel, "test_report", "A", "one");
        assert!(panel.context.is_empty());
        panel.context = "private".into();
        scope(&mut panel, "test_report", "B", "one");
        assert!(panel.context.is_empty());
        panel.context = "private".into();
        panel.service.configure(AiConfig::default());
        scope(&mut panel, "test_report", "B", "one");
        assert!(panel.context.is_empty());
        assert!(server
            .recv_timeout(std::time::Duration::from_millis(120))
            .unwrap()
            .is_none());
    }
}
