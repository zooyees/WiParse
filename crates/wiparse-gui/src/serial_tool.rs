//! Serial tool panel — left connect sidebar + `log_file_tabs` (Python `log_panel` parity).

use crate::log_tab::LogTabPage;
use crate::theme::{self as ui_theme, Tokens};
use chrono::{Local, NaiveDateTime, Timelike};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use egui::{Color32, CornerRadius, Frame, Margin, Stroke};
use serde_json::json;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use wiparse_core::brief::{IngestResult, LiveBrief};
use wiparse_core::config::{load_config, save_config, AppConfig};
use wiparse_core::evidence::{evidence_root, EvidencePack};
use wiparse_core::i18n::{tr, tr_fmt, tr_monitoring, Lang};
use wiparse_core::log::{build_file_store_worker, live_abs_page, FileBuildEvent, LogStore};
use wiparse_core::paths::project_path;
use wiparse_core::serial::{
    kick_wifi_uart_discovery, list_ports, refresh_ports, wifi_uart_revision, CapturedEvent,
    PortInfo, SerialSession,
};
use wiparse_core::testrun::{decode_hex, RunVerdict, TestDriver, TestPlan, TickAction};

mod ai_chat;
// Staged only: the live serial path remains gated until every writer and
// worker uses this command handoff and its concurrency checks are validated.
#[allow(dead_code)]
mod dispatch_gate;
mod sidebar;
mod api_analysis;
use crate::sidebar_file_tree::{view::Kind as BrowserKind, Browser};

/// Cap RX UI apply per frame so a post-dialog backlog cannot freeze the UI.
const DRAIN_LINES_PER_FRAME: usize = 400;
const SERIAL_WRITE_SLOTS: usize = 64;
pub(crate) const SERIAL_WRITE_BYTES: usize = 64 * 1024;

pub(crate) fn queue_serial_write(tx: &Sender<Vec<u8>>, bytes: Vec<u8>) -> Result<(), &'static str> {
    if bytes.len() > SERIAL_WRITE_BYTES { return Err("SERIAL.WRITE_TOO_LARGE"); }
    tx.try_send(bytes).map_err(|e| match e {
        crossbeam_channel::TrySendError::Full(_) => "SERIAL.WRITE_QUEUE_FULL",
        crossbeam_channel::TrySendError::Disconnected(_) => "SERIAL.WRITE_CHANNEL_CLOSED",
    })
}

const SERIAL_EVENT_CAPACITY: usize = 8_192;
const DRAIN_TIME_PER_FRAME: Duration = Duration::from_millis(4);
/// Flush the live log writer at this interval when save-to-disk is on.
const LIVE_FLUSH_INTERVAL: Duration = Duration::from_secs(5);

enum SerialEvent {
    // Keeps the source boundary closed until the UI publishes this event.
    StateChange(Box<SerialEvent>, wiparse_core::ai::source_lease::SourceUpdate),
    Opened { device: String, baud: u32 },
    Line(String),
    Status(String),
    Error(String),
    Stopped,
}

struct PendingFileLoad {
    tab_idx: usize,
    rx: Receiver<FileBuildEvent>,
}

struct ExtraLink {
    device: String,
    stop: Arc<AtomicBool>,
    stop_intent: Arc<std::sync::Mutex<Option<SerialStopIntent>>>,
    reviewed_stop: ReviewedStopEndpoint,
    rx: Receiver<SerialEvent>,
    #[allow(dead_code)]
    write_tx: Sender<Vec<u8>>,
    tab: usize,
}

struct SerialWorkerCompletion {
    session_id: uuid::Uuid,
    port: String,
    rx: Receiver<SerialReleaseReceipt>,
}
#[derive(Clone)]
struct ReviewedStopEndpoint { session_id:uuid::Uuid, gate:dispatch_gate::Gate, tx:Sender<dispatch_gate::ReviewedStop> }

#[derive(Clone)]
struct SerialReleaseReceipt {
    session_id: uuid::Uuid,
    port: String,
    opened: Option<bool>,
    // The SerialSession value has been dropped. This is host-side evidence,
    // not an independently verified operating-system or physical state.
    host_session_dropped: Option<bool>,
    stop_intent: Option<SerialStopIntent>,
    journal_persisted: Option<bool>,
}

#[derive(Clone)]
struct SerialStopIntent { command_id:String, project:String, fingerprint:String, audit:Option<SerialStopAudit> }
#[derive(Clone)]
struct SerialStopAudit { journal:crate::ai::journal::Journal, task_id:String }
struct SerialReceiptPersistence { session_id:uuid::Uuid, rx:Receiver<bool> }

pub struct SerialToolPanel {
    repaint: Option<egui::Context>,
    repaint_visible: Arc<AtomicBool>,
    ports: Vec<PortInfo>,
    selected_port: usize,
    baud: String,
    baud_options: Vec<String>,
    baud_custom: bool,
    monitoring: bool,
    live_name: String,
    committed_live_name: String,
    live_dir: String,
    open_dir: String,
    status: String,
    /// Index 0 is always the live tab.
    tabs: Vec<LogTabPage>,
    active_tab: usize,
    stop_flag: Option<Arc<AtomicBool>>,
    primary_stop_intent: Option<Arc<std::sync::Mutex<Option<SerialStopIntent>>>>,
    primary_reviewed_stop: Option<ReviewedStopEndpoint>,
    rx: Option<Receiver<SerialEvent>>,
    /// Hex/bytes to write while monitoring (API / Agent).
    write_tx: Option<Sender<Vec<u8>>>,
    live_file: Option<PathBuf>,
    recovery: recovery::Recovery,
    live_writer: Option<Recorder>,
    retiring:Option<thread::JoinHandle<std::io::Result<()>>>,
    drain_turn:usize, backlog_since:Option<Instant>,
    save_live_to_disk: bool,
    recording_settings_open: bool,
    last_live_flush: Instant,
    last_lang: Lang,
    tab_scroll_x: f32,
    tab_wheel_last_switch_at: Option<f64>,
    pending_loads: Vec<PendingFileLoad>,
    live_rows_received: u64,
    recording_error: Option<String>,
    live_write_failed: bool,
    /// Cached elided tab titles: (source title, width_px) -> elided text.
    tab_elide_cache: HashMap<(String, i32), String>,
    /// Configurable root for the sidebar folder/txt browser.
    browser_dir: String,
    /// Last path that was scanned into `browser_folders`.
    browser_scanned_dir: String,
    browser_folders: Browser,
    live_brief: LiveBrief,
    live_test: Option<LiveTest>,
    last_pack: Option<serde_json::Value>,

    /// Last observed WiFi UART discovery thread state (merge when it finishes).
    wifi_scan_pending: bool,
    wifi_rev: u64,
    /// Device address of the primary live session (`tabs[0]`).
    primary_device: Option<String>,
    /// Additional open sessions. Each has its own live tab and TCP socket.
    extras: Vec<ExtraLink>,
    manual_tcp: String,
    tcp_editor_open: bool,
    ai_chat: ai_chat::SerialAiChat,
    ai_confirmed: HashMap<String, u32>,
    ai_serial_error: HashMap<String, String>,
    ai_epoch: u64,
    serial_source_lease: wiparse_core::ai::source_lease::SourceLease,
    // Fixed live snapshots survive append/eviction but not session or view changes.
    serial_review_lease: wiparse_core::ai::source_lease::SourceLease,
    // Generation and absolute first row of the primary acquisition.
    analysis_source: (u64,usize),
    split_open:bool,
    split_fraction:f32,
    tab_plot: crate::data_analysis::tab_plot::TabPlot,
    ai_test_locked: bool,
    integrated_test_active: Arc<AtomicBool>,
    serial_workers: Vec<SerialWorkerCompletion>,
    serial_release_receipts: std::collections::VecDeque<SerialReleaseReceipt>,
    serial_receipt_persistence: Vec<SerialReceiptPersistence>,
    ai_settings_requested: bool,
}

struct LiveTest {
    driver: TestDriver,
    pack: EvidencePack,
    scopes:(String,Vec<u64>),
    pending:HashMap<u64,PlanReceipt>,
    capture_error:Option<String>,
    submitted:std::collections::HashSet<String>,
    instrument_jobs: Vec<TestInstrumentJob>,
    finished: bool,
}

#[derive(Debug, Clone)]
pub enum TestInstrumentJob {
    Capture(PlanCapture),
    WaveformSource {
        device_id: Option<u64>,
        dir: String,
        filename: Option<String>,
        overwrite: bool,
    },
    Command {
        device_id: Option<u64>,
        command: serde_json::Value,
    },
}

mod plan_receipts;
mod drain;
mod recovery;
#[cfg(test)]
mod split_checks;
use drain::Recorder;
pub use plan_receipts::PlanCapture;
use plan_receipts::PlanReceipt;
impl SerialToolPanel {
    pub(crate) fn source_lease(&self) -> wiparse_core::ai::source_lease::SourceLease {
        self.serial_source_lease.clone()
    }
    pub(crate) fn review_source_lease(&self) -> wiparse_core::ai::source_lease::SourceLease {
        self.serial_review_lease.clone()
    }
    pub(crate) fn integrated_test_state(&self) -> Arc<AtomicBool> { self.integrated_test_active.clone() }
    pub fn new(cfg: &AppConfig, lang: Lang) -> Self {
        let ports = if cfg!(test) && std::env::var_os("WIPARSE_TREE_AUDIT").is_some() {
            Vec::new()
        } else {
            list_ports().unwrap_or_default()
        };
        let baud_options = if cfg.serial.default_baudrates.is_empty() {
            vec!["115200".into(), "1000000".into(), "2000000".into()]
        } else {
            cfg.serial.default_baudrates.clone()
        };
        let baud = baud_options
            .first()
            .cloned()
            .unwrap_or_else(|| "115200".into());
        let baud_custom = !baud_options.iter().any(|b| b == &baud);
        let live_dir = cfg.log_monitor.save_dir.clone();
        let live_name = cfg.log_monitor.default_filename.clone();
        let browser_dir = if cfg.log_monitor.log_browser_dir.trim().is_empty() {
            String::new()
        } else {
            cfg.log_monitor.log_browser_dir.clone()
        };
        let mut tabs = vec![LogTabPage::live_tab(lang)];
        tabs[0].title = live_name.clone();
        let mut panel = Self {
            ports,
            serial_workers: Vec::new(),
            serial_release_receipts: std::collections::VecDeque::new(),
            serial_receipt_persistence: Vec::new(),
            integrated_test_active: Arc::new(AtomicBool::new(false)),
            selected_port: 0,
            baud,
            baud_options,
            baud_custom,
            monitoring: false,
            committed_live_name: live_name.clone(),
            live_name,
            live_dir,
            open_dir: cfg.log_monitor.last_open_dir.clone(),
            status: tr(lang, "status.ready"),
            tabs,
            active_tab: 0,
            stop_flag: None,
            primary_stop_intent: None,
            primary_reviewed_stop: None,
            rx: None,
            write_tx: None,
            live_file: None,
            recovery: Default::default(),
            live_writer: None,retiring:None,drain_turn:0,backlog_since:None,
            save_live_to_disk: cfg.log_monitor.save_live_to_disk,
            recording_settings_open: false,
            last_live_flush: Instant::now(),
            last_lang: lang,
            repaint: None,
            repaint_visible: Arc::new(AtomicBool::new(true)),
            tab_scroll_x: 0.0,
            tab_wheel_last_switch_at: None,
            pending_loads: Vec::new(),
            live_rows_received: 0,
            recording_error: None,
            live_write_failed: false,
            tab_elide_cache: HashMap::new(),
            browser_dir,
            browser_scanned_dir: String::new(),
            browser_folders: Browser::new(BrowserKind::Serial),
            live_brief: LiveBrief::new(),
            live_test: None,
            last_pack: None,

            wifi_scan_pending: false,
            wifi_rev: 0,
            primary_device: None,
            extras: Vec::new(),
            manual_tcp: String::new(),
            tcp_editor_open: false,
            ai_chat: Default::default(),
            ai_confirmed: HashMap::new(),
            ai_serial_error: HashMap::new(),
            ai_epoch: 0,
            serial_source_lease: Default::default(),
            serial_review_lease: Default::default(),
            analysis_source:(0,0),
            split_open:false,
            split_fraction:0.5,
            tab_plot: Default::default(),
            ai_test_locked: false,
            ai_settings_requested: false,
        };
        panel.restore_open_log_files(&cfg.log_monitor.open_log_files);
        panel.refresh_log_browser();
        panel
    }

