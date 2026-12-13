//! Testing Hub — discover Node.js plugins and run them via WiParse CLI / HTTP.

mod workspace;
mod discovery;
mod line_trigger_editor;
mod form_session;
mod report_link;
pub(crate) use report_link::ReportLink;
#[cfg(all(test, windows))]
mod hub_capture;
use workspace::Workspace;

use crate::market_jobs::{
    installed_map_from_registry, marketplace_cli_path, spawn_catalog_refresh, spawn_pull_install,
    spawn_uninstall, CatalogRow, HubMode, MarketJob, MarketJobEvent,
};
use crate::theme::{self as ui_theme, Tokens};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align2, CornerRadius, FontId, Frame, Margin, RichText, Stroke};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use wiparse_core::config::AppConfig;
use wiparse_core::i18n::{tr, Lang};
use wiparse_core::paths::project_path;
use wiparse_core::marketplace::CHANNELS;

const SIDE_W: f32 = ui_theme::SIDEBAR_W;
const PANEL_GAP: f32 = ui_theme::PANEL_GAP;
const CARD_MARGIN_X: i8 = 6;
const MAX_LOG_CHARS: usize = 200_000;
const LABEL_COL_MIN: f32 = 84.0;
const LABEL_COL_MAX: f32 = 132.0;
const BTN_W: f32 = 72.0;
const PATH_BROWSE_W: f32 = 32.0;
const PARAM_GAP_X: f32 = 8.0;
const PLUGIN_ROW_H: f32 = 44.0;
const HUD_H: f32 = 26.0;
/// Config / Output horizontal split inside the runner card.
const RUNNER_SPLIT_GAP: f32 = 14.0;
const CONFIG_FRAC: f32 = 0.42;
const CONFIG_MIN_W: f32 = 320.0;
const OUTPUT_MIN_W: f32 = 240.0;
/// Fixed viewport for `type: json` / `type: text`. Content scrolls inside;
/// never let the galley stretch the form column.
const JSON_PARAM_H: f32 = 148.0;
const FORM_SECTION_H: f32 = 22.0;

/// Live instrument row for generic `type: device` params. Hub does not
/// special-case oscilloscopes — plugins filter with `filter.kind`.
#[derive(Debug, Clone)]
pub struct LiveDevice {
    pub device_id: u64,
    pub session_id: String,
    pub resource: String,
    pub kind: String,
    pub model: String,
    pub manufacturer: String,
    pub serial: String,
}

impl LiveDevice {
    pub fn field(&self, key: &str) -> String {
        match key.trim().to_ascii_lowercase().as_str() {
            "device_id" | "id" => self.device_id.to_string(),
            "resource" => self.resource.clone(),
            "kind" => self.kind.clone(),
            "model" | "identity.model" => self.model.clone(),
            "manufacturer" | "identity.manufacturer" => self.manufacturer.clone(),
            "serial" | "identity.serial" => self.serial.clone(),
            _ => String::new(),
        }
    }

    pub fn label(&self) -> String {
        let model = if self.model.is_empty() {
            "device"
        } else {
            self.model.as_str()
        };
        if self.resource.is_empty() {
            format!("{model}  id={}", self.device_id)
        } else {
            format!("{model}  {}", self.resource)
        }
    }
}

#[derive(Debug, Clone)]
struct PluginParam {
    name: String,
    type_name: String,
    /// Optional presentation for an existing parameter data type.
    widget: String,
    default: String,
    path: String,
    label: String,
    label_zh: String,
    help: String,
    help_zh: String,
    /// Optional kind filter for `type: device` (`oscilloscope`, `dc_source`, …).
    filter_kind: String,
    /// If set, use this sibling param’s current value as the kind filter.
    filter_from: String,
    /// Map live-device fields → other param names when the user picks a device.
    fills: Vec<(String, String)>,
    /// `type: enum` choices: (value, label, label_zh).
    options: Vec<(String, String, String)>,
    hidden: bool,
    /// Opaque folding title from plugin.json; Hub does not interpret the name.
    group: String,
    group_zh: String,
    advanced: bool,
}

#[derive(Debug, Clone)]
struct PluginInfo {
    id: String,
    name: String,
    name_zh: String,
    report_name: String,
    report_name_zh: String,
    type_name: String,
    version: String,
    description: String,
    entry: String,
    config: String,
    dir: PathBuf,
    /// "bundled" | "marketplace"
    source: String,
    params: Vec<PluginParam>,
    outputs: Vec<wiparse_core::project::OutputSpec>,
    capabilities: Vec<String>,
    manifest_sha256: String,
    configure: bool,
}

impl PluginInfo {
    fn supports(&self, lifecycle: &str) -> bool {
        self.capabilities.iter().any(|cap| cap == lifecycle)
    }

    fn report_name_or_fallback(&self) -> &str {
        let name = self.report_name.trim();
        if !name.is_empty() {
            return name;
        }
        if let Some(p) = self.params.iter().find(|x| x.name == "file_prefix") {
            let d = p.default.trim();
            if !d.is_empty() {
                return d;
            }
        }
        self.id.as_str()
    }
}

#[derive(Debug, Clone)]
enum LogKind {
    Stdout,
    Stderr,
    System,
}

struct LogLine {
    kind: LogKind,
    text: String,
}

const PLUGIN_LINE_BYTES: usize = 64 * 1024;

fn read_plugin_output(reader: impl std::io::Read, kind: LogKind, tx: mpsc::SyncSender<LogLine>) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let mut omitted = 0usize;
    loop {
        let bytes = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = tx.send(LogLine { kind: LogKind::System, text: format!("Plugin output read error: {e}\n") });
                return;
            }
        };
        let eof = bytes.is_empty();
        let newline = bytes.iter().position(|&b| b == b'\n');
        let count = newline.unwrap_or(bytes.len());
        let keep = count.min(PLUGIN_LINE_BYTES - line.len());
        line.extend_from_slice(&bytes[..keep]);
        omitted = omitted.saturating_add(count - keep);
        reader.consume(count + usize::from(newline.is_some()));
        if newline.is_some() || (eof && !line.is_empty()) {
            let mut text = String::from_utf8_lossy(&line).into_owned();
            if omitted > 0 { text.push_str(&format!(" [truncated {omitted} bytes]")); }
            text.push('\n');
            if tx.send(LogLine { kind: kind.clone(), text }).is_err() { return; }
            line.clear();
            omitted = 0;
        }
        if eof { return; }
    }
}

// Windows closes the process tree even if a descendant inherited the output pipe.
#[cfg(windows)]
pub(crate) struct PluginTree(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl PluginTree {
    pub(crate) fn attach(child: &Child) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::*};
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(job.0, JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of_val(&limits) as u32)?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }
}

#[cfg(windows)]
impl Drop for PluginTree {
    fn drop(&mut self) { unsafe { let _ = windows::Win32::Foundation::CloseHandle(self.0); } }
}

struct PluginStatusRead {
    modified: Option<std::time::SystemTime>,
    content: Result<Option<String>, String>,
}

fn read_plugin_status(path: &Path, previous: Option<std::time::SystemTime>) -> PluginStatusRead {
    use std::io::Read;
    let modified = fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let content = (|| {
        if modified.is_none() || modified == previous { return Ok(None); }
        let mut text = String::new();
        fs::File::open(path)?.take(1024 * 1024 + 1).read_to_string(&mut text)?;
        if text.len() > 1024 * 1024 {
            return Err(std::io::Error::other("Plugin status exceeds 1 MiB"));
        }
        Ok(Some(text))
    })().map_err(|e: std::io::Error| e.to_string());
    PluginStatusRead { modified, content }
}

struct RunningJob {
    agent_run_id: String,
    #[cfg(windows)]
    _tree: PluginTree,
    exited_at: Option<Instant>,
    child: Child,
    rx: Receiver<LogLine>,
    plugin_id: String,
    manifest_path: PathBuf,
    manifest_sha256: String,
    test_id: String,
    stop_file: Option<PathBuf>,
    status_file: Option<PathBuf>,
    last_status_read: Instant,
    last_status_mtime: Option<std::time::SystemTime>,
    status_read: Option<Receiver<PluginStatusRead>>,
    /// After Stop: force-kill child once this instant is reached (graceful window).
    kill_after: Option<Instant>,
    wait_error_reported: bool,
    stop_requested: bool,
    force_stop_error: Option<String>,
    /// Run-scoped overlay JSON; deleted when the job ends. Not written to station.json.
    overlay_file: Option<PathBuf>,
}

/// Compact HUD from the plugin status envelope (`step` / `hint` only).
#[derive(Debug, Clone, Default)]
struct LoopHud {
    step: String,
    hint: String,
    cycle: Option<u64>,
    elapsed_s: Option<u64>,
    extras: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
enum PathPickTarget {
    PluginsDir,
    Param(String),
}

pub struct TestToolPanel {
    host_path_check: Option<((String, String, String), Vec<&'static str>)>,
    plugins_dir: String,
    cli_path: String,
    node_path: String,
    data_root: String,
    marketplace_install_dir: String,
    marketplace_enabled: bool,
    marketplace_base_url: String,
    marketplace_channel: String,
    hub_mode: HubMode,
    catalog: Vec<CatalogRow>,
    catalog_selected: Option<String>,
    /// Version chosen in Market detail (defaults to latest).
    catalog_selected_version: Option<String>,
    catalog_status: String,
    catalog_busy: bool,
    market_mutating: bool,
    catalog_autoload: bool,
    market_job: Option<MarketJob>,
    plugins: Vec<PluginInfo>,
    discovery_issues: Vec<String>,
    selected: Option<String>,
    type_filter: String,
    market_filter: String,
    status: String,
    loop_hint: String,
    loop_hud: LoopHud,
    log: String,
    output_owner: String,
    last_result: Option<ReportLink>,
    report_request: Option<ReportLink>,
    market_log: String,
    forms: form_session::Forms,
    pending_pick: Option<PathPickTarget>,
    job: Option<RunningJob>,
    agent_exit_code: Option<i32>,
    agent_finished_key: Option<String>,
    agent_preflight_pending: Option<(String, String)>,
    agent_preflight_attestation: Option<String>,
    /// Extra free-form args after form params.
    extra_args: String,
    /// Values for selected plugin params (name → value).
    param_values: HashMap<String, String>,
    preflight_only: bool,
    /// Defer station.json merge to the next frame so plugin clicks stay snappy.
    pending_station_merge: bool,
    /// Cached station.json per plugin id (mtime + value).
    station_cache: HashMap<String, (Option<std::time::SystemTime>, serde_json::Value)>,
    /// Connected instruments from the Instruments panel (this frame).
    live_devices: Vec<LiveDevice>,
    /// Params the user edited this selection (preflight autofill skips these).
    param_touched: HashSet<String>,
    serial_ports: Vec<wiparse_core::serial::PortInfo>,
    serial_ports_at: Option<Instant>,
    project_id: String,
    project_source_lease: wiparse_core::ai::source_lease::SourceLease,
    monitor_source_lease: wiparse_core::ai::source_lease::SourceLease,
    monitor_test_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    workspace_review_lease: wiparse_core::ai::source_lease::SourceLease,
    published_workspace_review: serde_json::Value,
    published_ai_summary: serde_json::Value,
    published_run_status: serde_json::Value,
    ai_summary_dirty: bool,
    new_project_id: String,
    /// Bumped when a Hub job finishes so the report tree can refresh.
    artifact_epoch: u64,
    /// Plugin `advanced: true` params; not indented under CollapsingHeader.
    param_advanced_open: bool,
    workspace: Workspace,
    approved_config_roots: Vec<String>,
    hub_api_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    hub_api_mutations: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl TestToolPanel {
    pub fn new(cfg: &AppConfig) -> Self {
        let mut plugins_dir = cfg.apps.test_tool.plugins_dir.clone();
        if plugins_dir.trim().is_empty() {
            plugins_dir = "test-tools/plugins".into();
        }
        let mut cli_path = cfg.apps.test_tool.cli_path.clone();
        if cli_path.trim().is_empty() {
            cli_path = default_cli_path();
        }
        let mut node_path = cfg.apps.test_tool.node_path.clone();
        if node_path.trim().is_empty() {
            node_path = "node".into();
        }
        let data_root = cfg.apps.test_tool.data_root.clone();
        let marketplace_install_dir = cfg.apps.test_tool.marketplace.install_dir.clone();
        let marketplace_enabled = cfg.apps.test_tool.marketplace.enabled;
        let marketplace_base_url = if cfg.apps.test_tool.marketplace.base_url.trim().is_empty() {
            "http://127.0.0.1:8787".into()
        } else {
            cfg.apps.test_tool.marketplace.base_url.clone()
        };
        let marketplace_channel = if cfg.apps.test_tool.marketplace.channel.trim().is_empty() {
            "stable".into()
        } else {
            cfg.apps.test_tool.marketplace.channel.clone()
        };
        let mut panel = Self {
            host_path_check: None,
            plugins_dir,
            cli_path,
            node_path,
            data_root,
            marketplace_install_dir,
            marketplace_enabled,
            marketplace_base_url,
            marketplace_channel,
            hub_mode: HubMode::Plugins,
            catalog: Vec::new(),
            catalog_selected: None,
            catalog_selected_version: None,
            catalog_status: String::new(),
            catalog_busy: false,
            market_mutating: false,
            catalog_autoload: false,
            market_job: None,
            plugins: Vec::new(),
            discovery_issues: Vec::new(),
            selected: None,
            type_filter: String::new(),
            market_filter: String::new(),
            status: String::new(),
            loop_hint: String::new(),
            loop_hud: LoopHud::default(),
            log: String::new(),
            output_owner: String::new(),
            last_result: None,
            report_request: None,
            market_log: String::new(),
            forms: Default::default(),
            pending_pick: None,
            job: None,
            agent_exit_code: None,
            agent_finished_key: None,
            agent_preflight_pending: None,
            agent_preflight_attestation: None,
            extra_args: String::new(),
            param_values: HashMap::new(),
            preflight_only: false,
            pending_station_merge: false,
            station_cache: HashMap::new(),
            live_devices: Vec::new(),
            param_touched: HashSet::new(),
            serial_ports: Vec::new(),
            serial_ports_at: None,
            project_id: {
                let id = cfg.apps.project.active_id.trim();
                if id.is_empty() {
                    "default".into()
                } else {
                    id.to_owned()
                }
            },
            project_source_lease: Default::default(),
            monitor_source_lease: Default::default(),
            monitor_test_active: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            workspace_review_lease: Default::default(),
            published_workspace_review: serde_json::Value::Null,
            published_ai_summary: serde_json::Value::Null,
            published_run_status: serde_json::Value::Null,
            ai_summary_dirty: false,
            new_project_id: String::new(),
            artifact_epoch: 0,
            param_advanced_open: false,
            workspace: Workspace::default(),
            approved_config_roots: cfg.apps.test_tool.approved_config_roots.clone(),
            hub_api_epoch: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            hub_api_mutations: Default::default(),
        };
        panel.refresh_plugins();
        panel.ai_summary_dirty=true;
        panel.publish_ai_summary();
        panel
    }

    pub fn set_project_id(&mut self, id: String) {
        if self.project_id==wiparse_core::project::sanitize_id(&id,"default") {return;}
        let update=self.begin_source_update();
        self.set_project_id_inner(id);
        self.publish_ai_summary();drop(update);
    }
    fn set_project_id_inner(&mut self, id: String) {
        let id = wiparse_core::project::sanitize_id(&id, "default");
        if self.project_id != id {
            if self.job.is_some() { self.status = "TEST.BUSY".into(); return; }
            self.ai_summary_dirty=true;
            if self.workspace.dirty() { self.workspace_switch("__project",id);self.status="CONFIG.UNSAVED_CHANGES".into();return; }
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(
                &self.project_source_lease.clone(), &self.monitor_source_lease.clone(), || self.project_id = id);
            self.restore_after_refresh();
            self.persist_config();
        }
    }

    pub(crate) fn set_project_source_lease(&mut self, lease: wiparse_core::ai::source_lease::SourceLease) {
        self.project_source_lease = lease;
    }
    pub(crate) fn set_monitor_source_lease(&mut self, lease: wiparse_core::ai::source_lease::SourceLease) {
        self.monitor_source_lease = lease;
    }
    pub(crate) fn set_monitor_test_state(&mut self, state:std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let lease=self.monitor_source_lease.clone();
        lease.mutate_always(|| {
            state.store(self.job.is_some(),std::sync::atomic::Ordering::Release);
            self.monitor_test_active=state;
        });
    }
    pub(crate) fn begin_source_update(&self)->(wiparse_core::ai::source_lease::SourceUpdate,wiparse_core::ai::source_lease::SourceUpdate) {
        (self.project_source_lease.begin_update(),self.workspace_review_lease.begin_update())
    }
    pub(crate) fn capture_workspace_review_source(&self)->Option<wiparse_core::ai::ReviewedSource<serde_json::Value>> {
        wiparse_core::ai::ReviewedSource::capture(&self.workspace_review_lease,||self.published_workspace_review.clone())
    }
    pub(crate) fn publish_ai_summary(&mut self) {
        if !self.ai_summary_dirty && self.published_run_status["project"].as_str()==Some(self.effective_project_id().as_str()) {return;}
        let workspace_state=self.workspace.prepare_agent_publication();
        let review=self.workspace.review_ui_state();
        let next=self.ai_summary();
        let status=self.build_agent_run_status();
        if workspace_state.is_some() || review!=self.published_workspace_review || next!=self.published_ai_summary || status!=self.published_run_status {
            let project_lease=self.project_source_lease.clone();
            let review_lease=self.workspace_review_lease.clone();
            let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&project_lease,&review_lease,||{
                let previous=workspace_state.and_then(|state|self.workspace.replace_agent_publication(state));
                (previous,std::mem::replace(&mut self.published_ai_summary,next),std::mem::replace(&mut self.published_run_status,status),std::mem::replace(&mut self.published_workspace_review,review))
            });
            drop(old);
        }
        self.ai_summary_dirty=false;
    }
    #[allow(dead_code)]
    pub(crate) fn published_ai_summary(&self)->&serde_json::Value { &self.published_ai_summary }

    #[cfg(test)]
    pub(crate) fn prepare_layout_audit(&mut self) {
        self.catalog_autoload = true;
        self.serial_ports_at = Some(Instant::now());
    }

    pub fn current_project_id(&self) -> String {
        self.effective_project_id()
    }

    pub fn artifact_epoch(&self) -> u64 {
        self.artifact_epoch
    }

    fn bump_artifact_epoch(&mut self) {
        self.artifact_epoch = self.artifact_epoch.wrapping_add(1);
    }

    pub fn data_root_path(&self) -> PathBuf {
        PathBuf::from(self.data_root_resolved())
    }

    pub fn running_plugin_id(&self) -> Option<&str> {
        self.job.as_ref().map(|j| j.plugin_id.as_str())
    }

    pub fn running_test_id(&self) -> Option<&str> {
        self.job.as_ref().map(|j| j.test_id.as_str())
    }

    fn hub_report_name<'a>(&'a self, plugin: &'a PluginInfo) -> &'a str {
        self.param_values
            .get("file_prefix")
            .map(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| plugin.report_name_or_fallback())
    }

    fn hub_test_id_for(&self, plugin: &PluginInfo) -> String {
        wiparse_core::project::sanitize_test_id(self.hub_report_name(plugin), &plugin.id)
    }

    pub(crate) fn plugin_versions(&self)->String{
        self.plugins.iter().map(|p|format!("{}@{}",p.id,p.version)).collect::<Vec<_>>().join(", ")
    }
    pub fn plugin_metas(&self) -> Vec<wiparse_core::project::PluginMeta> {
        self.plugins
            .iter()
            .map(|p| {
                let report = p.report_name_or_fallback().to_owned();
                wiparse_core::project::PluginMeta {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    name_zh: p.name_zh.clone(),
                    outputs: p.outputs.clone(),
                    file_prefix: p
                        .params
                        .iter()
                        .find(|x| x.name == "file_prefix")
                        .map(|x| x.default.clone())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| report.clone()),
                    report_name: if p.report_name.trim().is_empty() {
                        report
                    } else {
                        p.report_name.clone()
                    },
                    report_name_zh: p.report_name_zh.clone(),
                }
            })
            .collect()
    }

    fn effective_project_id(&self) -> String {
        std::env::var("WIPARSE_PROJECT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                wiparse_core::project::sanitize_id(&self.project_id, "default")
            })
    }

    pub fn status_text(&self) -> &str {
        if self.hub_mode == HubMode::Market && !self.catalog_status.trim().is_empty() {
            &self.catalog_status
        } else {
            &self.status
        }
    }

    pub fn status_tone(&self) -> crate::theme::StatusTone {
        use crate::theme::StatusTone;
        if self.job.is_some() || self.catalog_busy {
            return StatusTone::Busy;
        }
        let s = self.status_text();
        let low = s.to_ascii_lowercase();
        if low.contains("fail")
            || low.contains("error")
            || s.contains("失败")
            || s.contains("错误")
            || low.contains("e_")
        {
            StatusTone::Error
        } else if s.contains("已安装") || low.contains("installed") || low.contains("ok") {
            StatusTone::Ok
        } else {
            StatusTone::Neutral
        }
    }

