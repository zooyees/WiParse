use super::*;

/// Frozen at process launch or matrix click. Never resolve against a later selection.
#[derive(Clone, Debug)]
pub(crate) struct ReportLink {
    pub root: PathBuf,
    pub project: String,
    pub test: String,
    pub stamp: String,
    pub plugin: String,
    pub host: Option<String>,
    pub reference: Option<String>,
    pub matrix_run: String,
    pub historical: bool,
    pub result_guard: Option<(String, String)>,
}
impl ReportLink {
    pub(super) fn new_run(panel: &TestToolPanel, plugin: &str, test: &str, host: &str) -> Self {
        Self {
            root: panel.data_root_path(),
            project: panel.effective_project_id(),
            test: test.into(),
            plugin: plugin.into(),
            stamp: format!(
                "{}_{:8.8}",
                chrono::Local::now().format("%Y%m%d_%H%M%S_%3f"),
                host
            ),
            result_guard: None,
            host: Some(host.into()),
            reference: None,
            matrix_run: String::new(),
            historical: false,
        }
    }
    pub(super) fn matrix(
        panel: &TestToolPanel,
        reference: String,
        run: &str,
        verified: bool,
    ) -> Self {
        let plugin = panel.selected_plugin();
        let normalized = reference.replace('\\', "/");
        Self {
            root: panel.data_root_path(),
            project: panel.effective_project_id(),
            test: plugin.map(|p| panel.hub_test_id_for(p)).unwrap_or_default(),
            plugin: plugin.map(|p| p.id.clone()).unwrap_or_default(),
            stamp: normalized.split('/').nth(3).unwrap_or_default().into(),
            result_guard: None,
            host: None,
            reference: Some(normalized),
            matrix_run: run.into(),
            historical: !verified,
        }
    }
    pub(super) fn matches(&self, panel: &TestToolPanel) -> bool {
        self.root == panel.data_root_path()
            && self.project == panel.effective_project_id()
            && panel
                .selected_plugin()
                .is_some_and(|p| self.plugin == p.id && self.test == panel.hub_test_id_for(p))
    }
}
impl TestToolPanel {
    pub(crate) fn take_report_request(&mut self) -> Option<ReportLink> {
        self.report_request.take()
    }
    pub(crate) fn show_runtime(&mut self, ctx: &egui::Context) {
        self.hub_mode = HubMode::Plugins;
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("hub.open_runtime"), true));
    }
    pub(crate) fn report_project_locked(&self) -> bool {
        std::env::var("WIPARSE_PROJECT").is_ok_and(|v| !v.trim().is_empty())
            || self.job.is_some()
            || self.workspace.rx.is_some()
            || self.workspace.dirty()
            || self.market_mutating
    }
}