    fn collect_open_log_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        for tab in &self.tabs {
            if tab.live {
                continue;
            }
            if let Some(p) = &tab.filepath {
                let norm = normalize_path(p);
                if !out.iter().any(|x| x == &norm) {
                    out.push(norm);
                }
            }
        }
        out
    }

    fn persist_open_log_files(&self) {
        let paths = self.collect_open_log_paths();
        match load_config() {
            Ok(mut cfg) => {
                cfg.log_monitor.default_filename = self.committed_live_name.clone();
                cfg.log_monitor.save_dir = self.live_dir.clone();
                cfg.log_monitor.open_log_files = paths;
                cfg.log_monitor.last_open_dir = self.open_dir.clone();
                cfg.log_monitor.log_browser_dir = self.browser_dir.clone();
                cfg.log_monitor.save_live_to_disk = self.save_live_to_disk;
                if let Err(error) = save_config(&cfg) {
                    tracing::warn!("failed to save serial-tool config: {error}");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "Configuration unreadable; preserving existing file");
            }
        }
    }

    fn restore_open_log_files(&mut self, paths: &[String]) {
        for raw in paths {
            let path = PathBuf::from(raw);
            if path.is_file() {
                let _ = self.open_path(path);
            }
        }
    }

    /// Returns the tab index for `path`, reusing an existing tab when the same
    /// file is already open.
    pub(crate) fn open_path(&mut self, path: PathBuf) -> Option<usize> {
        if !path.is_file() {
            return None;
        }
        let path_s = normalize_path(&path.to_string_lossy());
        if let Some(tab_idx) = self.tabs.iter().position(|tab| {
            tab.filepath
                .as_deref()
                .is_some_and(|open_path| same_log_path(open_path, &path_s))
        }) {
            return Some(tab_idx);
        }
        let tab = LogTabPage::file_tab_empty(path_s.clone());
        let tab_idx = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            self.tabs.push(tab);
            self.tabs.len() - 1
        });
        let (tx, rx) = unbounded();
        self.pending_loads.push(PendingFileLoad { tab_idx, rx });
        self.status = format!("loading {path_s}…");
        thread::spawn(move || build_file_store_worker(path, tx));
        Some(tab_idx)
    }

    /// Open a log file and switch to its tab (report jump / API).
    pub(crate) fn open_path_and_show(&mut self, path: PathBuf) -> Option<usize> {
        let tab_idx = self.open_path(path)?;
        self.activate_tab(tab_idx);
        self.persist_open_log_files();
        Some(tab_idx)
    }

    fn refresh_ports(&mut self, lang: Lang) {
        let current = self.ports.get(self.selected_port).map(|p| p.device.clone());
        let fresh = refresh_ports().unwrap_or_default();
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
        self.ports = fresh;
        if let Some(cur) = current {
            if let Some(idx) = self.ports.iter().position(|p| p.device == cur) {
                self.selected_port = idx;
            } else if self.monitoring {
                self.ports.insert(0, PortInfo::from_device(cur));
                self.selected_port = 0;
            } else {
                self.selected_port = 0;
            }
        } else if self.selected_port >= self.ports.len() {
            self.selected_port = 0;
        }
        });
        self.wifi_rev = wifi_uart_revision();
        self.status = if self.monitoring {
            let port = self
                .ports
                .get(self.selected_port)
                .map(|p| p.compact_label())
                .unwrap_or_else(|| "?".into());
            let baud: u32 = self.baud.parse().unwrap_or(0);
            tr_monitoring(lang, &port, baud)
        } else if self.ports.is_empty() {
            tr(lang, "status.port_none")
        } else {
            tr_fmt(lang, "status.ports_count", self.ports.len())
        };
    }

    fn merge_discovered_ports(&mut self) {
        let current = self.ports.get(self.selected_port).map(|p| p.device.clone());
        let fresh = list_ports().unwrap_or_default();
        let same = fresh.len() == self.ports.len()
            && fresh
                .iter()
                .zip(self.ports.iter())
                .all(|(a, b)| a.device == b.device && a.label == b.label);
        if same {
            return;
        }
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
        self.ports = fresh;
        if let Some(cur) = current {
            if let Some(idx) = self.ports.iter().position(|p| p.device == cur) {
                self.selected_port = idx;
            } else if self.selected_port >= self.ports.len() {
                self.selected_port = 0;
            }
        } else if self.selected_port >= self.ports.len() {
            self.selected_port = 0;
        }
        });
    }

    fn poll_wifi_ports(&mut self, ctx: &egui::Context) {
        kick_wifi_uart_discovery();
        let rev = wifi_uart_revision();
        if rev != self.wifi_rev {
            self.wifi_rev = rev;
            self.merge_discovered_ports();
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn ensure_listed_device(&mut self, device: &str) {
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            if let Some(idx) = self.ports.iter().position(|p| p.device == device) {
                self.selected_port = idx;
            } else {
                self.ports.insert(0, PortInfo::from_device(device.to_owned()));
                self.selected_port = 0;
            }
        });
    }

    fn live_path(&self) -> PathBuf {
        let dir = if self.live_dir.is_empty() {
            PathBuf::from("log")
        } else {
            PathBuf::from(&self.live_dir)
        };
        let name = if self.live_name.is_empty() {
            "Live Packet Log".into()
        } else {
            self.live_name.clone()
        };
        dir.join(format!("{name}.txt"))
    }

    fn commit_live_name(&mut self, lang: Lang) -> bool {
        if let Err(e)=self.reap_writer(){self.recording_error=Some(e.to_string());return false;}
        let name = match normalized_log_name(&self.live_name) {
            Ok(name) => name,
            Err(()) => {
                self.live_name = self.committed_live_name.clone();
                self.status = tr(lang, "status.rename_invalid");
                return false;
            }
        };
        if name == self.committed_live_name {
            self.live_name = name;
            return true;
        }

        if !self.save_live_to_disk {
            self.live_name = name;
            self.committed_live_name = self.live_name.clone();
            if let Some(live) = self.tabs.get_mut(0) {
                live.title = self.committed_live_name.clone();
            }
            self.persist_live_log_name();
            self.status = format!(
                "{}: {}",
                tr(lang, "status.rename_ok"),
                self.committed_live_name
            );
            return true;
        }

        let old_name = self.committed_live_name.clone();
        let old_path = self.live_file.clone().or_else(|| {
            // Prefer the path that matches the committed name (before UI edit).
            let dir = if self.live_dir.is_empty() {
                PathBuf::from("log")
            } else {
                PathBuf::from(&self.live_dir)
            };
            let p = dir.join(format!("{old_name}.txt"));
            p.exists().then_some(p)
        });
        self.live_name = name;
        let new_path = self.live_path();

        if new_path.exists() {
            // Don't overwrite an existing log; revert name.
            self.live_name = old_name;
            self.status = tr(lang, "status.rename_exists");
            return false;
        }

        let empty = live_capture_is_empty(
            self.tabs.first().map(|t| t.line_count()).unwrap_or(0),
            old_path.as_deref(),
        );

        if empty {
            // No realtime content: rename the current (empty/BOM) file in place.
            if let Some(old_path) = old_path {
                if old_path != new_path && old_path.exists() {
                    if let Err(err) = self.close_live_writer() {
                        self.recording_error = Some(err.to_string());
                        self.live_name = old_name;
                        self.status = format!("{}: {err}", tr(lang, "status.rename_failed"));
                        return false;
                    }
                    if let Err(err) = rename_log_path(&old_path, &new_path) {
                        self.live_name = old_name;
                        self.status = if err.kind() == std::io::ErrorKind::AlreadyExists {
                            tr(lang, "status.rename_exists")
                        } else {
                            format!("{}: {err}", tr(lang, "status.rename_failed"))
                        };
                        return false;
                    }
                }
            }
            if let Err(e)=self.close_live_writer(){self.recording_error=Some(e.to_string());return false;}
            self.live_file = Some(new_path);
            // Reopen writer if monitoring so subsequent lines keep flowing.
            if self.monitoring {
                if let Err(e) = self.ensure_live_file() {
                    self.status = format!("{}: {e}", tr(lang, "status.create_failed"));
                    return false;
                }
            }
            self.committed_live_name = self.live_name.clone();
            if let Some(live) = self.tabs.get_mut(0) {
                live.title = self.committed_live_name.clone();
            }
            self.persist_live_log_name();
            self.status = format!(
                "{}: {}",
                tr(lang, "status.rename_ok"),
                self.committed_live_name
            );
            true
        } else {
            // Has data: keep the old file under the old name, start a fresh live file.
            if let Err(err) = self.close_live_writer() {
                self.recording_error = Some(err.to_string());
                self.live_name = old_name;
                self.status = format!("{}: {err}", tr(lang, "status.rename_failed"));
                return false;
            }
            // old_path file is left as-is (already flushed).
            self.live_file = None;
            self.retire_writer();
            self.live_rows_received = 0;
            self.recording_error = None;
            self.live_write_failed = false;
            self.clear_live_display();
            if let Err(e) = self.ensure_live_file() {
                // Roll back name so UI matches the file that still holds data.
                self.live_name = old_name.clone();
                self.live_file = old_path;
                self.status = format!("{}: {e}", tr(lang, "status.create_failed"));
                return false;
            }
            self.committed_live_name = self.live_name.clone();
            if let Some(live) = self.tabs.get_mut(0) {
                live.title = self.committed_live_name.clone();
            }
            self.persist_live_log_name();
            self.status = format!(
                "{}: {} → {}",
                tr(lang, "status.rename_split_ok"),
                old_name,
                self.committed_live_name
            );
            true
        }
    }

    fn persist_live_log_name(&self) {
        self.persist_open_log_files();
    }

    fn flush_live_writer(&mut self) -> std::io::Result<()> {
        if let Some(w) = &mut self.live_writer {
            w.flush()?;
        }
        Ok(())
    }

    fn retire_writer(&mut self){
        if let Some(w)=self.live_writer.take(){self.retiring=Some(w.retire());}
    }
    fn reap_writer(&mut self)->std::io::Result<()>{
        if self.retiring.as_ref().is_some_and(|h|!h.is_finished()){
            return Err(std::io::Error::other("previous log flush pending; file locked for reuse"));
        }
        if let Some(h)=self.retiring.take(){return h.join().unwrap_or_else(|_|Err(std::io::Error::other("log worker stopped")))}
        Ok(())
    }
    fn close_live_writer(&mut self) -> std::io::Result<()> {
        self.retire_writer();
        let start=Instant::now();
        while self.retiring.as_ref().is_some_and(|h|!h.is_finished()) && start.elapsed()<Duration::from_millis(4){thread::yield_now();}
        self.reap_writer()
    }

    fn ensure_live_file(&mut self) -> std::io::Result<()> {
        self.reap_writer()?;
        let path = self.live_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if !path.exists() {
            // UTF-8 BOM for Notepad / Chinese-friendly parity with Python utf-8-sig
            fs::write(&path, b"\xEF\xBB\xBF")?;
        }
        let need_reopen = match (&self.live_writer, &self.live_file) {
            (None, _) => true,
            (Some(_), Some(old)) if old != &path => true,
            (Some(_), None) => true,
            (Some(_), Some(_)) => false,
        };
        if need_reopen {
            self.close_live_writer()?;
            self.live_writer = Some(open_live_writer(&path)?);
        }
        self.live_file = Some(path);
        Ok(())
    }

    fn append_to_live_file(&mut self, line: &str) -> std::io::Result<()> {
        if !self.save_live_to_disk {
            return Ok(());
        }
        if self.live_writer.is_none() {
            self.ensure_live_file()?;
        }
        if let Some(w) = &mut self.live_writer {
            w.line(line.as_ref())?;
        }
        Ok(())
    }

    fn set_save_live_to_disk(&mut self, on: bool) {
        if self.save_live_to_disk == on {
            return;
        }
        self.save_live_to_disk = on;
        if on {
            self.live_write_failed = false;
            if self.monitoring {
                if let Err(e) = self.ensure_live_file() {
                    self.recording_error = Some(e.to_string());
                } else {
                    if let Some(live) = self.tabs.first() {
                        let lines = live.lines_slice(0, live.line_count());
                        if let Some(w) = &mut self.live_writer {
                            for line in lines {
                                if let Err(e) = w.line(line.as_ref()) {
                                    self.recording_error = Some(format!("backfill incomplete: {e}"));self.live_write_failed=true;
                                    break;
                                }
                            }
                        }
                    }
                    if let Err(e) = self.flush_live_writer() {
                        self.recording_error = Some(e.to_string());
                    }
                    self.last_live_flush = Instant::now();
                }
            }
        } else {
            if let Err(e) = self.close_live_writer() {
                self.recording_error = Some(e.to_string());
            }
        }
        self.persist_open_log_files();
    }

    fn release_writer_if_target_is_being_edited(&mut self) {
        let Some(live) = self.live_file.clone() else {
            return;
        };
        let live_s = normalize_path(&live.to_string_lossy());
        let editing = self.tabs.iter().any(|tab| {
            tab.is_editing()
                && tab
                    .filepath
                    .as_deref()
                    .is_some_and(|p| same_log_path(p, &live_s))
        });
        if editing {
            if let Err(e) = self.close_live_writer() {
                self.recording_error = Some(e.to_string());
            }
        }
    }

    fn start_monitor(&mut self, lang: Lang) {
        let _ = self.api_start_monitor(lang, None, None);
    }

    fn apply_port_baud(&mut self, port_override: Option<String>, baud_override: Option<u32>) {
        if let Some(ref p) = port_override {
            self.ensure_listed_device(p);
        }
        if let Some(b) = baud_override {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
                self.baud = b.to_string();
                self.baud_custom = !self.baud_options.iter().any(|x| x == &self.baud);
            });
        }
    }

    /// Select port/baud in the UI without opening the serial device.
    pub fn api_select_port(
        &mut self,
        _lang: Lang,
        port: Option<String>,
        baud: Option<u32>,
    ) -> Result<(Option<String>, u32), String> {
        self.apply_port_baud(port, baud);
        Ok(self.current_port_baud())
    }
    pub fn api_start_monitor(
        &mut self,
        lang: Lang,
        port_override: Option<String>,
        baud_override: Option<u32>,
    ) -> Result<(String, u32), String> {
        self.apply_port_baud(port_override, baud_override);
        let Some(port) = self.ports.get(self.selected_port).map(|p| p.device.clone()) else {
            self.status = tr(lang, "status.port_none");
            return Err(self.status.clone());
        };
        let baud: u32 = match self.baud.parse() {
            Ok(v) if v > 0 => v,
            _ => {
                self.status = tr(lang, "status.baud_invalid");
                return Err(self.status.clone());
            }
        };
        if self.primary_device.as_deref() == Some(port.as_str())
            || self.extras.iter().any(|link| link.device == port)
        {
            return Ok((port, baud));
        }
        self.poll_serial_worker_completions();
        if self.serial_workers.iter().any(|worker|worker.port.eq_ignore_ascii_case(&port)) {
            return Err("SERIAL.RELEASE_PENDING: previous session is still ending; retry after the worker returns".into());
        }
        if self.serial_workers.len() >= 128 {
            return Err("SERIAL.WORKER_LIMIT: previous sessions have not finished".into());
        }
        if self.monitoring {
            return self.start_extra(lang, port, baud);
        }
        if self.live_name.trim() != self.committed_live_name && !self.commit_live_name(lang) {
            return Err(tr(lang, "status.create_failed").into());
        }
        if self.save_live_to_disk {
            if let Err(e) = self.ensure_live_file() {
                self.status = format!("{}: {e}", tr(lang, "status.create_failed"));
                return Err(self.status.clone());
            }
            self.last_live_flush = Instant::now();
        } else {
            if let Err(e) = self.close_live_writer() {
                self.recording_error = Some(e.to_string());
                self.status = format!("recording error: {e}");
                return Err(self.status.clone());
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded(SERIAL_EVENT_CAPACITY + 2);
        let (write_tx, write_rx) = bounded(SERIAL_WRITE_SLOTS);
        let stop_c = Arc::clone(&stop);
        let port_for_thread = port.clone();
        let repaint = self.repaint.clone();
        let visible = Arc::clone(&self.repaint_visible);
        let source_lease = self.serial_review_lease.clone();
        let open_update = source_lease.begin_update();
        let session_id = uuid::Uuid::new_v4();
        let (completion_tx, completion_rx) = bounded(1);
        let (reviewed_stop_tx, reviewed_stop_rx) = bounded(1);
        let reviewed_stop = ReviewedStopEndpoint {session_id,gate:dispatch_gate::Gate::default(),tx:reviewed_stop_tx};
        let stop_intent = Arc::new(std::sync::Mutex::new(None));
        let worker_stop_intent = stop_intent.clone();
        self.serial_workers.push(SerialWorkerCompletion { session_id, port:port.clone(), rx:completion_rx });
        thread::spawn(move || {
            serial_worker(
                port_for_thread,
                baud,
                stop_c,
                tx,
                write_rx,
                repaint,
                visible,
                source_lease,
                open_update,
                session_id,
                completion_tx,
                worker_stop_intent,
                reviewed_stop_rx,
            )
        });
        self.stop_flag = Some(stop);
        self.primary_stop_intent = Some(stop_intent);
        self.primary_reviewed_stop = Some(reviewed_stop);
        self.rx = Some(rx);
        self.write_tx = Some(write_tx);
        self.monitoring = true;
        let first_row = self.live_abs_len();
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            self.ai_epoch = self.ai_epoch.wrapping_add(1);
            self.ai_serial_error.remove(&port);
            self.analysis_source=(self.analysis_source.0.wrapping_add(1),first_row);
            self.primary_device = Some(port.clone());
            self.active_tab = 0;
        });
        let status_port = self
            .ports
            .get(self.selected_port)
            .map(|p| p.compact_label())
            .unwrap_or_else(|| port.clone());
        self.status = tr_monitoring(lang, &status_port, baud);
        if let Some(live) = self.tabs.get_mut(0) {
            live.title = self.live_name.clone();
        }
        self.live_brief.reset();
        self.live_rows_received = 0;
        self.recording_error = None;
        self.live_write_failed = false;
        Ok((port, baud))
    }

    fn start_extra(
        &mut self,
        lang: Lang,
        port: String,
        baud: u32,
    ) -> Result<(String, u32), String> {
        self.ai_chat.revoke_review_before_source_change();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded(SERIAL_EVENT_CAPACITY + 2);
        let (write_tx, write_rx) = bounded(SERIAL_WRITE_SLOTS);
        let stop_c = Arc::clone(&stop);
        let port_for_thread = port.clone();
        let repaint = self.repaint.clone();
        let visible = Arc::clone(&self.repaint_visible);
        let source_lease = self.serial_review_lease.clone();
        let open_update = source_lease.begin_update();
        let session_id = uuid::Uuid::new_v4();
        let (completion_tx, completion_rx) = bounded(1);
        let (reviewed_stop_tx, reviewed_stop_rx) = bounded(1);
        let reviewed_stop = ReviewedStopEndpoint {session_id,gate:dispatch_gate::Gate::default(),tx:reviewed_stop_tx};
        let stop_intent = Arc::new(std::sync::Mutex::new(None));
        let worker_stop_intent = stop_intent.clone();
        self.serial_workers.push(SerialWorkerCompletion { session_id, port:port.clone(), rx:completion_rx });
        thread::spawn(move || {
            serial_worker(
                port_for_thread,
                baud,
                stop_c,
                tx,
                write_rx,
                repaint,
                visible,
                source_lease,
                open_update,
                session_id,
                completion_tx,
                worker_stop_intent,
                reviewed_stop_rx,
            )
        });
        let title = self
            .ports
            .iter()
            .find(|p| p.device == port)
            .map(|p| p.compact_label())
            .unwrap_or_else(|| port.clone());
        let mut tab = LogTabPage::live_tab(lang);
        tab.title = title.clone();
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            self.tabs.push(tab);
            let tab_idx = self.tabs.len() - 1;
            self.extras.push(ExtraLink { device: port.clone(), stop, stop_intent, reviewed_stop, rx, write_tx, tab: tab_idx });
            self.ai_epoch=self.ai_epoch.wrapping_add(1);
            self.active_tab = tab_idx;
            self.monitoring = true;
        });
        self.status = tr_monitoring(lang, &title, baud);
        Ok((port, baud))
    }

    pub fn api_stop_device(&mut self, lang: Lang, device: &str) {
        if self.primary_device.as_deref() == Some(device) {
            self.api_stop_monitor(lang);
            return;
        }
        self.stop_extra(device);
        self.monitoring = self.primary_device.is_some() || !self.extras.is_empty();
    }

    fn stop_extra(&mut self, device: &str) {
        let Some(idx) = self.extras.iter().position(|link| link.device == device) else {
            return;
        };
        self.ai_chat.revoke_review_before_source_change();
        let (link, removed_tab) = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
        self.ai_epoch = self.ai_epoch.wrapping_add(1);
        self.ai_confirmed.remove(device);
        let link = self.extras.remove(idx);
        // Publish the stop intent together with removal of the active
        // session. Only an atomic flag is touched while the leases are held.
        link.stop.store(true, Ordering::SeqCst);
        let tab = link.tab;
        let removed_tab = if tab > 0 && self.tabs.get(tab).is_some_and(|t| t.live) {
            let removed = self.tabs.remove(tab);
            for extra in &mut self.extras {
                if extra.tab > tab {
                    extra.tab -= 1;
                }
            }
            for load in &mut self.pending_loads {
                if load.tab_idx > tab {
                    load.tab_idx -= 1;
                }
            }
            if self.active_tab >= self.tabs.len() {
                self.active_tab = 0;
            }
            Some(removed)
        } else { None };
        (link, removed_tab)
        });
        drop(link);
        drop(removed_tab);
    }

    fn drain_extras(&mut self, update_live_filters: bool, batches:impl Iterator<Item=Vec<SerialEvent>>) {
        let mut dead = Vec::new();
        for (i,events) in batches.enumerate() {
            let mut batch = Vec::new();
            let mut stopped = false;
            let mut stopped_update = None;
            let tab = self.extras[i].tab;
            for ev in events {
                let (ev, state_update) = match ev {
                    SerialEvent::StateChange(event, update) => (*event, Some(update)),
                    other => (other, None),
                };
                match ev {
                    SerialEvent::Opened { device, baud } => { wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| { self.ai_serial_error.remove(&device); self.ai_confirmed.insert(device, baud); }); }
                    SerialEvent::Line(line) => batch.push(line),
                    SerialEvent::Error(e) => { let device = self.extras[i].device.clone(); wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| { self.ai_serial_error.insert(device, e.clone()); self.ai_epoch=self.ai_epoch.wrapping_add(1); }); batch.push(format!("[ERR] {e}")); }
                    SerialEvent::Stopped => {
                        stopped = true;
                        stopped_update = state_update;
                        break;
                    }
                    SerialEvent::Status(_) => {}
                    SerialEvent::StateChange(..) => unreachable!("nested serial state event"),
                }
            }
            if !batch.is_empty() {
                if let Some(page) = self.tabs.get_mut(tab) {
                    self.ai_chat.observe(page.ai_view_id(), &batch);
                    self.serial_source_lease.mutate_always(|| page.append_lines(batch, update_live_filters));
                }
            }
            if stopped {
                dead.push((self.extras[i].device.clone(), stopped_update));
            }
        }
        for (device, update) in dead.into_iter().rev() {
            self.stop_extra(&device);
            drop(update);
        }
    }

    pub(crate) fn selected_device(&self) -> Option<String> {
        self.ports.get(self.selected_port).map(|p| p.device.clone())
    }

    fn device_is_open(&self, device: &str) -> bool {
        self.primary_device.as_deref() == Some(device)
            || self.extras.iter().any(|link| link.device == device)
    }

    fn serial_stop_command_slot(&self, device: &str) -> Option<Arc<std::sync::Mutex<Option<SerialStopIntent>>>> {
        if self.primary_device.as_deref() == Some(device) { return self.primary_stop_intent.clone(); }
        self.extras.iter().find(|link|link.device == device).map(|link|link.stop_intent.clone())
    }
    fn serial_reviewed_stop_endpoint(&self, device: &str) -> Option<ReviewedStopEndpoint> {
        if self.primary_device.as_deref() == Some(device) { return self.primary_reviewed_stop.clone(); }
        self.extras.iter().find(|link|link.device == device).map(|link|link.reviewed_stop.clone())
    }

    pub fn api_stop_monitor(&mut self, lang: Lang) {
        if self.live_test.is_some() {
            self.finish_test_and_record(RunVerdict::Aborted, "monitor stopped");
        }
        self.stop_monitor(lang);
    }

    pub fn take_write_sender(&mut self) -> Option<Sender<Vec<u8>>> {
        self.write_tx.clone()
    }

    pub fn api_tabs_list(&self) -> serde_json::Value {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(id, tab)| {
                serde_json::json!({
                    "tab_id": id,
                    "view_id": tab.ai_view_id(),
                    "title": tab.title,
                    "live": tab.live,
                    "path": tab.filepath.clone(),
                    "lines": tab.line_count(),
                })
            })
            .collect();
        serde_json::json!({ "tabs": tabs, "active_tab": self.active_tab })
    }

    fn serial_ports_equal(left: &str, right: &str) -> bool {
        left.eq_ignore_ascii_case(right)
    }

    /// Live monitor tab for an open COM / Dongle UART session.
    pub fn tab_for_port(&self, port: &str) -> Option<usize> {
        if self
            .primary_device
            .as_deref()
            .is_some_and(|device| Self::serial_ports_equal(device, port))
        {
            return Some(0);
        }
        self.extras
            .iter()
            .find(|link| Self::serial_ports_equal(&link.device, port))
            .map(|link| link.tab)
    }

    pub fn port_for_tab(&self, tab_id: usize) -> Option<&str> {
        if tab_id == 0 {
            return self.primary_device.as_deref();
        }
        self.extras
            .iter()
            .find(|link| link.tab == tab_id)
            .map(|link| link.device.as_str())
    }

    pub fn monitor_sessions(&self) -> Vec<serde_json::Value> {
        let mut sessions = Vec::new();
        if let Some(port) = &self.primary_device {
            sessions.push(serde_json::json!({ "port": port, "tab_id": 0 }));
        }
        for link in &self.extras {
            sessions.push(serde_json::json!({ "port": link.device, "tab_id": link.tab }));
        }
        sessions
    }

    pub fn api_lines_get(&self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let port = params
            .get("port")
            .and_then(|v| v.as_str())
            .or_else(|| params.get("device").and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty());
        let tab_id = if let Some(port) = port {
            match self.tab_for_port(port) {
                Some(id) => id,
                None => return err("log.lines.get", "port is not being monitored"),
            }
        } else {
            params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize
        };
        let from = params.get("from_row").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        // Cap page size to avoid accidental DoS / huge JSON payloads.
        let limit = params
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(100)
            .min(2000) as usize;
        let Some(tab) = self.tabs.get(tab_id) else {
            return err("log.lines.get", "tab not found");
        };
        if params.get("view_id").is_some_and(|v|v.as_u64()!=Some(tab.ai_view_id())){return err("log.lines.get","SERIAL.VIEW_CHANGED");}
        if limit==0{return err("log.lines.get","LOG.INVALID_LIMIT");}
        let dropped = tab.dropped();
        let window = tab.line_count();
        let page = live_abs_page(dropped, window, from, limit);
        // Bound the page before constructing JSON, and never advance over an unread row.
        let mut budget=2*1024*1024;
        let mut lines=Vec::with_capacity(page.take);
        for i in page.window_from..page.window_from+page.take {
            let Some(line)=tab.api_line(i) else{return err("log.lines.get","LOG.UNAVAILABLE_ROW");};
            if line.len()>budget {
                if lines.is_empty(){return err("log.lines.get","LOG.LINE_TOO_LARGE: use log.analyze");}
                break;
            }
            budget-=line.len();
            lines.push(line.to_string());
        }
        let next=page.next_abs-(page.take-lines.len());
        ok(
            "log.lines.get",
            serde_json::json!({
                "tab_id": tab_id,
                "port": self.port_for_tab(tab_id),
                "from_row": from,
                "view_id": tab.ai_view_id(),
                "lines": lines,
                "count": lines.len(),
                "total": page.total_abs,
                "dropped": dropped,
                "window": window,
                "next_row": next,
                "has_more": next<page.total_abs,
                "byte_limited": lines.len()<page.take,
                "truncated": page.truncated,
            }),
        )
    }

    pub fn api_recent_live_lines(&self, limit: usize) -> Vec<String> {
        self.tabs
            .first()
            .map(|t| t.recent_lines(limit))
            .unwrap_or_default()
    }

    /// Total lines in the live tab (tab 0) — current FIFO window length.
    pub fn live_line_count(&self) -> usize {
        self.tabs.first().map(|t| t.line_count()).unwrap_or(0)
    }

    /// Live FIFO evictions since last clear.
    pub fn live_dropped(&self) -> usize {
        self.tabs.first().map(|t| t.dropped()).unwrap_or(0)
    }

    /// Next absolute live sequence (`dropped + window`).
    pub fn analysis_source(&self)->(u64,usize) {self.analysis_source}

    pub fn live_abs_len(&self) -> usize {
        self.live_dropped().saturating_add(self.live_line_count())
    }

    /// Live tab lines from an absolute session row.
    fn live_lines_since(&self, from: usize, limit: usize) -> Vec<Arc<str>> {
        let Some(tab) = self.tabs.first() else {
            return Vec::new();
        };
        let page = live_abs_page(tab.dropped(), tab.line_count(), from, limit);
        tab.shared_slice(page.window_from, page.take)
    }

    pub fn current_port_baud(&self) -> (Option<String>, u32) {
        let port = self.ports.get(self.selected_port).map(|p| p.device.clone());
        let baud = self.baud.parse().unwrap_or(0);
        (port, baud)
    }

    pub fn api_brief(&self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let since = params
            .get("since_row")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let detail = params.get("detail").and_then(|v| v.as_str());
        let mut data = self.live_brief.snapshot_json(since, detail);
        let (port, baud) = self.current_port_baud();
        data["monitoring"] = serde_json::json!(self.monitoring);
        data["port"] = serde_json::json!(port);
        data["baud"] = serde_json::json!(baud);
        if let Some(t) = &self.live_test {
            data["run"] = serde_json::json!({
                "id": t.pack.run_id,
                "plan": t.driver.plan.id,
                "verdict": if t.ready_to_finish(){t.driver.verdict}else{RunVerdict::Running},"driver_verdict":t.driver.verdict,"capture_error":t.capture_error,
                "reason": t.driver.reason,
                "step": t.driver.current_label(),
                "dir": t.pack.dir.display().to_string(),
            });
        }
        if self.tabs.is_empty() {
            return err("log.brief", "no live tab");
        }
        ok("log.brief", data)
    }

    pub fn api_test_start(
        &mut self,
        lang: Lang,
        params: &serde_json::Value,
        scopes:(String,Vec<u64>),
    ) -> Result<serde_json::Value, String> {
        if self.is_test_running() {
            return Err("a test is already running".into());
        }
        let plan_v = params
            .get("plan")
            .cloned()
            .ok_or_else(|| "missing plan".to_string())?;
        let plan = TestPlan::from_json(&plan_v)?;
        let port_ov = params
            .get("port")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let baud_ov = params
            .get("baud")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32);
        if self.monitoring {
            let (cur_port, cur_baud) = self.current_port_baud();
            let port_differs = port_ov
                .as_ref()
                .is_some_and(|p| cur_port.as_deref() != Some(p.as_str()));
            let baud_differs = baud_ov.is_some_and(|b| b != cur_baud);
            if port_differs || baud_differs {
                self.api_stop_monitor(lang);
                self.api_start_monitor(lang, port_ov, baud_ov)?;
            }
        } else {
            self.api_start_monitor(lang, port_ov, baud_ov)?;
        }
        let (port, baud) = self.current_port_baud();
        let port = port.unwrap_or_default();
        let pack = EvidencePack::create(&evidence_root(), plan.clone(), &port, baud)?;
        let dir = pack.dir.display().to_string();
        let run_id = pack.run_id.clone();
        // ai_chat may be temporarily moved out; the panel-owned source lease
        // remains stable and must guard test ownership changes.
        self.serial_review_lease.clone().mutate_always(|| {
            self.live_test = Some(LiveTest {
                driver: TestDriver::new(plan),
                pack,
                scopes,capture_error:None,pending:Default::default(),submitted:Default::default(),
                instrument_jobs: Vec::new(),
                finished: false,
            });
        });
        self.status = format!("test {run_id}");
        self.tick_test();
        Ok(serde_json::json!({
            "run_id": run_id,
            "dir": dir,
            "monitoring": self.monitoring,
            "port": port,
            "baud": baud,
        }))
    }

    pub fn api_test_status(&self) -> serde_json::Value {
        if let Some(t) = &self.live_test {
            serde_json::json!({
                "running": !t.finished,"pending_jobs":t.pending.len(),"scope_ids":t.scopes.1,
                "verdict":RunVerdict::Running,"driver_verdict":t.driver.verdict,"capture_error":t.capture_error,
                "reason": t.driver.reason,
                "step": t.driver.current_label(),
                "elapsed_s": t.driver.elapsed_s(),
                "run_id": t.pack.run_id,
                "dir": t.pack.dir.display().to_string(),
                "steps": t.driver.step_log,
                "recording_error": self.recording_error,
            })
        } else {
            serde_json::json!({
                "running": false,
                "verdict": null,
                "last": self.last_pack,
                "recording_error": self.recording_error,
            })
        }
    }

    pub fn api_test_abort(&mut self, reason: &str) -> Result<serde_json::Value, String> {
        let (verdict, why, act) = {
            let t = self.live_test.as_mut().ok_or("no test running")?;
            let act = t.driver.abort(reason);
            (t.driver.verdict, t.driver.reason.clone(), act)
        };
        self.apply_tick_action(act);
        if self.live_test.as_ref().is_some_and(|t| !t.ready_to_finish()){return Ok(self.api_test_status())}
        self.finish_test(verdict, &why)
    }

    pub fn api_test_pack(&mut self) -> Result<serde_json::Value, String> {
        if self.live_test.is_none() {
            return self
                .last_pack
                .clone()
                .ok_or_else(|| "no test pack (run test.start first)".into());
        }
        let now = self.live_brief.elapsed_s();
        let due = self
            .live_test
            .as_mut()
            .map(|t| t.pack.take_due_events(now))
            .unwrap_or_default();
        let rows: Vec<wiparse_core::evidence::CorrelateRow> = due
            .into_iter()
            .map(|ev| wiparse_core::evidence::CorrelateRow {
                t: ev.t,
                ev: ev.k,
                reason: ev.x,
                m: self.live_brief.metrics_window(ev.t - 0.05, ev.t + 0.10),
                s: None,
            })
            .collect();
        if let Some(t) = self.live_test.as_mut() {
            for row in rows {
                t.pack.push_correlate(row);
            }
        }
        let finished = self
            .live_test
            .as_ref()
            .is_some_and(|t| t.ready_to_finish());
        if finished {
            let t = self.live_test.as_ref().unwrap();
            let v = t.driver.verdict;
            let r = t.driver.reason.clone();
            return self.finish_test(v, &r);
        }
        let brief = self.live_brief.snapshot_json(0, None);
        let t = self.live_test.as_ref().unwrap();
        Ok(t.pack.pack_summary(
            RunVerdict::Running,
            &t.driver.reason,
            &t.driver.step_log,
            &brief,
        ))
    }

    fn ingest_live_batch(&mut self, start_row: u64, lines: &[String]) -> Result<(), String> {
        let mut first_error = None;
        for (i, line) in lines.iter().enumerate() {
            let row = start_row + i as u64;
            let result = self.live_brief.ingest_line(row, line);
            if let Some(t) = self.live_test.as_mut() {
                if let Err(e) = t.pack.append_serial_line(line) {
                    first_error.get_or_insert(e);
                }
                match &result {
                    IngestResult::Event(ev) => {
                        if let Err(e) = t.pack.on_event(ev) {
                            first_error.get_or_insert(e);
                        }
                    }
                    IngestResult::Metric { t: ts, sample } => {
                        if let Err(e) = t.pack.on_metric(*ts, sample) {
                            first_error.get_or_insert(e);
                        }
                    }
                    IngestResult::None => {}
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn tick_test(&mut self) {
        self.expire_plan_captures();
        if !self.live_test.as_ref().is_some_and(|t| !t.finished) {
            return;
        }
        let now = self.live_brief.elapsed_s();
        let due = self
            .live_test
            .as_mut()
            .map(|t| t.pack.take_due_events(now))
            .unwrap_or_default();
        let rows: Vec<wiparse_core::evidence::CorrelateRow> = due
            .into_iter()
            .map(|ev| wiparse_core::evidence::CorrelateRow {
                t: ev.t,
                ev: ev.k,
                reason: ev.x,
                m: self.live_brief.metrics_window(ev.t - 0.05, ev.t + 0.10),
                s: None,
            })
            .collect();
        let lines = self.api_recent_live_lines(5000);
        let act = {
            let SerialToolPanel {
                live_brief,
                live_test,
                ..
            } = self;
            if let Some(t) = live_test.as_mut() {
                for row in rows {
                    t.pack.push_correlate(row);
                }
                t.driver.tick(live_brief, &lines)
            } else {
                TickAction::None
            }
        };
        self.apply_tick_action(act);
        if let Some(t) = self.live_test.as_ref() {
            if t.ready_to_finish() {
                let v = t.driver.verdict;
                let r = t.driver.reason.clone();
                self.finish_test_and_record(v, &r);
            }
        }
    }

    fn apply_tick_action(&mut self, act: TickAction) {
        match act {
            TickAction::None => {}
            TickAction::Send { name, hex } => {
                self.live_brief.note_send(&hex);
                let send_err = match decode_hex(&hex) {
                    Err(e) => Some(e),
                    Ok(bytes) => match self.write_tx.as_ref() {
                        None => Some("no serial write channel".into()),
                        Some(tx) => queue_serial_write(tx, bytes).err().map(str::to_owned),
                    },
                };
                if let Some(e) = send_err {
                    if let Some(t) = self.live_test.as_mut() {
                        let fail_act = t.driver.fail(&e);
                        match fail_act {
                            TickAction::Capture {
                                tag,
                                save,
                                device_id,
                            } => {
                                self.queue_capture(tag, save, device_id);
                            }
                            other => self.apply_tick_action(other),
                        }
                    }
                    return;
                }
                self.status = format!("test send {name}");
            }
            TickAction::Capture {
                tag,
                save,
                device_id,
            } => {
                self.queue_capture(tag, save, device_id);
            }
            TickAction::WaveformSource {
                device_id,
                dir,
                filename,
                overwrite,
            } => {
                if let Some(t) = self.live_test.as_mut() {
                    t.instrument_jobs.push(TestInstrumentJob::WaveformSource {
                        device_id,
                        dir,
                        filename,
                        overwrite,
                    });
                }
            }
            TickAction::Command { device_id, command } => {
                if let Some(t) = self.live_test.as_mut() {
                    t.instrument_jobs
                        .push(TestInstrumentJob::Command { device_id, command });
                }
            }
            TickAction::Done => {}
        }
    }

    fn queue_capture(&mut self, tag: String, save: bool, device_id: Option<u64>) {
        if let Some(t)=self.live_test.as_mut(){
            let request=PlanCapture::new(t,tag,save,device_id);
            t.instrument_jobs.push(TestInstrumentJob::Capture(request));
        }
    }

    pub fn take_test_instrument_jobs(&mut self) -> Vec<TestInstrumentJob> {
        self.live_test
            .as_mut()
            .map(|t| std::mem::take(&mut t.instrument_jobs))
            .unwrap_or_default()
    }

    pub fn evidence_dir(&self) -> Option<PathBuf> {
        self.live_test.as_ref().map(|t| t.pack.dir.clone())
    }

    fn finish_test(
        &mut self,
        verdict: RunVerdict,
        reason: &str,
    ) -> Result<serde_json::Value, String> {
        let Some(mut t) = self.serial_review_lease.clone().mutate_always(|| self.live_test.take()) else {
            return Err("no test".into());
        };
        t.finished = true;
        t.close_unresolved(self.live_brief.elapsed_s());
        let flush_error=self.reap_writer().err().map(|e|e.to_string()).or_else(||self.live_writer.as_mut().and_then(|w|w.barrier().err()).map(|e|e.to_string()));
        let evidence_error = self.recording_error.clone().or(flush_error).or_else(|| if matches!(verdict,RunVerdict::Passed){t.capture_error.clone()}else{None});
        let final_verdict = if evidence_error.is_some() {
            RunVerdict::Failed
        } else {
            verdict
        };
        let final_reason = evidence_error
            .as_ref()
            .map(|e| format!("evidence incomplete: {e}"))
            .unwrap_or_else(|| reason.to_string());
        let live = self.live_file.clone();
        let hit = t.driver.last_hit_line.clone();
        let mut summary = t.pack.finalize(
            &self.live_brief,
            final_verdict,
            &final_reason,
            &t.driver.step_log,
            live.as_deref(),
        )?;
        if let Some(hit) = hit {
            summary["last_hit_line"] = serde_json::json!(hit);
        }
        self.status = format!("test {:?} ({final_reason})", final_verdict);
        self.last_pack = Some(summary.clone());
        Ok(summary)
    }

    fn finish_test_and_record(&mut self, verdict: RunVerdict, reason: &str) {
        if let Err(error) = self.finish_test(verdict, reason) {
            self.recording_error = Some(error.clone());
            self.status = format!("evidence finalization failed: {error}");
        }
    }

    fn stop_monitor(&mut self, lang: Lang) {
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            self.ai_epoch = self.ai_epoch.wrapping_add(1);
            if let Some(port) = &self.primary_device { self.ai_confirmed.remove(port); }
            self.primary_device = None;
            if let Some(flag) = &self.stop_flag { flag.store(true, Ordering::SeqCst); }
        });
        self.stop_flag = None;
        self.primary_stop_intent = None;
        self.primary_reviewed_stop = None;
        self.rx = None;
        self.write_tx = None;
        self.monitoring = !self.extras.is_empty();
        if let Err(e) = self.close_live_writer() {
            self.recording_error = Some(e.to_string());
        }
        self.status = tr(lang, "status.stopped");
    }

    fn new_live_log(&mut self, lang: Lang) {
        self.ai_chat.revoke_review_before_source_change();
        if !self.save_live_to_disk {
            self.clear_live_display();
            let stamp = Local::now().format("%Y%m%d_%H%M%S");
            self.live_name = format!("{} {}", tr(lang, "log.default_filename"), stamp);
            self.committed_live_name = self.live_name.clone();
            if let Some(live) = self.tabs.get_mut(0) {
                live.title = self.live_name.clone();
            }
            self.persist_live_log_name();
            self.status = format!("new live log: {}", self.live_name);
            return;
        }
        // Flush current live to disk, then push it right as a file tab and
        // insert a fresh live tab at index 0 (newest live stays leftmost).
        if let Err(e) = self.ensure_live_file() {
            self.status = format!("{}: {e}", tr(lang, "status.create_failed"));
            return;
        }
        if let Err(e) = self.close_live_writer() {
            self.recording_error = Some(e.to_string());
        }
        if self.recording_error.is_some(){self.status="录制不完整，保留当前日志 / Incomplete recording; current log retained".into();return;}
        let Some(archived_path) = self.live_file.take() else {
            self.status = tr(lang, "status.create_failed").into();
            return;
        };
        self.retire_writer();

        let stamp = Local::now().format("%Y%m%d_%H%M%S");
        self.live_name = format!("{} {}", tr(lang, "log.default_filename"), stamp);
        self.committed_live_name = self.live_name.clone();

        let mut new_live = LogTabPage::live_tab(lang);
        new_live.title = self.live_name.clone();
        // Previous live is now at index 1 — reopen it as a closable file tab.
        let path_s = normalize_path(&archived_path.to_string_lossy());
        let archived_tab = LogTabPage::file_tab_empty(path_s);
        let old_tab = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            self.tabs.insert(0, new_live);
            self.analysis_source=(self.analysis_source.0.wrapping_add(1),0);
            for load in &mut self.pending_loads { load.tab_idx += 1; }
            self.active_tab = 0;
            if self.tabs.len() > 1 { Some(std::mem::replace(&mut self.tabs[1], archived_tab)) }
            else { self.tabs.push(archived_tab); None }
        });
        drop(old_tab);
        let (tx, rx) = unbounded();
        self.pending_loads.push(PendingFileLoad { tab_idx: 1, rx });
        let path_for_worker = archived_path;
        thread::spawn(move || build_file_store_worker(path_for_worker, tx));

        self.live_file = None;
        if let Err(e) = self.ensure_live_file() {
            self.status = format!("{}: {e}", tr(lang, "status.create_failed"));
            return;
        }
        self.persist_open_log_files();
        self.status = format!("new live log: {}", self.live_name);
    }

    fn clear_live_display(&mut self) {
        self.ai_chat.revoke_review_before_source_change();
        if let Some(live) = self.tabs.get_mut(0) {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
                live.clear_display();
                self.analysis_source=(self.analysis_source.0.wrapping_add(1),0);
            });
        }
    }

    fn open_files(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter("Log", &["txt", "log"]);
        if !self.open_dir.is_empty() {
            let remembered = PathBuf::from(&self.open_dir);
            if remembered.is_dir() {
                dialog = dialog.set_directory(remembered);
            }
        }
        let files = dialog.pick_files();
        let Some(files) = files else {
            return;
        };
        if let Some(parent) = files.first().and_then(|path| path.parent()) {
            self.open_dir = parent.to_string_lossy().into_owned();
        }
        for path in files {
            if let Some(tab_idx) = self.open_path(path) {
                self.activate_tab(tab_idx);
            }
        }
        self.persist_open_log_files();
    }

    /// Open dropped `.txt` / `.log` files (same filters as the Open Log dialog).
    pub fn handle_dropped_files(&mut self, files: &[egui::DroppedFile]) {
        let mut opened_any = false;
        for file in files {
            let Some(path) = file.path.as_ref() else {
                continue;
            };
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext != "txt" && ext != "log" {
                continue;
            }
            if let Some(parent) = path.parent() {
                self.open_dir = parent.to_string_lossy().into_owned();
            }
            if let Some(tab_idx) = self.open_path(path.clone()) {
                self.activate_tab(tab_idx);
                opened_any = true;
            }
        }
        if opened_any {
            self.persist_open_log_files();
        }
    }

    fn browse_dir(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        if !self.live_dir.is_empty() {
            let remembered = PathBuf::from(&self.live_dir);
            if remembered.is_dir() {
                dialog = dialog.set_directory(remembered);
            }
        }
        if let Some(dir) = dialog.pick_folder() {
            self.live_dir = dir.to_string_lossy().into_owned();
            self.persist_open_log_files();
        }
    }

    fn browse_log_browser_dir(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        let start = if !self.browser_dir.trim().is_empty() {
            project_path(&self.browser_dir)
        } else if !self.live_dir.trim().is_empty() {
            project_path(&self.live_dir)
        } else {
            PathBuf::new()
        };
        if start.is_dir() {
            dialog = dialog.set_directory(start);
        }
        if let Some(dir) = dialog.pick_folder() {
            self.browser_dir = dir.to_string_lossy().into_owned();
            self.refresh_log_browser();
            self.persist_open_log_files();
        }
    }

    fn refresh_log_browser(&mut self) {
        let raw = self.browser_dir.trim();
        self.browser_scanned_dir = raw.to_owned();
        self.browser_folders.reset((!raw.is_empty()).then(|| project_path(raw)));
    }

    fn ensure_log_browser_fresh(&mut self) {
        if self.browser_dir.trim() != self.browser_scanned_dir.trim() {
            self.refresh_log_browser();
        }
    }

    fn open_browser_file(&mut self, path: PathBuf) {
        if let Some(parent) = path.parent() {
            self.open_dir = parent.to_string_lossy().into_owned();
        }
        if let Some(tab_idx) = self.open_path(path) {
            self.activate_tab(tab_idx);
            self.persist_open_log_files();
        }
    }

    fn close_tab(&mut self, idx: usize) {
        if idx == 0 {
            return; // never close live
        }
        if idx < self.tabs.len() {
            if idx == self.active_tab { self.ai_chat.revoke_review_before_source_change(); }
            let removed_tab = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            let removed_tab = self.tabs.remove(idx);
            for extra in &mut self.extras {
                if extra.tab > idx {
                    extra.tab -= 1;
                }
            }
            self.pending_loads.retain_mut(|load| {
                if load.tab_idx == idx {
                    return false;
                }
                if load.tab_idx > idx {
                    load.tab_idx -= 1;
                }
                true
            });
            if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len().saturating_sub(1);
            } else if self.active_tab > idx {
                self.active_tab -= 1;
            }
            removed_tab
            });
            drop(removed_tab);
            self.persist_open_log_files();
        }
    }

    fn poll_file_loads(&mut self) {
        let mut done = Vec::new();
        for (i, load) in self.pending_loads.iter().enumerate() {
            let mut finished = false;
            loop {
                match load.rx.try_recv() {
                    Ok(FileBuildEvent::Progress { lines }) => {
                        if let Some(tab) = self.tabs.get_mut(load.tab_idx) {
                            self.serial_source_lease.mutate_always(|| tab.set_index_progress(lines));
                            self.status = format!("indexing {}… {lines} lines", tab.title);
                        }
                    }
                    Ok(FileBuildEvent::Done(store)) => {
                        if let Some(tab) = self.tabs.get_mut(load.tab_idx) {
                            if tab.is_editing() {
                                drop(store);
                            } else {
                                let total = store.line_count();
                                self.serial_source_lease.mutate_always(|| tab.set_file_store(store));
                                self.status = format!("opened {} ({total} lines)", tab.title);
                            }
                        }
                        finished = true;
                        break;
                    }
                    Ok(FileBuildEvent::Err(e)) => {
                        self.status = format!("open failed: {e}");
                        if let Some(tab) = self.tabs.get_mut(load.tab_idx) {
                            self.serial_source_lease.mutate_always(|| tab.fail_loading(e));
                        }
                        finished = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            if finished {
                done.push(i);
            }
        }
        for i in done.into_iter().rev() {
            self.pending_loads.remove(i);
        }
    }

    pub fn drain_events(&mut self, update_live_filters: bool) {
        self.drain_events_with_bus(update_live_filters, None);
    }

    pub fn drain_events_with_bus(
        &mut self,
        update_live_filters: bool,
        api: Option<&crate::backend::ApiBridge>,
    ) {
        self.poll_serial_worker_completions();
        if self.retiring.as_ref().is_some_and(|h|h.is_finished()){
            if let Err(e)=self.reap_writer(){self.recording_error=Some(e.to_string());self.live_write_failed=true;}
        }
        if let Some(e)=self.live_writer.as_ref().and_then(Recorder::failure){
            self.live_write_failed=true;self.recording_error=Some(e);self.retire_writer();
        }
        self.release_writer_if_target_is_being_edited();
        for tab in &mut self.tabs {
            tab.poll_background_tasks();
        }
        self.poll_file_loads();

        let sources=std::iter::once(self.rx.as_ref()).chain(self.extras.iter().map(|e|Some(&e.rx))).collect::<Vec<_>>();
        let mut batches=drain::collect(&sources,&mut self.drain_turn).into_iter();
        if sources.iter().flatten().any(|r|!r.is_empty()){self.backlog_since.get_or_insert_with(Instant::now);}else{self.backlog_since=None;}
        let mut batch = Vec::new();
        let mut stop_seen = false;
        let mut stopped_update = None;
        {
            for ev in batches.next().unwrap(){
                let (ev, state_update) = match ev {
                    SerialEvent::StateChange(event, update) => (*event, Some(update)),
                    other => (other, None),
                };
                match ev {
                    SerialEvent::Opened { device, baud } => { wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| { self.ai_serial_error.remove(&device); self.ai_confirmed.insert(device, baud); }); }
                    SerialEvent::Line(line) => {
                        batch.push(line);
                    }
                    SerialEvent::Status(s) => {
                        if let Some(api) = api {
                            api.publish_serial_status(&s);
                        }
                        self.status = s;
                    }
                    SerialEvent::Error(e) => {
                        if let Some(api) = api {
                            api.publish_serial_status(&format!("error: {e}"));
                        }
                        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| { if let Some(port) = &self.primary_device { self.ai_serial_error.insert(port.clone(), e.clone()); } self.ai_epoch=self.ai_epoch.wrapping_add(1); });
                        self.status = e.clone();
                        batch.push(format!("[ERR] {e}"));
                    }
                    SerialEvent::Stopped => {
                        stop_seen = true;
                        stopped_update = state_update;
                        break;
                    }
                    SerialEvent::StateChange(..) => unreachable!("nested serial state event"),
                }
            }
        }

        if !batch.is_empty() {
            let start_row = self.live_rows_received;
            self.live_rows_received += batch.len() as u64;
            if let Err(e) = self.ingest_live_batch(start_row, &batch) {
                self.recording_error.get_or_insert(e);
            }
            if self.save_live_to_disk {
                for line in &batch {
                    if let Some(api) = api {
                        api.publish_serial_line(line);
                    }
                    if !self.live_write_failed {
                        if let Err(e) = self.append_to_live_file(line) {
                            self.recording_error = Some(format!("recording gap in rows {}..{}: {e}",start_row+1,self.live_rows_received));
                            self.live_write_failed = true;
                            self.retire_writer();
                        }
                    }
                }
            } else {
                for line in &batch {
                    if let Some(api) = api {
                        api.publish_serial_line(line);
                    }
                }
            }
            if let Some(live) = self.tabs.get_mut(0) {
                self.ai_chat.observe(live.ai_view_id(), &batch);
                self.serial_source_lease.mutate_always(|| live.append_lines(batch, update_live_filters));
            }
        }
        if stop_seen {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
                self.ai_epoch = self.ai_epoch.wrapping_add(1);
                if let Some(port) = &self.primary_device { self.ai_confirmed.remove(port); }
                self.primary_device = None;
            });
            drop(stopped_update);
            self.monitoring = !self.extras.is_empty();
            self.stop_flag = None;
            self.primary_stop_intent = None;
            self.primary_reviewed_stop = None;
            self.rx = None;
            self.write_tx = None;
            if let Err(e) = self.close_live_writer() {
                self.recording_error = Some(e.to_string());
            }
            self.status = tr(self.last_lang, "status.stopped");
            if let Some(api) = api {
                api.set_monitoring(false, None, None);
                *api.serial_write.lock().unwrap_or_else(|e| e.into_inner()) = None;
                api.publish_serial_status("stopped");
            }
        }

        if stop_seen && self.live_test.is_some() {
            self.finish_test_and_record(RunVerdict::Aborted, "monitor stopped");
        }

        if let Some(error) = self.recording_error.as_ref() {
            self.status = format!("recording error: {error}");
        }
        self.drain_extras(update_live_filters,batches);
        self.tick_test();
        if self.save_live_to_disk
            && self.live_writer.is_some()
            && self.last_live_flush.elapsed() >= LIVE_FLUSH_INTERVAL
        {
            if let Err(e) = self.flush_live_writer() {
                self.recording_error = Some(e.to_string());
                self.live_write_failed = true;
                self.retire_writer();
            }
            self.last_live_flush = Instant::now();
        }
    }

    fn poll_serial_worker_completions(&mut self) {
        let mut pending = Vec::with_capacity(self.serial_workers.len());
        for worker in self.serial_workers.drain(..) {
            let receipt = match worker.rx.try_recv() {
                Ok(receipt) if receipt.session_id == worker.session_id && receipt.port == worker.port => Some(receipt),
                Ok(_) | Err(crossbeam_channel::TryRecvError::Disconnected) => Some(SerialReleaseReceipt {
                    session_id:worker.session_id, port:worker.port.clone(), opened:None, host_session_dropped:None, stop_intent:None, journal_persisted:None,
                }),
                Err(crossbeam_channel::TryRecvError::Empty) => None,
            };
            if let Some(mut receipt) = receipt {
                if let Some(intent) = receipt.stop_intent.as_mut() {
                    if let Some(audit) = intent.audit.take() {
                        if self.serial_receipt_persistence.len() >= 128 {
                            receipt.journal_persisted=Some(false);
                        } else {
                            let (tx,rx)=bounded(1);
                            let session_id=receipt.session_id;
                            let port=receipt.port.clone();let command=intent.command_id.clone();let fingerprint=intent.fingerprint.clone();
                            let opened=receipt.opened;let dropped=receipt.host_session_dropped;
                            let spawned=std::thread::Builder::new().name("serial-receipt-journal".into()).spawn(move || {let ok=audit.journal.append_serial_release(&audit.task_id,&command,&fingerprint,&session_id.to_string(),&port,opened,dropped).is_ok();let _=tx.send(ok);});
                            if spawned.is_ok() {self.serial_receipt_persistence.push(SerialReceiptPersistence{session_id,rx});}
                            else {receipt.journal_persisted=Some(false);}
                        }
                    }
                }
                self.serial_release_receipts.push_back(receipt);
                while self.serial_release_receipts.len() > 64 { self.serial_release_receipts.pop_front(); }
            } else { pending.push(worker); }
        }
        self.serial_workers = pending;
        let receipts = &mut self.serial_release_receipts;
        self.serial_receipt_persistence.retain(|entry| {
            let outcome=match entry.rx.try_recv() {Ok(ok)=>Some(ok),Err(crossbeam_channel::TryRecvError::Disconnected)=>Some(false),Err(crossbeam_channel::TryRecvError::Empty)=>None};
            if let Some(ok)=outcome {if let Some(receipt)=receipts.iter_mut().find(|receipt|receipt.session_id==entry.session_id){receipt.journal_persisted=Some(ok);}false} else {true}
        });
    }

    pub fn needs_repaint(&self) -> bool {
        self.monitoring
            || !self.pending_loads.is_empty()
            || self.tabs.iter().any(LogTabPage::has_background_filter)
            || self.is_test_running()
    }

    /// Background file load / RX backlog — repaint even when another main tab is visible.
    pub fn has_background_io(&self) -> bool {
        !self.serial_workers.is_empty() || !self.serial_receipt_persistence.is_empty()
            || !self.pending_loads.is_empty()
            || self.tabs.iter().any(LogTabPage::has_background_filter)
            || self.is_test_running()
    }

    pub fn is_test_running(&self) -> bool {
        self.live_test
            .as_ref()
            .is_some_and(|t| !t.finished)
    }

    pub fn is_monitoring(&self) -> bool {
        self.monitoring
    }

    pub fn attach_repaint_context(&mut self, ctx: &egui::Context) {
        self.repaint = Some(ctx.clone());
    }

    pub fn set_live_view_visible(&self, visible: bool) {
        self.repaint_visible.store(visible || self.ai_chat.monitoring_active(), Ordering::Relaxed);
    }

    pub fn has_pending_rx(&self) -> bool {
        self.rx.as_ref().is_some_and(|rx| !rx.is_empty())
            || self.extras.iter().any(|source| !source.rx.is_empty())
            || (self.monitoring && self.repaint.is_none())
    }

    pub fn active_live_visible(&self) -> bool {
        self.active_tab == 0
    }

    /// Call when the serial tool (and live tab) become visible again so deferred
    /// filter updates from background RX are applied once.
    pub fn sync_visible_live_filters(&mut self) {
        if self.active_tab == 0 {
            if let Some(live) = self.tabs.get_mut(0) {
                live.on_activated();
            }
        }
    }

    fn activate_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            if idx != self.active_tab { self.ai_chat.revoke_review_before_source_change(); }
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| self.active_tab = idx);
            if let Some(tab) = self.tabs.get_mut(idx) {
                tab.on_activated();
            }
        }
    }

    fn close_tabs_left_of(&mut self, idx: usize) {
        if idx <= 1 {
            return;
        }
        if self.active_tab > 0 && self.active_tab < idx { self.ai_chat.revoke_review_before_source_change(); }
        let removed = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
        let removed: Vec<_> = self.tabs.drain(1..idx).collect();
        self.pending_loads.retain_mut(|load| {
            if load.tab_idx > 0 && load.tab_idx < idx {
                return false;
            }
            if load.tab_idx >= idx {
                load.tab_idx -= idx - 1;
            }
            true
        });
        if self.active_tab >= idx {
            self.active_tab = self.active_tab.saturating_sub(idx - 1);
        }
        removed
        });
        drop(removed);
        self.persist_open_log_files();
    }

    fn close_tabs_right_of(&mut self, idx: usize) {
        if idx + 1 >= self.tabs.len() {
            return;
        }
        if self.active_tab > idx { self.ai_chat.revoke_review_before_source_change(); }
        let removed = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
        let removed = self.tabs.split_off(idx + 1);
        self.pending_loads.retain_mut(|load| load.tab_idx <= idx);
        if self.active_tab > idx {
            self.active_tab = idx;
        }
        removed
        });
        drop(removed);
        self.persist_open_log_files();
    }

    fn close_all_file_tabs(&mut self) {
        if self.active_tab != 0 { self.ai_chat.revoke_review_before_source_change(); }
        let removed = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
            let removed = if self.tabs.len() > 1 { self.tabs.split_off(1) } else { Vec::new() };
            self.pending_loads.clear();
            self.active_tab = 0;
            removed
        });
        drop(removed);
        self.persist_open_log_files();
    }

    #[cfg(test)]
    pub fn ui(&mut self, ui: &mut egui::Ui, lang: Lang, t: &Tokens) {
        self.ui_with_data(ui,lang,t,None);
    }

    pub(crate) fn poll_analysis(&mut self,data:&mut crate::data_analysis::DataAnalysisPanel,lang:Lang)->bool{
        if data.wants_live_serial(){
            let dropped=self.live_dropped();
            let total=self.live_abs_len();
            let ready=data.prepare_live_poll(total,dropped,self.analysis_source(),lang);
            let from=data.live_line_cursor();
            if ready && total>from {
                let rows=self.live_lines_since(from,(total-from).min(2000));
                let next=from.max(dropped).saturating_add(rows.len());
                data.ingest_batch(&rows,next,lang);
                return next<total;
            }
        }
        false
    }

    pub(crate) fn ui_with_data(&mut self, ui:&mut egui::Ui, lang:Lang, t:&Tokens, mut data:Option<&mut crate::data_analysis::DataAnalysisPanel>){
        let enabled=data.is_some();
        self.split_open &= enabled;
        let mut click=None;
        let mut toggle_split=false;
        self.recovery.status_ui(ui, lang);
        let queued=self.live_writer.as_ref().map_or(0,|w|w.queued());
        if self.live_test.is_some()||self.recording_error.is_some()||self.backlog_since.is_some()||queued>2048{
            ui.horizontal_wrapped(|ui|{
                ui.small(format!("{} · RX backlog {} ms · {} {queued}",self.primary_device.as_deref().unwrap_or("—"),self.backlog_since.map_or(0,|t|t.elapsed().as_millis()),if lang==Lang::Zh{"待写"}else{"Queued"}));
                if let Some(t)=&self.live_test{ui.small(format!("Scope {:?} · jobs {}",t.scopes.1,t.pending.len()));}
                if let Some(err)=&self.recording_error{
                    ui.colored_label(t.stop_bg,err);
                    if ui.add_enabled(!self.recovery.busy() && self.live_line_count()>0,
                        egui::Button::new(if lang==Lang::Zh{"导出保留行…"}else{"Export retained…"}).small())
                        .on_hover_text(if lang==Lang::Zh{"仅主口当前显示缓存，非完整录制。单独新建文件。"}else{"Partial primary FIFO only. Always creates a separate file."})
                        .clicked(){
                        self.recovery.choose(self.tabs[0].ai_shared_lines(), self.live_dropped(), err);
                    }
                    if ui.small_button(if lang==Lang::Zh{"复制路径"}else{"Copy path"}).clicked(){ui.ctx().copy_text(self.live_path().display().to_string());}
                }
            });
        }
        self.last_lang = lang;
        if !(cfg!(test) && std::env::var_os("WIPARSE_TREE_AUDIT").is_some()) {
            self.poll_wifi_ports(ui.ctx());
        }
        // Events are drained from app::update so backlog clears even when this tab is hidden.
        let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() {
            self.handle_dropped_files(&dropped);
        }

        // Independent left sidebar + content (must force top-down
        // layouts). Independent max_rects so ComboBox selected_text cannot leak
        // width into the parent and open a gap beside the card.
        const SIDE_MAIN_GAP: f32 = 4.0;

        let overall = ui.available_rect_before_wrap();
        let _ = ui.allocate_exact_size(overall.size(), egui::Sense::hover());
        // Continuous surfaces under the splitters keep their full drag hit area.
        ui.painter().rect_filled(overall, 0, t.panel_bg);
        let (full, ai_rect) = self.ai_chat.split(ui, overall, t);
        let collapse_side=self.split_open && full.width()<508.;
        let side_w = if collapse_side{0.}else{ui_theme::resizable_sidebar_width(
            ui,
            "serial_tool",
            full,
            214.0,
            ui_theme::SIDEBAR_MIN_W,
            320.0,
            SIDE_MAIN_GAP,
            t,
        )};
        let side_rect = egui::Rect::from_min_size(full.min, egui::vec2(side_w, full.height()));
        let content_rect = egui::Rect::from_min_max(
            egui::pos2(
                (side_rect.max.x + SIDE_MAIN_GAP).min(full.max.x),
                full.min.y,
            ),
            full.max,
        );
        let mut log_rect=content_rect;
        let vertical=content_rect.width()<704.;
        let split_rect=if self.split_open{
            let mut chart=content_rect;
            if vertical {
                let h=content_rect.height();
                let floor=245_f32.min((h-6.).max(0.)*0.5);
                let size=(self.split_fraction*h).clamp(floor,(h-floor-6.).max(floor));
                log_rect.max.y+=size-h;
                chart.min.y=log_rect.bottom()+6.;
            }else{
                let size=(self.split_fraction*content_rect.width()).clamp(360.,content_rect.width()-300.);
                log_rect.max.x=content_rect.left()+size;
                chart.min.x=log_rect.right()+6.;
            }
            Some(chart)
        }else{None};
        let content_rect=log_rect;
        {
          if !collapse_side{
            let side_inner = side_rect;
            crate::theme::scope_in_allocated_rect(
                ui,
                egui::UiBuilder::new()
                    .max_rect(side_inner)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let card_w = side_inner.width();
                    ui.set_max_width(card_w);
                    ui.set_min_width(card_w);
                    ui.set_clip_rect(side_rect.intersect(ui.clip_rect()));
                    egui::ScrollArea::vertical().id_salt("serial-controls-scroll").max_height(side_inner.height()).auto_shrink([false, false]).show(ui, |ui| {
                    let card_w = ui.available_width();
                    const CARD_MARGIN_X: i8 = 8;
                    let inner_w = (card_w - f32::from(CARD_MARGIN_X) * 2.0).max(1.0);

                    ui.set_width(card_w);
                    let connection = Frame::NONE
                        .inner_margin(Margin::symmetric(CARD_MARGIN_X, 6))
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                            ui.spacing_mut().interact_size.y = 26.0;
                            let ctrl_w = inner_w;
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(if lang == Lang::Zh {
                                    "连接与采集"
                                } else { "Connection" }).size(14.0).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let tcp = ui.selectable_label(self.tcp_editor_open,
                                        egui::RichText::new("TCP").size(12.0).color(t.accent))
                                        .on_hover_text(if lang == Lang::Zh { "手动输入 TCP 地址" } else { "Enter TCP address" });
                                    if tcp.clicked() {
                                        self.tcp_editor_open = !self.tcp_editor_open;
                                    }
                                });
                            });
                            let port_text = self
                                .ports
                                .get(self.selected_port)
                                .map(|p| p.compact_label())
                                .unwrap_or_else(|| tr(lang, "status.port_none"));
                            let port_hover = self
                                .ports
                                .get(self.selected_port)
                                .map(|p| p.display_label().to_owned())
                                .unwrap_or_else(|| port_text.clone());
                            ui.horizontal(|ui| {
                                let refresh_w = 26.0;
                                let port_w = (ctrl_w - refresh_w - ui.spacing().item_spacing.x).max(1.0);
                                let mut next_port = self.selected_port;
                                egui::ComboBox::from_id_salt("serial_port")
                                    .width(port_w)
                                    .truncate()
                                    .selected_text(port_text)
                                    .show_ui(ui, |ui| {
                                        ui.set_min_width(port_w);
                                        if self.ports.is_empty() {
                                            ui.label(tr(lang, "status.port_none"));
                                        }
                                        for (i, p) in self.ports.iter().enumerate() {
                                            ui.selectable_value(
                                                &mut next_port,
                                                i,
                                                p.display_label(),
                                            );
                                        }
                                    })
                                    .response
                                    .on_hover_text(port_hover);
                                if next_port != self.selected_port {
                                    wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| self.selected_port = next_port);
                                }
                                if sidebar::refresh_button(ui, t, refresh_w, tr(lang, "btn.refresh_ports")).clicked() {
                                    self.refresh_ports(lang);
                                }
                            });
                            if self.tcp_editor_open {
                                let address_id = ui.make_persistent_id("serial-tcp-address");
                                let manual = ui.add_sized(
                                    [ctrl_w, ui_theme::CTRL_H],
                                    ui_theme::singleline_sized(&mut self.manual_tcp, ctrl_w)
                                        .id(address_id)
                                        .hint_text("tcp://192.168.1.89:1234"),
                                );
                                if manual.lost_focus() && !self.manual_tcp.trim().is_empty() {
                                    let raw = self.manual_tcp.trim().to_owned();
                                    let device = if raw.starts_with("tcp://") || raw.starts_with("TCP://") {
                                        raw
                                    } else {
                                        format!("tcp://{raw}")
                                    };
                                    self.ensure_listed_device(&device);
                                }
                            }

                            let baud_display = if self.baud_custom {
                                format!(
                                    "{} ({})",
                                    tr(lang, "serial.baud_custom"),
                                    if self.baud.is_empty() {
                                        "-"
                                    } else {
                                        &self.baud
                                    }
                                )
                            } else {
                                format!("{} baud", self.baud)
                            };
                            egui::ComboBox::from_id_salt("serial_baud")
                                .width(ctrl_w)
                                .truncate()
                                .selected_text(baud_display)
                                .show_ui(ui, |ui| {
                                    for b in self.baud_options.clone() {
                                        if ui
                                            .selectable_label(
                                                !self.baud_custom && self.baud == b,
                                                &b,
                                            )
                                            .clicked()
                                        {
                                            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
                                                self.baud = b;
                                                self.baud_custom = false;
                                            });
                                        }
                                    }
                                    ui.separator();
                                    if ui
                                        .selectable_label(
                                            self.baud_custom,
                                            tr(lang, "serial.baud_custom"),
                                        )
                                        .clicked()
                                    {
                                        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| {
                                            self.baud_custom = true;
                                            if self.baud_options.iter().any(|b| b == &self.baud) { self.baud.clear(); }
                                        });
                                    }
                                });
                            if self.baud_custom {
                                let mut next_baud = self.baud.clone();
                                let baud_edit = ui.add_sized(
                                    [ctrl_w, ui_theme::CTRL_H],
                                    ui_theme::singleline_sized(&mut next_baud, ctrl_w)
                                        .hint_text(tr(lang, "serial.baud_custom_hint")),
                                );
                                if baud_edit.changed() {
                                    let filtered = next_baud.chars().filter(|c| c.is_ascii_digit()).collect();
                                    wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.serial_source_lease.clone(),&self.serial_review_lease.clone(),|| self.baud = filtered);
                                }
                            }

                            let selected_open = self
                                .selected_device()
                                .is_some_and(|device| self.device_is_open(&device));
                            if selected_open {
                                let device = self.selected_device().unwrap_or_default();
                                let confirmed = self.ai_confirmed.get(&device);
                                let status = match confirmed {
                                    Some(baud) => format!("{}  ·  {baud}", tr(lang, "status.live")),
                                    None if lang == Lang::Zh => "连接中".into(),
                                    None => "Connecting".into(),
                                };
                                let text = format!("{status}  ·  {device}");
                                ui.add(egui::Label::new(egui::RichText::new(&text)
                                    .size(12.0).color(if confirmed.is_some() { t.success } else { t.text_muted }))
                                    .truncate()).on_hover_text(text);
                            }

                            let start_resp = if selected_open {
                                ui_theme::stop_btn_sized(ui, t, if lang == Lang::Zh { "停止采集" } else { "Stop capture" },
                                    egui::vec2(ctrl_w, ui_theme::CTRL_H))
                            } else {
                                ui_theme::primary_btn_sized(ui, t, if lang == Lang::Zh { "开始采集" } else { "Start capture" },
                                    egui::vec2(ctrl_w, ui_theme::CTRL_H))
                            };
                            if start_resp.clicked() {
                                if let Some(device) = self.selected_device() {
                                    if self.device_is_open(&device) {
                                        self.api_stop_device(lang, &device);
                                    } else {
                                        self.start_monitor(lang);
                                    }
                                }
                            }

                            let (new, clear) = sidebar::action_pair(
                                ui, t, ctrl_w, &tr(lang, "btn.new"), &tr(lang, "btn.clear"),
                                self.tabs.first().is_some_and(|tab| tab.line_count() > 0),
                            );
                            if new.clicked() { self.new_live_log(lang); }
                            if clear.clicked() { self.clear_live_display(); }

                            let summary = format!(
                                "{} · {}",
                                self.live_name,
                                if self.save_live_to_disk {
                                    tr(lang, "log.save_data")
                                } else {
                                    tr(lang, "status.ready")
                                }
                            );
                            if sidebar::disclosure(ui, t, ctrl_w, self.recording_settings_open,
                                if lang == Lang::Zh { "记录设置" } else { "Recording" })
                                .on_hover_text(summary).clicked()
                            {
                                self.recording_settings_open = !self.recording_settings_open;
                            }
                            if self.recording_settings_open {
                                ui.add_space(2.0);
                                ui.label(
                                    egui::RichText::new(tr(lang, "log.filename"))
                                        .size(12.0)
                                        .color(t.text_muted),
                                );
                                let name_edit = ui.add_sized(
                                    [ctrl_w, ui_theme::CTRL_H],
                                    ui_theme::singleline_sized(&mut self.live_name, ctrl_w),
                                );
                                let enter_pressed = ui.input(|input| {
                                    input.events.iter().any(|event| {
                                        matches!(
                                            event,
                                            egui::Event::Key {
                                                key: egui::Key::Enter,
                                                pressed: true,
                                                ..
                                            }
                                        )
                                    })
                                });
                                if (name_edit.has_focus() || name_edit.lost_focus())
                                    && enter_pressed
                                {
                                    self.commit_live_name(lang);
                                }

                                let mut save_data = self.save_live_to_disk;
                                let save_chk = ui
                                    .checkbox(
                                        &mut save_data,
                                        egui::RichText::new(tr(lang, "log.save_data"))
                                            .size(12.0)
                                            .color(t.text_muted),
                                    )
                                    .on_hover_text(tr(lang, "log.save_data_hint"));
                                if save_chk.changed() {
                                    self.set_save_live_to_disk(save_data);
                                }

                                ui.label(
                                    egui::RichText::new(tr(lang, "log.save_dir"))
                                        .size(12.0)
                                        .color(t.text_muted),
                                );
                                let _ = ui.add_sized(
                                    [ctrl_w, ui_theme::CTRL_H],
                                    ui_theme::singleline_sized(&mut self.live_dir, ctrl_w),
                                );

                                if ui.add_sized(
                                    [ctrl_w, ui_theme::CTRL_H],
                                    egui::Button::new(if lang == Lang::Zh { "选择保存目录" } else { "Choose save folder" })
                                        .stroke(Stroke::NONE),
                                ).clicked()
                                {
                                    self.browse_dir();
                                }
                            }
                        });
                    ui.painter().hline(connection.response.rect.x_range(),
                        connection.response.rect.bottom(), Stroke::new(1.0_f32, t.divider));

                    // The directory continues on the same surface, with one separator.
                    let browser_h = ui.available_height().max(176.0);
                    let browser_rect =
                        egui::Rect::from_min_size(ui.cursor().min, egui::vec2(card_w, browser_h));
                    ui.advance_cursor_after_rect(browser_rect);
                    use crate::sidebar_file_tree::view;
                    view::panel(ui, browser_rect, t, |ui| {
                        let actions = view::header(ui, t, lang, view::Kind::Serial, &mut self.browser_dir);
                        if actions.commit {
                            self.refresh_log_browser();
                            self.persist_open_log_files();
                        }
                        if actions.browse { self.browse_log_browser_dir(); }
                        if actions.refresh && !actions.commit { self.refresh_log_browser(); }

                        self.ensure_log_browser_fresh();
                        let active_path = self.tabs.get(self.active_tab)
                            .and_then(|tab| tab.filepath.as_deref());
                        if let Some(path) = self.browser_folders.show(ui, t, lang, active_path) {
                            self.open_browser_file(path);
                        }
                    });
                    }); // scroll controls on short windows
                },
            ); // end sidebar scope_builder
          }

            // ── Right: file tabs + LogTabPage ─────────────────────────
            crate::theme::scope_in_allocated_rect(
                ui,
                egui::UiBuilder::new()
                    .max_rect(content_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    ui.set_max_width(content_rect.width());
                    ui.set_clip_rect(content_rect.intersect(ui.clip_rect()));
                    Frame::NONE
                        .fill(t.header_bg)
                        .inner_margin(Margin { left: 0, right: 0, top: 3, bottom: 0 })
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.set_min_height(ui.available_height().max(1.0));
                            ui.set_width(ui.available_width());

                            // Tab strip: titles scroll in a fixed-width lane; ◀▶ pinned
                            // to the panel's far right (not after the last tab).
                            #[derive(Clone, Copy)]
                            enum TabMenuAction {
                                CloseCurrent(usize),
                                CloseLeft(usize),
                                CloseRight(usize),
                                CloseAll,
                            }
                            let mut close_idx = None;
                            let mut activate_idx = None;
                            let mut wheel_tab_direction = 0i8;
                            let mut wheel_event_time = 0.0;
                            let mut menu_action: Option<TabMenuAction> = None;
                            // Match LogTabPage toolbar row (checkbox / filter) height & type size.
                            const TAB_ROW_H: f32 = ui_theme::CTRL_H;
                            const TAB_CTRL_H: f32 = ui_theme::CTRL_H;
                            const TAB_FONT: f32 = ui_theme::FONT_BODY;
                            const NAV_W: f32 = ui_theme::CTRL_H;
                            const TAB_TITLE_W: f32 = 132.0;
                            const TAB_CLOSE_W: f32 = 22.0;
                            let lane_width = ui.available_width();
                            let open_label = if lang == Lang::Zh { "打开文件" } else { "Open file" };
                            let ai_label = if lang == Lang::Zh { "AI 窗口" } else { "AI window" };
                            let action_width = |text: &str| ui.painter().layout_no_wrap(
                                text.into(), egui::FontId::proportional(13.0), t.text_primary,
                            ).size().x.ceil() + 20.0;
                            let ai_width = action_width(ai_label);
                            let open_width = action_width(open_label);
                            let split_label=if lang==Lang::Zh{"数据分析"}else{"Data analysis"};
                            let split_w=if enabled{action_width(split_label)+ui_theme::SPACE_SM}else{0.};
                            let tools_width = ai_width + open_width + 2.0 * ui_theme::SPACE_SM+split_w;
                            let separate = lane_width < tools_width + 190.0;
                            let row_w = if separate { lane_width } else { lane_width - tools_width };
                            let mut open_file = false;
                            let mut toggle_ai = false;
                            let tab_piece = TAB_TITLE_W + TAB_CLOSE_W;
                            const TAB_GAP: f32 = 3.0;
                            let tab_stride = tab_piece + TAB_GAP;
                            let content_w = if self.tabs.is_empty() {
                                0.0
                            } else {
                                self.tabs.len() as f32 * tab_piece
                                    + (self.tabs.len().saturating_sub(1) as f32) * TAB_GAP
                            };
                            let overflow = content_w > row_w + 0.5;
                            let nav_reserve = if overflow {
                                NAV_W * 2.0 + ui_theme::SPACE_SM * 2.0
                            } else {
                                0.0
                            };
                            let tab_lane_w = (row_w - nav_reserve).max(1.0);
                            let mut actions = |ui: &mut egui::Ui| {
                                if enabled{
                                    let button=ui.add_sized([split_w-ui_theme::SPACE_SM,26.],egui::Button::new(
                                        egui::RichText::new(split_label).size(13.).strong().color(t.accent))
                                        .fill(if self.split_open{t.accent_soft}else{t.button_bg}));
                                    #[cfg(test)] ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new("split-open"),button.rect));
                                    toggle_split=button.clicked();
                                }
                                let toggle = ui.add_sized([ai_width, 26.0], egui::Button::new(
                                    egui::RichText::new(ai_label).size(13.0).color(t.accent).strong())
                                    .fill(t.accent_soft).stroke(if self.ai_chat.open {
                                        Stroke::new(1.0_f32, t.accent)
                                    } else { Stroke::NONE })).clicked();
                                let open = ui.add_sized([open_width, 26.0], egui::Button::new(
                                    egui::RichText::new(open_label).size(13.0)).frame(false)).clicked();
                                (open, toggle)
                            };
                            if separate {
                                (open_file, toggle_ai) = ui.allocate_ui_with_layout(
                                    egui::vec2(lane_width, TAB_ROW_H),
                                    egui::Layout::right_to_left(egui::Align::Center), &mut actions,
                                ).inner;
                            }
                            ui.allocate_ui_with_layout(
                                egui::vec2(lane_width, TAB_ROW_H),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                ui.set_min_height(TAB_ROW_H);
                                ui.set_max_height(TAB_ROW_H);
                                ui.spacing_mut().item_spacing.x = ui_theme::SPACE_SM;
                                if !separate {
                                    (open_file, toggle_ai) = actions(ui);
                                }
                                let scroll_step = 180.0_f32;

                                // Arrows only when tabs overflow. right-to-left draws ▶ then ◀.
                                let mut right_clicked = false;
                                let mut left_clicked = false;
                                if overflow {
                                    right_clicked = ui
                                        .add_sized(
                                            [NAV_W, TAB_CTRL_H],
                                            egui::Button::new(
                                                egui::RichText::new("▶")
                                                    .size(ui_theme::FONT_CAPTION)
                                                    .color(t.text_primary),
                                            )
                                            .fill(t.button_bg)
                                            .stroke(Stroke::new(1.0_f32, t.border))
                                            .corner_radius(CornerRadius::same(ui_theme::RADIUS_CTRL)),
                                        )
                                        .on_hover_text(tr(lang, "log.tab.scroll_right"))
                                        .clicked();
                                    left_clicked = ui
                                        .add_sized(
                                            [NAV_W, TAB_CTRL_H],
                                            egui::Button::new(
                                                egui::RichText::new("◀")
                                                    .size(ui_theme::FONT_CAPTION)
                                                    .color(t.text_primary),
                                            )
                                            .fill(t.button_bg)
                                            .stroke(Stroke::new(1.0_f32, t.border))
                                            .corner_radius(CornerRadius::same(ui_theme::RADIUS_CTRL)),
                                        )
                                        .on_hover_text(tr(lang, "log.tab.scroll_left"))
                                        .clicked();
                                }

                                // Remaining width is a fixed lane for scrolling tabs.
                                let scroll_w =
                                    tab_lane_w.min(ui.available_width().max(1.0));
                                let scroll_out = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(scroll_w, TAB_ROW_H),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            egui::ScrollArea::horizontal()
                                                .id_salt("log_file_tabs_bar")
                                                .max_width(scroll_w)
                                                .max_height(TAB_ROW_H)
                                                .auto_shrink([false, false])
                                                .scroll_bar_visibility(
                                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                                )
                                                .animated(false)
                                                .horizontal_scroll_offset(self.tab_scroll_x)
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 0.0;
                                                        let mut elide_cache =
                                                            std::mem::take(&mut self.tab_elide_cache);
                                                        for (i, tab) in self.tabs.iter().enumerate() {
                                                            let selected = self.active_tab == i;
                                                            let (fill, fg) = if selected {
                                                                (t.accent_soft, t.text_primary)
                                                            } else {
                                                                (t.tab_inactive_bg, t.tab_inactive_text)
                                                            };
                                                            // One exact rect per tab. Nested Buttons
                                                            // negotiated their own natural heights
                                                            // after a file was loaded, so the title
                                                            // and close segment no longer shared a
                                                            // visually consistent row.
                                                            let tab_w = TAB_TITLE_W + TAB_CLOSE_W;
                                                            let (tab_rect, _) = ui.allocate_exact_size(
                                                                egui::vec2(tab_w, TAB_CTRL_H),
                                                                egui::Sense::hover(),
                                                            );
                                                            let close_rect = egui::Rect::from_min_max(
                                                                egui::pos2(
                                                                    tab_rect.right() - TAB_CLOSE_W,
                                                                    tab_rect.top(),
                                                                ),
                                                                tab_rect.max,
                                                            );
                                                            let title_rect = egui::Rect::from_min_max(
                                                                tab_rect.min,
                                                                egui::pos2(close_rect.left(), tab_rect.bottom()),
                                                            );
                                                            ui.painter().rect_filled(
                                                                tab_rect,
                                                                CornerRadius::same(ui_theme::RADIUS_CTRL),
                                                                fill,
                                                            );
                                                            let title_resp = ui.interact(
                                                                title_rect,
                                                                ui.id().with(("tab_title", i)),
                                                                egui::Sense::click(),
                                                            );
                                                            let title_resp = title_resp.on_hover_text(tab.filepath.as_deref().unwrap_or(&tab.title));
                                                            if title_resp.hovered() && !selected {
                                                                ui.painter().rect_filled(tab_rect, 5, t.button_bg);
                                                            }
                                                            if title_resp.clicked() {
                                                                activate_idx = Some(i);
                                                            }
                                                            if title_resp.hovered() {
                                                                let wheel_y = ui.input(|input| {
                                                                    if input.smooth_scroll_delta.y.abs() > 0.0 {
                                                                        input.smooth_scroll_delta.y
                                                                    } else {
                                                                        input.raw_scroll_delta.y
                                                                    }
                                                                });
                                                                if wheel_y.abs() > 0.5 {
                                                                    wheel_tab_direction =
                                                                        if wheel_y > 0.0 { -1 } else { 1 };
                                                                    wheel_event_time =
                                                                        ui.input(|input| input.time);
                                                                }
                                                            }
                                                            ui.painter().with_clip_rect(title_rect).text(
                                                                egui::pos2(
                                                                    title_rect.left() + 9.0,
                                                                    title_rect.center().y,
                                                                ),
                                                                egui::Align2::LEFT_CENTER,
                                                                elide_tab_title_to_width(
                                                                    ui,
                                                                    &tab.display_title(),
                                                                    title_rect.width() - 13.0,
                                                                    egui::FontId::proportional(TAB_FONT),
                                                                    &mut elide_cache,
                                                                ),
                                                                egui::FontId::proportional(TAB_FONT),
                                                                fg,
                                                            );
                                                            let close_resp = if i > 0 {
                                                                let cr = ui
                                                                    .interact(
                                                                        close_rect,
                                                                        ui.id().with(("tab_close", i)),
                                                                        egui::Sense::click(),
                                                                    )
                                                                    .on_hover_text(tr(lang, "log.tab.close"));
                                                                ui.painter().text(
                                                                    close_rect.center(),
                                                                    egui::Align2::CENTER_CENTER,
                                                                    "×",
                                                                    egui::FontId::proportional(TAB_FONT + 1.0),
                                                                    fg,
                                                                );
                                                                if cr.clicked() {
                                                                    close_idx = Some(i);
                                                                }
                                                                Some(cr)
                                                            } else {
                                                                None
                                                            };
                                                            let tab_count = self.tabs.len();
                                                            let add_tab_menu =
                                                                |ui: &mut egui::Ui,
                                                                 menu_action: &mut Option<
                                                                    TabMenuAction,
                                                                >| {
                                                                    ui.set_min_width(140.0);
                                                                    let can_close_current = i > 0;
                                                                    let can_close_left = i > 1;
                                                                    let can_close_right =
                                                                        i + 1 < tab_count;
                                                                    let can_close_all = tab_count > 1;

                                                                    if ui
                                                                        .add_enabled(
                                                                            can_close_current,
                                                                            egui::Button::new(tr(
                                                                                lang,
                                                                                "log.tab.close_current",
                                                                            )),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        *menu_action = Some(
                                                                            TabMenuAction::CloseCurrent(
                                                                                i,
                                                                            ),
                                                                        );
                                                                        ui.close_menu();
                                                                    }
                                                                    if ui
                                                                        .add_enabled(
                                                                            can_close_left,
                                                                            egui::Button::new(tr(
                                                                                lang,
                                                                                "log.tab.close_left",
                                                                            )),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        *menu_action = Some(
                                                                            TabMenuAction::CloseLeft(i),
                                                                        );
                                                                        ui.close_menu();
                                                                    }
                                                                    if ui
                                                                        .add_enabled(
                                                                            can_close_right,
                                                                            egui::Button::new(tr(
                                                                                lang,
                                                                                "log.tab.close_right",
                                                                            )),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        *menu_action = Some(
                                                                            TabMenuAction::CloseRight(
                                                                                i,
                                                                            ),
                                                                        );
                                                                        ui.close_menu();
                                                                    }
                                                                    if ui
                                                                        .add_enabled(
                                                                            can_close_all,
                                                                            egui::Button::new(tr(
                                                                                lang,
                                                                                "log.tab.close_all",
                                                                            )),
                                                                        )
                                                                        .clicked()
                                                                    {
                                                                        *menu_action =
                                                                            Some(TabMenuAction::CloseAll);
                                                                        ui.close_menu();
                                                                    }
                                                                };
                                                            title_resp.context_menu(|ui| {
                                                                add_tab_menu(ui, &mut menu_action);
                                                            });
                                                            if let Some(cr) = close_resp {
                                                                cr.context_menu(|ui| {
                                                                    add_tab_menu(ui, &mut menu_action);
                                                                });
                                                            }

                                                            if i + 1 < self.tabs.len() {
                                                                ui.add_space(TAB_GAP);
                                                            }
                                                        }
                                                        self.tab_elide_cache = elide_cache;
                                                    });
                                                })
                                        },
                                    )
                                    .inner;

                                self.tab_scroll_x = scroll_out.state.offset.x;
                                let max_scroll =
                                    (scroll_out.content_size.x - scroll_w).max(0.0);
                                if left_clicked {
                                    self.tab_scroll_x =
                                        (self.tab_scroll_x - scroll_step).max(0.0);
                                }
                                if right_clicked {
                                    self.tab_scroll_x =
                                        (self.tab_scroll_x + scroll_step).min(max_scroll);
                                }
                                self.tab_scroll_x = self.tab_scroll_x.clamp(0.0, max_scroll);
                            });
                            if let Some(i) = close_idx {
                                self.close_tab(i);
                            }
                            if let Some(i) = activate_idx {
                                self.activate_tab(i);
                            }
                            if wheel_tab_direction != 0
                                && !self.tabs.is_empty()
                                && tab_wheel_switch_allowed(
                                    self.tab_wheel_last_switch_at,
                                    wheel_event_time,
                                )
                            {
                                let next = adjacent_tab_index(
                                    self.active_tab,
                                    self.tabs.len(),
                                    wheel_tab_direction,
                                );
                                self.activate_tab(next);
                                self.tab_scroll_x = reveal_tab_scroll_offset(
                                    self.tab_scroll_x,
                                    tab_lane_w,
                                    tab_stride,
                                    TAB_TITLE_W + TAB_CLOSE_W,
                                    next,
                                    self.tabs.len(),
                                );
                                self.tab_wheel_last_switch_at = Some(wheel_event_time);
                            }
                            if let Some(action) = menu_action {
                                match action {
                                    TabMenuAction::CloseCurrent(i) => self.close_tab(i),
                                    TabMenuAction::CloseLeft(i) => self.close_tabs_left_of(i),
                                    TabMenuAction::CloseRight(i) => self.close_tabs_right_of(i),
                                    TabMenuAction::CloseAll => self.close_all_file_tabs(),
                                }
                            }

                            if open_file { self.open_files(); }
                            if toggle_ai {
                                if self.ai_chat.open { self.ai_chat.close(); } else { self.ai_chat.open = true; }
                                ui.ctx().request_repaint();
                            }
                            let idx =
                                self.active_tab.min(self.tabs.len().saturating_sub(1));
                            let device = if idx == 0 {
                                self.primary_device.as_deref()
                            } else {
                                self.extras.iter().find(|link| link.tab == idx).map(|link| link.device.as_str())
                            };
                            let receiving = device.is_some_and(|port| self.ai_confirmed.contains_key(port));
                            if let Some(page) = self.tabs.get_mut(idx) {
                                page.set_edit_source_lease(self.serial_source_lease.clone());
                                let link=data.as_ref().filter(|_|self.split_open)
                                    .map(|d|self.tab_plot.link(page,d));
                                page.link_rows(link.map(|l|l.0),link.and_then(|l|l.1));
                                page.ui(ui, lang, t, receiving);
                                click=page.take_row_click();
                            }
                        });
                },
            );
        }
        if let (Some(chart),Some(panel))=(split_rect,data.as_deref_mut()){
            ui.painter().rect_filled(chart,6,t.panel_bg);
            let close=ui_theme::scope_in_allocated_rect(ui,egui::UiBuilder::new()
                .id_salt("serial-live-chart").max_rect(chart.shrink(7.))
                .layout(egui::Layout::top_down(egui::Align::Min)),|ui|
                self.tabs.get_mut(self.active_tab).is_none_or(|page|self.tab_plot.ui(
                    ui,lang,t,page,panel,self.active_tab==0,self.analysis_source,click))).inner;
            toggle_split|=close;
            let handle=egui::Rect::from_min_max(if vertical{log_rect.left_bottom()}else{log_rect.right_top()},
                if vertical{chart.right_top()}else{chart.left_bottom()});
            let r=ui.interact(handle,ui.id().with("serial-data-resize"),egui::Sense::drag())
                .on_hover_cursor(if vertical{egui::CursorIcon::ResizeVertical}else{egui::CursorIcon::ResizeHorizontal});
            let color=if r.hovered()||r.dragged(){t.accent}else{t.border};
            let mark=if vertical{egui::vec2(46.,3.)}else{egui::vec2(3.,46.)};
            ui.painter().rect_filled(egui::Rect::from_center_size(handle.center(),mark),2,color);
            #[cfg(test)] ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new("split-handle"),handle));
            if r.dragged(){
                if let Some(p)=r.interact_pointer_pos(){
                    self.split_fraction=if vertical{(p.y-log_rect.top())/(chart.bottom()-log_rect.top())}
                        else{(p.x-log_rect.left())/(chart.right()-log_rect.left())}.clamp(0.25,0.75);
                }
            }
        }
        if toggle_split{
            self.split_open=!self.split_open;
            self.tab_plot=Default::default();
            if let Some(d)=data{d.release_split();}
            ui.ctx().request_repaint();
        }
        if let Some(rect) = ai_rect {
            self.paint_ai_sidebar(ui, rect, lang, t);
            self.ai_chat.resize_split(ui, full, rect, t);
        }
    }

    pub fn on_exit(&mut self) {
        self.ai_chat.close();
        for link in &self.extras { link.stop.store(true, Ordering::SeqCst); }
        self.stop_monitor(self.last_lang);
        let start=Instant::now();
        while self.retiring.as_ref().is_some_and(|h|!h.is_finished()) && start.elapsed()<Duration::from_secs(2){
            thread::sleep(Duration::from_millis(5));
        }
        if let Err(e)=self.reap_writer(){tracing::error!("recording not confirmed on exit: {e}");}
        self.persist_open_log_files();
    }

    /// Explicit AI-context capture; bounded to the active tab's latest 50 lines.
    pub(crate) fn ai_summary(&self) -> serde_json::Value {
        let tab = self.tabs.get(self.active_tab);
        let lines: Vec<String> = tab.map(|tab| tab.recent_lines(50).into_iter().map(|line| line.chars().take(400).collect()).collect()).unwrap_or_default();
        serde_json::json!({"monitor_status": self.monitor_status_text(), "active_tab": tab.map(|t| t.display_title()), "total_lines": tab.map(|t| t.line_count()), "sample": "latest 50 lines, each limited to 400 characters", "recent_lines": lines})
    }

    pub fn status_text(&self) -> &str {
        &self.status
    }

    /// Monitor-only status for API (not file-open / indexing UI strings).
    pub fn monitor_status_text(&self) -> String {
        if let Some(error) = self.recording_error.as_ref() {
            return format!("recording error: {error}");
        }
        if self.monitoring {
            let (port, baud) = self.current_port_baud();
            match port {
                Some(p) => format!("open {p} @ {baud}"),
                None => format!("open @ {baud}"),
            }
        } else {
            "stopped".into()
        }
    }

    pub fn api_open_log(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let Some(path) = params.get("path").and_then(|v| v.as_str()) else {
            return err("ui.serial.open", "missing path");
        };
        let pb = PathBuf::from(path);
        if !pb.is_file() {
            return err("ui.serial.open", &format!("not a file: {path}"));
        }
        match self.open_path(pb) {
            Some(tab_id) => {
                self.activate_tab(tab_id);
                self.persist_open_log_files();
                ok("ui.serial.open", json!({ "tab_id": tab_id, "path": path }))
            }
            None => err("ui.serial.open", &format!("could not open {path}")),
        }
    }

    #[cfg(test)]
    pub(crate) fn test_select_log_file_without_persisting(&mut self, path: &std::path::Path) {
        self.tabs.push(LogTabPage::file_tab_empty(path.display().to_string()));
        self.active_tab = self.tabs.len() - 1;
    }

    pub fn api_close_tab(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let tab_id = params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        if tab_id == 0 {
            return err("ui.serial.close", "cannot close live tab");
        }
        if tab_id >= self.tabs.len() {
            return err("ui.serial.close", "tab not found");
        }
        self.close_tab(tab_id);
        ok("ui.serial.close", self.api_tabs_list())
    }

    pub fn api_clear(&mut self) -> crate::backend::InvokeReply {
        use crate::backend::invoke_ok as ok;
        self.clear_live_display();
        ok("ui.serial.clear", json!({ "cleared": true }))
    }

    pub fn api_filter(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let query = params
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tab_id = params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let pane = params.get("pane").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return err("ui.serial.filter", "tab not found");
        };
        if let Err(e) = tab.set_pane_filter(pane, &query) {
            return err("ui.serial.filter", &e);
        }
        ok(
            "ui.serial.filter",
            json!({ "tab_id": tab_id, "pane": pane, "query": query }),
        )
    }

    pub fn api_activate_tab(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let tab_id = params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        if tab_id >= self.tabs.len() {
            return err("ui.serial.tab", "tab not found");
        }
        self.activate_tab(tab_id);
        ok("ui.serial.tab", json!({ "tab_id": tab_id }))
    }

    pub fn api_set_live_name(
        &mut self,
        lang: Lang,
        params: &serde_json::Value,
    ) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
            return err("ui.serial.name", "missing name");
        };
        self.live_name = name.to_string();
        if !self.commit_live_name(lang) {
            return err("ui.serial.name", "invalid live log name");
        }
        ok(
            "ui.serial.name",
            json!({ "name": self.committed_live_name }),
        )
    }

    pub fn api_set_browser_dir(
        &mut self,
        params: &serde_json::Value,
    ) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let Some(dir) = params.get("dir").and_then(|v| v.as_str()) else {
            return err("ui.serial.browser", "missing dir");
        };
        self.browser_dir = dir.to_string();
        self.refresh_log_browser();
        ok("ui.serial.browser", json!({ "dir": self.browser_dir }))
    }
}