    pub fn api_snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "plugins_dir": self.plugins_dir,
            "cli_path": self.cli_path,
            "node_path": self.node_path,
            "data_root": self.data_root,
            "project": self.effective_project_id(),
            "marketplace_install_dir": self.marketplace_install_dir,
            "plugin_count": self.plugins.len(),
            "discovery_issue_count": self.discovery_issues.len(),
            "selected": self.selected,
            "running": self.job.is_some(),
            "status": self.status,
            "loop_hint": self.loop_hint,
            "params": self.param_values,
            "plugins": self.plugins.iter().map(|p| serde_json::json!({
                "id": p.id,
                "name": p.name,
                "name_zh": p.name_zh,
                "report_name": p.report_name,
                "report_name_zh": p.report_name_zh,
                "type": p.type_name,
                "version": p.version,
                "source": p.source,
                "capabilities": p.capabilities,
            })).collect::<Vec<_>>(),
        })
    }

    /// Project, selection and matrix counts. Paths, parameters and secrets stay local.
    pub(crate) fn ai_summary(&self) -> serde_json::Value {
        let plugin = self.selected_plugin();
        let mut brief = self.workspace.ai_brief();
        if let Some(object) = brief.as_object_mut() {
            let name = plugin.map(|plugin| {
                if plugin.name_zh.is_empty() {
                    plugin.name.clone()
                } else {
                    plugin.name_zh.clone()
                }
            });
            object.insert("plugin".into(), serde_json::json!(name));
            object.insert(
                "plugin_version".into(),
                serde_json::json!(plugin.map(|plugin| plugin.version.clone())),
            );
            object.insert("running".into(), serde_json::json!(self.job.is_some()));
            object.insert(
                "status".into(),
                serde_json::json!(self.status.chars().take(240).collect::<String>()),
            );
        }
        brief
    }

    pub fn api_set_plugins_dir(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        if self.job.is_some() || self.workspace.rx.is_some() || self.market_mutating {
            return crate::backend::invoke_err("ui.test_tool.browser", "TEST.BUSY");
        }
        if self.workspace.dirty() {
            return crate::backend::invoke_err("ui.test_tool.browser", "CONFIG.UNSAVED_CHANGES");
        }
        let update=self.begin_source_update();
        let result=self.api_set_plugins_dir_inner(params);
        self.publish_ai_summary();drop(update);result
    }
    fn api_set_plugins_dir_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.ai_summary_dirty=true;
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let dir = params
            .get("dir")
            .or_else(|| params.get("path"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if dir.is_empty() {
            return err("ui.test_tool.browser", "missing dir");
        }
        self.plugins_dir = dir.to_owned();
        self.refresh_plugins();
        self.persist_config();
        ok("ui.test_tool.browser", self.api_snapshot())
    }

    pub fn api_run(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        // Reject invalid commands before touching the UI, source leases or matrix binding.
        let (id, lifecycle) = match self.api_run_target(params) {
            Ok(target) => target,
            Err(message) => return crate::backend::invoke_err("ui.test_tool.run", &message),
        };
        let _update = self.begin_source_update();
        self.ai_summary_dirty = true;
        let result = self.api_run_inner(params, id, lifecycle);
        self.publish_ai_summary();
        result
    }
    fn api_run_target<'a>(&self, params: &'a serde_json::Value) -> Result<(&'a str, &'static str), String> {
        let lifecycle = discovery::requested_lifecycle(params)?;
        if self.job.is_some() || self.market_mutating {
            return Err("TEST.BUSY".into());
        }
        let id = params
            .get("id")
            .or_else(|| params.get("plugin"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if id.is_empty() {
            return Err("missing plugin id".into());
        }
        let plugin = self.plugins.iter().find(|p| p.id == id)
            .ok_or_else(|| format!("PLUGIN.NOT_FOUND: {id}"))?;
        if !plugin.supports(lifecycle) {
            return Err(format!("PLUGIN.UNSUPPORTED_LIFECYCLE: {id} / {lifecycle}"));
        }
        if self.workspace.rx.is_some() || (plugin.configure && self.workspace_external_update_pending()) {
            return Err("CONFIG.WORKSPACE_UPDATE_IN_PROGRESS".into());
        }
        if self.workspace.dirty() {
            return Err("CONFIG.UNSAVED_CHANGES".into());
        }
        Ok((id, lifecycle))
    }
    fn api_run_inner(&mut self, params: &serde_json::Value, id: &str, lifecycle: &str) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        self.select_plugin(id.to_owned());
        if self.selected.as_deref()!=Some(id) { return err("ui.test_tool.run","CONFIG.UNSAVED_CHANGES"); }
        if let Some(binding)=params.get("test_matrix") { self.workspace.api_binding=Some(binding.clone()); }
        // API run needs station values immediately (no UI frame to defer into).
        self.pending_station_merge = false;
        self.merge_station_into_params();
        if let Some(obj) = params.get("params").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    self.param_values.insert(k.clone(), s.to_owned());
                    self.param_touched.insert(k.clone());
                } else if let Some(n) = v.as_i64() {
                    self.param_values.insert(k.clone(), n.to_string());
                    self.param_touched.insert(k.clone());
                } else if let Some(b) = v.as_bool() {
                    self.param_values
                        .insert(k.clone(), if b { "true" } else { "false" }.into());
                    self.param_touched.insert(k.clone());
                } else if !v.is_null() {
                    self.param_values.insert(k.clone(), v.to_string());
                    self.param_touched.insert(k.clone());
                }
            }
        }
        if let Some(extra) = params.get("args").and_then(|v| v.as_str()) {
            self.extra_args = extra.to_owned();
        }
        self.preflight_only = lifecycle == "preflight";
        match self.start_selected(Lang::En) {
            Ok(()) => ok("ui.test_tool.run", self.api_snapshot()),
            Err(e) => err("ui.test_tool.run", &e),
        }
    }

    pub fn api_stop(&mut self) -> crate::backend::InvokeReply {
        let _update=self.begin_source_update();self.ai_summary_dirty=true;let result=self.api_stop_inner();self.publish_ai_summary();result
    }
    fn api_stop_inner(&mut self) -> crate::backend::InvokeReply {
        use crate::backend::invoke_ok as ok;
        self.stop_job(Lang::En);
        self.status = if self.job.is_some() { "stop requested; process still active or status unknown".into() } else { "no active test".into() };
        self.loop_hud = LoopHud {
            step: if self.job.is_some() { "stopping".into() } else { "idle".into() },
            ..LoopHud::default()
        };
        ok("ui.test_tool.stop", self.api_snapshot())
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        devices: &[LiveDevice],
    ) {
        let may_change=ui.input(|input| !input.events.is_empty()) || self.job.is_some() || self.market_job.is_some() || self.pending_station_merge || self.workspace.rx.is_some();
        let update=may_change.then(||self.begin_source_update());
        self.ui_inner(ui,lang,tokens,devices);
        if update.is_some(){self.publish_ai_summary();}
        drop(update);
    }
    fn ui_inner(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        devices: &[LiveDevice],
    ) {
        if ui.input(|input| !input.events.is_empty()) {self.ai_summary_dirty=true;}
        self.live_devices.clear();
        self.live_devices.extend(devices.iter().cloned());
        if self.status.is_empty() {
            self.ai_summary_dirty=true;
            self.status = tr(lang, "test_tool.status_ready");
        }
        // Plugin rows are painter-hit-tested; never let galley text-selection steal clicks.
        ui.style_mut().interaction.selectable_labels = false;
        // Apply deferred station.json AFTER the click frame, so selection feels instant.
        if self.pending_station_merge {
            self.ai_summary_dirty=true;
            self.pending_station_merge = false;
            self.merge_station_into_params();
        }
        self.poll_job(lang);
        self.poll_market_job(lang);
        if self.job.is_some() || self.market_job.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }

        if let Some(target) = self.pending_pick.take() {
            self.run_path_pick(target);
        }

        if self.marketplace_enabled
            && !self.catalog_autoload
            && !self.catalog_busy
            && !self.marketplace_base_url.trim().is_empty()
        {
            self.catalog_autoload = true;
            self.refresh_catalog(lang);
        }

        let avail = ui.available_size();
        let (full, _) = ui.allocate_exact_size(avail, egui::Sense::hover());
        if !full.is_positive() {
            return;
        }

        let side_w = ui_theme::resizable_sidebar_width(ui, "test_tool", full,
            SIDE_W, ui_theme::SIDEBAR_MIN_W, 280.0, PANEL_GAP, tokens);
        let view_w = (full.width() - side_w - PANEL_GAP).max(1.0);
        let side_rect = egui::Rect::from_min_size(full.min, egui::vec2(side_w, full.height()));
        let view_rect = egui::Rect::from_min_size(
            egui::pos2(full.min.x + side_w + PANEL_GAP, full.min.y),
            egui::vec2(view_w, full.height()),
        );

        // A job started outside this view must still expose its Stop control.
        if self.job.is_some() {
            self.hub_mode = HubMode::Plugins;
        }
        match self.hub_mode {
            HubMode::Plugins => {
                panel_in_rect(ui, side_rect, |ui| self.browser_panel(ui, lang, tokens));
                panel_in_rect(ui, view_rect, |ui| self.runner_panel(ui, lang, tokens));
            }
            HubMode::Market => {
                panel_in_rect(ui, side_rect, |ui| self.market_browser_panel(ui, lang, tokens));
                panel_in_rect(ui, view_rect, |ui| self.market_detail_panel(ui, lang, tokens));
            }
        }
    }

    fn paint_hub_mode_tabs(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        width: f32,
    ) {
        let local = self.hub_mode == HubMode::Plugins;
        let changed = ui.add_enabled_ui(self.job.is_none(), |ui| {
            ui_theme::segmented_two(
                ui, tokens, &tr(lang, "test_tool.plugins"), &tr(lang, "test_tool.market"),
                local, egui::vec2(width, ui_theme::CTRL_H),
            )
        }).inner;
        if let Some(want_plugins) = changed {
            self.hub_mode = if want_plugins { HubMode::Plugins } else { HubMode::Market };
            if !want_plugins && self.marketplace_enabled && self.catalog.is_empty() && !self.catalog_busy {
                self.refresh_catalog(lang);
            }
        }
    }

    fn paint_project_combo(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, width: f32) {
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr(lang, "test_tool.project")).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button(format!("+ {}", tr(lang, "report.project_new")), |ui| {
                        ui.set_width(204.0);
                        ui.label(tr(lang, "report.project_new_hint"));
                        let (edit, create) = hub_edit_with_btn(
                            ui, tokens, &mut self.new_project_id,
                            if lang == Lang::Zh { "项目 ID" } else { "Project ID" },
                            &tr(lang, "report.project_new"), ui.available_width(),
                        );
                        if create || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                            self.create_hub_project(lang);
                            if self.new_project_id.is_empty() {
                                ui.close_menu();
                            }
                        }
                    });
                });
            });
            let current = self.effective_project_id();
            let projects = self.project_choices();
            let label = |p: &wiparse_core::project::ProjectDoc| {
                if p.name == p.id { p.name.clone() } else { format!("{}  ({})", p.name, p.id) }
            };
            let current_label = projects.iter().find(|p| p.id == current)
                .map(label).unwrap_or_else(|| current.clone());
            let mut picked = current.clone();
            ui.spacing_mut().interact_size.y = ui_theme::CTRL_H;
            egui::ComboBox::from_id_salt("hub_project")
                .width(width)
                .height(280.0)
                .truncate()
                .selected_text(&current_label)
                .show_ui(ui, |ui| {
                    for p in projects {
                        let title = label(p);
                        ui.selectable_value(&mut picked, p.id.clone(), &title).on_hover_text(title);
                    }
                })
                .response.on_hover_text(current_label);
            if picked != current {
                self.set_project_id(picked);
            }
        });
    }

    fn create_hub_project(&mut self, lang: Lang) {
        let raw = self.new_project_id.trim().to_owned();
        if !wiparse_core::project::is_valid_id(&raw) {
            self.status = tr(lang, "report.project_id_invalid");
            return;
        }
        let root = self.data_root_path();
        let doc = wiparse_core::project::ensure_project(&root, &raw, Some(&raw));
        self.new_project_id.clear();
        self.set_project_id(doc.id);
        self.bump_artifact_epoch();
        self.status = format!("{} · {}", tr(lang, "report.project_new"), self.project_id);
    }

    fn paint_search(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, can_refresh: bool) -> bool {
        let width = ui.available_width();
        let refresh = tr(lang, "btn.refresh_browser");
        let button_w = text_btn_w(ui, &refresh);
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let w = (width - button_w - 6.0).max(30.0);
            ui.add_sized([w, ui_theme::CTRL_H], ui_theme::singleline_sized(&mut self.type_filter, w)
                .hint_text(tr(lang, "test_tool.search")));
            clicked = ui_theme::ghost_btn_sized_enabled(ui, tokens, refresh,
                egui::vec2(button_w, ui_theme::CTRL_H), can_refresh).clicked();
        });
        if !self.type_filter.is_empty() {
            if ui.link(if lang == Lang::Zh { "清除搜索" } else { "Clear search" }).clicked() {
                self.type_filter.clear();
            }
        }
        clicked
    }

    fn paint_runtime(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, refresh: bool) {
        let zh = lang == Lang::Zh;
        let inputs = (self.node_path.clone(), self.cli_path.clone(), self.data_root.clone());
        if refresh || self.host_path_check.as_ref().is_none_or(|(last, _)| last != &inputs) {
            let issues = host_path_issues(&inputs.0, &inputs.1, &inputs.2);
            self.host_path_check = Some((inputs, issues));
        }
        let issues = self.host_path_check.as_ref().map(|(_, entries)| {
            entries.iter().map(|key| tr(lang, key)).collect::<Vec<_>>().join(", ")
        }).unwrap_or_default();
        let title = match (zh, issues.is_empty()) {
            (true, true) => "目录与运行环境", (false, true) => "Folders and runtime",
            (true, false) => "运行环境 · 检查路径", (false, false) => "Runtime · check paths",
        };
        let color = if issues.is_empty() { tokens.text_muted } else { tokens.warning };
        if ui.ctx().data_mut(|d|d.remove_temp::<bool>(egui::Id::new("hub.open_runtime"))).unwrap_or(false) {
            let mut state=egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(),ui.make_persistent_id("hub_runtime"),true);
            state.set_open(true);
            state.store(ui.ctx());
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        egui::CollapsingHeader::new(RichText::new(title).size(ui_theme::FONT_CAPTION).color(color))
            .id_salt("hub_runtime").show(ui, |ui| {
                if !issues.is_empty() {
                    let hint = if zh { "未找到" } else { "Not found" };
                    ui.colored_label(tokens.warning, format!("{hint} · {issues}"));
                }
                ui.add_enabled_ui(self.job.is_none() && !self.catalog_busy && !self.workspace.dirty() && self.workspace.rx.is_none(), |ui| {
                    ui.label(RichText::new(tr(lang, "test_tool.plugins_dir")).small().color(tokens.text_muted));
                    let (path_edit, browse) = hub_edit_with_btn(
                        ui, tokens, &mut self.plugins_dir, tr(lang, "test_tool.plugins_hint"),
                        &tr(lang, "test_tool.browse"), ui.available_width(),
                    );
                    if browse {
                        self.pending_pick = Some(PathPickTarget::PluginsDir);
                        ui.ctx().request_repaint();
                    }
                    let root_changed = paint_host_path_field(ui, lang, tokens, "test_tool.data_root", &mut self.data_root, ".");
                    let mut persist = root_changed || path_edit.lost_focus();
                    persist |= paint_host_path_field(ui, lang, tokens, "test_tool.node_path", &mut self.node_path, "node");
                    persist |= paint_host_path_field(ui, lang, tokens, "test_tool.cli_path", &mut self.cli_path, "wiparse");
                    persist |= paint_host_path_field(ui, lang, tokens, "test_tool.extra_args", &mut self.extra_args, "--flag value");
                    if root_changed || path_edit.lost_focus() {
                        self.refresh_plugins();
                    }
                    if persist {
                        self.persist_config();
                        ui.ctx().request_repaint();
                    }
                });
            });
    }

    fn paint_discovery(&self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let count = self.discovery_issues.len();
        if count == 0 { return; }
        let zh = lang == Lang::Zh;
        let title = if zh { "扫描诊断" } else { "Scan issues" };
        egui::CollapsingHeader::new(RichText::new(format!("{title} · {count}")).color(tokens.warning))
            .id_salt("hub_discovery").show(ui, |ui| {
                if ui.button(if zh { "复制诊断" } else { "Copy diagnostics" }).clicked() {
                    ui.ctx().copy_text(self.discovery_issues.join("\n"));
                }
                for issue in self.discovery_issues.iter().take(12) {
                    ui.add(egui::Label::new(RichText::new(issue).small()).wrap().selectable(true));
                    ui.separator();
                }
                if count > 12 {
                    ui.weak(if zh { "仅显示前 12 条，复制可查看全部。" } else { "First 12 shown. Copy for all issues." });
                }
            });
    }

    fn browser_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let zh = lang == Lang::Zh;
        Frame::NONE
            .fill(tokens.surface_bg)
            .stroke(Stroke::new(1.0_f32, tokens.divider))
            .corner_radius(ui_theme::RADIUS_CARD)
            .inner_margin(Margin::symmetric(CARD_MARGIN_X, 6))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 6.0);
                let width = ui.available_width();
                self.paint_hub_mode_tabs(ui, lang, tokens, width);
                self.paint_project_combo(ui, lang, tokens, width);
                let running = self.job.is_some();
                let refresh = self.paint_search(ui, lang, tokens, !running && !self.market_mutating && !self.workspace.dirty() && self.workspace.rx.is_none());
                if refresh { self.refresh_plugins(); }
                let mut pick = None;
                let mut uninstall = None;
                egui::ScrollArea::vertical()
                    .id_salt("test_tool_plugins")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().indent = 12.0;
                        self.paint_runtime(ui, lang, tokens, refresh);
                        self.paint_discovery(ui, lang, tokens);
                        ui.separator();
                        let search = self.type_filter.trim().to_lowercase();
                        let visible: Vec<_> = self.plugins.iter().filter(|p| {
                            matches_search(&search, &p.id, &p.name, &p.name_zh, &p.type_name)
                        }).collect();
                        let title = if zh { "可用插件" } else { "Available plugins" };
                        let count = if search.is_empty() { self.plugins.len().to_string() }
                            else { format!("{} / {}", visible.len(), self.plugins.len()) };
                        ui.label(RichText::new(format!("{title}   {count}")).strong());
                        if visible.is_empty() {
                            let msg = if !self.plugins.is_empty() {
                                if zh { "没有匹配的插件" } else { "No matching plugins" }
                            } else if !self.discovery_issues.is_empty() {
                                if zh { "检查扫描诊断与插件目录" } else { "Check scan issues and the plugin folder." }
                            } else if zh { "未安装插件" } else { "No plugins installed" };
                            ui.weak(msg);
                            return;
                        }
                        ui.spacing_mut().item_spacing.y = 3.0;
                        let updates: HashSet<_> = self.catalog.iter().filter(|r| r.has_update())
                            .map(|r| r.id.as_str()).collect();
                        for p in visible {
                            let selected = self.selected.as_ref() == Some(&p.id);
                            let title = plugin_title(p, lang);
                            let market = p.source == "marketplace";
                            let source = tr(lang, if market { "test_tool.source_market" } else { "test_tool.source_local" });
                            let meta = format!("{source} · v{}", p.version);
                            let badge = tr(lang, "test_tool.market_update_badge");
                            let badge = updates.contains(p.id.as_str()).then_some((badge.as_str(), tokens.warning));
                            let resp = ui.push_id(&p.id, |ui| {
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), PLUGIN_ROW_H), egui::Sense::click());
                                if ui.is_rect_visible(rect) {
                                    paint_plugin_row(ui, tokens, rect, resp.hovered() || resp.has_focus(),
                                        selected, title, &meta, badge);
                                }
                                resp
                            }).inner;
                            if !running && !self.market_mutating && resp.clicked() { pick = Some(p.id.clone()); }
                            resp.context_menu(|ui| {
                                if market {
                                    if ui.add_enabled(!running && !self.catalog_busy && !self.workspace.dirty(),
                                        egui::Button::new(tr(lang, "test_tool.market_uninstall"))).clicked() {
                                        uninstall = Some(p.id.clone());
                                        ui.close_menu();
                                    }
                                } else {
                                    ui.weak(tr(lang, "test_tool.uninstall_bundled"));
                                }
                            });
                            resp.on_hover_text(format!("{title}\n{} · {meta}\n{}\n{}", p.id, p.dir.display(), p.description));
                        }
                    });
                if let Some(id) = pick {
                    self.select_plugin(id);
                    ui.ctx().request_repaint();
                }
                if let Some(id) = uninstall {
                    self.uninstall_marketplace_plugin(&id, lang);
                }
            });
    }

    fn selection_hidden(&self) -> bool {
        let search = self.type_filter.trim().to_lowercase();
        self.selected_plugin().is_some_and(|p| {
            !matches_search(&search, &p.id, &p.name, &p.name_zh, &p.type_name)
        })
    }

    fn paint_empty_runner(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, hidden: bool) {
        let zh = lang == Lang::Zh;
        let text = |cn, en| if zh { cn } else { en };
        let (title, hint) = if hidden {
            (text("当前插件被搜索条件隐藏", "Selected plugin hidden by search"),
             text("清除搜索或选择列表中的插件后才能启动。", "Clear the search or select a matching plugin to start."))
        } else if !self.plugins.is_empty() {
            (text("选择插件", "Choose a plugin"), text("在左侧选择要配置的插件。", "Select a plugin on the left to configure it."))
        } else if self.discovery_issues.is_empty() {
            (text("尚未安装插件", "No plugins installed"),
             text("选择包含各插件子目录的文件夹，每个插件应提供 plugin.json。", "Choose a folder containing one subfolder with plugin.json per plugin."))
        } else {
            (text("没有可加载的插件", "No loadable plugins"),
             text("展开左侧扫描诊断，检查目录和清单后刷新。", "Open Scan issues, check the folder and manifests, then refresh."))
        };
        ui.add_space(if self.log.is_empty() { (ui.available_height() * 0.22).min(164.0) } else { 6.0 });
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(title).size(ui_theme::FONT_SECTION).strong());
            if let Some(p) = self.selected_plugin() {
                ui.add(egui::Label::new(plugin_title(p, lang)).truncate()).on_hover_text(&p.id);
            }
            ui.label(RichText::new(hint).color(tokens.text_muted));
            ui.add_space(6.0);
            if hidden {
                if ui.button(text("清除搜索", "Clear search")).clicked() { self.type_filter.clear(); }
            } else if self.plugins.is_empty() {
                if ui_theme::primary_btn_sized(ui, tokens, text("选择插件目录", "Choose plugin folder"),
                    egui::vec2(184.0, ui_theme::CTRL_H)).clicked() {
                    self.pending_pick = Some(PathPickTarget::PluginsDir);
                    ui.ctx().request_repaint();
                }
                if self.marketplace_enabled {
                    if ui.link(tr(lang, "test_tool.market")).clicked() {
                        self.hub_mode = HubMode::Market;
                    }
                } else {
                    ui.weak(text("插件市场已关闭", "Marketplace is off"));
                }
            }
        });
        if !self.log.is_empty() {
            ui.separator();
            self.paint_runner_output(ui, lang, tokens);
        }
    }

    fn runner_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        Frame::NONE
            .fill(tokens.surface_bg)
            .corner_radius(ui_theme::RADIUS_CARD)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 5.0);
                let sel_idx = self.selected.as_ref().and_then(|id| self.plugins.iter().position(|p| p.id == *id));
                let hidden = self.selection_hidden();
                if self.job.is_none() && (sel_idx.is_none() || hidden) {
                    self.paint_empty_runner(ui, lang, tokens, hidden);
                    return;
                }
                if hidden {
                    ui.colored_label(tokens.warning, if lang == Lang::Zh {
                        "运行中的插件不在搜索结果中"
                    } else { "The active plugin is hidden by search" });
                }
                if sel_idx.is_some_and(|i| self.plugins[i].configure) {
                    self.paint_workspace(ui, lang, tokens);
                    return;
                }
                self.paint_runner_header(ui, lang, tokens, sel_idx);
                ui.separator();
                let (body, _) = ui.allocate_exact_size(ui.available_size().max(egui::Vec2::splat(1.0)), egui::Sense::hover());
                let (config, output) = runner_body_rects(body, RUNNER_SPLIT_GAP);
                panel_in_rect(ui, config, |ui| self.paint_runner_config(ui, lang, tokens, sel_idx));
                panel_in_rect(ui, output, |ui| self.paint_runner_output(ui, lang, tokens));
            });
    }

    fn paint_runner_header(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        sel_idx: Option<usize>,
    ) {
        if let Some(plugin) = sel_idx.map(|i| &self.plugins[i]).filter(|p| p.configure).cloned() {
            self.paint_workspace_heading(ui, lang, tokens, &plugin);
            return;
        }
        let zh = lang == Lang::Zh;
        let running = self.job.is_some();
        let plugin = sel_idx.map(|i| &self.plugins[i]);
        let run = running || plugin.is_some_and(|p| p.supports("run"));
        let pre = !running && plugin.is_some_and(|p| p.supports("preflight"));
        let blocked = if self.market_mutating {
            Some(if zh { "请等待市场任务完成" } else { "Wait for the marketplace task to finish" }.to_owned())
        } else if self.selection_hidden() {
            Some(if zh { "请先清除搜索" } else { "Clear the search first" }.to_owned())
        } else {
            self.form_issue(lang)
        };
        let enabled = blocked.is_none();
        let run_lbl = tr(lang, if running { "test_tool.stop" } else { "test_tool.run" });
        let pre_lbl = tr(lang, "test_tool.preflight");
        let run_w = if run { text_btn_w(ui, &run_lbl) } else { 0.0 };
        let pre_w = if pre { text_btn_w(ui, &pre_lbl) } else { 0.0 };
        let buttons = run_w + pre_w + if run && pre { 6.0 } else { 0.0 };
        let width = ui.available_width().max(1.0);
        let compact = width < buttons + 286.0;
        let chip_w = (width - buttons - 10.0).clamp(0.0, 108.0);
        let h = if compact && buttons > 0.0 { 80.0 } else { 46.0 };
        let (row, _) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
        let ctr_y = if compact { row.bottom() - 14.0 } else { row.center().y };
        let controls = egui::Rect::from_min_size(
            egui::pos2(row.right() - buttons, ctr_y - 14.0), egui::vec2(buttons, ui_theme::CTRL_H));
        let status = egui::Rect::from_min_size(
            egui::pos2(controls.left() - chip_w - 8.0, controls.top()), egui::vec2(chip_w, ui_theme::CTRL_H));
        let title_w = if compact && buttons > 0.0 { width } else { (status.left() - row.left() - 8.0).max(24.0) };
        let heading = egui::Rect::from_min_size(row.min, egui::vec2(title_w, 46.0));
        panel_in_rect(ui, heading, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if let Some(p) = plugin {
                let title = plugin_title(p, lang);
                ui.add(egui::Label::new(RichText::new(title).strong().size(ui_theme::FONT_SECTION))
                    .truncate()).on_hover_text(format!("{title}\n{}", p.description));
                let source = tr(lang, if p.source == "marketplace" { "test_tool.source_market" } else { "test_tool.source_local" });
                let meta = format!("{source}  ·  v{}  ·  {}", p.version, p.id);
                ui.add(egui::Label::new(RichText::new(&meta).small().color(tokens.text_muted))
                    .truncate()).on_hover_text(format!("{meta}\n{}", p.dir.display()));
            } else {
                ui.strong(tr(lang, "test_tool.runner_title"));
            }
        });
        if chip_w >= 68.0 {
            place_in_rect(ui, status, egui::Layout::right_to_left(egui::Align::Center),
                |ui| self.paint_status_chip(ui, lang, tokens));
        }
        let mut launch = None;
        let mut stop = false;
        let reason = blocked.as_deref().unwrap_or("");
        if buttons > 0.0 {
            place_in_rect(ui, controls, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let size = egui::vec2(run_w, ui_theme::CTRL_H);
                if running {
                    stop = ui_theme::stop_btn_sized(ui, tokens, run_lbl, size).clicked();
                } else if run && ui_theme::primary_btn_sized_enabled(ui, tokens, run_lbl, size, enabled)
                    .on_disabled_hover_text(reason).clicked() {
                    launch = Some(false);
                }
                if pre && ui_theme::secondary_btn_sized_enabled(ui, tokens, pre_lbl,
                    egui::vec2(pre_w, ui_theme::CTRL_H), enabled)
                    .on_hover_text(tr(lang, "test_tool.preflight_help"))
                    .on_disabled_hover_text(reason).clicked() {
                    launch = Some(true);
                }
            });
        } else {
            ui.weak(if zh { "此插件未声明预检或运行" } else { "No preflight or run action declared" });
        }
        let error_id = ui.make_persistent_id(("hub_launch_error", &self.selected, self.effective_project_id()));
        if stop {
            self.stop_job(lang);
            self.status = if zh { "已请求停止，等待进程退出".into() } else { "Stop requested, waiting for process exit".into() };
        } else if let Some(preflight) = launch.filter(|_| enabled) {
            self.preflight_only = preflight;
            ui.data_mut(|d| d.remove::<String>(error_id));
            if let Err(e) = self.start_selected(lang) {
                ui.data_mut(|d| d.insert_temp(error_id, e.clone()));
                self.status = e;
            }
        }
        if let Some(error) = ui.data_mut(|d| d.get_temp::<String>(error_id)) {
            if running || self.status != error {
                ui.data_mut(|d| d.remove::<String>(error_id));
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui.button(if zh { "复制错误" } else { "Copy error" }).clicked() {
                        ui.ctx().copy_text(error.clone());
                    }
                    ui.add(egui::Label::new(RichText::new(&error).color(tokens.stop_bg)).truncate())
                        .on_hover_text(error);
                });
            }
        }
    }

    fn paint_runner_config(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        sel_idx: Option<usize>,
    ) {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 4.0);

        if self.job.is_some() || !self.loop_hud.step.is_empty() {
            self.paint_loop_hud(ui, lang, tokens);
        }

        let Some(sel_idx) = sel_idx else {
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(lang, "test_tool.select_hint"))
                    .size(ui_theme::FONT_BODY)
                    .color(tokens.text_muted),
            );
            return;
        };

        let zh = lang == Lang::Zh;
        let editable = self.job.is_none() && !self.workspace.dirty();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.set_min_height(ui_theme::CTRL_H);
            ui.label(RichText::new(tr(lang, "test_tool.params")).strong().size(ui_theme::FONT_TITLE));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(editable, egui::Button::new(if zh { "恢复默认" } else { "Reset defaults" }).frame(false))
                    .on_hover_text(if zh { "恢复当前插件的用例和参数默认值" } else { "Restore the default case and parameters for this plugin" })
                    .clicked() {
                    self.reset_form_defaults();
                }
                if !self.param_touched.is_empty() && ui.available_width() > 60.0 {
                    ui.add_space(6.0);
                    ui.label(RichText::new(if zh { "已修改" } else { "Edited" }).small().color(tokens.accent));
                }
            });
        });
        if let Some(issue) = self.form_issue(lang) {
            ui.add(egui::Label::new(RichText::new(&issue).color(tokens.stop_bg)).truncate().selectable(true))
                .on_hover_text(&issue);
        }
        self.paint_case_row(ui, lang, tokens, sel_idx);

        let param_idxs: Vec<usize> = self.plugins[sel_idx]
            .params
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.name != "preflight_only" && p.name != "file_prefix" && !p.hidden
            })
            .map(|(i, _)| i)
            .collect();

        if param_idxs.is_empty() {
            return;
        }

        let (param_groups, advanced_idxs) = {
            let plugin = &self.plugins[sel_idx];
            grouped_visible_params(plugin, &param_idxs, lang)
        };

        let mut measure_idxs: Vec<usize> = param_groups.iter().flat_map(|(_, indices)| indices.iter().copied()).collect();
        if self.param_advanced_open { measure_idxs.extend_from_slice(&advanced_idxs); }
        let label_w = self.measure_param_label_col(ui, lang, sel_idx, &measure_idxs);
        let param_h = ui.available_height().max(1.0);
        let mut pending_param: Option<String> = None;
        let mut adv_open = self.param_advanced_open;
        egui::ScrollArea::vertical()
            .id_salt(("test_tool_params", &self.plugins[sel_idx].id))
            .max_height(param_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.job.is_some() { ui.disable(); }
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 8.0);
                ui.spacing_mut().indent = 0.0;
                for (title, idxs) in &param_groups {
                    paint_form_section(ui, tokens, title);
                    for &pi in idxs {
                        self.paint_param_field(
                            ui,
                            lang,
                            tokens,
                            sel_idx,
                            pi,
                            label_w,
                            &mut pending_param,
                        );
                    }
                }
                if !advanced_idxs.is_empty() {
                    if paint_advanced_toggle(ui, tokens, lang, adv_open) {
                        adv_open = !adv_open;
                    }
                    if adv_open {
                        for &pi in &advanced_idxs {
                            self.paint_param_field(
                                ui,
                                lang,
                                tokens,
                                sel_idx,
                                pi,
                                label_w,
                                &mut pending_param,
                            );
                        }
                    }
                }
            });
        self.param_advanced_open = adv_open;
        if let Some(name) = pending_param {
            self.pending_pick = Some(PathPickTarget::Param(name));
            ui.ctx().request_repaint();
        }
    }

    fn paint_preparation(&self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let Some(p) = self.selected_plugin() else { return; };
        let zh = lang == Lang::Zh;
        let text = |cn, en| if zh { cn } else { en };
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 8.0);
        ui.add_space(4.0);
        ui.label(RichText::new(text("运行前核对", "Before you start")).strong().size(ui_theme::FONT_SECTION));
        ui.separator();
        let mut item = |key: &str, value: &str| {
            ui.horizontal_top(|ui| {
                let w = if zh { 62.0 } else { 80.0 };
                let (cell, _) = ui.allocate_exact_size(egui::vec2(w, 18.0), egui::Sense::hover());
                ui.painter_at(cell).text(cell.left_center(), Align2::LEFT_CENTER, key,
                    FontId::proportional(ui_theme::FONT_BODY), tokens.text_muted);
                ui.add(egui::Label::new(value).wrap().selectable(true));
            });
        };
        item(&tr(lang, "test_tool.project"), &self.effective_project_id());
        item(&tr(lang, "test_tool.case"), &self.hub_test_id_for(p));
        item(text("插件", "Plugin"), &p.id);
        let mut actions = Vec::new();
        if p.supports("preflight") { actions.push(tr(lang, "test_tool.preflight")); }
        if p.supports("run") { actions.push(tr(lang, "test_tool.run")); }
        if !actions.is_empty() {
            item(text("可用操作", "Actions"), &actions.join("  ·  "));
        }
        if !p.outputs.is_empty() {
            let outputs: Vec<_> = p.outputs.iter().map(|o| {
                if zh && !o.label_zh.is_empty() { o.label_zh.as_str() }
                else if !o.label.is_empty() { o.label.as_str() } else { o.id.as_str() }
            }).collect();
            item(text("声明产物", "Artifacts"), &outputs.join("  ·  "));
        }
        ui.separator();
        if let Some(issue) = self.form_issue(lang) {
            ui.add(egui::Label::new(RichText::new(issue).color(tokens.stop_bg)).wrap().selectable(true));
        } else if let Some((_, bad)) = &self.host_path_check {
            if !bad.is_empty() {
                let fields = bad.iter().map(|k| tr(lang, k)).collect::<Vec<_>>().join(", ");
                let hint = text("在左侧运行环境检查", "Check under Runtime");
                ui.colored_label(tokens.warning, format!("{hint} · {fields}"));
            }
        }
        ui.label(RichText::new(text("确认目标、参数与设备授权后再操作。", "Check the target, parameters and device authorization before starting.")).color(tokens.text_muted));
        egui::CollapsingHeader::new(text("插件说明与入口", "Plugin details"))
            .id_salt(("plugin_details", &p.id)).show(ui, |ui| {
                if !p.description.is_empty() {
                    ui.add(egui::Label::new(&p.description).wrap().selectable(true));
                }
                ui.add(egui::Label::new(RichText::new(&p.entry).monospace().color(tokens.text_muted)).wrap().selectable(true));
            });
    }

    fn paint_runner_output(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let zh = lang == Lang::Zh;
        let running = self.job.is_some();
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        ui.horizontal(|ui| {
            ui.set_min_height(ui_theme::CTRL_H);
            ui.label(RichText::new(if zh { "运行输出" } else { "Run output" }).strong().size(ui_theme::FONT_TITLE));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!self.log.is_empty(), |ui| {
                    if ui.button(tr(lang, "test_tool.clear_log")).clicked() {
                        self.log.clear();
                        self.forms.log_cache = None;
                    }
                    if ui.button(if zh { "复制" } else { "Copy" }).clicked() {
                        ui.ctx().copy_text(format!("{}\n{}", self.output_owner, self.log));
                    }
                });
            });
        });
        if !running {
            if let Some(target)=self.last_result.as_ref().filter(|t| t.host.as_deref()==self.agent_finished_key.as_deref() && t.matches(self)) {
                if ui_theme::secondary_btn_sized(ui,tokens,if zh {"查看本次结果"}else{"View run results"},egui::vec2(ui.available_width(),ui_theme::CTRL_H))
                    .on_hover_text(&target.stamp).clicked() { self.report_request=Some(target.clone()); }
            }
        }
        let show_history = !self.log.is_empty() || running;
        if show_history {
            let owner = if self.output_owner.is_empty() {
                if zh { "宿主诊断" } else { "Host diagnostics" }.to_owned()
            } else {
                let kind = match (running, zh) {
                    (true, true) => "正在运行", (true, false) => "Active",
                    (false, true) => "历史记录", (false, false) => "History",
                };
                format!("{kind}  ·  {}", self.output_owner)
            };
            ui.add(egui::Label::new(RichText::new(&owner).small().color(tokens.accent))
                .truncate().selectable(true)).on_hover_text(owner);
        }
        Frame::NONE
            .fill(if show_history { tokens.canvas_bg } else { tokens.header_bg })
            .corner_radius(ui_theme::RADIUS_CARD)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                egui::ScrollArea::vertical()
                    .id_salt(("test_tool_log", show_history, &self.output_owner))
                    .stick_to_bottom(show_history)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !self.log.is_empty() {
                            let wrap_w = (ui.available_width() - 4.0).max(40.0);
                            let galley = self.output_galley(ui, tokens, wrap_w);
                            ui.add(egui::Label::new(galley).selectable(true));
                        } else if running {
                            ui.weak(if zh { "等待进程输出…" } else { "Waiting for process output…" });
                        } else {
                            self.paint_preparation(ui, lang, tokens);
                        }
                    });
            });
    }

    fn paint_case_row(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, sel_idx: usize) {
        let hint = self
            .plugins
            .get(sel_idx)
            .map(|p| p.report_name_or_fallback().to_owned())
            .unwrap_or_default();
        let running = self.job.is_some();
        let mut touched = false;
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.set_min_height(ui_theme::CTRL_H);
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(lang, "test_tool.case"))
                            .size(ui_theme::FONT_CAPTION)
                            .color(tokens.text_muted),
                    )
                    .truncate(),
                );
                let w = ui.available_width().max(1.0);
                let value = self.param_values.entry("file_prefix".into()).or_default();
                let edit = ui.add_sized(
                    [w, ui_theme::CTRL_H],
                    ui_theme::singleline_sized(value, w).hint_text(&hint),
                );
                touched = edit.changed();
            });
        });
        if touched {
            self.param_touched.insert("file_prefix".into());
        }
        let slug = case_slug(self, sel_idx);
        let exists = self.case_exists(&slug);
        let mark = if exists {
            tr(lang, "test_tool.case_existing")
        } else {
            tr(lang, "test_tool.case_new")
        };
        let path = format!("{mark}  ·  tests/{slug}/");
        ui.add(egui::Label::new(RichText::new(&path).small().color(tokens.text_muted))
            .truncate()).on_hover_text(path);
    }

    fn paint_param_field(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        sel_idx: usize,
        param_idx: usize,
        label_w: f32,
        pending_param: &mut Option<String>,
    ) {
        let Some(p) = self
            .plugins
            .get(sel_idx)
            .and_then(|pl| pl.params.get(param_idx))
        else {
            return;
        };
        let name = p.name.clone();
        let type_name = p.type_name.trim().to_ascii_lowercase();
        let label = if matches!(lang, Lang::Zh) && !p.label_zh.is_empty() {
            p.label_zh.clone()
        } else if !p.label.is_empty() {
            p.label.clone()
        } else {
            p.name.clone()
        };
        let help = if matches!(lang, Lang::Zh) && !p.help_zh.is_empty() { p.help_zh.clone() } else { p.help.clone() };
        let hint = if help.is_empty() {
            p.default.clone()
        } else {
            help.clone()
        };
        let is_path = is_path_param(p);
        let is_bool = type_name == "boolean" || type_name == "bool";
        let is_device = type_name == "device";
        let is_enum = type_name == "enum";
        let is_serial = type_name == "serial_port" || type_name == "serial";
        let is_json = type_name == "json";
        let is_text = type_name == "text";
        let multiline = is_json || is_text;
        let filter_kind = self.device_filter_kind(p);
        let options = p.options.clone();

        if is_json && p.widget == "line_triggers" {
            ui.push_id(("line_triggers", sel_idx, &name), |ui| {
                let raw = self.param_values.entry(name.clone()).or_default();
                if line_trigger_editor::show(ui, lang, tokens, &label, raw) {
                    self.param_touched.insert(name.clone());
                }
            });
            return;
        }

        if is_serial {
            self.refresh_serial_ports_if_needed();
        }

        // Place label / field / browse from the row rect. Never subtract
        // `available_width` inside a horizontal layout — item_spacing makes
        // that arithmetic drift and wraps a second empty control.
        let row_w = ui.available_width().max(1.0);
        let field_h = if multiline {
            JSON_PARAM_H
        } else {
            ui_theme::CTRL_H
        };
        let stacked = row_w
            < label_w
                + PARAM_GAP_X
                + 72.0
                + if is_path {
                    PATH_BROWSE_W + PARAM_GAP_X
                } else {
                    0.0
                };
        let row_h = field_h + if stacked { ui_theme::CTRL_H + 4.0 } else { 0.0 };
        let (row, _) = ui.allocate_exact_size(egui::vec2(row_w, row_h), egui::Sense::hover());
        let (label_rect, field_rect, btn_rect) = param_row_rects(row, label_w, is_path, stacked);
        let font = FontId::proportional(ui_theme::FONT_CAPTION);
        let galley_w = ui.fonts(|f| {
            f.layout_no_wrap(label.clone(), font.clone(), tokens.text_muted)
                .size()
                .x
        });
        let painter = ui.painter_at(label_rect);
        let label_pos = if multiline || stacked {
            egui::pos2(label_rect.min.x, label_rect.min.y + 6.0)
        } else {
            egui::pos2(label_rect.min.x, label_rect.center().y)
        };
        let label_align = if multiline || stacked {
            Align2::LEFT_TOP
        } else {
            Align2::LEFT_CENTER
        };
        painter.text(label_pos, label_align, &label, font, tokens.text_muted);
        if galley_w > label_rect.width() - 2.0 {
            ui.interact(
                label_rect,
                ui.id().with(("param_label", &name)),
                egui::Sense::hover(),
            )
            .on_hover_text(&label);
        }

        let hover_resp: Option<egui::Response>;
        if is_bool {
            let mut on = is_truthy(
                self.param_values
                    .get(&name)
                    .map(|s| s.as_str())
                    .unwrap_or(""),
            );
            let resp = place_in_rect(
                ui,
                field_rect,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().interact_size.y = field_rect.height();
                    ui.add_space(6.0);
                    ui.checkbox(&mut on, "")
                },
            );
            if resp.changed() {
                self.param_values
                    .insert(name.clone(), if on { "true" } else { "false" }.into());
                self.param_touched.insert(name.clone());
            }
            hover_resp = Some(resp);
        } else if is_device {
            let current = self.param_values.get(&name).cloned().unwrap_or_default();
            let filtered: Vec<LiveDevice> = self
                .live_devices
                .iter()
                .filter(|d| kind_allowed(&filter_kind, &d.kind))
                .cloned()
                .collect();
            let selected_label = filtered
                .iter()
                .find(|d| d.device_id.to_string() == current)
                .map(|d| d.label())
                .unwrap_or_else(|| {
                    if current.trim().is_empty() {
                        tr(lang, "test_tool.device_auto")
                    } else {
                        current.clone()
                    }
                });
            let mut picked = current.clone();
            let resp = hub_combo_in_rect(ui, field_rect, |ui| {
                egui::ComboBox::from_id_salt(("hub_device", &name))
                    .width(field_rect.width())
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut picked,
                            String::new(),
                            tr(lang, "test_tool.device_auto"),
                        );
                        if filtered.is_empty() {
                            ui.label(
                                RichText::new(tr(lang, "test_tool.device_none"))
                                    .size(ui_theme::FONT_CAPTION)
                                    .color(tokens.text_muted),
                            );
                        }
                        for d in &filtered {
                            ui.selectable_value(&mut picked, d.device_id.to_string(), d.label());
                        }
                    })
                    .response
            });
            if picked != current {
                self.apply_device_selection(&name, &picked);
            }
            hover_resp = Some(resp);
        } else if is_enum && !options.is_empty() {
            let current = self.param_values.get(&name).cloned().unwrap_or_default();
            let selected_label = options
                .iter()
                .find(|(v, _, _)| v == &current)
                .map(|(v, en, zh)| {
                    if matches!(lang, Lang::Zh) && !zh.is_empty() {
                        zh.clone()
                    } else if !en.is_empty() {
                        en.clone()
                    } else {
                        v.clone()
                    }
                })
                .unwrap_or_else(|| current.clone());
            let mut picked = current.clone();
            let resp = hub_combo_in_rect(ui, field_rect, |ui| {
                egui::ComboBox::from_id_salt(("hub_enum", &name))
                    .width(field_rect.width())
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        for (value, en, zh) in &options {
                            let lab = if matches!(lang, Lang::Zh) && !zh.is_empty() {
                                zh.as_str()
                            } else if !en.is_empty() {
                                en.as_str()
                            } else {
                                value.as_str()
                            };
                            ui.selectable_value(&mut picked, value.clone(), lab);
                        }
                    })
                    .response
            });
            if picked != current {
                self.param_values.insert(name.clone(), picked);
                self.param_touched.insert(name.clone());
            }
            hover_resp = Some(resp);
        } else if is_serial {
            let current = self.param_values.get(&name).cloned().unwrap_or_default();
            let mut ports = self.serial_ports.clone();
            if !current.trim().is_empty() && !ports.iter().any(|p| p.device == current) {
                ports.insert(
                    0,
                    wiparse_core::serial::PortInfo::from_device(current.clone()),
                );
            }
            let mut picked = current.clone();
            let selected_text = if current.trim().is_empty() {
                tr(lang, "test_tool.serial_none")
            } else {
                ports
                    .iter()
                    .find(|p| p.device == current)
                    .map(|p| p.compact_label())
                    .unwrap_or_else(|| current.clone())
            };
            let resp = hub_combo_in_rect(ui, field_rect, |ui| {
                egui::ComboBox::from_id_salt(("hub_serial", &name))
                    .width(field_rect.width())
                    .truncate()
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        if ports.is_empty() {
                            ui.label(
                                RichText::new(tr(lang, "test_tool.serial_none"))
                                    .size(ui_theme::FONT_CAPTION)
                                    .color(tokens.text_muted),
                            );
                        }
                        for p in &ports {
                            ui.selectable_value(&mut picked, p.device.clone(), p.display_label());
                        }
                    })
                    .response
            });
            if picked != current {
                self.param_values.insert(name.clone(), picked);
                self.param_touched.insert(name.clone());
            }
            hover_resp = Some(resp);
        } else if multiline {
            let entry = self.param_values.entry(name.clone()).or_default();
            let resp =
                hub_text_edit_multiline(ui, tokens, field_rect, &name, entry, &hint, is_json);
            if resp.changed() {
                self.param_touched.insert(name.clone());
            }
            hover_resp = Some(resp);
        } else {
            let entry = self.param_values.entry(name.clone()).or_default();
            let resp = hub_text_edit(ui, field_rect, entry, &hint);
            if resp.changed() {
                self.param_touched.insert(name.clone());
            }
            hover_resp = Some(resp);
        }
        if let Some(resp) = hover_resp {
            if !help.is_empty() {
                resp.on_hover_text(help);
            }
        }
        if is_path {
            let clicked = place_in_rect(
                ui,
                btn_rect,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| ui_theme::secondary_btn_sized(ui, tokens, "…", btn_rect.size()).clicked(),
            );
            if clicked {
                *pending_param = Some(name);
            }
        }
    }

    fn device_filter_kind(&self, p: &PluginParam) -> String {
        if !p.filter_from.is_empty() {
            if let Some(v) = self.param_values.get(&p.filter_from) {
                if !v.trim().is_empty() {
                    return v.clone();
                }
            }
        }
        p.filter_kind.clone()
    }

    fn apply_device_selection(&mut self, param_name: &str, device_id: &str) {
        self.param_values
            .insert(param_name.to_owned(), device_id.to_owned());
        self.param_touched.insert(param_name.to_owned());
        if device_id.trim().is_empty() {
            return;
        }
        let Some(dev) = self
            .live_devices
            .iter()
            .find(|d| d.device_id.to_string() == device_id)
            .cloned()
        else {
            return;
        };
        let fills = self
            .selected_plugin()
            .and_then(|p| p.params.iter().find(|x| x.name == param_name))
            .map(|x| x.fills.clone())
            .unwrap_or_default();
        for (target, field) in fills {
            let val = dev.field(&field);
            if val.is_empty() {
                continue;
            }
            self.param_values.insert(target.clone(), val);
            self.param_touched.insert(target);
        }
    }

    fn refresh_serial_ports_if_needed(&mut self) {
        let stale = self
            .serial_ports_at
            .map(|t| t.elapsed() > Duration::from_secs(3))
            .unwrap_or(true);
        if !stale {
            return;
        }
        self.serial_ports_at = Some(Instant::now());
        #[cfg(test)]
        if std::env::var_os("WIPARSE_HUB_AUDIT").is_some() { return; }
        self.serial_ports = wiparse_core::serial::list_ports().unwrap_or_default();
    }

    fn apply_suggested_params(&mut self, obj: &serde_json::Value) {
        let Some(map) = obj.get("suggested_params").and_then(|x| x.as_object()) else {
            return;
        };
        if map.is_empty() {
            return;
        }
        let policy = obj
            .get("suggested_params_policy")
            .and_then(|x| x.as_str())
            .unwrap_or("untouched");
        let known: HashSet<String> = self
            .selected_plugin()
            .map(|p| p.params.iter().map(|x| x.name.clone()).collect())
            .unwrap_or_default();
        let mut filled = Vec::new();
        for (k, v) in map {
            if !known.contains(k) {
                continue;
            }
            let s = json_to_string(Some(v));
            if s.trim().is_empty() {
                continue;
            }
            let cur = self
                .param_values
                .get(k)
                .map(|x| x.trim().to_string())
                .unwrap_or_default();
            let apply = match policy {
                "always" => true,
                "empty" => cur.is_empty(),
                _ => !self.param_touched.contains(k),
            };
            if apply && cur != s {
                self.param_values.insert(k.clone(), s.clone());
                filled.push(k.clone());
            }
        }
        if !filled.is_empty() {
            self.append_log(
                LogKind::System,
                &format!("[hub] auto-fill {}\n", filled.join("  ")),
            );
        }
    }

    fn measure_param_label_col(
        &self,
        ui: &egui::Ui,
        lang: Lang,
        sel_idx: usize,
        idxs: &[usize],
    ) -> f32 {
        let font = FontId::proportional(ui_theme::FONT_CAPTION);
        let mut w = LABEL_COL_MIN;
        let Some(plugin) = self.plugins.get(sel_idx) else {
            return w;
        };
        for &i in idxs {
            let Some(p) = plugin.params.get(i) else {
                continue;
            };
            let label = if matches!(lang, Lang::Zh) && !p.label_zh.is_empty() {
                p.label_zh.as_str()
            } else if !p.label.is_empty() {
                p.label.as_str()
            } else {
                p.name.as_str()
            };
            let gw = ui.fonts(|f| {
                f.layout_no_wrap(label.to_owned(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            });
            w = w.max(gw);
        }
        (w + 4.0).clamp(LABEL_COL_MIN, LABEL_COL_MAX)
    }

    /// Compact status pill in the header (theme-aware; Hub-owned idle/running/stopped).
    fn paint_status_chip(&self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let dot = self.hud_strip_color(tokens);
        let label = self.hud_label(lang);
        Frame::NONE
            .fill(tokens.input_bg)
            .stroke(Stroke::new(1.0_f32, tokens.divider))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(6, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(rect.center(), 3.5, dot);
                    ui.add(egui::Label::new(
                        RichText::new(&label).size(ui_theme::FONT_CAPTION)
                            .color(tokens.text_primary)).truncate())
                        .on_hover_text(&label);
                });
            });
    }

    fn hud_strip_color(&self, tokens: &Tokens) -> egui::Color32 {
        let step = self.loop_hud.step.trim().to_ascii_lowercase();
        if step == "stopped" {
            return tokens.stop_bg;
        }
        if matches!(step.as_str(), "fail" | "failed" | "error" | "fatal") {
            return tokens.warning;
        }
        if self.job.is_some() {
            return tokens.success;
        }
        tokens.text_muted
    }

    fn hud_label(&self, lang: Lang) -> String {
        let hint = self.loop_hud.hint.trim();
        if !hint.is_empty() {
            return hint.to_owned();
        }
        let step = self.loop_hud.step.trim();
        let step_l = step.to_ascii_lowercase();
        if step_l == "stopping" {
            return if matches!(lang, Lang::Zh) { "正在停止".into() } else { "Stopping".into() };
        }
        if step == "stopped" {
            return tr(lang, "test_tool.hud_stopped").to_owned();
        }
        if step == "idle" {
            return tr(lang, "test_tool.hud_idle").to_owned();
        }
        if matches!(step_l.as_str(), "fail" | "failed" | "error" | "fatal") {
            return tr(lang, "test_tool.status_fail").to_owned();
        }
        if step.is_empty() {
            if self.job.is_some() {
                return tr(lang, "test_tool.hud_running").to_owned();
            }
            return tr(lang, "test_tool.hud_idle").to_owned();
        }
        step.to_owned()
    }

    fn hud_meta_line(&self) -> String {
        let mut meta = String::new();
        if let Some(c) = self.loop_hud.cycle {
            meta.push_str(&format!("#{c}"));
        }
        for (k, v) in &self.loop_hud.extras {
            if !meta.is_empty() {
                meta.push_str("  ");
            }
            meta.push_str(k);
            meta.push('=');
            meta.push_str(v);
        }
        if meta.chars().count() > 72 {
            meta = meta.chars().take(69).collect::<String>() + "…";
        }
        meta
    }

    fn paint_loop_hud(&self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let avail_w = ui.available_width();
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(avail_w, HUD_H), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }

        let strip_c = self.hud_strip_color(tokens);
        let bg = tokens.input_bg;
        let fg = tokens.text_primary;
        let muted = tokens.text_muted;
        let state = self.hud_label(lang);
        let meta = self.hud_meta_line();
        let elapsed = self
            .loop_hud
            .elapsed_s
            .map(|s| {
                let s = s.min(u64::from(u32::MAX));
                format!("{:01}:{:02}", s / 60, s % 60)
            })
            .unwrap_or_default();

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(5), bg);
        painter.rect_stroke(
            rect,
            CornerRadius::same(5),
            Stroke::new(1.0_f32, tokens.divider),
            egui::StrokeKind::Inside,
        );
        let strip = egui::Rect::from_min_size(rect.min, egui::vec2(4.0, rect.height()));
        painter.rect_filled(
            strip,
            CornerRadius {
                nw: 5,
                ne: 0,
                sw: 5,
                se: 0,
            },
            strip_c,
        );

        let inner = rect.shrink2(egui::vec2(10.0, 0.0));
        crate::theme::scope_in_allocated_rect(ui,
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(false)),
            |ui| {
                ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                ui.set_min_height(inner.height());
                ui.set_min_width(inner.width());
                ui.label(
                    RichText::new(state)
                        .size(ui_theme::FONT_CAPTION)
                        .strong()
                        .color(fg),
                );
                ui.add_space(8.0);
                let time_w = if elapsed.is_empty() { 0.0 } else { 44.0 };
                let meta_w = (ui.available_width() - time_w - 4.0).max(40.0);
                ui.add_sized(
                    egui::vec2(meta_w, inner.height()),
                    egui::Label::new(RichText::new(meta).size(ui_theme::FONT_CAPTION).color(muted))
                        .truncate(),
                );
                if !elapsed.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(elapsed)
                                .monospace()
                                .size(ui_theme::FONT_CAPTION)
                                .color(muted),
                        );
                    });
                }
            },
        );
    }

    fn apply_hud_to_status_bar(&mut self, lang: Lang) {
        if self.loop_hud.step.is_empty() && self.loop_hud.hint.is_empty() {
            return;
        }
        let label = self.hud_label(lang);
        self.status = if let Some(c) = self.loop_hud.cycle {
            format!("{label} #{c}")
        } else {
            label
        };
    }

    fn selected_plugin(&self) -> Option<&PluginInfo> {
        let id = self.selected.as_deref()?;
        self.plugins.iter().find(|p| p.id == id)
    }

    /// Instant selection: fill param defaults from plugin.json only (no disk I/O).
    fn select_plugin(&mut self, id: String) {
        self.ai_summary_dirty=true;
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        if self.workspace.dirty() { self.workspace_switch("__plugin",id);self.status = "CONFIG.UNSAVED_CHANGES".into(); return; }
        if self.job.is_some() { return; }
        self.selected = Some(id);
        self.param_advanced_open = false;
        self.activate_form();
        self.pending_station_merge = true;
    }

    fn apply_param_defaults_fast(&mut self) {
        self.param_values.clear();
        self.param_touched.clear();
        let defaults: Vec<(String, String)> = self
            .selected_plugin()
            .map(|p| {
                p.params
                    .iter()
                    .map(|param| (param.name.clone(), param.default.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (name, default) in defaults {
            self.param_values.insert(name, default);
        }
    }

    /// Overlay station.json values onto param_values (cached by mtime).
    fn merge_station_into_params(&mut self) {
        let Some(sel) = self.selected.clone() else {
            return;
        };
        let Some(idx) = self.plugins.iter().position(|p| p.id == sel) else {
            return;
        };
        let station = self.station_value_cached(idx);
        let overlays: Vec<(String, String)> = self.plugins[idx]
            .params
            .iter()
            .filter(|p| !p.path.is_empty())
            .filter_map(|p| station_get(&station, &p.path).map(|v| (p.name.clone(), v)))
            .collect();
        for (name, val) in overlays {
            if !self.param_touched.contains(&name) {
                self.param_values.insert(name, val);
            }
        }
    }

    fn station_value_cached(&mut self, idx: usize) -> serde_json::Value {
        let plugin = &self.plugins[idx];
        let id = plugin.id.clone();
        let path = plugin.dir.join(&plugin.config);
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let need_reload = match self.station_cache.get(&id) {
            Some((cached_mt, _)) => *cached_mt != mtime,
            None => true,
        };
        if need_reload {
            let value = fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(serde_json::Value::Null);
            self.station_cache.insert(id.clone(), (mtime, value));
        }
        self.station_cache
            .get(&id)
            .map(|(_, v)| v.clone())
            .unwrap_or(serde_json::Value::Null)
    }

    fn load_param_defaults_for_selection(&mut self) {
        self.apply_param_defaults_fast();
        self.merge_station_into_params();
    }

    fn refresh_plugins(&mut self) {
        if self.workspace.dirty() || self.job.is_some() || self.workspace.rx.is_some() {
            self.status = if self.workspace.dirty() { "CONFIG.UNSAVED_CHANGES" } else { "TEST.BUSY" }.into();
            return;
        }
        self.ai_summary_dirty=true;
        (self.plugins, self.discovery_issues) = discovery::scan_plugins(
            &resolve_dir(self.plugins_dir.trim()), &self.resolve_marketplace_root(),
        );
        if let Some(sel) = &self.selected {
            if !self.plugins.iter().any(|p| p.id == *sel) {
                self.selected = None;
            }
        }
        if self.selected.is_none() {
            self.selected = self.plugins.first().map(|p| p.id.clone());
        }
        self.restore_after_refresh();
    }

    fn resolve_marketplace_root(&self) -> PathBuf {
        if !self.marketplace_install_dir.trim().is_empty() {
            return resolve_dir(self.marketplace_install_dir.trim());
        }
        let data_root = if self.data_root.trim().is_empty() {
            project_path("")
        } else {
            resolve_dir(self.data_root.trim())
        };
        wiparse_core::marketplace::default_marketplace_root(&data_root)
    }

    fn run_path_pick(&mut self, target: PathPickTarget) {
        match target {
            PathPickTarget::PluginsDir => {
                let start = resolve_dir(self.plugins_dir.trim());
                let mut dialog = rfd::FileDialog::new().set_title("Select plugins directory");
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                let Some(path) = dialog.pick_folder() else {
                    return;
                };
                if !path.is_dir() {
                    return;
                }
                self.plugins_dir = portable_path(&path);
                self.refresh_plugins();
                self.persist_config();
            }
            PathPickTarget::Param(name) => {
                let start = self
                    .param_values
                    .get(&name)
                    .map(|s| resolve_dir(s.trim()))
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| project_path(""));
                let mut dialog = rfd::FileDialog::new().set_title("Select folder");
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                let Some(path) = dialog.pick_folder() else {
                    return;
                };
                if !path.is_dir() {
                    return;
                }
                self.param_values
                    .insert(name.clone(), path.display().to_string());
                self.param_touched.insert(name);
            }
        }
    }

    fn persist_config(&self) {
        if let Ok(mut cfg) = wiparse_core::config::load_config() {
            cfg.apps.test_tool.plugins_dir = self.plugins_dir.clone();
            cfg.apps.test_tool.cli_path = self.cli_path.clone();
            cfg.apps.test_tool.node_path = self.node_path.clone();
            cfg.apps.test_tool.data_root = self.data_root.clone();
            cfg.apps.test_tool.approved_config_roots = self.approved_config_roots.clone();
            cfg.apps.test_tool.marketplace.install_dir = self.marketplace_install_dir.clone();
            cfg.apps.test_tool.marketplace.enabled = self.marketplace_enabled;
            cfg.apps.test_tool.marketplace.base_url = self.marketplace_base_url.clone();
            cfg.apps.test_tool.marketplace.channel = self.marketplace_channel.clone();
            cfg.apps.project.active_id = self.project_id.clone();
            if let Err(error) = wiparse_core::config::save_config(&cfg) {
                tracing::warn!("failed to save test-tool config: {error}");
            }
        }
    }

    fn data_root_resolved(&self) -> String {
        if self.data_root.trim().is_empty() {
            project_path("").display().to_string()
        } else {
            resolve_dir(self.data_root.trim()).display().to_string()
        }
    }

    fn refresh_catalog(&mut self, lang: Lang) {
        if !self.marketplace_enabled || self.catalog_busy {
            return;
        }
        let url = self.marketplace_base_url.trim().to_owned();
        if url.is_empty() {
            self.catalog_status = tr(lang, "test_tool.market_no_url").to_string();
            return;
        }
        self.catalog_busy = true;
        self.catalog_status = tr(lang, "test_tool.market_loading").to_string();
        let installed =
            installed_map_from_registry(&self.resolve_marketplace_root());
        self.market_job = Some(spawn_catalog_refresh(
            url,
            self.marketplace_channel.clone(),
            installed,
        ));
    }

    fn install_selected_catalog_plugin(&mut self, lang: Lang) {
        if self.job.is_some() || self.catalog_busy || !self.marketplace_enabled || self.workspace.dirty() || self.workspace.rx.is_some() {
            return;
        }
        let Some(id) = self.catalog_selected.clone() else {
            return;
        };
        let Some(row) = self.catalog.iter().find(|r| r.id == id).cloned() else {
            return;
        };
        let version = self
            .catalog_selected_version
            .clone()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| row.versions.first().cloned())
            .unwrap_or_else(|| row.latest_version.clone());
        let url = self.marketplace_base_url.trim().to_owned();
        if url.is_empty() {
            self.catalog_status = tr(lang, "test_tool.market_no_url").to_string();
            return;
        }
        let node = resolve_command(self.node_path.trim());
        let cli = marketplace_cli_path();
        if !cli.is_file() {
            self.catalog_status = format!("{} {}", tr(lang, "test_tool.market_missing_cli"), cli.display());
            return;
        }
        self.catalog_busy = true;
        self.catalog_status = tr(lang, "test_tool.market_installing")
            .replace("{id}", &id)
            .replace("{version}", &version);
        self.append_market_log(&format!("—— marketplace install {id}@{version} ——\n"),
        );
        self.market_mutating = true;
        self.market_job = Some(spawn_pull_install(
            node,
            cli,
            url,
            id,
            version,
            self.data_root_resolved(),
            self.resolve_marketplace_root().display().to_string(),
        ));
    }

    fn uninstall_selected_catalog_plugin(&mut self, lang: Lang) {
        let Some(id) = self.catalog_selected.clone() else {
            return;
        };
        self.uninstall_marketplace_plugin(&id, lang);
    }

    /// Uninstall a marketplace install. Bundled plugins stay on disk.
    fn uninstall_marketplace_plugin(&mut self, id: &str, lang: Lang) {
        if self.catalog_busy || self.market_job.is_some() || self.job.is_some() || self.workspace.dirty() || self.workspace.rx.is_some() {
            return;
        }
        let plugin = self.plugins.iter().find(|p| p.id == id);
        if plugin.is_some_and(|p| p.source != "marketplace") {
            self.status = tr(lang, "test_tool.uninstall_bundled").to_string();
            self.append_market_log(&format!("[hub] skip uninstall {id}: bundled plugin\n"),
            );
            return;
        }
        let installed = installed_map_from_registry(&self.resolve_marketplace_root());
        let version = installed
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, v)| v.clone())
            .or_else(|| {
                self.catalog
                    .iter()
                    .find(|r| r.id == id)
                    .and_then(|r| r.installed_version.clone())
            })
            .or_else(|| plugin.map(|p| p.version.clone()));
        let Some(version) = version.filter(|v| !v.trim().is_empty()) else {
            self.status = tr(lang, "test_tool.market_not_installed").to_string();
            self.catalog_status = tr(lang, "test_tool.market_not_installed").to_string();
            return;
        };
        let node = resolve_command(self.node_path.trim());
        let cli = marketplace_cli_path();
        if !cli.is_file() {
            self.status = format!("{} {}", tr(lang, "test_tool.market_missing_cli"), cli.display());
            return;
        }
        self.catalog_busy = true;
        let msg = tr(lang, "test_tool.market_uninstalling")
            .replace("{id}", id)
            .replace("{version}", &version);
        self.catalog_status = msg.clone();
        self.status = msg;
        self.append_market_log(&format!("—— marketplace uninstall {id}@{version} ——\n"),
        );
        self.market_mutating = true;
        self.market_job = Some(spawn_uninstall(
            node,
            cli,
            id.to_owned(),
            version,
            self.data_root_resolved(),
            self.resolve_marketplace_root().display().to_string(),
        ));
    }

    fn poll_market_job(&mut self, lang: Lang) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(job) = self.market_job.as_ref() {
            for _ in 0..16 {
                match job.rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        } else {
            return;
        }

        if disconnected || !events.is_empty() {self.ai_summary_dirty=true;}
        let mut done = false;
        for ev in events {
            match ev {
                MarketJobEvent::Log(t) => {
                    self.append_market_log(&t);
                }
                MarketJobEvent::CatalogOk(rows) => {
                    self.catalog = rows;
                    if self.catalog_selected.is_none() {
                        self.catalog_selected = self.catalog.first().map(|r| r.id.clone());
                    }
                    self.catalog_status = tr(lang, "test_tool.market_catalog_count")
                        .replace("{n}", &self.catalog.len().to_string());
                    // Keep detail version selection coherent with selected row.
                    if let Some(sel) = self.catalog_selected.clone() {
                        if let Some(row) = self.catalog.iter().find(|r| r.id == sel) {
                            if self.catalog_selected_version.as_deref()
                                .map(|v| !row.versions.iter().any(|x| x == v) && v != row.latest_version.as_str())
                                .unwrap_or(true)
                            {
                                self.catalog_selected_version = Some(row.latest_version.clone());
                            }
                        }
                    }
                    self.catalog_busy = false;
                    done = true;
                }
                MarketJobEvent::CatalogErr(e) => {
                    self.catalog_status = e.clone();
                    self.append_market_log(&format!("[marketplace] catalog error: {e}\n"));
                    self.catalog_busy = false;
                    done = true;
                }
                MarketJobEvent::InstallOk { id, version, dir } => {
                    self.append_market_log(&format!("[marketplace] installed {id}@{version} → {dir}\n"),
                    );
                    self.catalog_status = tr(lang, "test_tool.market_installed_ok")
                        .replace("{id}", &id)
                        .replace("{version}", &version);
                    self.catalog_busy = false;
                    done = true;
                    self.refresh_plugins();
                    // Keep a valid neighbour selected if the new installation failed discovery.
                    if self.plugins.iter().any(|p| p.id == id && p.source == "marketplace") {
                        self.select_plugin(id.clone());
                    }
                    if self.selection_hidden() { self.type_filter.clear(); }
                    self.hub_mode = HubMode::Plugins;
                    let installed = installed_map_from_registry(&self.resolve_marketplace_root());
                    for row in &mut self.catalog {
                        if let Some((_, v)) = installed.iter().find(|(i, _)| i == &row.id) {
                            row.installed = true;
                            row.installed_version = Some(v.clone());
                        }
                    }
                }
                MarketJobEvent::InstallErr { id, message } => {
                    self.append_market_log(&format!("[marketplace] install failed {id}: {message}\n"),
                    );
                    self.catalog_status = message;
                    self.catalog_busy = false;
                    done = true;
                }
                MarketJobEvent::UninstallOk { id, version } => {
                    self.append_market_log(&format!("[marketplace] uninstalled {id}@{version}\n"),
                    );
                    self.catalog_status = tr(lang, "test_tool.market_uninstalled_ok")
                        .replace("{id}", &id)
                        .replace("{version}", &version);
                    self.status = self.catalog_status.clone();
                    self.catalog_busy = false;
                    done = true;
                    self.refresh_plugins();
                    for row in &mut self.catalog {
                        if row.id == id {
                            row.installed = false;
                            row.installed_version = None;
                        }
                    }
                }
                MarketJobEvent::UninstallErr { id, message } => {
                    self.append_market_log(&format!("[marketplace] uninstall failed {id}: {message}\n"),
                    );
                    self.catalog_status = message;
                    self.catalog_busy = false;
                    done = true;
                }
            }
        }
        if disconnected && !done {
            self.catalog_status = if lang == Lang::Zh {
                "市场任务意外中断，结果未知。请先核对安装状态再重试。"
            } else {
                "Marketplace worker interrupted. Check installation status before retrying."
            }.into();
            self.append_market_log("MARKET.WORKER_DISCONNECTED");
            self.catalog_busy = false;
        }
        if done || disconnected {
            self.market_mutating = false;
            self.market_job = None;
        }
    }

    fn market_browser_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let zh = lang == Lang::Zh;
        Frame::NONE
            .fill(tokens.surface_bg)
            .stroke(Stroke::new(1.0_f32, tokens.divider))
            .corner_radius(ui_theme::RADIUS_CARD)
            .inner_margin(Margin::symmetric(CARD_MARGIN_X, 6))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 6.0);
                let width = ui.available_width();
                self.paint_hub_mode_tabs(ui, lang, tokens, width);
                self.paint_project_combo(ui, lang, tokens, width);
                let enabled = self.marketplace_enabled;
                if ui.add_enabled(!self.catalog_busy, egui::Checkbox::new(
                    &mut self.marketplace_enabled, tr(lang, "test_tool.market_enable"))).changed() {
                    self.catalog_autoload = false;
                    self.catalog_status.clear();
                    self.persist_config();
                    ui.ctx().request_repaint();
                }
                if enabled != self.marketplace_enabled { return; }
                if enabled {
                    if self.paint_search(ui, lang, tokens, !self.catalog_busy) { self.refresh_catalog(lang); }
                } else {
                    ui.add(ui_theme::singleline_sized(&mut self.market_filter, width).hint_text(tr(lang, "test_tool.search")));
                    if !self.market_filter.is_empty() && ui.link(if zh { "清除搜索" } else { "Clear search" }).clicked() {
                        self.market_filter.clear();
                    }
                }
                egui::ScrollArea::vertical()
                    .id_salt("test_tool_market")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().indent = 12.0;
                        egui::CollapsingHeader::new(tr(lang, "test_tool.market_connect"))
                            .default_open(self.marketplace_base_url.trim().is_empty())
                            .show(ui, |ui| {
                                ui.add_enabled_ui(!self.catalog_busy, |ui| {
                                    ui.weak(tr(lang, "test_tool.market_url"));
                                    let url_w = ui.available_width();
                                    let url = ui.add(ui_theme::singleline_sized(&mut self.marketplace_base_url, url_w)
                                        .hint_text("http://127.0.0.1:8787"));
                                    let before = self.marketplace_channel.clone();
                                    ui.weak(tr(lang, "test_tool.market_channel"));
                                    egui::ComboBox::from_id_salt("market_channel")
                                        .width(url_w)
                                        .selected_text(if before.is_empty() { "stable" } else { &before })
                                        .show_ui(ui, |ui| {
                                            for c in CHANNELS {
                                                ui.selectable_value(&mut self.marketplace_channel, (*c).to_string(), *c);
                                            }
                                        });
                                    if url.changed() || self.marketplace_channel != before {
                                        // Never auto-fetch an incomplete address while it is being typed.
                                        self.catalog_autoload = true;
                                        self.catalog.clear();
                                        self.catalog_selected = None;
                                        self.catalog_selected_version = None;
                                        self.catalog_status.clear();
                                    }
                                    if url.lost_focus() || self.marketplace_channel != before {
                                        self.persist_config();
                                        if enabled && self.marketplace_channel != before { self.refresh_catalog(lang); }
                                    }
                                });
                            });
                        if !enabled {
                            ui.weak(if zh { "仅查看本机已安装的市场插件。" } else { "Showing installed marketplace plugins only." });
                            return;
                        }
                        if !self.catalog_status.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&self.catalog_status).small()).truncate())
                                .on_hover_text(&self.catalog_status);
                        }
                        let search = self.market_filter.trim().to_lowercase();
                        let mut count = 0;
                        for row in &self.catalog {
                            if !matches_search(&search, &row.id, &row.name, &row.name_zh, &row.type_name) { continue; }
                            count += 1;
                            let title = if zh && !row.name_zh.is_empty() { &row.name_zh } else { &row.name };
                            let meta = format!("v{} · {}", row.latest_version, row.type_name);
                            let badge = if row.has_update() {
                                (tr(lang, "test_tool.market_update_badge"), tokens.warning)
                            } else if row.installed {
                                (tr(lang, "test_tool.market_installed"), tokens.success)
                            } else {
                                (tr(lang, "test_tool.market_available"), tokens.text_muted)
                            };
                            let resp = ui.push_id(&row.id, |ui| {
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), PLUGIN_ROW_H), egui::Sense::click());
                                if ui.is_rect_visible(rect) {
                                    paint_plugin_row(ui, tokens, rect, resp.hovered() || resp.has_focus(),
                                        self.catalog_selected.as_ref() == Some(&row.id), title, &meta,
                                        Some((&badge.0, badge.1)));
                                }
                                resp
                            }).inner;
                            if resp.on_hover_text(format!("{title}\n{} · {meta}", row.id)).clicked() {
                                self.catalog_selected_version = Some(row.latest_version.clone());
                                self.catalog_selected = Some(row.id.clone());
                            }
                        }
                        if count == 0 && !self.catalog_busy {
                            if self.catalog.is_empty() {
                                ui.weak(tr(lang, "test_tool.market_empty"));
                            } else {
                                ui.weak(if zh { "没有匹配的插件" } else { "No matching plugins" });
                            }
                        }
                    });
            });
    }

    fn market_detail_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let zh = lang == Lang::Zh;
        let busy = self.catalog_busy || self.job.is_some() || self.workspace.dirty() || self.workspace.rx.is_some();
        let search = self.market_filter.trim().to_lowercase();
        Frame::NONE
            .fill(tokens.surface_bg)
            .corner_radius(ui_theme::RADIUS_CARD)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                egui::ScrollArea::vertical().id_salt("hub_market_detail")
                    .auto_shrink([false, false]).show(ui, |ui| {
                        if !self.marketplace_enabled {
                            ui.heading(if zh { "插件市场已关闭" } else { "Marketplace is off" });
                            ui.weak(if zh { "启用后将连接配置的服务器获取目录。" } else {
                                "Enabling the marketplace connects to the configured catalog server."
                            });
                            ui.separator();
                            ui.strong(if zh { "本机已安装" } else { "Installed locally" });
                            let mut open = None;
                            let mut uninstall = None;
                            let mut count = 0;
                            for p in self.plugins.iter().filter(|p| p.source == "marketplace") {
                                if !matches_search(&search, &p.id, &p.name, &p.name_zh, &p.type_name) { continue; }
                                count += 1;
                                ui.label(plugin_title(p, lang));
                                ui.weak(format!("{}  ·  v{}", p.id, p.version));
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(tr(lang, "test_tool.market_open_plugins")).clicked() {
                                        open = Some(p.id.clone());
                                    }
                                    if ui.add_enabled(!busy, egui::Button::new(tr(lang, "test_tool.market_uninstall")))
                                        .on_hover_text(tr(lang, "test_tool.uninstall_help")).clicked() {
                                        uninstall = Some(p.id.clone());
                                    }
                                });
                            }
                            if count == 0 {
                                ui.weak(match (zh, search.is_empty()) {
                                    (true, true) => "尚未安装市场插件", (false, true) => "No marketplace plugins installed",
                                    (true, false) => "没有匹配的插件", (false, false) => "No matching plugins",
                                });
                            }
                            if let Some(id) = open {
                                self.select_plugin(id);
                                if self.selection_hidden() { self.type_filter.clear(); }
                                self.hub_mode = HubMode::Plugins;
                            }
                            if let Some(id) = uninstall {
                                self.uninstall_marketplace_plugin(&id, lang);
                            }
                        } else if let Some(row) = self.catalog.iter().find(|r| {
                            self.catalog_selected.as_ref() == Some(&r.id)
                                && matches_search(&search, &r.id, &r.name, &r.name_zh, &r.type_name)
                        }).cloned() {
                            let title = if zh && !row.name_zh.is_empty() { &row.name_zh } else { &row.name };
                            ui.add(egui::Label::new(RichText::new(title).strong().size(ui_theme::FONT_SECTION))
                                .truncate()).on_hover_text(title);
                            ui.weak(format!("{}  ·  v{}  ·  {}", row.id, row.latest_version, row.channel));
                            if !row.publisher.is_empty() {
                                ui.label(format!("{}  ·  {}", tr(lang, "test_tool.market_publisher"), row.publisher));
                            }
                            ui.horizontal_wrapped(|ui| {
                                let update = row.has_update();
                                let open = row.installed && !update;
                                let primary = tr(lang, if update { "test_tool.market_update" } else if open {
                                    "test_tool.market_open_plugins"
                                } else { "test_tool.market_install" });
                                if ui_theme::primary_btn_sized_enabled(ui, tokens, primary,
                                    egui::vec2(100.0, ui_theme::CTRL_H), open || !busy).clicked() {
                                    if open {
                                        self.select_plugin(row.id.clone());
                                        self.hub_mode = HubMode::Plugins;
                                    } else {
                                        self.catalog_selected_version = Some(row.latest_version.clone());
                                        self.install_selected_catalog_plugin(lang);
                                    }
                                }
                                if row.installed && ui.add_enabled(!busy, egui::Button::new(tr(lang, "test_tool.market_uninstall")))
                                    .on_hover_text(tr(lang, "test_tool.uninstall_help")).clicked() {
                                    self.uninstall_selected_catalog_plugin(lang);
                                }
                            });
                            if !row.description.is_empty() { ui.label(&row.description); }
                        } else {
                            ui.label(tr(lang, "test_tool.market_select_hint"));
                        }
                        ui.separator();
                        if !self.catalog_status.is_empty() {
                            ui.add(egui::Label::new(&self.catalog_status).wrap().selectable(true));
                        }
                        ui.collapsing(if zh { "市场操作记录" } else { "Marketplace activity" }, |ui| {
                            if self.market_log.is_empty() {
                                ui.weak(tr(lang, "test_tool.market_log_empty"));
                            } else {
                                if ui.button(if zh { "复制记录" } else { "Copy activity" }).clicked() {
                                    ui.ctx().copy_text(self.market_log.clone());
                                }
                                ui.add(egui::Label::new(RichText::new(&self.market_log).monospace()).wrap().selectable(true));
                            }
                        });
                    });
            });
    }

    fn build_plugin_args(&self) -> Vec<String> {
        split_args(self.extra_args.trim())
    }

    fn write_hub_overlay(&self, plugin: &PluginInfo) -> Result<Option<PathBuf>, String> {
        let mut params = serde_json::Map::new();
        for p in &plugin.params {
            if p.name == "preflight_only" {
                continue;
            }
            let Some(raw) = self.param_values.get(&p.name) else {
                continue;
            };
            if raw.trim().is_empty() {
                continue;
            }
            params.insert(p.name.clone(), overlay_json_value(&p.type_name, raw));
        }
        if !params.contains_key("file_prefix") {
            let slug = self.hub_report_name(plugin);
            if !slug.trim().is_empty() {
                params.insert(
                    "file_prefix".into(),
                    serde_json::Value::String(slug.to_owned()),
                );
            }
        }
        if params.is_empty() && !plugin.configure {
            return Ok(None);
        }
        let mut body = serde_json::json!({ "params": serde_json::Value::Object(params) });
        if plugin.configure { body["test_matrix"]=self.workspace.binding(); }
        let path = std::env::temp_dir().join(format!(
            "wiparse-hub-overlay-{}-{}.json",
            plugin.id,
            std::process::id()
        ));
        let text = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
        fs::write(&path, text).map_err(|e| format!("overlay write: {e}"))?;
        Ok(Some(path))
    }

    fn resolve_runtime_paths(&self) -> (Option<PathBuf>, Option<PathBuf>) {
        let Some(p) = self.selected_plugin() else {
            return (None, None);
        };
        let mut station = load_station_json(p);
        apply_param_overlays_to_station(&mut station, p, &self.param_values);
        let data_root = self.data_root_resolved();
        let plugin_dir = p.dir.display().to_string();
        let project = self.effective_project_id();
        let test_id = self.hub_test_id_for(p);
        inject_default_layout_paths(&mut station);
        expand_station_templates(
            &mut station,
            &data_root,
            &plugin_dir,
            &project,
            &test_id,
            &p.id,
        );
        let stop = station_get(&station, "paths.stop_file").map(|s| abs_plugin_path(&s, &p.dir));
        let status =
            station_get(&station, "paths.status_file").map(|s| abs_plugin_path(&s, &p.dir));
        (stop, status)
    }

    fn start_selected(&mut self, lang: Lang) -> Result<(), String> {
        // Hold an update interval across process creation and publication of
        // job ownership. No network review may commit in between.
        let _monitor_update = self.monitor_source_lease.begin_update();
        self.ai_summary_dirty=true;
        if self.job.is_some() || self.market_mutating {
            return Err(tr(lang, "test_tool.status_busy"));
        }
        self.last_result=None;
        self.report_request=None;
        let plugin = self
            .selected_plugin()
            .cloned()
            .ok_or_else(|| tr(lang, "test_tool.select_hint"))?;
        if !discovery::valid_id(&plugin.id) {
            return Err(format!("invalid plugin id: {}", plugin.id));
        }
        let lifecycle = if self.preflight_only { "preflight" } else { "run" };
        if !plugin.supports(lifecycle) {
            return Err(format!("PLUGIN.UNSUPPORTED_LIFECYCLE: {} / {lifecycle}", plugin.id));
        }
        if let Some(issue) = self.form_issue(lang) {
            return Err(issue);
        }
        if plugin.configure { self.workspace_run_gate(self.preflight_only)?; }
        let manifest_path = plugin.dir.join("plugin.json");
        // Avoid creating projects or overlays for stale selections. The runner
        // checks its merged candidate again in case a different source now wins.
        wiparse_core::update::verify_file_sha256(&manifest_path, &plugin.manifest_sha256)
            .map_err(|err| format!("PLUGIN.SOURCE_CHANGED: {}: {err}", manifest_path.display()))?;
        let runner = project_path("test-tools/runner.mjs");
        if !runner.is_file() {
            return Err(format!(
                "{}: {}",
                tr(lang, "test_tool.status_no_runner"),
                runner.display()
            ));
        }

        let node = resolve_command(self.node_path.trim());
        if node.is_empty() {
            return Err(tr(lang, "test_tool.status_no_node"));
        }

        let mut args = vec![
            runner.display().to_string(),
            "--plugin".into(),
            plugin.id.clone(),
            "--expected-manifest".into(),
            manifest_path.display().to_string(),
            plugin.manifest_sha256.clone(),
            "--lifecycle".into(),
            lifecycle.into(),
        ];
        let cli = resolve_command(self.cli_path.trim());
        if !cli.is_empty() {
            args.push("--cli".into());
            args.push(cli);
        }
        let data_root = self.data_root_resolved();
        args.push("--data-root".into());
        args.push(data_root);
        args.push("--project".into());
        args.push(self.effective_project_id());
        for root in &self.approved_config_roots {args.push("--approved-config-root".into());args.push(root.clone());}
        let report_name = self.hub_report_name(&plugin);
        let entry = wiparse_core::project::test_ref_from_report(&plugin.id, report_name);
        let test_id = entry.id.clone();
        let _ = wiparse_core::project::add_test_entry(
            &self.data_root_path(),
            &self.effective_project_id(),
            entry,
        );
        let _ = wiparse_core::project::ensure_project(
            &self.data_root_path(),
            &self.effective_project_id(),
            None,
        );
        self.bump_artifact_epoch();
        args.push("--plugins-root".into());
        args.push(resolve_dir(self.plugins_dir.trim()).display().to_string());
        args.push("--marketplace-dir".into());
        args.push(self.resolve_marketplace_root().display().to_string());

        let overlay_file = self.write_hub_overlay(&plugin)?;
        if let Some(ref p) = overlay_file {
            args.push("--overlay".into());
            args.push(p.display().to_string());
        }

        let extra = self.build_plugin_args();
        if !extra.is_empty() {
            args.push("--".into());
            args.extend(extra);
        }

        let (stop_file, status_file) = self.resolve_runtime_paths();
        // Only an explicit new run acknowledges a previous stop request.
        if !self.preflight_only {
            if let Some(ref sf) = stop_file {
                let _ = fs::remove_file(sf);
            }
        }

        let banner = format!(
            "\n—— {} {} ({}) · {} ——\n",
            if self.preflight_only { "preflight" } else { "run" },
            plugin.id, plugin.version, test_id
        );
        self.bind_output(&plugin, &test_id);
        self.append_log(LogKind::System, &banner);
        self.loop_hint.clear();
        self.loop_hud = LoopHud::default();

        // This host invocation identity is distinct from plugin/matrix run IDs.
        // Pass it to the runner before spawning so the artifact manifest can
        // associate its reports with the exact process acknowledged to the agent.
        let host_run_id = uuid::Uuid::new_v4().to_string();

        if !self.preflight_only {
            let target=ReportLink::new_run(self, &plugin.id, &test_id, &host_run_id);
            args.splice(1..1,["--stamp".to_owned(),target.stamp.clone()]);
            self.last_result=Some(target);
        }
        let mut child = Command::new(&node);
        child
            .args(&args)
            .env("WIPARSE_PROJECT", self.effective_project_id())
            .env("WIPARSE_TEST_ID", &test_id)
            .env("WIPARSE_HOST_RUN_ID", &host_run_id)
            .current_dir(project_path("test-tools"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        hide_console_window(&mut child);
        self.monitor_test_active.store(true,std::sync::atomic::Ordering::Release);
        let mut child = match child.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.monitor_test_active.store(false,std::sync::atomic::Ordering::Release);
                if let Some(ref p) = overlay_file {
                    let _ = fs::remove_file(p);
                }
                return Err(format!("{}: {e}", tr(lang, "test_tool.status_spawn_err")));
            }
        };

        #[cfg(windows)]
        let tree = PluginTree::attach(&child).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            self.monitor_test_active.store(false, std::sync::atomic::Ordering::Release);
            drop_overlay_file(overlay_file.as_deref());
            format!("Could not supervise plugin process: {error}")
        })?;
        let (tx, rx) = mpsc::sync_channel(32);
        if let Some(out) = child.stdout.take() {
            let tx = tx.clone();
            thread::spawn(move || read_plugin_output(out, LogKind::Stdout, tx));
        }
        if let Some(err) = child.stderr.take() {
            let tx = tx.clone();
            thread::spawn(move || read_plugin_output(err, LogKind::Stderr, tx));
        }
        drop(tx);

        self.agent_exit_code=None;
        self.job = Some(RunningJob {
            agent_run_id: host_run_id,
            #[cfg(windows)]
            _tree: tree,
            exited_at: None,
            child,
            rx,
            plugin_id: plugin.id.clone(),
            manifest_path,
            manifest_sha256: plugin.manifest_sha256.clone(),
            test_id,
            stop_file,
            status_file,
            last_status_read: Instant::now() - Duration::from_secs(1),
            last_status_mtime: None,
            status_read: None,
            kill_after: None,
            wait_error_reported: false,
            stop_requested: false,
            force_stop_error: None,
            overlay_file,
        });
        self.status = format!("{} · {}", tr(lang, "test_tool.status_running"), plugin.id);
        Ok(())
    }

    fn poll_job(&mut self, lang: Lang) {
        let mut pending = Vec::new();
        let mut finished: Option<(String, std::process::ExitStatus)> = None;
        let mut wait_err: Option<String> = None;
        let mut force_stop_err: Option<String> = None;
        let mut wait_recovered = false;
        let mut status_snapshot: Option<String> = None;

        if let Some(job) = self.job.as_mut() {
            // Honor graceful-stop deadline without releasing `job` early (keeps Run busy).
            if let Some(deadline) = job.kill_after {
                if Instant::now() >= deadline {
                    if let Err(error) = job.child.kill() {
                        let message = error.to_string();
                        job.force_stop_error = Some(message.clone());
                        force_stop_err = Some(message);
                    }
                    job.kill_after = None;
                }
            }
            let mut disconnected = false;
            for _ in 0..16 {
                match job.rx.try_recv() {
                    Ok(line) => pending.push(line),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => { disconnected = true; break; }
                }
            }
            match job.child.try_wait() {
                Ok(Some(status)) => {
                    let id = job.plugin_id.clone();
                    let elapsed = job.exited_at.get_or_insert_with(Instant::now).elapsed();
                    if disconnected || elapsed >= Duration::from_secs(2) {
                        if !disconnected {
                            pending.push(LogLine {kind: LogKind::System, text: "Plugin exited; output drain timed out, tail may be incomplete.\n".into()});
                        }
                        finished = Some((id, status));
                    }
                }
                Ok(None) => { wait_recovered = job.wait_error_reported; job.wait_error_reported = false; }
                Err(e) => {
                    if !job.wait_error_reported { wait_err = Some(e.to_string()); job.wait_error_reported = true; }
                }
            }

            if let Some(rx) = &job.status_read {
                match rx.try_recv() {
                    Ok(read) => {
                        job.last_status_mtime = read.modified;
                        match read.content {
                            Ok(text) => status_snapshot = text,
                            Err(error) => pending.push(LogLine { kind: LogKind::System, text: format!("Plugin status: {error}\n") }),
                        }
                        job.status_read = None;
                    }
                    Err(TryRecvError::Disconnected) => job.status_read = None,
                    Err(TryRecvError::Empty) => {}
                }
            }
            if job.status_read.is_none() && job.last_status_read.elapsed() >= Duration::from_millis(400) {
                if let Some(path) = job.status_file.clone() {
                    job.last_status_read = Instant::now();
                    let previous = job.last_status_mtime;
                    let (tx, rx) = mpsc::sync_channel(1);
                    job.status_read = Some(rx);
                    thread::spawn(move || { let _ = tx.send(read_plugin_status(&path, previous)); });
                }
            }
        }

        if !pending.is_empty() || finished.is_some() || wait_err.is_some() || force_stop_err.is_some() || wait_recovered || status_snapshot.is_some() {self.ai_summary_dirty=true;}
        if let Some(error) = force_stop_err {
            self.append_log(LogKind::System, &format!("forced stop failed: {error}; waiting for process status\n"));
            self.status = "forced stop failed; process state not yet confirmed".into();
        }
        if wait_recovered {
            self.status = if self.job.as_ref().is_some_and(|job| job.stop_requested) {
                "Stop requested; waiting for process exit".into()
            } else { "Test process running".into() };
        }
        for line in pending {
            if let Some(obj) = extract_json_value(&line.text) {
                self.apply_suggested_params(&obj);
            }
            self.append_log(line.kind, &line.text);
        }

        if let Some(text) = status_snapshot {
            // While graceful-stopping, keep the Stopped chip; still drain logs.
            let stopping = self
                .job
                .as_ref()
                .is_some_and(|j| j.stop_requested);
            if !stopping {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                let hud = parse_loop_hud(&v);
                if !hud.hint.is_empty() {
                    self.loop_hint = if let Some(c) = hud.cycle {
                        format!("[{} #{c}] {}", hud.step, hud.hint)
                    } else {
                        format!("[{}] {}", hud.step, hud.hint)
                    };
                }
                self.loop_hud = hud;
                self.apply_hud_to_status_bar(lang);
            }
            }
        }

        if let Some(e) = wait_err {
            self.agent_preflight_pending = None;
            self.agent_preflight_attestation = None;
            self.append_log(LogKind::System, &format!("wait error: {e}; process state unknown, test slot remains occupied\n"));
            self.status = "process state unknown; test slot remains occupied".into();
            return;
        }

        if let Some((id, status)) = finished {
            self.agent_finished_key=self.agent_job_key();
            if let Some((key, fingerprint)) = self.agent_preflight_pending.take() {
                if status.success() && self.agent_finished_key.as_deref() == Some(&key)
                    && self.agent_preflight_fingerprint() == fingerprint {
                    self.agent_preflight_attestation = Some(fingerprint);
                } else {
                    self.agent_preflight_attestation = None;
                }
            }
            let job = self.monitor_source_lease.clone().mutate_always(|| {
                let job=self.job.take();
                self.monitor_test_active.store(false,std::sync::atomic::Ordering::Release);
                job
            });
            if let Some(job) = job {
                drop_overlay_file(job.overlay_file.as_deref());
            }
            self.bump_artifact_epoch();
            let exit_code = status.code();
            self.agent_exit_code=exit_code;
            if status.success() {
                self.append_log(LogKind::System, &format!("—— done {id} (exit 0) ——\n"));
                self.status = format!("{} · {}", tr(lang, "test_tool.status_ok"), id);
                // Short runs that never wrote a HUD step stay idle.
                if matches!(self.loop_hud.step.as_str(), "" | "armed") {
                    self.loop_hud = LoopHud {
                        step: "idle".into(),
                        ..LoopHud::default()
                    };
                }
            } else {
                self.append_log(
                    LogKind::System,
                    &format!("—— failed {id} (exit {}) ——\n", exit_code.map_or_else(|| "unknown".into(), |code| code.to_string())),
                );
                self.status =
                    format!("{} · {} ({})", tr(lang, "test_tool.status_fail"), id, exit_code.map_or_else(|| "unknown".into(), |code| code.to_string()));
                if matches!(self.loop_hud.step.as_str(), "" | "armed" | "idle") {
                    self.loop_hud = LoopHud {
                        step: "stopped".into(),
                        ..LoopHud::default()
                    };
                }
            }
        }
    }

    fn stop_job(&mut self, lang: Lang) {
        self.ai_summary_dirty=true;
        // An interrupted preflight cannot authorize a subsequent run even if
        // the plugin handles the stop request and exits with status zero.
        if self.job.is_some() {
            self.agent_preflight_pending = None;
            self.agent_preflight_attestation = None;
        }
        let marketplace_dir = self.resolve_marketplace_root().display().to_string();
        let plugins_dir = resolve_dir(self.plugins_dir.trim()).display().to_string();
        let node = resolve_command(self.node_path.trim());
        let data_root = self.data_root_resolved();
        let project = self.effective_project_id();
        let Some(job) = self.job.as_mut() else {
            return;
        };
        if job.stop_requested {
            let line = if let Some(deadline) = job.kill_after {
                let left = deadline.saturating_duration_since(Instant::now()).as_secs();
                tr(lang, "test_tool.stop_grace").replace("{secs}", &left.to_string())
            } else { "Stop already requested; waiting for process status".into() };
            self.append_log(LogKind::System, &format!("—— {line} ——\n"));
            return;
        }
        job.stop_requested = true;
        let wrote_stop = if let Some(ref stop) = job.stop_file {
            if let Some(parent) = stop.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::write(stop, b"host stop\n").is_ok()
        } else {
            false
        };
        // Fallback only when host could not write the stop_file itself.
        if !wrote_stop {
            let runner = project_path("test-tools/runner.mjs");
            if !node.is_empty() && runner.is_file() {
                let mut stop_cmd = Command::new(&node);
                stop_cmd
                    .args([
                        runner.display().to_string(),
                        "--plugin".into(),
                        job.plugin_id.clone(),
                        "--expected-manifest".into(),
                        job.manifest_path.display().to_string(),
                        job.manifest_sha256.clone(),
                        "--lifecycle".into(),
                        "stop".into(),
                        "--data-root".into(),
                        data_root,
                        "--project".into(),
                        project.clone(),
                        "--plugins-root".into(),
                        plugins_dir,
                        "--marketplace-dir".into(),
                        marketplace_dir,
                    ])
                    .env("WIPARSE_PROJECT", &project)
                    .env("WIPARSE_TEST_ID", &job.test_id)
                    .current_dir(project_path("test-tools"))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .stdin(Stdio::null());
                hide_console_window(&mut stop_cmd);
                let _ = stop_cmd.spawn();
            }
        }
        // Keep `self.job` so Run stays busy and Output keeps draining until exit.
        job.kill_after = Some(Instant::now() + Duration::from_secs(30));
        self.append_log(LogKind::System, "—— stop requested (grace ≤30s) ——\n");
        self.loop_hint.clear();
        self.loop_hud = LoopHud {
            step: "stopping".into(),
            ..LoopHud::default()
        };
    }

    fn append_log(&mut self, kind: LogKind, text: &str) {
        self.ai_summary_dirty=true;
        self.forms.log_cache = None;
        let prefix = match kind {
            LogKind::Stdout => "",
            LogKind::Stderr => "[err] ",
            LogKind::System => "[sys] ",
        };
        for chunk in text.split_inclusive('\n') {
            let formatted = format_hub_log_line(chunk);
            if formatted.is_empty() {
                continue;
            }
            if formatted.starts_with('[')
                || prefix.is_empty()
                || formatted.starts_with("[err]")
                || formatted.starts_with("[sys]")
            {
                self.log.push_str(&formatted);
            } else {
                self.log.push_str(prefix);
                self.log.push_str(&formatted);
            }
        }
        if self.log.len() > MAX_LOG_CHARS {
            let keep = MAX_LOG_CHARS / 2;
            let mut drain = self.log.len() - keep;
            while drain < self.log.len() && !self.log.is_char_boundary(drain) {
                drain += 1;
            }
            self.log.drain(..drain);
            self.log.insert_str(0, "…\n");
        }
    }
}