fn open_live_writer(path: &Path) -> std::io::Result<Recorder> {
    let f = OpenOptions::new().create(true).append(true).open(path)?;
    Recorder::start(BufWriter::with_capacity(64 * 1024, f))
}

fn elide_tab_title(title: &str, max_chars: usize) -> String {
    let count = title.chars().count();
    if count <= max_chars {
        return title.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    format!("{}…", title.chars().take(keep).collect::<String>())
}

fn elide_tab_title_to_width(
    ui: &egui::Ui,
    title: &str,
    max_width: f32,
    font: egui::FontId,
    cache: &mut HashMap<(String, i32), String>,
) -> String {
    let key = (title.to_string(), max_width.round() as i32);
    if let Some(cached) = cache.get(&key) {
        return cached.clone();
    }
    let result = if max_width <= 4.0 {
        "…".to_string()
    } else {
        let measure = |text: &str| -> f32 {
            ui.fonts(|f| {
                f.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
        };
        if measure(title) <= max_width {
            title.to_string()
        } else {
            let mut chars: Vec<char> = title.chars().collect();
            let mut out = "…".to_string();
            while !chars.is_empty() {
                let trial: String = chars.iter().collect();
                if measure(&format!("{trial}…")) <= max_width {
                    out = format!("{trial}…");
                    break;
                }
                chars.pop();
            }
            out
        }
    };
    cache.insert(key, result.clone());
    result
}

fn normalized_log_name(raw: &str) -> Result<String, ()> {
    let name = raw.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
    {
        Err(())
    } else {
        Ok(name.to_string())
    }
}

fn adjacent_tab_index(current: usize, count: usize, direction: i8) -> usize {
    if count == 0 {
        return 0;
    }
    let current = current.min(count - 1);
    if direction < 0 {
        current.saturating_sub(1)
    } else if direction > 0 {
        current.saturating_add(1).min(count - 1)
    } else {
        current
    }
}

fn tab_wheel_switch_allowed(last_switch: Option<f64>, now: f64) -> bool {
    const TAB_WHEEL_COOLDOWN_SECONDS: f64 = 0.24;
    last_switch.is_none_or(|last| now - last >= TAB_WHEEL_COOLDOWN_SECONDS)
}

fn reveal_tab_scroll_offset(
    current: f32,
    viewport_width: f32,
    tab_stride: f32,
    tab_width: f32,
    active_index: usize,
    tab_count: usize,
) -> f32 {
    if tab_count == 0 || viewport_width <= 0.0 {
        return 0.0;
    }
    let content_width = tab_count as f32 * tab_stride;
    let max_scroll = (content_width - viewport_width).max(0.0);
    let tab_left = active_index.min(tab_count - 1) as f32 * tab_stride;
    let tab_right = tab_left + tab_width;
    let next = if tab_left < current {
        tab_left
    } else if tab_right > current + viewport_width {
        tab_right - viewport_width
    } else {
        current
    };
    next.clamp(0.0, max_scroll)
}

fn rename_log_path(old_path: &Path, new_path: &Path) -> std::io::Result<()> {
    if old_path == new_path || !old_path.exists() {
        return Ok(());
    }
    if new_path.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "target log file already exists",
        ));
    }
    if let Some(parent) = new_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(old_path, new_path)
}

/// True when the live capture has no realtime lines and the on-disk file is
/// missing or only contains a UTF-8 BOM (created by [`SerialToolPanel::ensure_live_file`]).
fn live_capture_is_empty(live_line_count: usize, live_file: Option<&Path>) -> bool {
    if live_line_count > 0 {
        return false;
    }
    match live_file {
        None => true,
        Some(path) if !path.exists() => true,
        Some(path) => match fs::metadata(path) {
            Ok(meta) => meta.len() <= 3, // `\xEF\xBB\xBF` only
            Err(_) => true,
        },
    }
}

// A missing receiver can otherwise discard the last state transition and make
// stale connection state look current. On an unexpected channel failure keep
// the source permanently invalid until restart; explicit stop is already published by
// the host before it drops the receiver.
fn publish_serial_state(
    tx: &Sender<SerialEvent>, event: SerialEvent,
    update: wiparse_core::ai::source_lease::SourceUpdate, stop: &AtomicBool,
    source_lease: &wiparse_core::ai::source_lease::SourceLease,
) -> bool {
    match tx.send(SerialEvent::StateChange(Box::new(event), update)) {
        Ok(()) => true,
        Err(error) => {
            if let SerialEvent::StateChange(_, update) = error.0 {
                if !stop.load(Ordering::SeqCst) { source_lease.invalidate_permanently(); }
                drop(update);
            }
            false
        }
    }
}