#[cfg(test)]
mod summary_publication_tests {
    use super::*;
    #[test]
    fn workspace_review_is_ui_only_and_invalidates_on_publication() {
        let mut panel=TestToolPanel::new(&AppConfig::default());
        let text=panel.published_workspace_review.to_string();
        assert!(text.contains("editor_open"));
        assert!(!text.contains("plugin"));
        assert!(!text.contains("configuration_value"));
        let (_,permit)=panel.workspace_review_lease.snapshot(||()).unwrap();
        let update=panel.begin_source_update();
        assert!(panel.capture_workspace_review_source().is_none());
        panel.ai_summary_dirty=true;panel.status="changed".into();panel.publish_ai_summary();
        drop(update);
        assert!(permit.recapture(||()).is_none());
        assert!(panel.capture_workspace_review_source().is_some());
    }
    #[test]
    fn test_start_attempt_invalidates_monitor_source_without_waiting_for_tick() {
        let mut panel=TestToolPanel::new(&AppConfig::default());
        let lease=wiparse_core::ai::source_lease::SourceLease::default();
        panel.set_monitor_source_lease(lease.clone());
        panel.selected=None;
        let old=wiparse_core::ai::ReviewedSource::capture(&lease, || ()).unwrap();
        assert!(panel.start_selected(Lang::Zh).is_err());
        assert!(!old.is_current());
        assert!(wiparse_core::ai::ReviewedSource::capture(&lease, || ()).is_some());
    }
    #[test]
    fn published_testing_summary_changes_only_on_commit() {
        let mut panel=TestToolPanel::new(&AppConfig::default());
        let lease=wiparse_core::ai::source_lease::SourceLease::default();panel.set_project_source_lease(lease.clone());
        let previous=panel.published_ai_summary().clone();let (_,permit)=lease.snapshot(||()).unwrap();
        panel.ai_summary_dirty=true;panel.status="new test state".into();assert_eq!(panel.published_ai_summary(),&previous);
        assert_ne!(panel.agent_run_status()["status"],"new test state");
        panel.publish_ai_summary();assert_ne!(panel.published_ai_summary(),&previous);assert!(permit.commit_prepared(||()).is_none());
        assert_eq!(panel.agent_run_status()["status"],"new test state");
        let (_,unchanged)=lease.snapshot(||()).unwrap();panel.publish_ai_summary();assert_eq!(unchanged.commit_prepared(||()),Some(()));
        panel.append_log(LogKind::System,"new log\n");assert!(panel.ai_summary_dirty);panel.publish_ai_summary();assert!(!panel.ai_summary_dirty);
    }
}

impl Drop for TestToolPanel {
    fn drop(&mut self) {
        // Panel teardown: no more poll frames — force-kill immediately.
        let job = self.monitor_source_lease.clone().mutate_always(|| self.job.take());
        if let Some(mut job) = job {
            drop_overlay_file(job.overlay_file.as_deref());
            if let Some(ref stop) = job.stop_file {
                let _ = fs::write(stop, b"host exit\n");
            }
            let _ = job.child.kill();
            if job.child.try_wait().ok().flatten().is_none() {
                let _ = thread::Builder::new().name("plugin-reap".into()).spawn(move || { let _ = job.child.wait(); });
            }
        }
    }
}

fn is_path_param(p: &PluginParam) -> bool {
    let t = p.type_name.trim().to_ascii_lowercase();
    matches!(t.as_str(), "path" | "dir" | "directory" | "folder")
        || p.name.ends_with("_dir")
        || p.name.ends_with("_path")
}

fn normalize_kind(s: &str) -> String {
    match s
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_")
        .as_str()
    {
        "scope" | "osc" | "oscilloscope" => "oscilloscope".into(),
        "psu" | "dcsource" | "dc_source" | "source" | "power" => "dc_source".into(),
        "load" | "electronic_load" | "eload" => "electronic_load".into(),
        "dmm" | "multimeter" | "meter" => "multimeter".into(),
        "probe" | "jlink" | "stlink" | "cmsis_dap" | "dap" | "debug_probe" => "debug_probe".into(),
        "bridge" | "ft4222" | "usb_bridge" => "usb_bridge".into(),
        "dongle" | "wiparse_dongle" | "wiparse" => "wiparse_dongle".into(),
        other => other.to_string(),
    }
}