struct SerialWorkerExit {
    tx: Sender<SerialEvent>,
    source_lease: wiparse_core::ai::source_lease::SourceLease,
    stop: Arc<AtomicBool>,
    repaint: Option<egui::Context>,
    pending_update: Option<wiparse_core::ai::source_lease::SourceUpdate>,
    armed: bool,
    session: Option<SerialSession>,
    opened: Option<bool>,
    completion: Option<(uuid::Uuid, String, Sender<SerialReleaseReceipt>, Arc<std::sync::Mutex<Option<SerialStopIntent>>>)>,
    claimed_stop: Option<(dispatch_gate::Gate, uuid::Uuid)>,
}
impl Drop for SerialWorkerExit {
    fn drop(&mut self) {
        if !self.armed { return; }
        let update = self.pending_update.take().unwrap_or_else(|| self.source_lease.begin_update());
        // Retain the update boundary while dropping the owned transport and
        // reporting its completion, including during unwinding.
        drop(self.session.take());
        if let Some((gate, id)) = self.claimed_stop.take() { let _ = gate.complete(id, !std::thread::panicking()); }
        if let Some((session_id, port, tx, stop_intent)) = self.completion.take() {
            let stop_intent = if self.stop.load(Ordering::SeqCst) {
                stop_intent.lock().ok().and_then(|value|value.clone())
            } else { None };
            let _ = tx.try_send(SerialReleaseReceipt { session_id, port, opened:self.opened,
                host_session_dropped:(self.opened==Some(true)).then_some(true), stop_intent, journal_persisted:None });
        }
        publish_serial_state(&self.tx, SerialEvent::Stopped, update, &self.stop, &self.source_lease);
        if let Some(ctx) = &self.repaint { ctx.request_repaint(); }
    }
}