fn kind_allowed(filter: &str, device_kind: &str) -> bool {
    let f = filter.trim();
    if f.is_empty() {
        return true;
    }
    let device = normalize_kind(device_kind);
    f.split(|c| c == ',' || c == '|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|part| normalize_kind(part) == device)
}

fn extract_json_value(text: &str) -> Option<serde_json::Value> {
    let t = text.trim();
    let json_str = if let Some(rest) = t.strip_prefix("[runner] result ") {
        rest.trim()
    } else if t.starts_with('{') {
        t
    } else {
        return None;
    };
    serde_json::from_str(json_str).ok()
}

fn parse_filter_kind(p: &serde_json::Value) -> String {
    p.get("filter")
        .and_then(|f| f.get("kind"))
        .and_then(|x| x.as_str())
        .or_else(|| p.get("filter_kind").and_then(|x| x.as_str()))
        .unwrap_or("")
        .to_owned()
}

fn parse_fills(p: &serde_json::Value) -> Vec<(String, String)> {
    let Some(obj) = p.get("fills").and_then(|x| x.as_object()) else {
        return Vec::new();
    };
    obj.iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
        .collect()
}

fn parse_options(p: &serde_json::Value) -> Vec<(String, String, String)> {
    let Some(arr) = p.get("options").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|o| {
            if let Some(s) = o.as_str() {
                return Some((s.to_owned(), s.to_owned(), String::new()));
            }
            let value = o.get("value")?.as_str()?.to_owned();
            let label = o
                .get("label")
                .and_then(|x| x.as_str())
                .unwrap_or(&value)
                .to_owned();
            let label_zh = o
                .get("label_zh")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned();
            Some((value, label, label_zh))
        })
        .collect()
}