fn send_serial_data(tx: &Sender<SerialEvent>, mut event: SerialEvent, mut stopped: impl FnMut() -> bool) -> bool {
    loop {
        if stopped() { return false; }
        // The sole producer leaves two FIFO slots for a terminal error and release.
        if tx.len() >= SERIAL_EVENT_CAPACITY {
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        match tx.send_timeout(event, Duration::from_millis(20)) {
            Ok(()) => return true,
            Err(crossbeam_channel::SendTimeoutError::Timeout(pending)) => event = pending,
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => return false,
        }
    }
}

fn serial_worker(
    port: String,
    baud: u32,
    stop: Arc<AtomicBool>,
    tx: Sender<SerialEvent>,
    write_rx: Receiver<Vec<u8>>,
    repaint: Option<egui::Context>,
    visible: Arc<AtomicBool>,
    source_lease: wiparse_core::ai::source_lease::SourceLease,
    open_update: wiparse_core::ai::source_lease::SourceUpdate,
    session_id: uuid::Uuid,
    completion_tx: Sender<SerialReleaseReceipt>,
    stop_intent: Arc<std::sync::Mutex<Option<SerialStopIntent>>>,
    reviewed_stop_rx: Receiver<dispatch_gate::ReviewedStop>,
) {
    let mut exit = SerialWorkerExit { tx: tx.clone(), source_lease: source_lease.clone(),
        stop: stop.clone(), repaint: repaint.clone(), pending_update: None, armed: true,
        session:None, opened:None, completion:Some((session_id,port.clone(),completion_tx,stop_intent)), claimed_stop:None };
    exit.session = match SerialSession::open(&port, baud) {
        Ok(s) => { exit.opened=Some(true); Some(s) },
        Err(e) => {
            exit.opened=Some(false);
            exit.pending_update = Some(source_lease.begin_update());
            publish_serial_state(&tx, SerialEvent::Error(e.to_string()), open_update, &stop, &source_lease);
            return;
        }
    };
    let device=exit.session.as_ref().expect("session opened").device.clone();
    if !publish_serial_state(&tx, SerialEvent::Opened { device: device.clone(), baud }, open_update, &stop, &source_lease) { return; }
    let _ = tx.send(SerialEvent::Status(format!("open {}", device)));
    if let Some(ctx) = &repaint {
        ctx.request_repaint();
    }
    let mut last_stamp = Local::now().naive_local() - chrono::Duration::milliseconds(1);
    let service_stop = |exit: &mut SerialWorkerExit| {
        if let Ok(command) = reviewed_stop_rx.try_recv() {
            let result=if command.command.target.session == session_id.to_string() && command.command.target.port == port {
                command.claim(&stop)
            } else {
                let _=command.gate.cancel(command.command.id);
                Err("SERIAL.GATE_SESSION_MISMATCH")
            };
            if result.is_ok() {exit.claimed_stop=Some((command.gate.clone(),command.command.id));}
            let _=command.reply.try_send(result.map_err(str::to_owned));

        }
        stop.load(Ordering::SeqCst)
    };
    while !stop.load(Ordering::SeqCst) {
        if service_stop(&mut exit) { break; }
        for _ in 0..8 {
            if service_stop(&mut exit) { return; }
            let Ok(bytes) = write_rx.try_recv() else { break };
            if let Err(e) = exit.session.as_mut().expect("session opened").write_bytes(&bytes) {
                let update = source_lease.begin_update();
                let event = SerialEvent::StateChange(Box::new(SerialEvent::Error(e.to_string())), update);
                if !send_serial_data(&tx, event, || service_stop(&mut exit)) {
                    if !stop.load(Ordering::SeqCst) { source_lease.invalidate_permanently(); }
                    return;
                }
                if let Some(ctx) = &repaint { ctx.request_repaint(); }
            }
        }
        match exit.session.as_mut().expect("session opened").poll_events() {
            Ok(events) => {
                let idle = events.is_empty();
                for ev in events {
                    match ev {
                        CapturedEvent::Metrics(m) => {
                            let payload = format!(
                                "AA55:{:.0}:{:.0}:{:.0}:{:.0}:{:.0}:{:.0}:{}:{}:EDED  # Vin={:.2}V Ibat={:.2}A Eff={:.1}%",
                                m.v_in * 1000.0,
                                m.i_in * 1000.0,
                                m.v_out * 1000.0,
                                m.i_out * 1000.0,
                                m.v_bat * 1000.0,
                                m.i_bat * 1000.0,
                                m.t,
                                m.b,
                                m.v_in,
                                m.i_bat,
                                m.eff
                            );
                            let line =
                                format!("{} {}", next_strict_timestamp(&mut last_stamp), payload);
                            if !send_serial_data(&tx, SerialEvent::Line(line), || service_stop(&mut exit)) {
                                return;
                            }
                        }
                        CapturedEvent::Log { line, .. } => {
                            let payload = strip_tx_prefix(&line);
                            let stamped =
                                format!("{} {}", next_strict_timestamp(&mut last_stamp), payload);
                            if !send_serial_data(&tx, SerialEvent::Line(stamped), || service_stop(&mut exit)) {
                                return;
                            }
                        }
                    }
                }
                if !idle {
                    if let Some(ctx) = &repaint {
                        ctx.request_repaint_after(Duration::from_millis(
                            if visible.load(Ordering::Relaxed) {
                                33
                            } else {
                                500
                            },
                        ));
                    }
                } else {
                    // Some USB transports return an empty packet without waiting.
                    thread::sleep(Duration::from_millis(1));
                }
            }
            Err(e) => {
                // Keep the source closed across both error and final stop,
                // even if the UI drains the error before the stop is queued.
                exit.pending_update = Some(source_lease.begin_update());
                let update = source_lease.begin_update();
                publish_serial_state(&tx, SerialEvent::Error(e.to_string()), update, &stop, &source_lease);
                break;
            }
        }
        // The transport already blocks with a read timeout when idle. Sleeping
        // here limits a continuous stream to 2048 bytes per 20 ms at best.
        thread::yield_now();
    }
    // The exit guard publishes Stopped on both normal exit and unwinding.
}

/// Python `SerialWorker.get_strict_timestamp` parity: `[HH:MM:SS.mmm]`, strictly increasing.
fn next_strict_timestamp(last: &mut NaiveDateTime) -> String {
    let mut now = Local::now().naive_local();
    if now <= *last {
        now = *last + chrono::Duration::milliseconds(1);
    }
    *last = now;
    format!(
        "[{}.{:03}]",
        now.format("%H:%M:%S"),
        now.nanosecond() / 1_000_000
    )
}

fn strip_tx_prefix(line: &str) -> &str {
    let t = line.trim_start();
    for p in ["TX0:", "TX1:", "TX0：", "TX1："] {
        if let Some(rest) = t.strip_prefix(p) {
            return rest.trim_start();
        }
    }
    t
}

fn normalize_path(path: &str) -> String {
    Path::new(path)
        .canonicalize()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.replace('/', "\\"))
}