fn text_btn_w(ui: &egui::Ui, label: &str) -> f32 {
    let font = FontId::proportional(ui_theme::FONT_TITLE);
    let text_w = ui.fonts(|f| {
        f.layout_no_wrap(label.to_owned(), font, egui::Color32::WHITE)
            .size()
            .x
    });
    (text_w + 20.0).clamp(BTN_W, 120.0)
}

fn panel_in_rect(ui: &mut egui::Ui, rect: egui::Rect, add: impl FnOnce(&mut egui::Ui)) {
    crate::theme::in_allocated_rect(ui, rect, egui::Layout::top_down(egui::Align::Min), add);
}

fn place_in_rect<R>(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    layout: egui::Layout,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui_theme::in_allocated_rect(ui, rect, layout.with_main_wrap(false), |ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        add(ui)
    })
}

fn hub_combo_in_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    place_in_rect(
        ui,
        rect,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().interact_size = egui::vec2(rect.width().max(1.0), rect.height().max(1.0));
            add(ui)
        },
    )
}

fn paint_form_section(ui: &mut egui::Ui, tokens: &Tokens, title: &str) {
    if title.is_empty() {
        return;
    }
    let title = pretty_group_title(title);
    ui.add_space(4.0);
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, FORM_SECTION_H), egui::Sense::hover());
    let font = FontId::proportional(ui_theme::FONT_BODY);
    let galley = ui.fonts(|f| {
        f.layout_no_wrap(title.clone(), font, tokens.text_primary)
    });
    let text_pos = egui::pos2(
        rect.min.x,
        rect.center().y - galley.size().y * 0.5,
    );
    let text_w = galley.size().x;
    ui.painter_at(rect).galley(text_pos, galley, tokens.text_primary);
    let line_left = rect.min.x + text_w + 8.0;
    if line_left < rect.max.x - 8.0 {
        ui.painter_at(rect).hline(
            line_left..=rect.max.x,
            rect.center().y,
            Stroke::new(1.0_f32, tokens.divider),
        );
    }
}

fn pretty_group_title(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return String::new();
    }
    if title.chars().any(|c| !c.is_ascii()) {
        return title.to_owned();
    }
    if title.chars().any(|c| c.is_ascii_uppercase()) {
        return title.to_owned();
    }
    let mut out = String::with_capacity(title.len());
    let mut cap_next = true;
    for c in title.chars() {
        if c == '_' || c == '-' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            cap_next = true;
            continue;
        }
        if cap_next {
            out.extend(c.to_uppercase());
            cap_next = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn paint_advanced_toggle(ui: &mut egui::Ui, tokens: &Tokens, lang: Lang, open: bool) -> bool {
    ui.add_space(4.0);
    let w = ui.available_width().max(1.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, FORM_SECTION_H + 2.0), egui::Sense::click());
    let text = tr(lang, "test_tool.param_advanced");
    let color = if resp.hovered() {
        tokens.text_primary
    } else {
        tokens.text_muted
    };
    let center = egui::pos2(rect.left()+6.0,rect.center().y);
    let chevron = if open { [(-4.,-2.),(0.,2.),(4.,-2.)] } else { [(-2.,-4.),(2.,0.),(-2.,4.)] };
    ui.painter_at(rect).add(egui::Shape::line(chevron.map(|(x,y)| center+egui::vec2(x,y)).to_vec(),Stroke::new(1.5_f32,color)));
    ui.painter_at(rect).text(
        egui::pos2(rect.left()+18.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(ui_theme::FONT_BODY),
        color,
    );
    resp.clicked()
}

fn paint_host_path_field(
    ui: &mut egui::Ui,
    lang: Lang,
    tokens: &Tokens,
    key: &str,
    value: &mut String,
    hint: &str,
) -> bool {
    ui.label(RichText::new(tr(lang, key)).size(ui_theme::FONT_CAPTION).color(tokens.text_muted));
    // Don't change the active project root or probe a partial path on every keystroke.
    let id = ui.make_persistent_id(key);
    let mut draft = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| value.clone());
    let r = ui.add(ui_theme::singleline_sized(&mut draft, ui.available_width()).hint_text(hint));
    if r.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && draft != *value {
            *value = draft;
            return true;
        }
    } else if r.changed() {
        ui.data_mut(|d| d.insert_temp(id, draft));
    }
    false
}

/// Text field clipped to `rect`. `desired_width` + margin must not spill out.
fn hub_text_edit(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    text: &mut String,
    hint: &str,
) -> egui::Response {
    place_in_rect(
        ui,
        rect,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_sized(
                rect.size(),
                egui::TextEdit::singleline(text)
                    .desired_width(rect.width())
                    .clip_text(true)
                    .hint_text(hint),
            )
        },
    )
}

fn hub_text_edit_multiline(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    id_salt: &str,
    text: &mut String,
    hint: &str,
    monospace: bool,
) -> egui::Response {
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        CornerRadius::same(ui_theme::RADIUS_CTRL),
        tokens.input_bg,
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(ui_theme::RADIUS_CTRL),
        Stroke::new(1.0_f32, tokens.divider),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(egui::vec2(6.0, 4.0));
    place_in_rect(
        ui,
        inner,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_size(inner.size());
            ui.set_max_size(inner.size());
            let font = if monospace {
                FontId::monospace(ui_theme::FONT_CAPTION)
            } else {
                FontId::proportional(ui_theme::FONT_CAPTION)
            };
            let wrap_w = (inner.width() - 12.0).max(48.0);
            egui::ScrollArea::both()
                .id_salt(("hub_ml", id_salt))
                .auto_shrink([false, false])
                .min_scrolled_height(inner.height())
                .max_height(inner.height())
                .show(ui, |ui| {
                    ui.set_min_width(wrap_w);
                    ui.add(
                        egui::TextEdit::multiline(text)
                            .font(font)
                            .text_color(tokens.text_primary)
                            .desired_width(wrap_w)
                            .desired_rows(1)
                            .frame(false)
                            .hint_text(hint),
                    )
                })
                .inner
        },
    )
}

/// One row: text field on the left, trailing button on the right. No wrap/overlap.
fn hub_edit_with_btn(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    text: &mut String,
    hint: impl Into<String>,
    btn_label: &str,
    row_w: f32,
) -> (egui::Response, bool) {
    let btn_w = text_btn_w(ui, btn_label);
    let gap = 8.0;
    let row_h = ui_theme::CTRL_H;
    let (row, _) = ui.allocate_exact_size(egui::vec2(row_w.max(1.0), row_h), egui::Sense::hover());
    let btn_w = btn_w.min((row.width() - 40.0).max(1.0));
    let btn_rect = egui::Rect::from_min_size(
        egui::pos2(row.max.x - btn_w, row.min.y),
        egui::vec2(btn_w, row_h),
    );
    let edit_rect = egui::Rect::from_min_max(
        row.min,
        egui::pos2((btn_rect.min.x - gap).max(row.min.x + 32.0), row.max.y),
    );
    let hint = hint.into();
    let edit = hub_text_edit(ui, edit_rect, text, &hint);
    let clicked = place_in_rect(
        ui,
        btn_rect,
        egui::Layout::top_down(egui::Align::Center),
        |ui| ui_theme::ghost_btn_sized(ui, tokens, btn_label, btn_rect.size(), false).clicked(),
    );
    (edit, clicked)
}

fn matches_search(search: &str, id: &str, name: &str, name_zh: &str, kind: &str) -> bool {
    search.is_empty() || [id, name, name_zh, kind].iter()
        .any(|field| field.to_lowercase().contains(search))
}

fn plugin_title(p: &PluginInfo, lang: Lang) -> &str {
    if lang == Lang::Zh && !p.name_zh.is_empty() { &p.name_zh } else { &p.name }
}

fn paint_plugin_row(
    ui: &egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    hovered: bool,
    selected: bool,
    title: &str,
    type_ver: &str,
    badge: Option<(&str, egui::Color32)>,
) {
    let fill = if selected {
        tokens.accent_soft
    } else if hovered {
        tokens.button_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), fill);
    let inner = rect.shrink2(egui::vec2(8.0, 6.0));
    let clip = ui.painter_at(inner);
    if selected {
        painter.rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(1.,4.),
            egui::vec2(3.,rect.height()-8.)), 2, tokens.accent);
    }
    let caption = FontId::proportional(ui_theme::FONT_CAPTION);
    let draw = |at: egui::Pos2, text: &str, width: f32, font, color| {
        let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap.max_width = width.max(1.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.fonts(|fonts| fonts.layout_job(job));
        clip.galley(at, galley, color);
    };
    draw(inner.min, title, inner.width(), FontId::proportional(ui_theme::FONT_BODY), tokens.text_primary);
    let mut meta_width = inner.width();
    let y = inner.bottom() - caption.size - 2.;
    if let Some((text, color)) = badge {
        let bounds = clip.text(egui::pos2(inner.right(), y), Align2::RIGHT_TOP, text, caption.clone(), color);
        meta_width = bounds.left() - inner.left() - 5.;
    }
    if meta_width > caption.size {
        draw(egui::pos2(inner.left(), y), type_ver, meta_width, caption, tokens.text_muted);
    }
}

fn hub_log_layout_job(log: &str, tokens: &Tokens, wrap_w: f32) -> LayoutJob {
    let font = FontId::monospace(ui_theme::FONT_CAPTION);
    let mut job = LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width: wrap_w,
            max_rows: usize::MAX,
            break_anywhere: false,
            overflow_character: Some('…'),
        },
        ..LayoutJob::default()
    };
    for line in log.split_inclusive('\n') {
        let color = if line.starts_with("[err]") || line.contains(" FAIL") || line.contains(" fatal")
        {
            tokens.stop_bg
        } else if line.starts_with("[sys]") {
            tokens.text_muted
        } else {
            tokens.text_primary
        };
        job.append(
            line,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..TextFormat::default()
            },
        );
    }
    job
}

fn format_hub_log_line(raw: &str) -> String {
    let had_nl = raw.ends_with('\n');
    let body = raw.trim_end_matches(['\r', '\n']).trim();
    if body.is_empty() {
        return String::new();
    }
    if body.starts_with("HTTP invoke ") {
        return String::new();
    }
    let formatted = if let Some(rest) = body.strip_prefix("[runner] result ") {
        format_runner_result_line(rest)
    } else if body.starts_with('{') {
        format_json_log_line(body).unwrap_or_else(|| body.to_owned())
    } else {
        body.to_owned()
    };
    if formatted.is_empty() {
        return String::new();
    }
    if had_nl {
        format!("{formatted}\n")
    } else {
        formatted
    }
}

fn format_runner_result_line(rest: &str) -> String {
    let trimmed = rest.trim();
    if let Some(pretty) = format_json_log_line(trimmed) {
        if pretty.is_empty() {
            return String::new();
        }
        return format!("[runner] {pretty}");
    }
    format!("[runner] {trimmed}")
}

fn format_json_log_line(s: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    let obj = v.as_object()?;
    if obj.get("type").and_then(|x| x.as_str()) == Some("wiparse.plugin_result") {
        return Some(String::new());
    }
    if let Some(checks) = obj.get("checks").and_then(|x| x.as_array()) {
        let ok = obj.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        let step = obj.get("step").and_then(|x| x.as_str()).unwrap_or("preflight");
        let mut out = format!("{step} {}", if ok { "OK" } else { "FAIL" });
        for c in checks {
            let id = c.get("id").and_then(|x| x.as_str()).unwrap_or("check");
            let cok = c.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let detail = c.get("detail").and_then(|x| x.as_str()).unwrap_or("");
            let mark = if cok { "OK" } else { "X " };
            if detail.is_empty() {
                out.push_str(&format!("\n  {mark} {id}"));
            } else {
                out.push_str(&format!("\n  {mark} {id}  {detail}"));
            }
        }
        return Some(out);
    }
    if let Some(step) = obj.get("step").and_then(|x| x.as_str()) {
        let mut head = step.to_owned();
        if let Some(c) = obj.get("cycle").and_then(|x| x.as_u64()) {
            head = format!("{step} #{c}");
        }
        if let Some(hint) = obj.get("hint").and_then(|x| x.as_str()).filter(|h| !h.is_empty()) {
            return Some(format!("[{head}] {hint}"));
        }
        if let Some(err) = obj.get("error").and_then(|x| x.as_str()).filter(|e| !e.is_empty()) {
            return Some(format!("[{head}] {err}"));
        }
        if let Some(ids) = obj.get("ids") {
            return Some(format!("[{head}] {ids}"));
        }
        return Some(format!("[{head}]"));
    }
    if let Some(ok) = obj.get("ok").and_then(|x| x.as_bool()) {
        if obj.contains_key("lifecycle") || obj.contains_key("summary_md") {
            let life = obj.get("lifecycle").and_then(|x| x.as_str()).unwrap_or("run");
            let mut out = format!("{life} {}", if ok { "ok" } else { "FAIL" });
            if let Some(err) = obj.get("error").and_then(|x| x.as_str()) {
                out.push_str(&format!("  {err}"));
            }
            if let Some(md) = obj.get("summary_md").and_then(|x| x.as_str()) {
                out.push_str(&format!("  md={md}"));
            }
            return Some(out);
        }
    }
    None
}

// Keep user configuration relocatable; resolve only at filesystem/process boundaries.
fn portable_path(path: &Path) -> String {
    path.strip_prefix(project_path("")).unwrap_or(path).display().to_string()
}
fn resolve_command(raw: &str) -> String {
    let path = Path::new(raw);
    if !path.is_absolute() && path.components().count() > 1 {
        resolve_dir(raw).display().to_string()
    } else {
        raw.to_owned()
    }
}

fn resolve_dir(raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        project_path(raw)
    }
}

fn case_slug(panel: &TestToolPanel, sel_idx: usize) -> String {
    let Some(plugin) = panel.plugins.get(sel_idx) else {
        return String::new();
    };
    let typed = panel
        .param_values
        .get("file_prefix")
        .map(|s| s.as_str())
        .filter(|s| !s.trim().is_empty());
    let name = typed.unwrap_or_else(|| plugin.report_name_or_fallback());
    wiparse_core::project::sanitize_test_id(name, &plugin.id)
}

fn command_on_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            if dir.join(format!("{name}{ext}")).is_file() {
                return true;
            }
        }
    }
    false
}

fn node_resolves(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.is_empty() {
        return false;
    }
    if Path::new(raw).is_file() || resolve_dir(raw).is_file() {
        return true;
    }
    if !raw.contains('/') && !raw.contains('\\') {
        return command_on_path(raw);
    }
    false
}

fn host_path_issues(node: &str, cli: &str, data_root: &str) -> Vec<&'static str> {
    let mut issues = Vec::new();
    if !node_resolves(node) {
        issues.push("test_tool.node_path");
    }
    let cli = cli.trim();
    let cli_ok = if cli.is_empty() {
        Path::new(&default_cli_path()).is_file()
    } else {
        Path::new(cli).is_file() || resolve_dir(cli).is_file()
    };
    if !cli_ok {
        issues.push("test_tool.cli_path");
    }
    let root = data_root.trim();
    if !root.is_empty() && root != "." && !resolve_dir(root).is_dir() {
        issues.push("test_tool.data_root");
    }
    issues
}

fn default_cli_path() -> String {
    let candidates = [
        project_path("WiParse-CLI.exe"),
        project_path("wiparse.exe"),
        project_path("bin/WiParse-CLI.exe"),
        project_path("bin/wiparse.exe"),
        project_path("bin/wiparse"),
        project_path("dist/WiParse-CLI.exe"),
        project_path("dist/wiparse-cli.exe"),
        project_path("dist/wiparse.exe"),
        project_path("target/release/wiparse.exe"),
        project_path("target/debug/wiparse.exe"),
    ];
    for c in candidates {
        if c.is_file() {
            return portable_path(&c);
        }
    }
    if cfg!(windows) {
        "WiParse-CLI.exe".into()
    } else {
        "wiparse".into()
    }
}

fn read_plugin_info(path: &Path) -> Result<PluginInfo, String> {
    let text = fs::read_to_string(path.join("plugin.json")).map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("JSON: {e}"))?;
    let (id, name, type_name, report_name, capabilities) = discovery::manifest_fields(&v)?;
    let params: Vec<PluginParam> = v
        .get("params")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let name = p.get("name")?.as_str()?.to_owned();
                    Some(PluginParam {
                        name,
                        type_name: p
                            .get("type")
                            .and_then(|x| x.as_str())
                            .unwrap_or("string")
                            .to_owned(),
                        widget: p.get("widget").and_then(|x| x.as_str()).unwrap_or("").to_owned(),
                        default: json_to_string(p.get("default")),
                        path: p
                            .get("path")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        label: p
                            .get("label")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        label_zh: p
                            .get("label_zh")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        help: p
                            .get("help")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        help_zh: p.get("help_zh").and_then(|x| x.as_str()).unwrap_or("").to_owned(),
                        filter_kind: parse_filter_kind(p),
                        filter_from: p
                            .get("filter_from")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        fills: parse_fills(p),
                        options: parse_options(p),
                        hidden: p.get("hidden").and_then(|x| x.as_bool()).unwrap_or(false),
                        group: p
                            .get("group")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        group_zh: p
                            .get("group_zh")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        advanced: p.get("advanced").and_then(|x| x.as_bool()).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(PluginInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        name_zh: v
            .get("name_zh")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_owned(),
        report_name: report_name.trim().to_owned(),
        report_name_zh: v
            .get("report_name_zh")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_owned(),
        type_name: type_name.to_owned(),
        version: v
            .get("version")
            .and_then(|x| x.as_str())
            .unwrap_or("0.0.0")
            .to_owned(),
        description: v
            .get("description")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_owned(),
        entry: v
            .get("entry")
            .and_then(|x| x.as_str())
            .unwrap_or("index.mjs")
            .to_owned(),
        config: v
            .get("config")
            .and_then(|x| x.as_str())
            .unwrap_or("station.json")
            .to_owned(),
        dir: path.to_path_buf(),
        source: "bundled".into(),
        params,
        outputs: wiparse_core::project::OutputSpec::from_plugin_json(&v),
        configure: capabilities.iter().any(|c| c == "configure"),
        capabilities,
        manifest_sha256: wiparse_core::update::hex_sha256(text.as_bytes()),
    })
}

fn load_station_json(plugin: &PluginInfo) -> serde_json::Value {
    let path = plugin.dir.join(&plugin.config);
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn station_get(v: &serde_json::Value, dotted: &str) -> Option<String> {
    let mut cur = v;
    for part in dotted.split('.') {
        cur = cur.get(part)?;
    }
    match cur {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Null => None,
        other => serde_json::to_string_pretty(other).ok(),
    }
}

fn station_set(v: &mut serde_json::Value, dotted: &str, val: serde_json::Value) {
    if !v.is_object() {
        *v = serde_json::json!({});
    }
    let parts: Vec<&str> = dotted.split('.').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return;
    }
    let mut cur = v;
    for (i, part) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            if let Some(obj) = cur.as_object_mut() {
                obj.insert((*part).to_string(), val);
            }
            return;
        }
        let obj = match cur.as_object_mut() {
            Some(o) => o,
            None => return,
        };
        let next = obj
            .entry((*part).to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !next.is_object() {
            *next = serde_json::json!({});
        }
        cur = next;
    }
}

fn overlay_json_value(type_name: &str, raw: &str) -> serde_json::Value {
    match type_name.trim().to_ascii_lowercase().as_str() {
        "boolean" | "bool" => serde_json::Value::Bool(is_truthy(raw)),
        "number" | "device" => {
            if let Ok(n) = raw.trim().parse::<i64>() {
                serde_json::json!(n)
            } else if let Ok(n) = raw.trim().parse::<f64>() {
                serde_json::json!(n)
            } else {
                serde_json::Value::String(raw.to_owned())
            }
        }
        "json" => serde_json::from_str(raw)
            .unwrap_or_else(|_| serde_json::Value::String(raw.to_owned())),
        _ => serde_json::Value::String(raw.to_owned()),
    }
}

fn apply_param_overlays_to_station(
    station: &mut serde_json::Value,
    plugin: &PluginInfo,
    values: &HashMap<String, String>,
) {
    for param in &plugin.params {
        if param.path.is_empty() {
            continue;
        }
        let Some(raw) = values.get(&param.name) else {
            continue;
        };
        if raw.trim().is_empty() {
            continue;
        }
        station_set(
            station,
            &param.path,
            overlay_json_value(&param.type_name, raw),
        );
    }
}