fn same_log_path(left: &str, right: &str) -> bool {
    let left = normalize_path(left);
    let right = normalize_path(right);
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_name_validation_rejects_windows_reserved_characters() {
        assert_eq!(normalized_log_name("  capture  "), Ok("capture".into()));
        assert!(normalized_log_name("").is_err());
        assert!(normalized_log_name("bad:name").is_err());
        assert!(normalized_log_name("bad.").is_err());
    }

    #[test]
    fn existing_log_file_is_renamed() {
        let dir = std::env::temp_dir().join(format!("wiparse_rename_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let old_path = dir.join("old.txt");
        let new_path = dir.join("new.txt");
        let _ = fs::remove_file(&old_path);
        let _ = fs::remove_file(&new_path);
        fs::write(&old_path, b"log").unwrap();

        rename_log_path(&old_path, &new_path).unwrap();

        assert!(!old_path.exists());
        assert_eq!(fs::read(&new_path).unwrap(), b"log");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn live_capture_empty_detects_bom_only_and_memory_lines() {
        let dir = std::env::temp_dir().join(format!("wiparse_empty_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let bom_only = dir.join("bom.txt");
        let with_data = dir.join("data.txt");
        fs::write(&bom_only, b"\xEF\xBB\xBF").unwrap();
        fs::write(&with_data, b"\xEF\xBB\xBFline\n").unwrap();

        assert!(live_capture_is_empty(0, None));
        assert!(live_capture_is_empty(0, Some(&bom_only)));
        assert!(!live_capture_is_empty(0, Some(&with_data)));
        assert!(!live_capture_is_empty(3, Some(&bom_only)));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rename_when_empty_moves_file_when_nonempty_keeps_old() {
        let dir = std::env::temp_dir().join(format!("wiparse_split_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        // Empty (BOM): rename in place.
        let empty_old = dir.join("empty_old.txt");
        let empty_new = dir.join("empty_new.txt");
        fs::write(&empty_old, b"\xEF\xBB\xBF").unwrap();
        assert!(live_capture_is_empty(0, Some(&empty_old)));
        rename_log_path(&empty_old, &empty_new).unwrap();
        assert!(!empty_old.exists());
        assert!(empty_new.exists());

        // Non-empty: keep old file; create a separate new file (split semantics).
        let data_old = dir.join("data_old.txt");
        let data_new = dir.join("data_new.txt");
        fs::write(&data_old, b"\xEF\xBB\xBF[12:00:00.000] hello\n").unwrap();
        assert!(!live_capture_is_empty(0, Some(&data_old)));
        fs::write(&data_new, b"\xEF\xBB\xBF").unwrap();
        assert!(data_old.exists());
        assert!(data_new.exists());
        assert_ne!(fs::read(&data_old).unwrap(), fs::read(&data_new).unwrap());

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn live_timestamp_uses_canonical_millisecond_separator() {
        let mut last = Local::now().naive_local() - chrono::Duration::seconds(1);
        let timestamp = next_strict_timestamp(&mut last);
        assert_eq!(timestamp.as_bytes().get(9), Some(&b'.'));
        assert_eq!(timestamp.len(), 14);
    }

    #[test]
    fn mouse_wheel_tab_switching_stops_at_ends() {
        assert_eq!(adjacent_tab_index(0, 4, -1), 0);
        assert_eq!(adjacent_tab_index(1, 4, -1), 0);
        assert_eq!(adjacent_tab_index(1, 4, 1), 2);
        assert_eq!(adjacent_tab_index(3, 4, 1), 3);
        assert_eq!(adjacent_tab_index(7, 4, 0), 3);
        assert!(tab_wheel_switch_allowed(None, 1.0));
        assert!(!tab_wheel_switch_allowed(Some(1.0), 1.1));
        assert!(tab_wheel_switch_allowed(Some(1.0), 1.24));
    }

    #[test]
    fn active_tab_scrolls_into_the_visible_lane() {
        let stride = 158.0;
        let width = 154.0;
        let viewport = 320.0;
        assert_eq!(
            reveal_tab_scroll_offset(0.0, viewport, stride, width, 0, 6),
            0.0
        );
        assert_eq!(
            reveal_tab_scroll_offset(0.0, viewport, stride, width, 2, 6),
            150.0
        );
        assert_eq!(
            reveal_tab_scroll_offset(300.0, viewport, stride, width, 1, 6),
            158.0
        );
        assert!(
            reveal_tab_scroll_offset(0.0, viewport, stride, width, 5, 6) <= 6.0 * stride - viewport
        );
    }

    #[test]
    fn open_file_identity_accepts_equivalent_windows_paths() {
        assert!(same_log_path(r"D:\logs\capture.txt", "d:/logs/capture.txt"));
        assert!(!same_log_path(r"D:\logs\capture.txt", r"D:\logs\other.txt"));
    }

    #[test]
    fn log_lines_get_resolves_leased_port_instead_of_tab_zero() {
        let mut panel = SerialToolPanel::new(&AppConfig::default(), Lang::En);
        panel.primary_device = Some("COM3".into());
        panel.monitoring = true;
        let (_tx, rx) = bounded(1);
        let (write_tx, _write_rx) = unbounded();
        panel.tabs.push(LogTabPage::live_tab(Lang::En));
        let tab = panel.tabs.len() - 1;
        panel.extras.push(ExtraLink {
            device: "COM7".into(),
            stop: Arc::new(AtomicBool::new(false)),
            stop_intent: Arc::new(std::sync::Mutex::new(None)),
            reviewed_stop: ReviewedStopEndpoint{session_id:uuid::Uuid::new_v4(),gate:dispatch_gate::Gate::default(),tx:bounded(1).0},
            rx,
            write_tx,
            tab,
        });
        assert_eq!(panel.tab_for_port("com7"), Some(tab));
        let reply = panel.api_lines_get(&json!({ "port": "COM7", "from_row": 0, "limit": 10 }));
        assert!(reply.ok, "{:?}", reply.error);
        assert_eq!(reply.data["tab_id"], json!(tab));
        assert_eq!(reply.data["port"], json!("COM7"));
        let missing = panel.api_lines_get(&json!({ "port": "COM9", "from_row": 0 }));
        assert!(!missing.ok);
    }
}

#[cfg(test)]
#[test]
fn serial_pressure_rejects_overload_and_interrupts_blocked_line() {
    let (tx, _rx) = bounded(SERIAL_WRITE_SLOTS);
    for _ in 0..SERIAL_WRITE_SLOTS { queue_serial_write(&tx, vec![0; SERIAL_WRITE_BYTES]).unwrap(); }
    assert_eq!(queue_serial_write(&tx, vec![1]), Err("SERIAL.WRITE_QUEUE_FULL"));
    assert_eq!(queue_serial_write(&tx, vec![0; SERIAL_WRITE_BYTES + 1]), Err("SERIAL.WRITE_TOO_LARGE"));
    let (tx, _rx) = bounded(1);
    tx.send(SerialEvent::Line("retained".into())).unwrap();
    let mut checks = 0;
    let started = std::time::Instant::now();
    assert!(!send_serial_data(&tx, SerialEvent::Line("blocked".into()), || { checks += 1; checks >= 2 }));
    println!("full RX stop poll: {:?}", started.elapsed());
}