fn expand_braces(s: &str, vars: &HashMap<String, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in vars {
        if k == "stamp" {
            continue;
        }
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

fn walk_expand_strings(v: &mut serde_json::Value, vars: &HashMap<String, String>) {
    match v {
        serde_json::Value::String(s) => *s = expand_braces(s, vars),
        serde_json::Value::Array(a) => {
            for x in a {
                walk_expand_strings(x, vars);
            }
        }
        serde_json::Value::Object(o) => {
            for x in o.values_mut() {
                walk_expand_strings(x, vars);
            }
        }
        _ => {}
    }
}

fn inject_default_layout_paths(station: &mut serde_json::Value) {
    let Some(obj) = station.as_object_mut() else {
        return;
    };
    let paths = obj
        .entry("paths")
        .or_insert_with(|| serde_json::json!({}));
    let Some(map) = paths.as_object_mut() else {
        return;
    };
    let set = |map: &mut serde_json::Map<String, serde_json::Value>, key: &str, val: &str| {
        let empty = map
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);
        if empty {
            map.insert(key.to_string(), serde_json::Value::String(val.to_string()));
        }
    };
    set(map, "test_dir", "{data_root}/projects/{project}/tests/{test_id}");
    set(map, "lock_file", "{test_dir}/run.lock");
    set(map, "stop_file", "{test_dir}/run.stop");
    set(map, "status_file", "{test_dir}/status.json");
}

fn expand_station_templates(
    station: &mut serde_json::Value,
    data_root: &str,
    plugin_dir: &str,
    project: &str,
    test_id: &str,
    plugin_id: &str,
) {
    let product = station_get(station, "station.product").unwrap_or_default();
    let mut file_prefix = station_get(station, "paths.file_prefix").unwrap_or_default();
    if file_prefix.trim().is_empty() {
        file_prefix = test_id.to_owned();
    }
    let test_dir = PathBuf::from(data_root)
        .join("projects")
        .join(project)
        .join("tests")
        .join(test_id);
    let mut vars = HashMap::new();
    vars.insert("data_root".into(), data_root.to_owned());
    vars.insert("product".into(), product);
    vars.insert("plugin_dir".into(), plugin_dir.to_owned());
    vars.insert("file_prefix".into(), file_prefix);
    vars.insert("project".into(), project.to_owned());
    vars.insert("project_id".into(), project.to_owned());
    vars.insert("test_id".into(), test_id.to_owned());
    vars.insert("plugin_id".into(), plugin_id.to_owned());
    vars.insert("test_dir".into(), test_dir.to_string_lossy().into_owned());
    walk_expand_strings(station, &vars);
    let path_pairs: Vec<(String, String)> = station
        .get("paths")
        .and_then(|x| x.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| {
                    v.as_str()
                        .filter(|s| !s.is_empty() && !s.contains('{'))
                        .map(|s| (k.clone(), s.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    for (k, v) in path_pairs {
        vars.insert(k, v);
    }
    walk_expand_strings(station, &vars);
}

fn abs_plugin_path(raw: &str, plugin_dir: &Path) -> PathBuf {
    let pb = PathBuf::from(raw);
    if pb.is_absolute() {
        pb
    } else {
        plugin_dir.join(pb)
    }
}

fn drop_overlay_file(path: Option<&Path>) {
    if let Some(p) = path {
        let _ = fs::remove_file(p);
    }
}

const HUD_SKIP_KEYS: &[&str] = &[
    "step",
    "hint",
    "cycle",
    "elapsed_s",
    "ok",
    "lifecycle",
    "type",
    "ts",
    "timestamp",
    "trigger",
    "filename",
    "triggers",
    "sop",
    "station",
    "suggested_params",
    "suggested_params_policy",
    "checks",
    "artifacts",
    "error",
    "plugin",
    "session",
    "wiparse",
];

fn parse_loop_hud(v: &serde_json::Value) -> LoopHud {
    let step = v
        .get("step")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_owned();
    let hint = v
        .get("hint")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_owned();
    let cycle = v.get("cycle").and_then(|x| x.as_u64());
    let elapsed_s = v
        .get("elapsed_s")
        .and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f as u64)));
    let mut extras = Vec::new();
    if let Some(obj) = v.as_object() {
        for (k, val) in obj {
            if HUD_SKIP_KEYS.contains(&k.as_str()) {
                continue;
            }
            let s = match val {
                serde_json::Value::String(s) if !s.is_empty() => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            extras.push((k.clone(), s));
            if extras.len() >= 6 {
                break;
            }
        }
    }
    LoopHud {
        step,
        hint,
        cycle,
        elapsed_s,
        extras,
    }
}

fn grouped_visible_params(
    plugin: &PluginInfo,
    idxs: &[usize],
    lang: Lang,
) -> (Vec<(String, Vec<usize>)>, Vec<usize>) {
    let mut groups: Vec<(String, String, Vec<usize>)> = Vec::new();
    let mut advanced = Vec::new();
    for &i in idxs {
        let Some(p) = plugin.params.get(i) else {
            continue;
        };
        if p.advanced {
            advanced.push(i);
            continue;
        }
        let id = p.group.clone();
        let title = if matches!(lang, Lang::Zh) && !p.group_zh.is_empty() {
            p.group_zh.clone()
        } else if !p.group.is_empty() {
            p.group.clone()
        } else {
            String::new()
        };
        if let Some((_, _, v)) = groups.iter_mut().find(|(g, _, _)| *g == id) {
            v.push(i);
        } else {
            groups.push((id, title, vec![i]));
        }
    }
    let groups = groups.into_iter().map(|(_, title, v)| (title, v)).collect();
    (groups, advanced)
}

fn json_to_string(v: Option<&serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn is_truthy(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Prevent a console / PowerShell window flash when spawning Node (or other
/// console-subsystem) children from the GUI. stdout/stderr stay piped to Output.
fn hide_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                cur.push(c);
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            ch if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            ch => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}



/// Narrow runners keep the full form width and scroll each section independently.
fn runner_body_rects(body: egui::Rect, gap: f32) -> (egui::Rect, egui::Rect) {
    if body.width() < CONFIG_MIN_W + OUTPUT_MIN_W + gap {
        let split = body.top() + (body.height() - gap).max(0.0) * 0.6;
        (
            egui::Rect::from_min_max(body.min, egui::pos2(body.right(), split)),
            egui::Rect::from_min_max(
                egui::pos2(body.left(), (split + gap).min(body.bottom())),
                body.max,
            ),
        )
    } else {
        let width =
            (body.width() * CONFIG_FRAC).clamp(CONFIG_MIN_W, body.width() - OUTPUT_MIN_W - gap);
        (
            egui::Rect::from_min_max(body.min, egui::pos2(body.left() + width, body.bottom())),
            egui::Rect::from_min_max(egui::pos2(body.left() + width + gap, body.top()), body.max),
        )
    }
}

fn param_row_rects(
    row: egui::Rect,
    label_w: f32,
    path: bool,
    stacked: bool,
) -> (egui::Rect, egui::Rect, egui::Rect) {
    let gap = PARAM_GAP_X.min(row.width() * 0.1);
    let label = egui::Rect::from_min_size(
        row.min,
        egui::vec2(
            if stacked {
                row.width()
            } else {
                label_w.min(row.width())
            },
            if stacked {
                ui_theme::CTRL_H
            } else {
                row.height()
            },
        ),
    );
    let top = if stacked {
        label.bottom() + 4.0
    } else {
        row.top()
    };
    let browse_w = if path {
        PATH_BROWSE_W.min(row.width() * 0.3)
    } else {
        0.0
    };
    let browse = if path {
        egui::Rect::from_min_max(egui::pos2(row.right() - browse_w, top), row.max)
    } else {
        egui::Rect::NOTHING
    };
    let left = if stacked {
        row.left()
    } else {
        label.right() + gap
    };
    let right = if path {
        browse.left() - gap
    } else {
        row.right()
    };
    let field = egui::Rect::from_min_max(
        egui::pos2(left, top),
        egui::pos2(right.max(left), row.bottom()),
    );
    (label, field, browse)
}

#[cfg(test)]
mod layout_regressions {
    use super::*;

    #[test]
    fn hub_search_and_disabled_market_never_expose_hidden_actions() {
        let mut cfg = AppConfig::default();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        cfg.apps.test_tool.plugins_dir = root.join("test-tools/plugins").display().to_string();
        cfg.apps.test_tool.data_root = root.join("tmp/hub-layout-local").display().to_string();
        cfg.apps.test_tool.marketplace.enabled = false;
        let mut panel = TestToolPanel::new(&cfg);
        panel.select_plugin("example-smoke".into());
        panel.pending_station_merge = false;
        let target = panel.plugins.iter_mut().find(|p| p.id == "example-smoke").unwrap();
        target.capabilities = vec!["run".into()];
        target.name = "Long and descriptive title for an offline plugin ".repeat(5);
        target.name_zh = "本地测试插件的长名称".repeat(10);
        for (lang, light, width) in [
            (Lang::Zh, true, 640.0), (Lang::Zh, false, 1280.0),
            (Lang::En, false, 640.0), (Lang::En, true, 1280.0),
        ] {
            let ctx = egui::Context::default();
            crate::fonts::install_cjk_fonts(&ctx);
            let tokens = ui_theme::apply_theme(&ctx, light);
            let labels = |panel: &mut TestToolPanel| {
                let output = ctx.run(egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 680.0))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| panel.ui(ui, lang, &tokens, &[]));
                });
                output.shapes.iter().filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                }).collect::<Vec<_>>()
            };
            panel.hub_mode = HubMode::Plugins;
            panel.type_filter = "  EXAMPLE-SMOKE ".into();
            assert!(!panel.selection_hidden());
            let shown = labels(&mut panel);
            assert!(shown.contains(&tr(lang, "test_tool.run")));
            assert!(!shown.contains(&tr(lang, "test_tool.preflight")));
            panel.type_filter = "no such plugin".into();
            assert!(panel.selection_hidden());
            let hidden = labels(&mut panel);
            assert!(!hidden.contains(&tr(lang, "test_tool.run")));
            assert!(hidden.iter().any(|s| s == if lang == Lang::Zh { "清除搜索" } else { "Clear search" }));
            assert_eq!(panel.selected.as_deref(), Some("example-smoke"));
            panel.hub_mode = HubMode::Market;
            assert!(panel.market_filter.is_empty());
            let offline = labels(&mut panel);
            assert!(!offline.contains(&tr(lang, "test_tool.market_install")));
            assert!(!panel.marketplace_enabled && !panel.catalog_autoload && panel.market_job.is_none());
            assert!(panel.job.is_none());
        }
    }

    #[test]
    fn runner_sections_and_parameter_controls_never_overlap() {
        for width in [120.0, 180.0, 240.0, 360.0, 575.0, 800.0, 1200.0] {
            let body = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(width, 400.0));
            let (config, output) = runner_body_rects(body, 17.0);
            assert!(body.contains_rect(config) && body.contains_rect(output));
            assert!(!config.intersects(output));
            for path in [false, true] {
                for multiline in [false, true] {
                    let stacked = width < 132.0 + PARAM_GAP_X + 72.0
                        + if path { PATH_BROWSE_W + PARAM_GAP_X } else { 0.0 };
                    let height = if multiline { JSON_PARAM_H } else { ui_theme::CTRL_H }
                        + if stacked { ui_theme::CTRL_H + 4.0 } else { 0.0 };
                    let row = egui::Rect::from_min_size(body.min, egui::vec2(width, height));
                    let (label, field, browse) = param_row_rects(row, 132.0, path, stacked);
                    assert!(row.contains_rect(label) && row.contains_rect(field));
                    assert!(!label.intersects(field));
                    if path {
                        assert!(row.contains_rect(browse));
                        assert!(!browse.intersects(field) && !browse.intersects(label));
                    }
                }
            }
        }
    }

    #[test]
    fn every_local_plugin_header_stays_above_case_and_parameters() {
        let mut cfg = AppConfig::default();
        cfg.apps.test_tool.plugins_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-tools/plugins").display().to_string();
        cfg.apps.test_tool.data_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tmp/ui-audit-projects").display().to_string();
        let mut panel = TestToolPanel::new(&cfg);
        panel.serial_ports_at = Some(Instant::now());
        assert!(panel.plugins.len() >= 5);
        for lang in [Lang::Zh, Lang::En] {
            for width in [180.0, 260.0, 400.0, 680.0] {
                for selected in 0..panel.plugins.len() {
                    let ctx = egui::Context::default();
                    crate::fonts::install_cjk_fonts(&ctx);
                    let tokens = ui_theme::apply_theme(&ctx, false);
                    let _ = ctx.run(egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO,
                            egui::vec2(width, 600.0))), ..Default::default()
                    }, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let start = ui.cursor().top();
                            panel.paint_runner_header(ui, lang, &tokens, Some(selected));
                            let after_header = ui.cursor().top();
                            assert!(after_header >= start + ui_theme::CTRL_H,
                                "header collapsed: {} {width}", panel.plugins[selected].id);
                            panel.paint_case_row(ui, lang, &tokens, selected);
                            assert!(ui.cursor().top() >= after_header + ui_theme::CTRL_H,
                                "case collapsed: {} {width}", panel.plugins[selected].id);
                            let indices: Vec<usize> = (0..panel.plugins[selected].params.len()).collect();
                            let label_w = panel.measure_param_label_col(ui, lang, selected, &indices);
                            for param in 0..panel.plugins[selected].params.len() {
                                let before = ui.cursor().top();
                                panel.paint_param_field(ui, lang, &tokens, selected, param,
                                    label_w, &mut None);
                                assert!(ui.cursor().top() >= before + ui_theme::CTRL_H,
                                    "parameter collapsed: {} {param} {width}", panel.plugins[selected].id);
                            }
                        });
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod visual_snapshot {
    #[test]
    fn serial_trigger_host_form_keeps_legacy_station_and_fits_narrow_widths() {
        use super::*;
        let mut cfg = AppConfig::default();
        cfg.apps.test_tool.plugins_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-tools/plugins").display().to_string();
        let mut panel = TestToolPanel::new(&cfg);
        panel.select_plugin("scope-serial-monitor".into());
        panel.merge_station_into_params();
        panel.serial_ports_at = Some(Instant::now());
        let selected = panel.plugins.iter().position(|p| p.id == "scope-serial-monitor").unwrap();
        let param = panel.plugins[selected].params.iter().position(|p| p.name == "triggers").unwrap();
        assert_eq!(panel.plugins[selected].params[param].widget, "line_triggers");
        assert_eq!(panel.plugins[selected].params[param].type_name, "json");
        let original = panel.param_values["triggers"].clone();
        for lang in [Lang::Zh, Lang::En] {
            for light in [true, false] {
                for width in [180.0, 260.0, 400.0, 680.0] {
                    let ctx = egui::Context::default();
                    crate::fonts::install_cjk_fonts(&ctx);
                    let tokens = ui_theme::apply_theme(&ctx, light);
                    let _ = ctx.run(egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.0))),
                        ..Default::default()
                    }, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            panel.paint_param_field(ui, lang, &tokens, selected, param, 132.0, &mut None);
                            assert!(ui.min_rect().right() <= width + 1.0, "trigger overflow {width}");
                        });
                    });
                }
            }
        }
        assert_eq!(panel.param_values["triggers"], original);
        assert!(!panel.param_touched.contains("triggers"));
        assert!(line_trigger_editor::validate(&original, Lang::Zh).is_ok());
    }

    #[test]
    fn serial_simple_complete_form_uses_compact_rows_in_host_layout() {
        use super::*;
        let mut cfg=AppConfig::default();
        cfg.apps.test_tool.plugins_dir=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-tools/plugins").display().to_string();
        let mut panel=TestToolPanel::new(&cfg);
        panel.select_plugin("scope-serial-monitor".into());panel.merge_station_into_params();
        panel.serial_ports_at=Some(Instant::now());
        let selected=panel.plugins.iter().position(|p|p.id=="scope-serial-monitor").unwrap();
        let original=panel.param_values["triggers"].clone();
        for width in [400.0,900.0] {
            let ctx=egui::Context::default();crate::fonts::install_cjk_fonts(&ctx);
            let tokens=ui_theme::apply_theme(&ctx,false);let size=egui::vec2(width,850.0);
            let mut result=None;
            for _ in 0..1 {
                result=Some(ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,size)),..Default::default()},|ctx|{
                    egui::CentralPanel::default().show(ctx,|ui|{
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min),|ui|{
                            panel.paint_runner_header(ui,Lang::Zh,&tokens,Some(selected));
                            panel.paint_runner_config(ui,Lang::Zh,&tokens,Some(selected));
                            assert!(ui.min_rect().right()<=width+1.0,"Host overflow {width}");
                        });
                    });
                }));
            }
            if let Ok(dir)=std::env::var("WIPARSE_UI_AUDIT_OUTPUT") {
                crate::ui_audit::export_frame(&ctx,result.unwrap(),std::path::Path::new(&dir),&format!("serial-complete-{width}"),size);
            }
        }
        assert_eq!(panel.param_values["triggers"],original);
    }

    #[test]
    fn cmsis_dap_runner_renders_without_header_case_collision() {
        let Ok(dir) = std::env::var("WIPARSE_UI_AUDIT_OUTPUT") else { return; };
        let mut cfg = super::AppConfig::default();
        cfg.apps.test_tool.plugins_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-tools/plugins").display().to_string();
        cfg.apps.test_tool.data_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tmp/ui-audit-projects").display().to_string();
        let mut panel = super::TestToolPanel::new(&cfg);
        panel.select_plugin("wiparse-dap".into());
        panel.prepare_layout_audit();
        let ctx = egui::Context::default();
        crate::fonts::install_cjk_fonts(&ctx);
        let tokens = crate::theme::apply_theme(&ctx, false);
        let size = egui::vec2(1100.0, 720.0);
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| { panel.ui(ui, super::Lang::Zh, &tokens, &[]); }); });
        crate::ui_audit::export_frame(&ctx, output, &std::path::PathBuf::from(dir), "cmsis-dap", size);
    }
}

impl TestToolPanel{
 pub(crate) fn agent_sync_devices(&mut self,devices:Vec<LiveDevice>){self.live_devices=devices;}
 pub(crate) fn agent_tick(&mut self,lang:Lang){let update=self.job.is_some().then(||self.begin_source_update());self.poll_job(lang);self.publish_ai_summary();drop(update);}
 pub(crate) fn agent_identity(&self)->String{format!("{}:{:?}:{}:{:?}:{}:{}",self.effective_project_id(),self.selected,self.workspace.agent_identity(),self.param_values,self.hub_api_epoch.load(std::sync::atomic::Ordering::Acquire),self.hub_api_mutations.load(std::sync::atomic::Ordering::Acquire))}
 fn agent_preflight_fingerprint(&self)->String {
     let mut devices: Vec<_> = self.live_devices.iter().map(|device| (&device.device_id, &device.session_id, &device.resource, &device.serial)).collect();
     devices.sort();
     let source = self.selected_plugin().map(|p| (&p.dir, &p.manifest_sha256));
     wiparse_core::update::hex_sha256(format!("{}:{:?}:{:?}:{source:?}",self.agent_identity(),self.extra_args,devices).as_bytes())
 }
 pub(crate) fn agent_job_key(&self)->Option<String>{self.job.as_ref().map(|job|job.agent_run_id.clone())}
 pub(crate) fn agent_cases(&self,params:&serde_json::Value)->serde_json::Value{serde_json::json!({"ok":true,"data":self.workspace.agent_cases(params["offset"].as_u64().unwrap_or(0) as usize,params["limit"].as_u64().unwrap_or(10).min(20) as usize)})}
 pub(crate) fn agent_start(&mut self,preflight:bool)->crate::backend::InvokeReply{
     let Some(id)=self.selected.clone()else{return crate::backend::invoke_err("testing.run","请先在集成测试中选择并配置插件")};
     if self.job.is_some(){return crate::backend::invoke_err("testing.run","已有测试正在运行")}
     let params = serde_json::json!({"id":id,"lifecycle":if preflight{"preflight"}else{"run"}});
     if let Err(err) = self.api_run_target(&params) {
         return crate::backend::invoke_err("testing.run", &err);
     }
     let fingerprint=self.agent_preflight_fingerprint();
     if preflight { self.agent_preflight_attestation=None; self.agent_preflight_pending=None; }
     let result=self.api_run(&params);
     if preflight && result.ok { if let Some(key)=self.agent_job_key(){self.agent_preflight_pending=Some((key,fingerprint));} }
     result
 }
 pub(crate) fn agent_verified_preflight_gate(&self)->Result<(),String>{
     let id=self.selected.as_ref().ok_or("PREFLIGHT.NO_PLUGIN")?;
     let plugin=self.plugins.iter().find(|plugin| &plugin.id==id).ok_or("PREFLIGHT.PLUGIN_UNAVAILABLE")?;
     if !plugin.configure { return Err("PREFLIGHT.BINDING_UNSUPPORTED: 当前插件无法绑定配置与预检版本".into()); }
     for param in plugin.params.iter().filter(|param| param.type_name.eq_ignore_ascii_case("device")) {
         let value=self.param_values.get(&param.name).map(String::as_str).unwrap_or(&param.default);
         if !self.live_devices.iter().any(|device| !device.session_id.is_empty() && value.trim() == device.device_id.to_string()) {
             return Err(format!("PREFLIGHT.DEVICE_SESSION_UNVERIFIED: {}",param.name));
         }
     }
     if self.agent_preflight_attestation.as_deref()!=Some(self.agent_preflight_fingerprint().as_str()) {
         return Err("PREFLIGHT.RUN_MISMATCH: 需要当前项目、配置和设备状态的成功预检".into());
     }
     self.workspace_run_gate(false)
 }
 pub(crate) fn agent_run_status(&self)->serde_json::Value{self.published_run_status.clone()}
 fn build_agent_run_status(&self)->serde_json::Value{serde_json::json!({"running":self.job.is_some(),"run_id":self.agent_job_key(),"process_state_unknown":self.job.as_ref().is_some_and(|job|job.wait_error_reported),"stop_requested":self.job.as_ref().is_some_and(|job|job.stop_requested),"force_stop_error":self.job.as_ref().and_then(|job|job.force_stop_error.as_deref()),"process_exit_code":self.agent_exit_code,"completed_run_identity":self.agent_finished_key,"status":self.status,"project":self.effective_project_id(),"plugin":self.selected,"workspace":self.workspace.ai_brief(),"output_owner":self.output_owner,"log_tail":self.log.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>()})}
}

#[cfg(test)]
#[test]
fn opening_local_plugins_respects_disabled_catalog() {
    let mut cfg = AppConfig::default();
    cfg.apps.test_tool.marketplace.enabled = false;
    cfg.apps.test_tool.marketplace.base_url = "http://127.0.0.1:1".into();
    let mut panel = TestToolPanel::new(&cfg);
    let ctx = egui::Context::default();
    let tokens = crate::theme::apply_theme(&ctx, false);
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| panel.ui(ui, Lang::En, &tokens, &[]));
    });
    assert!(!panel.marketplace_enabled);
    assert!(!panel.catalog_autoload);
    assert!(panel.market_job.is_none());
}

#[cfg(test)]
#[test]
fn plugin_pressure_bounds_long_no_newline_and_preserves_next_json() {
    let (tx,rx) = mpsc::sync_channel(2);
    let mut bytes = vec![b'a'; 5 * PLUGIN_LINE_BYTES];
    bytes.extend_from_slice(b"\n{\"done\":true}\n");
    read_plugin_output(&bytes[..], LogKind::Stdout, tx);
    assert!(rx.recv().unwrap().text.ends_with("[truncated 262144 bytes]\n"));
    assert_eq!(rx.recv().unwrap().text, "{\"done\":true}\n");
}
