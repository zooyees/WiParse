//! Unified VISA instrument workbench.

mod workbench;
mod acquisition;
mod dispatch;
use dispatch::{Op,KINDS};
#[cfg(test)] mod upgrade_tests;
#[cfg(all(test,windows))] mod instrument_capture;
mod agent_commands;
mod waveform_pipeline;
pub(crate) mod wave_dialog;
mod secure_output;
use waveform_pipeline::{PipelineJob, SourceRequest};

use crate::plot::paint_envelope_columns;
use crate::test_tool::LiveDevice;
use crate::theme::{self, Tokens};
use chrono::Local;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{Color32, CornerRadius, Frame, Margin, Rect, RichText, Stroke};
use egui_plot::{Legend, Line, Plot, PlotPoints};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use wiparse_core::bridge::Ft4222Session;
use wiparse_core::config::AppConfig;
use wiparse_core::dongle::{self, DongleSession};
use wiparse_core::i18n::Lang;
use wiparse_core::instrument::{
    discover_resources_with_known_sessions, export_csv, humanize_scope_reading_text,
    parse_control_command, Capabilities, ControlCommand, Identity,
    InstrumentDevice, InstrumentKind, MeasureFunction, Reading, ResourceInfo, Sample,
    ScopeMeasType, WaveformTrace,
};
use wiparse_core::probe::ProbeSession;
use wiparse_core::usb::{parse_usb_resource, UsbIface};
use wiparse_core::wave_display::{build_overview_envelope, envelope_bounds, ScopeEnvelopeColumn};
use wiparse_core::waveform_file::{
    host_waveform_metrics, join_tek_isf_channels, load_bytes_with_budget, DEFAULT_AXIS_BYTES,
    save_waveform_file, sniff_waveform_ext,
};

enum Job {
    Group(Vec<Job>),
    Batch{id:u64,commands:Vec<ControlCommand>,job_id:u64},
    Scan {
        library: String,
        timeout_ms: u32,
    },
    Connect {
        id: u64,
        resource: String,
        kind: Option<InstrumentKind>,
        timeout_ms: u32,
        library: String,
    },
    /// Soft connect without VISA — opens the full workspace for UI debugging.
    ConnectDemo {
        id: u64,
        kind: InstrumentKind,
    },
    Disconnect(u64),
    Command {
        id: u64,
        command: ControlCommand,
        job_id: Option<u64>,
    },
    PollRtt(u64),
    Measure(u64),
    /// Capture scope screen for in-app preview + clipboard (no save dialog).
    Capture {
        id: u64,
        job_id: Option<u64>,
        save_path: Option<PathBuf>,
    },
    /// Read waveform source for all displayed scope channels.
    /// `auto_dir` set → write file (no Save As). Empty → UI Save As dialog.
    WaveformSource {
        id: u64,
        job_id: Option<u64>,
        auto_dir: Option<PathBuf>,
        auto_filename: Option<String>,
        overwrite: bool,
        cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
        secure_destination: Option<secure_output::Destination>,
    },
    Waveform {
        id: u64,
        channel: u8,
        points: usize,
    },
    Shutdown,
}

enum Event {
    Resources(Vec<ResourceInfo>),
    Connected {
        id: u64,
        resource: String,
        identity: Identity,
        kind: InstrumentKind,
        profile: String,
        capabilities: Capabilities,
    },
    Disconnected(u64),
    CommandDone {
        id: u64,
        job_id: Option<u64>,
        response: Option<String>,
    },
    SessionOutput {
        id: u64,
        text: Option<String>,
    },
    Measurements {
        id: u64,
        resource: String,
        readings: Vec<Reading>,
    },
    Screenshot {
        id: u64,
        job_id: Option<u64>,
        save_path: Option<PathBuf>,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
        png: Vec<u8>,
    },
    Waveform {
        id: u64,
        trace: WaveformTrace,
        plot: CachedWavePlot,
        original_points: usize,
        payload: Box<serde_json::value::RawValue>,
    },
    /// Raw waveform source file bytes from the instrument (ready for Save As or auto-save).
    WaveformSource {
        id: u64,
        job_id: Option<u64>,
        auto_dir: Option<PathBuf>,
        auto_filename: Option<String>,
        overwrite: bool,
        cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
        secure_destination: Option<secure_output::Destination>,
        bytes: Vec<u8>,
        suggested_name: String,
        /// Parsed on the worker thread so the UI does not freeze on multi‑Mpoint ISF.
        plot: Option<CachedWavePlot>,
        metrics: serde_json::Value,
        channels: Vec<u8>,
        /// All displayed channels (for multi-file / multi-column save).
        traces: Arc<Vec<WaveformTrace>>,
        /// Per-channel native blobs `(CHx, bytes, ext)`.
        channel_files: Vec<(u8, Vec<u8>, String)>,
        parse_error: Option<String>,
    },
    ManualSaveFailed { pending: PendingWaveformSave, error: String },
    WaveformSaved {
        id: u64,
        job_id: Option<u64>,
        result: Result<Option<Vec<PathBuf>>, String>,
        bytes: usize,
        metrics: serde_json::Value,
        update_save_dir: bool,
        project_relative: Option<PathBuf>,
        source_parse_error: Option<String>,
        source_representation: String,
        source_channels: Vec<u8>,
    },
    /// Long-running job progress (screenshot / waveform source transfer).
    Progress {
        id: Option<u64>,
        message: String,
    },
    Error {
        op: Op,
        id: Option<u64>,
        job_id: Option<u64>,
        message: String,
    },
}

/// Deferred Save As after waveform-source parse (open dialog next frame so the
/// plot/status update is visible first; avoids rfd failing mid-event).
struct PendingWaveformSave {
    id: u64,
    job_id: Option<u64>,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    secure_destination: Option<secure_output::Destination>,
    bytes: Vec<u8>,
    effective_ext: String,
    file_stem: String,
    vendor: String,
    traces: Arc<Vec<WaveformTrace>>,
    /// Per-channel native blobs `(channel, bytes, ext)`.
    channel_files: Vec<(u8, Vec<u8>, String)>,
    conversion_incomplete: bool,
    source_parse_error: Option<String>,
    source_representation: String,
    source_channels: Vec<u8>,
    /// Measured metrics from parsed traces. Empty object when parse failed.
    metrics: serde_json::Value,
}

/// Completion of an API / test-plan instrument job (path recorded, not point arrays).
#[derive(Debug, Clone)]
pub struct InstrumentJobResult {
    pub job_id: u64,
    pub ok: bool,
    pub kind: String,
    pub device_id: Option<u64>,
    pub detail: serde_json::Value,
}

/// Shared read-only access to the same bounded job history used by the device API.
#[derive(Clone, Default)]
pub(crate) struct InstrumentReceipts(std::sync::Arc<std::sync::Mutex<VecDeque<std::sync::Arc<InstrumentJobResult>>>>);
impl InstrumentReceipts {
    fn record(&self, receipt:InstrumentJobResult) {
        let mut rows=self.0.lock().unwrap_or_else(|e|e.into_inner());
        rows.push_back(std::sync::Arc::new(receipt));
        if rows.len()>512 {rows.pop_front();}
    }
    pub(crate) fn lookup(&self,id:u64)->Option<InstrumentJobResult> {
        self.0.lock().unwrap_or_else(|e|e.into_inner()).iter().find(|r|r.job_id==id).map(|r|(**r).clone())
    }
    fn snapshot(&self)->VecDeque<std::sync::Arc<InstrumentJobResult>> {
        self.0.lock().unwrap_or_else(|e|e.into_inner()).clone()
    }
    #[cfg(test)]
    fn len(&self)->usize{self.0.lock().unwrap_or_else(|e|e.into_inner()).len()}
}

/// Query history must survive notification drains without cloning point arrays
/// or serializing a potentially large reply on the GUI thread.
fn job_detail_summary(value:&serde_json::Value,budget:&mut usize,depth:usize)->serde_json::Value {
    use serde_json::Value;
    if *budget==0 || depth>6 {return Value::String("[truncated]".into());}
    match value {
        Value::String(text)=>{
            let mut end=text.len().min(*budget).min(4096);
            while !text.is_char_boundary(end){end-=1;}
            *budget=budget.saturating_sub(end);
            if end<text.len(){Value::String(format!("{} [truncated]",&text[..end]))}else{Value::String(text.clone())}
        }
        Value::Array(items)=>{
            let mut result=Vec::new();
            for item in items.iter().take(64) {if *budget==0{break;}result.push(job_detail_summary(item,budget,depth+1));}
            if result.len()<items.len(){result.push(serde_json::json!({"truncated":true,"original_items":items.len()}));}
            Value::Array(result)
        }
        Value::Object(fields)=>{
            let mut result=serde_json::Map::new();
            for (key,item) in fields.iter().take(64){if *budget==0{break;}*budget=budget.saturating_sub(key.len());result.insert(key.clone(),job_detail_summary(item,budget,depth+1));}
            if result.len()<fields.len(){result.insert("_truncated_fields".into(),serde_json::json!(fields.len()-result.len()));}
            Value::Object(result)
        }
        _=>{*budget=budget.saturating_sub(16);value.clone()}
    }
}

#[cfg(test)]
mod ai_job_history_tests {
    use super::*;
    #[test]
    fn demo_screenshot_passes_the_real_image_decoder(){
        let mut device=InstrumentDevice::connect_demo(InstrumentKind::Oscilloscope).unwrap();
        let bytes=device.capture_scope_png().unwrap();
        let image=image::load_from_memory(&bytes).expect("demo PNG must pass CRC and pixel decoding");
        assert_eq!((image.width(),image.height()),(1,1));
    }
    #[test]
    fn completion_query_survives_test_notification_drain_and_stays_bounded(){
        let mut panel=InstrumentControlPanel::new(&AppConfig::default());
        panel.complete_job(Some(77),true,"command",Some(1),serde_json::json!({"value":100000,"unit":"Hz"}));
        assert_eq!(panel.take_job_results().len(),1);
        for _ in 0..2 {let reply=panel.api_job_get(&serde_json::json!({"job_id":77}));assert_eq!(reply.data["state"],"completed");assert_eq!(reply.data["detail"]["value"],100000);}
        let huge="x".repeat(1_000_000);
        panel.complete_job(Some(78),true,"command",Some(1),serde_json::json!({"payload":huge}));
        assert_eq!(panel.take_job_results()[0].detail["payload"].as_str().unwrap().len(),1_000_000);
        assert!(panel.api_job_get(&serde_json::json!({"job_id":78})).data.to_string().len()<20_000);
        for id in 100..700 {panel.complete_job(Some(id),true,"command",Some(1),serde_json::json!({}));}
        assert_eq!(panel.completed_jobs.len(),512);
        assert_eq!(panel.api_job_get(&serde_json::json!({"job_id":77})).data["state"],"pending_or_unknown");
        panel.on_exit();
    }
}

/// Prebuilt plot series — rebuilt only when a new waveform arrives.
struct CachedWavePlot {
    original_points: usize,
    channel: String,
    columns: Arc<Vec<ScopeEnvelopeColumn>>,
    /// Precomputed plot bounds (display columns only).
    bounds: (f64, f64, f64, f64),
    stats: WaveformStats,
}

/// Longest edge for on-screen screenshot preview (full PNG kept for Save As).
const SCOPE_PREVIEW_MAX_EDGE: u32 = 1600;
/// Gap between the two scope rows (keep small so cards fill the screen).
/// Gap between columns inside a row.
/// Uniform action-button size for scope toolbar / channel actions.
const SCOPE_BTN: egui::Vec2 = egui::vec2(72.0, 28.0);
const SCOPE_BTN_WIDE: egui::Vec2 = egui::vec2(88.0, 28.0);
const SCOPE_POS_STEP: f64 = 0.25;
/// Max independent DC source channels in the UI (DP832=3, modular up to 4).
const MAX_SOURCE_CHANNELS: usize = 4;

#[derive(Debug)]
struct ControlState {
    scope_channel: u8,
    scope_setup_page: u8,
    /// CH1..=CH4 display enable (Tektronix SELect:CHx).
    scope_channel_on: [bool; 4],
    /// Per-channel vertical scale (V/div).
    scope_scales: [f64; 4],
    /// Per-channel vertical position (divisions).
    scope_positions: [f64; 4],
    /// Per-channel measure type selection.
    scope_meas_types: [ScopeMeasType; 4],
    /// Last measure readout per channel.
    scope_meas_results: [Option<String>; 4],
    scope_timebase: f64,
    trigger_source: String,
    trigger_level: f64,
    trigger_slope: String,
    /// Per-channel voltage / current setpoints and output state.
    source_focus: u8,
    source_voltages: [f64; MAX_SOURCE_CHANNELS],
    source_currents: [f64; MAX_SOURCE_CHANNELS],
    source_ovps: [f64; MAX_SOURCE_CHANNELS],
    source_ocps: [f64; MAX_SOURCE_CHANNELS],
    output_request:[dispatch::Expectation; MAX_SOURCE_CHANNELS],
    load_mode: String,
    load_level: f64,
    input_request:dispatch::Expectation,
    dmm_function: MeasureFunction,
    dmm_autorange: bool,
    dmm_range: f64,
    dmm_nplc: f64,
    console: String,
    probe_page: u8,
    probe_chip: String,
    probe_flash_path: String,
    probe_flash_verify: bool,
    probe_mem_addr: String,
    probe_mem_len: u32,
    probe_mem_write_hex: String,
    probe_rtt_on: bool,
    probe_rtt_channel: u32,
    probe_speed_khz: u32,
    io_log: String,
    bridge_tab: u8,
    bridge_spi_mode: u8,
    bridge_spi_hz: u32,
    bridge_spi_cs: u8,
    bridge_write_hex: String,
    bridge_read_len: u32,
    bridge_i2c_addr: String,
    bridge_i2c_hz: u32,
    bridge_gpio_pin: u8,
    bridge_gpio_out: bool,
    bridge_gpio_value: bool,
    dongle_tab: u8,
    dongle_host: String,
    dongle_uart_port: u16,
    dongle_i2c_port: u16,
    dongle_uart_com: String,
    dongle_uart_baud: u32,
    dongle_uart_hex: bool,
    dongle_uart_tx: String,
    dongle_uart_listen: bool,
    dongle_i2c_addr: String,
    dongle_i2c_hz: u32,
    dongle_i2c_timeout_ms: u32,
    dongle_i2c_write_hex: String,
    dongle_i2c_read_len: u32,
}

impl Default for ControlState {
    fn default() -> Self {
        Self {
            scope_channel: 1,
            scope_setup_page: 0,
            scope_channel_on: [true, false, false, false],
            scope_scales: [1.0, 1.0, 1.0, 1.0],
            scope_positions: [0.0, 0.0, 0.0, 0.0],
            scope_meas_types: [ScopeMeasType::Frequency; 4],
            scope_meas_results: [None, None, None, None],
            scope_timebase: 0.001,
            trigger_source: "CH1".into(),
            trigger_level: 0.0,
            trigger_slope: "RISE".into(),
            source_focus: 1,
            source_voltages: [5.0; MAX_SOURCE_CHANNELS],
            source_currents: [1.0; MAX_SOURCE_CHANNELS],
            source_ovps: [6.0; MAX_SOURCE_CHANNELS],
            source_ocps: [1.2; MAX_SOURCE_CHANNELS],
            output_request:Default::default(),
            load_mode: "CC".into(),
            load_level: 1.0,
            input_request:Default::default(),
            dmm_function: MeasureFunction::DcVoltage,
            dmm_autorange: true,
            dmm_range: 10.0,
            dmm_nplc: 1.0,
            console: "*IDN?".into(),
            probe_page: 0,
            probe_chip: String::new(),
            probe_flash_path: String::new(),
            probe_flash_verify: true,
            probe_mem_addr: "08000000".into(),
            probe_mem_len: 64,
            probe_mem_write_hex: String::new(),
            probe_rtt_on: false,
            probe_rtt_channel: 0,
            probe_speed_khz: 4_000,
            io_log: String::new(),
            bridge_tab: 0,
            bridge_spi_mode: 0,
            bridge_spi_hz: 1_000_000,
            bridge_spi_cs: 0,
            bridge_write_hex: String::new(),
            bridge_read_len: 4,
            bridge_i2c_addr: "50".into(),
            bridge_i2c_hz: 100_000,
            bridge_gpio_pin: 0,
            bridge_gpio_out: true,
            bridge_gpio_value: false,
            dongle_tab: 0,
            dongle_host: dongle::DEFAULT_IPV4.into(),
            dongle_uart_port: dongle::UART_TCP_PORT,
            dongle_i2c_port: dongle::I2C_TCP_PORT,
            dongle_uart_com: String::new(),
            dongle_uart_baud: dongle::UART_BAUD_DEFAULT,
            dongle_uart_hex: true,
            dongle_uart_tx: String::new(),
            dongle_uart_listen: false,
            dongle_i2c_addr: "50".into(),
            dongle_i2c_hz: dongle::I2C_SPEED_DEFAULT,
            dongle_i2c_timeout_ms: dongle::I2C_TIMEOUT_DEFAULT_MS,
            dongle_i2c_write_hex: String::new(),
            dongle_i2c_read_len: 1,
        }
    }
}

struct DeviceUi {
    id: u64,
    resource: String,
    identity: Identity,
    kind: InstrumentKind,
    profile: String,
    capabilities: Capabilities,
    controls: ControlState,
    acquiring: bool,
    paused: bool,
    last_activity: String,
    last_error: Option<String>,
}

pub struct InstrumentControlPanel {
    source_lease: wiparse_core::ai::source_lease::SourceLease,
    published_ai_summary: serde_json::Value,
    published_agent_identity: String,
    published_receipts: VecDeque<std::sync::Arc<InstrumentJobResult>>,
    published_inventory: Option<(String,std::sync::Arc<serde_json::Value>)>,
    ai_summary_dirty: bool,
    tx: Sender<Job>,
    worker:thread::JoinHandle<()>,
    pipeline_worker:thread::JoinHandle<()>,
    admission:dispatch::Admission,
    export:acquisition::Export,
    rx: Receiver<Event>,
    resources: Vec<ResourceInfo>,
    resource_inputs: [String; 8],
    devices: Vec<DeviceUi>,
    selected_kind: InstrumentKind,
    selected_id: Option<u64>,
    next_id: u64,
    status: String,
    timeout_ms: u32,
    visa_library: String,
    sample_interval_ms: u64,
    max_points: usize,
    save_dir: PathBuf,
    last_sample: Instant,
    measurement_pending: HashSet<u64>,
    samples: acquisition::History,
    latest: HashMap<(u64, String), Reading>,
    waveforms: HashMap<u64, WaveformTrace>,
    waveform_pipeline: Sender<PipelineJob>,
    waveform_source_job: Option<u64>,
    wave_plots: HashMap<u64, CachedWavePlot>,
    screenshots: HashMap<u64, egui::TextureHandle>,
    /// Full PNG bytes for Save As (populated by Screenshot capture).
    screenshot_png: HashMap<u64, Vec<u8>>,
    /// Skip heavy waveform/image widgets for N frames after selecting the scope card.
    scope_heavy_defer_frames: u8,
    logs: VecDeque<String>,
    scanning: bool,
    /// Left-rail "control mesh" card — shows every live session on the right.
    overview_open: bool,
    /// Optional device photos loaded from `{save_dir}/device_photos/`.
    device_photos: HashMap<u64, egui::TextureHandle>,
    /// Device ids already probed for a photo (avoid disk I/O every frame).
    device_photo_tried: HashSet<u64>,
    /// When set, every instrument card is shown and missing kinds use demo sessions.
    debug_mode: bool,
    /// Device id currently running Capture / WaveformSource (for status + UI busy).
    busy_device: Option<u64>,
    busy_started: Option<Instant>,
    busy_label: String,
    /// Waveform source Save As, opened after a short UI settle delay.
    pending_waveform_save: Option<PendingWaveformSave>,
    save_recovery: Option<wave_dialog::Recovery>,
    pending_save_delay_frames: u8,
    job_session: String,
    next_job_id: u64,
    job_results: Vec<InstrumentJobResult>,
    completed_jobs: InstrumentReceipts,
    agent_commands: agent_commands::AgentCommands,
    last_rtt: Instant,
    rtt_pending: HashSet<u64>,
}

fn kind_wire(kind: InstrumentKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{kind:?}").to_ascii_lowercase())
}

impl InstrumentControlPanel {
    pub fn new(cfg: &AppConfig) -> Self {
        let (tx, jobs) = crossbeam_channel::bounded(dispatch::JOB_CAP);
        let (events, rx) = crossbeam_channel::bounded(dispatch::EVENT_CAP);
        let (waveform_pipeline, pipeline_jobs) = crossbeam_channel::bounded(2);
        let pipeline_events = events.clone();
        let pipeline_worker=thread::spawn(move || waveform_pipeline::worker(pipeline_jobs, pipeline_events));
        let worker_pipeline = waveform_pipeline.clone();
        let admission=dispatch::Admission::default();
        let stop=admission.shutdown.clone();
        let worker=thread::spawn(move || worker_main(jobs, events, worker_pipeline,stop));
        let instrument_cfg = &cfg.apps.instruments;
        let resource_inputs = std::array::from_fn(|_| String::new());
        let mut panel = Self {
            source_lease: Default::default(),
            published_ai_summary: serde_json::Value::Null,
            published_agent_identity: String::new(),
            published_receipts: VecDeque::new(),
            published_inventory: None,
            ai_summary_dirty: false,
            tx,worker,pipeline_worker,admission,export:Default::default(),
            rx,
            resources: instrument_cfg
                .known_tcpip_resources
                .iter()
                .map(|address| ResourceInfo {
                    address: address.clone(),
                    transport: "TCPIP".into(),
                    kind: None,
                    identity: None,
                    probe_error: None,
                })
                .collect(),
            resource_inputs,
            devices: Vec::new(),
            selected_kind: InstrumentKind::Oscilloscope,
            selected_id: None,
            next_id: 1,
            status: local(cfg.ui.language.starts_with("zh"), "就绪", "Ready").into(),
            timeout_ms: instrument_cfg.timeout_ms,
            visa_library: instrument_cfg.visa_library.clone(),
            sample_interval_ms: instrument_cfg.sample_interval_ms.max(100),
            max_points: instrument_cfg.max_points.max(100),
            save_dir: wiparse_core::paths::project_path(&instrument_cfg.save_dir),
            last_sample: Instant::now(),
            measurement_pending: HashSet::new(),
            samples: acquisition::History::new(instrument_cfg.max_points),
            latest: HashMap::new(),
            waveforms: HashMap::new(),
            wave_plots: HashMap::new(),
            waveform_pipeline,
            waveform_source_job: None,
            screenshots: HashMap::new(),
            screenshot_png: HashMap::new(),
            scope_heavy_defer_frames: 0,
            logs: VecDeque::new(),
            scanning: false,
            overview_open: false,
            device_photos: HashMap::new(),
            device_photo_tried: HashSet::new(),
            debug_mode: false,
            busy_device: None,
            busy_started: None,
            busy_label: String::new(),
            pending_waveform_save: None,
            save_recovery: None,
            pending_save_delay_frames: 0,
            job_session:uuid::Uuid::new_v4().to_string(),
            next_job_id: 1,
            job_results: Vec::new(),
            completed_jobs: InstrumentReceipts::default(),
            agent_commands: Default::default(),
            last_rtt: Instant::now(),
            rtt_pending: HashSet::new(),
        };
        panel.published_ai_summary=panel.ai_summary();
        panel.published_agent_identity=panel.agent_identity();
        let _ = std::fs::create_dir_all(&panel.save_dir);
        panel
    }

    pub(crate) fn set_source_lease(&mut self, lease:wiparse_core::ai::source_lease::SourceLease) { self.source_lease=lease; }
    pub(crate) fn begin_source_update(&self)->wiparse_core::ai::source_lease::SourceUpdate { self.source_lease.begin_update() }
    pub(crate) fn publish_ai_summary(&mut self) {
        if !self.ai_summary_dirty {return;}
        let next=self.ai_summary();
        let identity=self.agent_identity();
        if next!=self.published_ai_summary || identity!=self.published_agent_identity {
            let old=self.source_lease.clone().mutate_always(||(std::mem::replace(&mut self.published_ai_summary,next),std::mem::replace(&mut self.published_agent_identity,identity)));
            drop(old);
        }
        self.ai_summary_dirty=false;
    }
    #[allow(dead_code)]
    pub(crate) fn published_ai_summary(&self)->&serde_json::Value { &self.published_ai_summary }
    pub(crate) fn published_agent_identity(&self)->&str { &self.published_agent_identity }
    pub(crate) fn invalidate_agent_inventory(&mut self) {
        self.ai_summary_dirty=true;
        if self.published_inventory.is_some() {
            let old=self.source_lease.clone().mutate_always(||self.published_inventory.take());
            drop(old);
        }
    }

    /// Enable/disable debug workbench: all cards, demo sessions, and 设备总览.
    pub fn apply_debug_mode(&mut self, enabled: bool, lang: Lang) {
        if self.debug_mode == enabled {
            return;
        }
        let update=self.source_lease.begin_update();
        self.apply_debug_mode_inner(enabled,lang);
        self.publish_ai_summary();drop(update);
    }
    fn apply_debug_mode_inner(&mut self, enabled: bool, lang: Lang) {
        self.invalidate_agent_inventory();
        self.debug_mode = enabled;
        if enabled {
            self.ensure_demo_devices(lang);
            self.status = text(
                lang,
                "调试模式：已显示全部仪表卡片与设备总览（演示连接）",
                "Debug mode: all instrument cards and Control Mesh (demo sessions)",
            )
            .into();
        } else {
            self.disconnect_demo_devices();
            self.close_overview();
            self.status = text(lang, "调试模式已关闭", "Debug mode off").into();
        }
    }

    fn show_overview(&self) -> bool {
        self.overview_open
    }

    fn close_overview(&mut self) {
        if !self.overview_open {
            return;
        }
        self.select_kind(self.selected_kind);
    }

    fn ensure_demo_devices(&mut self, lang: Lang) {
        for &(kind,_,_) in &KINDS[..7] {
            let has_live = self.devices.iter().any(|device| device.kind == kind);
            if has_live {
                continue;
            }
            self.begin_connect_demo(kind, lang);
        }
    }

    fn disconnect_demo_devices(&mut self) {
        let demo_ids: Vec<u64> = self
            .devices
            .iter()
            .filter(|device| dispatch::is_demo(&device.resource))
            .map(|device| device.id)
            .collect();
        for id in demo_ids {
            let _ = self.try_job(Job::Disconnect(id));
        }
    }

    fn visible_instrument_kinds(&self) -> Vec<InstrumentKind> {
        let all=KINDS.map(|k|k.0);
        if self.debug_mode {
            return all.to_vec();
        }
        let mut kinds = Vec::new();
        for kind in all {
            let connected = self.devices.iter().any(|device| device.kind == kind);
            let matched = self.resources.iter().any(|item| item.kind == Some(kind));
            if connected || matched {
                kinds.push(kind);
            }
        }
        // No classified devices yet: keep every card so the user can connect manually.
        if kinds.is_empty() {
            return all.to_vec();
        }
        if !kinds.contains(&self.selected_kind) {
            kinds.push(self.selected_kind);
            kinds.sort_by_key(|kind| instrument_kind_slot(*kind));
        }
        kinds
    }

    pub fn pump(&mut self, ctx: &egui::Context) {
        self.pump_with_bus(ctx, None);
    }

    pub fn pump_with_bus(&mut self, ctx: &egui::Context, bus: Option<&crate::backend::EventBus>) {
        let busy_status_changes=self.busy_device.is_some() && self.busy_started.is_some_and(|started|
            !self.busy_label.is_empty() && self.status!=format!("{}… {}s",self.busy_label,started.elapsed().as_secs()));
        let active_rtt=self.devices.iter().any(|device|matches!(device.kind,InstrumentKind::DebugProbe|InstrumentKind::WiparseDongle)
            && (device.controls.probe_rtt_on || (device.kind==InstrumentKind::WiparseDongle && device.controls.dongle_uart_listen)));
        let may_change=(!self.admission.offline&&self.worker.is_finished())||(!self.admission.pipeline_down&&self.pipeline_worker.is_finished())||self.export.busy()||!self.rx.is_empty() || self.pending_waveform_save.is_some() || busy_status_changes
            || (self.live_active() && self.last_sample.elapsed() >= Duration::from_millis(self.sample_interval_ms))
            || (active_rtt && self.last_rtt.elapsed() >= Duration::from_millis(150));
        let update=may_change.then(||self.source_lease.begin_update());
        self.pump_with_bus_inner(ctx,bus);
        if update.is_some(){self.publish_ai_summary();}
        drop(update);
    }
    fn pump_with_bus_inner(&mut self, ctx: &egui::Context, bus: Option<&crate::backend::EventBus>) {
        self.agent_commands.show_review(ctx);
        if let Some(recovery) = &mut self.save_recovery {
            if let Some(path) = recovery.show(ctx) {
                let recovery = self.save_recovery.take().unwrap();
                self.queue_waveform_save(recovery.pending, waveform_pipeline::SaveSelection::Manual(path));
            }
        }
        if let Some(note)=self.export.poll(ctx){ self.status=note.clone();self.log(note); }
        let results_before = self.job_results.len();
        let frame_budget = Instant::now();
        while frame_budget.elapsed() < Duration::from_millis(4) {
            let Ok(event) = self.rx.try_recv() else { break; };
            let _frame_update=self.source_lease.begin_update();
            if !self.current_event(&event){self.publish_ai_summary();continue}
            if let Some(bus) = bus {
                publish_instrument_event(bus, &event, &self.job_session);
            }
            self.handle_event_inner(ctx,event);
            self.publish_ai_summary();
        }
        // Drain already produced completions before resolving lost jobs.
        if !self.admission.offline && self.worker.is_finished() && self.rx.is_empty(){self.lost(ctx,false);}
        if !self.admission.pipeline_down && self.pipeline_worker.is_finished() && self.rx.is_empty(){self.lost(ctx,true);}
        if !self.rx.is_empty() { ctx.request_repaint(); }
        if self.admission.offline || self.admission.pipeline_down{
            if self.ai_summary_dirty{self.publish_ai_summary();}
        }
        if !self.admission.pending.is_empty() || !self.admission.connecting.is_empty() || !self.admission.closing.is_empty() || !self.measurement_pending.is_empty() || !self.admission.previews.is_empty(){
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.waveform_source_job.is_some() || self.live_active() {
            // A different instrument's command may clear the generic busy label.
            // Keep draining this operation independently until save/cancel/error.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(bus) = bus {
            for r in self.job_results.iter().skip(results_before) {
                bus.publish(
                    "instrument.job_done",
                    serde_json::json!({
                        "job_id": r.job_id,
                        "ok": r.ok,
                        "kind": r.kind,
                        "device_id": r.device_id,
                        "detail": r.detail,
                    }),
                    None,
                );
            }
        }
        // Schedule background Save As after the preview has had time to paint.
        if self.pending_save_delay_frames > 0 {
            self.pending_save_delay_frames -= 1;
            ctx.request_repaint();
        } else if self.pending_waveform_save.is_some() {
            self.run_pending_waveform_save();
        }
        if let (Some(_), Some(started)) = (self.busy_device, self.busy_started) {
            let secs = started.elapsed().as_secs();
            if !self.busy_label.is_empty() {
                let status = format!("{}… {}s", self.busy_label, secs);
                if self.status!=status { self.invalidate_agent_inventory();self.status=status; }
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.live_active()
            && self.last_sample.elapsed() >= Duration::from_millis(self.sample_interval_ms)
        {
            self.last_sample = Instant::now();
            let ids:Vec<_>=self.devices.iter().filter(|d|d.acquiring&&!d.paused).map(|d|d.id).collect();
            for id in ids{
                if !self.measurement_pending.contains(&id)&&!self.admission.closing.contains(&id){
                    if let Err(e)=self.try_job(Job::Measure(id)){
                        if let Some(d)=self.devices.iter_mut().find(|d|d.id==id){d.paused=true;d.last_error=Some(e);}
                    }
                }
            }
        }
        if self.scanning {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.last_rtt.elapsed() >= Duration::from_millis(150) {
            self.last_rtt = Instant::now();
            let rtt_ids: Vec<u64> = self
                .devices
                .iter()
                .filter(|device| {
                    matches!(
                        device.kind,
                        InstrumentKind::DebugProbe | InstrumentKind::WiparseDongle
                    ) && (device.controls.probe_rtt_on
                        || (device.kind == InstrumentKind::WiparseDongle
                            && device.controls.dongle_uart_listen))
                })
                .map(|device| device.id)
                .collect();
            for id in rtt_ids {
                if !self.rtt_pending.contains(&id)&&!self.admission.closing.contains(&id){
                    if let Err(e)=self.try_job(Job::PollRtt(id)){
                        if let Some(d)=self.devices.iter_mut().find(|d|d.id==id){d.controls.probe_rtt_on=false;d.controls.dongle_uart_listen=false;d.last_error=Some(e);}
                    }
                }
            }
            if !self.rtt_pending.is_empty() {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }
    }

    fn clear_busy(&mut self) {
        self.invalidate_agent_inventory();
        self.busy_device = None;
        self.busy_started = None;
        self.busy_label.clear();
    }

    fn begin_busy(&mut self, id: u64, label: impl Into<String>) {
        self.invalidate_agent_inventory();
        self.busy_device = Some(id);
        self.busy_started = Some(Instant::now());
        self.busy_label = label.into();
    }

    pub(crate) fn capture_in_progress(&self) -> bool { self.export.busy() || !self.admission.previews.is_empty() || !self.admission.pending.is_empty() || self.waveform_source_job.is_some() || self.pending_waveform_save.is_some() || self.save_recovery.is_some() }

    fn run_pending_waveform_save(&mut self) {
        let Some(pending) = self.pending_waveform_save.take() else { return; };
        self.queue_waveform_save(pending, waveform_pipeline::SaveSelection::Dialog { dir: self.save_dir.clone() });
    }

    fn auto_save_waveform_source(&mut self, pending: PendingWaveformSave, dir: &std::path::Path, filename: Option<&str>, overwrite: bool) {
        self.queue_waveform_save(pending, waveform_pipeline::SaveSelection::Auto {
            dir: dir.to_path_buf(), filename: filename.map(str::to_owned), overwrite,
        });
    }

    fn queue_waveform_save(&mut self, pending: PendingWaveformSave, selection: waveform_pipeline::SaveSelection) {
        let id = pending.id;
        let job_id = pending.job_id;
        tracing::info!(device_id = id, channels = pending.source_channels.len(),
            source_format = %pending.effective_ext, source_bytes = pending.bytes.len(),
            "waveform save requested");
        self.admission.processing=job_id;
        self.begin_busy(id, "Saving waveform source / 正在保存波形源文件");
        if let Err(e)=self.waveform_pipeline.try_send(PipelineJob::Save { pending, selection }) {
            if let PipelineJob::Save{pending,selection:waveform_pipeline::SaveSelection::Manual(_)}=e.into_inner(){
                self.clear_busy();
                self.status="Waveform save unavailable · 保存未受理".into();
                self.save_recovery=Some(wave_dialog::Recovery::new(pending,&self.save_dir,self.status.clone()));
                return;
            }
            tracing::warn!(device_id = id, "waveform save queue unavailable");
            self.clear_busy();
            self.status = "Waveform save queue is busy".into();
            self.complete_job(job_id, false, "waveform_source", Some(id), serde_json::json!({ "error": self.status }));
        }
    }

    fn alloc_job_id(&mut self) -> u64 {
        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.saturating_add(1);
        id
    }

    fn complete_job(
        &mut self,
        job_id: Option<u64>,
        ok: bool,
        kind: &str,
        device_id: Option<u64>,
        detail: serde_json::Value,
    ) {
        let Some(job_id) = job_id else {
            return;
        };
        self.invalidate_agent_inventory();
        if self.completed_jobs.lookup(job_id).is_some(){return;}
        self.admission.pending.remove(&job_id);
        if let Some(d)=self.devices.iter_mut().find(|d|Some(d.id)==device_id){d.controls.settle(Some(job_id),ok);}
        if self.waveform_source_job == Some(job_id) {
            self.admission.processing=None;
            self.waveform_source_job = None;
            if self.busy_device == device_id {
                self.clear_busy();
            }
        }
        self.agent_commands.completed(job_id,ok);
        let mut detail_budget=16*1024;
        let receipt=InstrumentJobResult {
            job_id,ok,kind:kind.into(),device_id,
            detail: job_detail_summary(&detail,&mut detail_budget,0),
        };
        let old=self.source_lease.clone().mutate_always(|| {
            self.completed_jobs.record(receipt);
            std::mem::replace(&mut self.published_receipts,self.completed_jobs.snapshot())
        });
        drop(old);
        self.job_results.push(InstrumentJobResult {
            job_id,
            ok,
            kind: kind.into(),
            device_id,
            detail,
        });
    }

    pub fn take_job_results(&mut self) -> Vec<InstrumentJobResult> {
        std::mem::take(&mut self.job_results)
    }

    pub(crate) fn plan_scopes(&self)->(String,Vec<u64>){
        (self.job_session.clone(),self.devices.iter().filter(|d|d.kind==InstrumentKind::Oscilloscope && d.capabilities.screenshot && !self.admission.closing.contains(&d.id)).map(|d|d.id).collect())
    }

    pub fn first_oscilloscope_id(&self) -> Option<u64> {
        if let Some(id) = self.selected_id {
            if self
                .devices
                .iter()
                .any(|d| d.id == id && d.kind == InstrumentKind::Oscilloscope)
            {
                return Some(id);
            }
        }
        let mut scopes=self.devices.iter().filter(|d|d.kind==InstrumentKind::Oscilloscope);
        let id=scopes.next()?.id;
        scopes.next().is_none().then_some(id)
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    pub fn live_devices_for_hub(&self) -> Vec<LiveDevice> {
        self.devices
            .iter()
            .map(|d| LiveDevice {
                device_id: d.id,
                session_id: format!("{}:{}", self.job_session, d.id),
                resource: d.resource.clone(),
                kind: kind_wire(d.kind),
                model: d.identity.model.clone(),
                manufacturer: d.identity.manufacturer.clone(),
                serial: d.identity.serial.clone(),
            })
            .collect()
    }

    pub fn selected_device_id(&self) -> Option<u64> {
        self.selected_id
    }

    pub fn overview_open(&self) -> bool {
        self.show_overview()
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning
    }

    pub fn api_select(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_select_inner(params);self.publish_ai_summary();result
    }
    fn api_select_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let overview = params
            .get("overview")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || params
                .get("kind")
                .and_then(|v| v.as_str())
                .is_some_and(|k| {
                    k.eq_ignore_ascii_case("overview") || k.eq_ignore_ascii_case("mesh")
                });
        if overview {
            self.select_overview();
            return ok(
                "ui.instrument.select",
                serde_json::json!({
                    "overview": true,
                    "device_id": self.selected_id,
                }),
            );
        }
        if let Some(kind_val) = params.get("kind") {
            if let Ok(kind) = serde_json::from_value::<InstrumentKind>(kind_val.clone()) {
                self.select_kind(kind);
            } else if let Some(s) = kind_val.as_str() {
                return err("ui.instrument.select", &format!("unknown kind '{s}'"));
            }
        }
        let id = params
            .get("device_id")
            .or_else(|| params.get("id"))
            .and_then(|v| v.as_u64());
        if let Some(id) = id {
            let Some(kind) = self.devices.iter().find(|d| d.id == id).map(|d| d.kind) else {
                return err("ui.instrument.select", "device not found");
            };
            self.select_kind(kind);
            self.selected_id = Some(id);
            return ok(
                "ui.instrument.select",
                serde_json::json!({ "device_id": id, "kind": kind, "overview": false }),
            );
        }
        if params.get("kind").is_some() {
            return ok(
                "ui.instrument.select",
                serde_json::json!({
                    "device_id": self.selected_id,
                    "kind": self.selected_kind,
                    "overview": false,
                }),
            );
        }
        err(
            "ui.instrument.select",
            "missing device_id (or pass overview=true / kind)",
        )
    }

    pub fn api_list(&self, lang: Lang, params: &serde_json::Value) -> serde_json::Value {
        let kind_filter = params
            .get("kind")
            .and_then(|v| serde_json::from_value::<InstrumentKind>(v.clone()).ok());
        self.api_inventory(lang, kind_filter, false)
    }

    pub fn api_overview(&self, lang: Lang) -> serde_json::Value {
        self.api_inventory(lang, None, true)
    }

    pub(crate) fn agent_inventory(&mut self, lang:Lang, params:&serde_json::Value, overview:bool) -> serde_json::Value {
        // Build on demand, not on idle frames; ordinary API behavior is unchanged.
        let value=if overview {self.api_overview(lang)} else {self.api_list(lang,params)};
        let key=format!("{}:{}:{}",if lang==Lang::Zh {"zh"} else {"en"},overview,params["kind"]);
        if self.published_inventory.as_ref().is_none_or(|(old_key,old)|old_key!=&key || **old!=value) {
            let shared=std::sync::Arc::new(value);
            let old=self.source_lease.clone().mutate_always(||self.published_inventory.replace((key,shared)));
            drop(old);
        }
        self.published_inventory.as_ref().map(|(_,value)|(**value).clone()).unwrap_or(serde_json::Value::Null)
    }

    fn api_inventory(
        &self,
        lang: Lang,
        kind_filter: Option<InstrumentKind>,
        twin: bool,
    ) -> serde_json::Value {
        let devices: Vec<_> = self
            .devices
            .iter()
            .filter(|d| kind_filter.map(|k| d.kind == k).unwrap_or(true))
            .map(|d| self.api_device_snapshot(lang, d, twin))
            .collect();
        let resources: Vec<_> = self
            .resources
            .iter()
            .filter(|r| kind_filter.map(|k| r.kind == Some(k)).unwrap_or(true))
            .map(|r| {
                serde_json::json!({
                    "address": r.address,
                    "transport": r.transport,
                    "kind": r.kind,
                    "identity": r.identity,
                    "probe_error": r.probe_error,
                    "connected":self.target_state(&r.address)==Some("connected"),
                    "connection_state":self.target_state(&r.address).unwrap_or(if r.probe_error.is_some(){"probe_failed"}else if self.candidate(r){"available"}else{"unknown"}),
                })
            })
            .collect();
        let live = self
            .devices
            .iter()
            .filter(|d| d.acquiring && !d.paused)
            .count();
        serde_json::json!({
            "devices": devices,
            "scanning": self.scanning,
            "resources": resources,
            "overview_open": self.show_overview(),
            "selected_id": self.selected_id,
            "sessions": self.devices.len(),
            "live": live,
            "connecting":self.admission.connecting,
            "worker_online":!self.admission.offline,
            "busy_device": self.busy_device,
            "busy_label": self.busy_label,
        })
    }

    fn api_device_snapshot(&self, lang: Lang, d: &DeviceUi, twin: bool) -> serde_json::Value {
        let (status, status_color) =
            overview_runtime_status(lang, d, self.busy_device, self.busy_label.as_str());
        let params = overview_param_lines(lang, d, &self.latest);
        let readings: Vec<_> = self
            .latest
            .iter()
            .filter(|((id, _), _)| *id == d.id)
            .map(|((_, ch), r)| {
                serde_json::json!({
                    "channel": ch,
                    "value": r.value,
                    "unit": r.unit,
                })
            })
            .collect();
        let mut obj = serde_json::json!({
            "device_id": d.id,
            "session":self.job_session,
            "demo":dispatch::is_demo(&d.resource),
            "closing":self.admission.closing.contains(&d.id),
            "reading_pending":self.measurement_pending.contains(&d.id),
            "last_sample":self.samples.last(d.id).map(|s|s.timestamp.to_rfc3339()),
            "retained_rows":self.samples.count(d.id),
            "last_error":d.last_error,
            "output_requests":d.controls.output_request.iter().take(panel_channels(d) as usize).map(|v|v.json()).collect::<Vec<_>>(),
            "input_request":d.controls.input_request.json(),
            "resource": d.resource,
            "selected_resource":self.display_address(d),
            "kind": d.kind,
            "profile": d.profile,
            "identity": d.identity,
            "capabilities": d.capabilities,
            "acquiring": d.acquiring,
            "paused": d.paused,
            "live": d.acquiring && !d.paused&&!self.admission.closing.contains(&d.id),
            "last_activity": d.last_activity,
            "status": status,
            "status_key": overview_status_key(d, self.busy_device),
            "panel_channels":panel_channels(d),
            "setpoints_are_observations":false,
            "status_color": format!(
                "#{:02X}{:02X}{:02X}",
                status_color.r(),
                status_color.g(),
                status_color.b()
            ),
            "channels": d.capabilities.channels,
            "params": params.iter().map(|(k, v)| serde_json::json!({ "key": k, "value": v })).collect::<Vec<_>>(),
            "readings": readings,
        });
        if twin {
            let face = twin_face_of(d, &self.latest, self.waveforms.get(&d.id));
            obj["name"] = serde_json::json!(if d.identity.model.trim().is_empty() {
                instrument_name(lang, d.kind).to_owned()
            } else {
                d.identity.model.clone()
            });
            obj["face"] = twin_face_json(&face);
            obj["has_photo"] = serde_json::json!(self.device_photos.contains_key(&d.id));
        }
        obj
    }

    pub fn api_scan(&mut self, _params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_scan_inner(_params);self.publish_ai_summary();result
    }
    fn api_scan_inner(&mut self, _params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        match self.try_job(Job::Scan {
            library: self.visa_library.clone(),
            timeout_ms: self.timeout_ms,
        }) {
            Ok(()) => ok("instrument.scan", serde_json::json!({ "accepted": true })),
            Err(e) => err("instrument.scan", &e.to_string()),
        }
    }

    pub fn api_connect(
        &mut self,
        params: &serde_json::Value,
        lang: Lang,
    ) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_connect_inner(params,lang);self.publish_ai_summary();result
    }
    fn api_connect_inner(&mut self, params:&serde_json::Value, lang:Lang) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let resource = match params.get("resource").and_then(|v| v.as_str()) {
            Some(r) if !r.trim().is_empty() => r.trim().to_string(),
            _ => return err("instrument.connect", "missing resource"),
        };
        let kind = params
            .get("kind")
            .and_then(|v| serde_json::from_value::<InstrumentKind>(v.clone()).ok());
        if params.get("kind").is_some_and(|v|!v.is_null())&&kind.is_none(){return err("instrument.connect","invalid kind")}
        let kind=kind.or_else(||self.resources.iter().find(|r|dispatch::key(&r.address)==dispatch::key(&resource)&&r.probe_error.is_none()).and_then(|r|r.kind));
        let id = self.next_id;
        match self.try_job(Job::Connect {
            id,
            resource: resource.clone(),
            kind,
            timeout_ms: self.timeout_ms,
            library: self.visa_library.clone(),
        }) {
            Ok(()) => {
                self.next_id+=1;
                self.status = text(lang, "正在连接…", "Connecting…").into();
                ok(
                    "instrument.connect",
                    serde_json::json!({ "accepted": true, "device_id": id, "resource": resource }),
                )
            }
            Err(e) => err("instrument.connect", &e.to_string()),
        }
    }

    pub fn api_connect_all(&mut self, lang: Lang) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_connect_all_inner(lang);self.publish_ai_summary();result
    }
    fn api_connect_all_inner(&mut self, lang: Lang) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let queued = self.queue_connect_all(lang);
        if queued.is_empty() {
            return err(
                "instrument.connect_all",
                &self.status,
            );
        }
        ok(
            "instrument.connect_all",
            serde_json::json!({ "accepted": true, "queued": queued }),
        )
    }

    pub fn api_disconnect(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_disconnect_inner(params);self.publish_ai_summary();result
    }
    fn api_disconnect_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let id = match params.get("device_id").and_then(|v| v.as_u64()) {
            Some(id) => id,
            None => return err("instrument.disconnect", "missing device_id"),
        };
        match self.try_job(Job::Disconnect(id)) {
            Ok(()) => ok(
                "instrument.disconnect",
                serde_json::json!({ "accepted": true, "device_id": id }),
            ),
            Err(e) => err("instrument.disconnect", &e.to_string()),
        }
    }

    pub(crate) fn receipt_source(&self)->(String,InstrumentReceipts){
        (self.job_session.clone(),self.completed_jobs.clone())
    }
    pub fn api_job_get(&self, params:&serde_json::Value)->crate::backend::InvokeReply {
        if params["job_session"].as_str().is_some_and(|epoch|epoch!=self.job_session) {
            return crate::backend::invoke_err("instrument.job.get","INSTRUMENT.PREVIOUS_SESSION: command outcome unknown; read device state");
        }
        let Some(id)=params["job_id"].as_u64() else {return crate::backend::invoke_err("instrument.job.get","missing job_id");};
        let mut data=self.completed_jobs.lookup(id).map(|r|serde_json::json!({"state":"completed","job_id":r.job_id,"ok":r.ok,"kind":r.kind,"device_id":r.device_id,"detail":r.detail})).unwrap_or_else(||serde_json::json!({"state":"pending_or_unknown","job_id":id}));
        data["job_session"]=serde_json::json!(self.job_session);
        crate::backend::invoke_ok("instrument.job.get",data)
    }
    pub(crate) fn agent_job_get(&self, params:&serde_json::Value)->crate::backend::InvokeReply {
        if params["job_session"].as_str().is_none_or(|epoch|epoch!=self.job_session) {
            return crate::backend::invoke_err("instrument.job.get","INSTRUMENT.PREVIOUS_SESSION: command outcome unknown; read device state");
        }
        let Some(id)=params["job_id"].as_u64() else {return crate::backend::invoke_err("instrument.job.get","missing job_id");};
        let mut data=self.published_receipts.iter().find(|r|r.job_id==id).map(|r|serde_json::json!({"state":"completed","job_id":r.job_id,"ok":r.ok,"kind":r.kind,"device_id":r.device_id,"detail":r.detail})).unwrap_or_else(||serde_json::json!({"state":"pending_or_unknown","job_id":id}));
        data["job_session"]=serde_json::json!(self.job_session);
        crate::backend::invoke_ok("instrument.job.get",data)
    }

    pub fn api_command(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_command_inner(params);self.publish_ai_summary();result
    }
    fn api_command_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let id = match params.get("device_id").and_then(|v| v.as_u64()) {
            Some(id) => id,
            None => return err("instrument.command", "missing device_id"),
        };
        let command = match params.get("command") {
            Some(c) => match parse_control_command(c) {
                Ok(cmd) => cmd,
                Err(e) => return err("instrument.command", &e),
            },
            None => return err("instrument.command", "missing command"),
        };
        let job_id = Some(self.alloc_job_id());
        match self.try_job(Job::Command {
            id,
            command,
            job_id,
        }) {
            Ok(()) => ok(
                "instrument.command",
                serde_json::json!({ "accepted": true, "device_id": id, "job_session": self.job_session, "job_id": job_id }),
            ),
            Err(e) => err("instrument.command", &e.to_string()),
        }
    }

    pub fn api_measure(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_measure_inner(params);self.publish_ai_summary();result
    }
    fn api_measure_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let id = match params.get("device_id").and_then(|v| v.as_u64()) {
            Some(id) => id,
            None => return err("instrument.measure", "missing device_id"),
        };
        match self.try_job(Job::Measure(id)) {
            Ok(()) => ok(
                "instrument.measure",
                serde_json::json!({ "accepted": true, "device_id": id }),
            ),
            Err(e) => err("instrument.measure", &e.to_string()),
        }
    }

    pub fn api_capture(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_capture_inner(params);self.publish_ai_summary();result
    }
    fn api_capture_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        self.invalidate_agent_inventory();
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let id = match params.get("device_id").and_then(|v| v.as_u64()) {
            Some(id) => id,
            None => match self.first_oscilloscope_id() {
                Some(id) => id,
                None => return err("instrument.capture", "missing device_id"),
            },
        };
        if !self.devices.iter().any(|d| d.id == id) {
            return err("instrument.capture", "device not connected");
        }
        if params.get("job_session").is_some_and(|v| v.as_str()!=Some(self.job_session.as_str())) || !self.plan_scopes().1.contains(&id) {
            return err("instrument.capture","scope unavailable or session changed");
        }
        let save_path = params
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let job_id = Some(self.alloc_job_id());
        match self.try_job(Job::Capture {
            id,
            job_id,
            save_path,
        }) {
            Ok(()) => ok(
                "instrument.capture",
                serde_json::json!({ "accepted": true, "device_id": id, "job_session": self.job_session, "job_id": job_id }),
            ),
            Err(e) => err("instrument.capture", &e.to_string()),
        }
    }

    pub fn api_waveform_source(
        &mut self,
        params: &serde_json::Value,
    ) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.start_waveform_source(params, None, None);self.publish_ai_summary();result
    }

    pub(crate) fn agent_waveform_source(&mut self, params: &serde_json::Value,
        cancel: Arc<std::sync::atomic::AtomicBool>, root: &std::path::Path, project: &str) -> crate::backend::InvokeReply {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return crate::backend::invoke_err("instrument.waveform_source", "AI.CANCELLED_BEFORE_ACQUISITION");
        }
        let destination = match secure_output::Destination::prepare(root, project) {
            Ok(destination) => destination,
            Err(error) => return crate::backend::invoke_err("instrument.waveform_source", &error),
        };
        let _update=self.source_lease.begin_update();let result=self.start_waveform_source(params, Some(cancel), Some(destination));self.publish_ai_summary();result
    }

    fn start_waveform_source(&mut self, params: &serde_json::Value,
        cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
        secure_destination: Option<secure_output::Destination>) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        if self.waveform_source_job.is_some() {
            return err("instrument.waveform_source", "A waveform source read or save is already in progress");
        }
        let id = match params
            .get("device_id")
            .or_else(|| params.get("id"))
            .and_then(|v| v.as_u64())
        {
            Some(id) => id,
            None => match self.first_oscilloscope_id() {
                Some(id) => id,
                None => return err("instrument.waveform_source", "no connected oscilloscope"),
            },
        };
        if !self.devices.iter().any(|d| d.id == id) {
            return err("instrument.waveform_source", "device not connected");
        }
        let dir = params
            .get("dir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let filename = params
            .get("filename")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let overwrite = params
            .get("overwrite")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let job_id = Some(self.alloc_job_id());
        match self.try_job(Job::WaveformSource {
            id,
            job_id,
            auto_dir: dir,
            auto_filename: filename,
            overwrite,
            cancel,
            secure_destination,
        }) {
            Ok(()) => ok(
                "instrument.waveform_source",
                serde_json::json!({
                    "accepted": true,
                    "job_session": self.job_session,
                    "job_id": job_id,
                    "device_id": id,
                }),
            ),
            Err(e) => {
                err("instrument.waveform_source", &e.to_string())
            }
        }
    }

    pub fn api_waveform(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        let _update=self.source_lease.begin_update();let result=self.api_waveform_inner(params);self.publish_ai_summary();result
    }
    fn api_waveform_inner(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let id = match params.get("device_id").and_then(|v| v.as_u64()) {
            Some(id) => id,
            None => return err("instrument.waveform", "missing device_id"),
        };
        let Some(channel)=params.get("channel").map_or(Some(1),|v|v.as_u64().and_then(|c|u8::try_from(c).ok())) else{return err("instrument.waveform","Invalid channel")};
        let Ok((requested, points)) = preview_points(params) else {
            return err("instrument.waveform", "points must be a positive integer; use instrument.waveform_source for raw data");
        };
        match self.try_job(Job::Waveform {
            id,
            channel,
            points,
        }) {
            Ok(()) => ok(
                "instrument.waveform",
                serde_json::json!({ "accepted": true, "device_id": id, "channel": channel,
                    "requested_points": requested, "points": points, "preview": true }),
            ),
            Err(e) => err("instrument.waveform", &e.to_string()),
        }
    }

    // Called once before publishing and applying an event; consumes clear barriers.
    fn current_event(&mut self,event:&Event)->bool{
        match event {
            Event::CommandDone{id,job_id:Some(job),..}|Event::Screenshot{id,job_id:Some(job),..}|Event::Error{id:Some(id),job_id:Some(job),..}|Event::WaveformSaved{id,job_id:Some(job),..}=>{
                if self.completed_jobs.lookup(*job).is_some(){return false}
                if let Some((owner,kind))=self.admission.pending.get(job){
                    if owner!=id{return false}
                    match event{
                        Event::CommandDone{..}=>*kind=="command",
                        Event::Screenshot{..}=>*kind=="capture",
                        Event::WaveformSaved{..}=>*kind=="waveform_source",
                        _=>true
                    }
                }else{self.waveform_source_job==Some(*job)}
            }
            Event::Measurements{id,resource,..}=>{
                if !self.devices.iter().any(|d|d.id==*id && d.resource==*resource){return false}
                self.measurement_pending.remove(id);
                self.invalidate_agent_inventory();
                !self.admission.discard.remove(id)
            }
            Event::Error{op:Op::Measure,id:Some(id),..}=>{
                self.invalidate_agent_inventory();
                self.measurement_pending.remove(id);
                !self.admission.discard.remove(id)&&self.devices.iter().any(|d|d.id==*id)
            }
            Event::Waveform{id,..}=>self.devices.iter().any(|d|d.id==*id)&&self.admission.previews.contains(id),
            Event::SessionOutput{id,..}=>self.devices.iter().any(|d|d.id==*id),
            Event::Progress{id,..}=>*id==self.busy_device,
            Event::WaveformSource{id,job_id,..}=>{
                if self.waveform_source_job!=*job_id||job_id.and_then(|j|self.admission.pending.get(&j)).is_some_and(|(owner,_)|*owner!=*id){return false}
                if !self.devices.iter().any(|d|d.id==*id) {
                    self.complete_job(*job_id,false,"waveform_source",Some(*id),serde_json::json!({"error":"session closed"}));
                    false
                }else{*job_id==self.waveform_source_job}
            }
            _=>true,
        }
    }
    fn handle_event(&mut self, ctx: &egui::Context, event: Event) {
        let _update=self.source_lease.begin_update();
        if self.current_event(&event){self.handle_event_inner(ctx,event);}
        self.publish_ai_summary();
    }
    fn handle_event_inner(&mut self, ctx: &egui::Context, event: Event) {
        self.invalidate_agent_inventory();
        match event {
            Event::Resources(resources) => {
                self.scanning = false;
                self.apply_discovered_resources(resources);
            }
            Event::Connected {
                id,
                resource,
                identity,
                kind,
                profile,
                capabilities,
            } => {
                if let Some(addr)=self.admission.connecting.remove(&id){self.admission.aliases.insert(id,addr);}
                self.next_id=self.next_id.max(id.saturating_add(1));
                if self.selected_kind==kind && self.admission.focus.is_none() && self.selected_id.is_none() && !self.overview_open && !self.debug_mode{
                    self.admission.editing=true;
                }
                self.status = format!("Connected: {}", identity.raw);
                self.log(format!("CONNECT {resource} — {}", identity.raw));
                self.devices.push(DeviceUi {
                    id,
                    resource: resource.clone(),
                    identity,
                    kind,
                    profile,
                    capabilities,
                    controls: {
                        let mut controls = ControlState::default();
                        if kind == InstrumentKind::WiparseDongle {
                            if let Some(spec) = dongle::parse_dongle_or_host(&resource) {
                                controls.dongle_host = spec.host;
                                controls.dongle_uart_port = spec.uart_port;
                                controls.dongle_i2c_port = spec.i2c_port;
                                controls.dongle_uart_com = spec.uart_com;
                            }
                        }
                        controls
                    },
                    acquiring: false,
                    paused: false,
                    last_activity: "LINK UP".into(),
                    last_error: None,
                });
                if self.admission.focus.as_ref().is_some_and(|(target,_,_)|*target==id){
                    let (_,requested,addr)=self.admission.focus.take().unwrap();
                    if !self.overview_open && self.selected_kind==requested && self.resource_inputs[instrument_kind_slot(requested)].trim()==addr {
                        self.select_kind(kind);
                        self.selected_id=Some(id);
                    }
                }
            }
            Event::Disconnected(id) => {
                self.agent_commands.disconnected(id);
                self.admission.aliases.remove(&id);
                self.admission.closing.remove(&id);
                self.admission.previews.remove(&id);
                self.admission.discard.remove(&id);
                if self.busy_device == Some(id)&&self.waveform_source_job.is_none(){
                    self.clear_busy();
                }
                self.devices.retain(|device| device.id != id);
                self.device_photos.remove(&id);
                self.device_photo_tried.remove(&id);
                self.measurement_pending.remove(&id);
                self.latest.retain(|(device_id, _), _| *device_id != id);
                self.waveforms.remove(&id);
                self.wave_plots.remove(&id);
                self.screenshots.remove(&id);
                self.screenshot_png.remove(&id);
                self.rtt_pending.remove(&id);
                if self.selected_id==Some(id){self.selected_id=None;self.admission.editing=true;}
                self.status = format!("Disconnected · #{id}");
                self.log(format!("DISCONNECT #{id}"));
            }
            Event::CommandDone {
                id,
                job_id,
                response,
            } => {
                if let Some(response) = response.clone() {
                    if let Some(device) = self.devices.iter_mut().find(|device| device.id == id) {
                        store_scope_measure_result(&mut device.controls, &response);
                        append_io_log(&mut device.controls.io_log, &response);
                        note_activity(&mut device.last_activity, &response);
                    }
                    self.status = response.clone();
                    self.log(format!("#{id} ◀ {response}"));
                    self.complete_job(
                        job_id,
                        true,
                        "command",
                        Some(id),
                        serde_json::json!({ "response": response }),
                    );
                } else {
                    self.status = "Command completed".into();
                    self.complete_job(
                        job_id,
                        true,
                        "command",
                        Some(id),
                        serde_json::json!({ "response": serde_json::Value::Null }),
                    );
                }
            }
            Event::SessionOutput { id, text } => {
                self.rtt_pending.remove(&id);
                if let Some(text) = text {
                    if let Some(device) = self.devices.iter_mut().find(|device| device.id == id) {
                        append_io_log(&mut device.controls.io_log, &text);
                        note_activity(&mut device.last_activity, "RTT");
                    }
                    self.log(format!("#{id} RTT {text}"));
                }
            }
            Event::Measurements {
                id,
                resource,
                readings,
            } => {
                self.measurement_pending.remove(&id);
                let target=self.admission.aliases.get(&id).unwrap_or(&resource);
                for reading in readings {
                    self.samples.push(id,Sample::value(
                        target,
                        &reading.channel,
                        reading.value,
                        &reading.unit,
                    ));
                    self.latest.insert((id, reading.channel.clone()), reading);
                }
                if let Some(device) = self.devices.iter_mut().find(|device| device.id == id) {
                    note_activity(&mut device.last_activity, "TELEMETRY");
                }
                self.status = format!("Updated {}", Local::now().format("%H:%M:%S"));
            }
            Event::Screenshot {
                id,
                job_id,
                save_path,
                width,
                height,
                rgba,
                png,
            } => {
                if self.busy_device==Some(id)&&self.waveform_source_job.is_none(){self.clear_busy();}
                let color = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                ctx.copy_image(color.clone());
                self.screenshots.insert(
                    id,
                    ctx.load_texture(format!("instrument-shot-{id}"), color, Default::default()),
                );
                self.screenshot_png.insert(id, png.clone());
                if let Some(device) = self.devices.iter_mut().find(|device| device.id == id) {
                    note_activity(&mut device.last_activity, "SCREEN CAPTURE");
                }
                self.status = "截图已显示并复制到剪贴板 / Screenshot copied to clipboard".into();
                if let Some(path) = save_path {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match std::fs::write(&path, &png) {
                        Ok(()) => {
                            self.status =
                                format!("截图已保存 / Screenshot saved: {}", path.display());
                            self.complete_job(
                                job_id,
                                true,
                                "capture",
                                Some(id),
                                serde_json::json!({
                                    "path": path.display().to_string(),
                                    "bytes": png.len(),
                                    "width": width,
                                    "height": height,
                                }),
                            );
                        }
                        Err(e) => {
                            self.status = format!("screenshot save failed: {e}");
                            self.complete_job(
                                job_id,
                                false,
                                "capture",
                                Some(id),
                                serde_json::json!({ "error": e.to_string() }),
                            );
                        }
                    }
                } else {
                    self.complete_job(
                        job_id,
                        true,
                        "capture",
                        Some(id),
                        serde_json::json!({
                            "bytes": png.len(),
                            "width": width,
                            "height": height,
                        }),
                    );
                }
            }
            Event::Waveform { id, trace, plot, original_points, .. } => {
                self.admission.previews.remove(&id);
                self.status = if original_points > trace.x.len() {
                    format!("{}: {}/{} points · 预览 / Preview", trace.channel, trace.x.len(), original_points)
                } else {
                    format!("{}: {} points", trace.channel, trace.x.len())
                };
                self.wave_plots.insert(id, plot);
                self.waveforms.insert(id, trace);
            }
            Event::WaveformSource {
                id,
                job_id,
                auto_dir,
                auto_filename,
                overwrite,
                cancel,
                secure_destination,
                bytes,
                suggested_name,
                plot,
                metrics,
                channels,
                traces,
                channel_files,
                parse_error,
            } => {
                self.admission.processing=job_id;
                self.clear_busy();
                if !self.devices.iter().any(|device| device.id == id) {
                    self.complete_job(job_id, false, "waveform_source", Some(id), serde_json::json!({ "error": "device disconnected during waveform processing" }));
                    return;
                }
                let stem = PathBuf::from(&suggested_name);
                let mut effective_ext = stem
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("isf")
                    .to_ascii_lowercase();
                // Preserve native source bytes and every parsed channel for Save As.
                if let Some(sniffed) = sniff_waveform_ext(&bytes) {
                    if sniffed != effective_ext {
                        effective_ext = sniffed.to_string();
                    }
                } else if let Some((_, _, ext)) = channel_files.first() {
                    effective_ext = ext.clone();
                }
                let vendor = self
                    .devices
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.identity.manufacturer.clone())
                    .unwrap_or_default();

                let ch_labels: Vec<String> = channels
                    .iter()
                    .map(|ch| format!("CH{ch}"))
                    .collect();
                let ch_summary = if ch_labels.is_empty() {
                    "?".into()
                } else {
                    ch_labels.join("+")
                };

                let nch = traces.len();
                let parse_ok = !traces.is_empty();
                if parse_ok {
                    let raw_n = traces[0].x.len();
                    self.status = format!(
                        "已读取 {ch_summary}（{nch} 通道, {raw_n} 点/通道, {} KB；预览仅作显示抽稀，测量/导出用全量数据）/ Read {ch_summary} ({nch} ch, {raw_n} pts/ch, {} KB; plot is display-only decimation, measure/export use full data)",
                        bytes.len() / 1024,
                        bytes.len() / 1024
                    );
                    if bytes.is_empty() && effective_ext == "csv" && channels.len() > 1 {
                        self.status = format!("{ch_summary} · {raw_n} pts · 保存时生成 CSV / CSV streamed on save");
                    }
                    // WaveAxis is Arc-backed: share CH1 samples, retain all channels only until save finishes.
                    if let Some(plot) = plot {
                        self.wave_plots.insert(id, plot);
                    }
                    self.waveforms.insert(id, traces[0].clone());
                    self.log(format!(
                        "WaveformSource OK: {ch_summary}, {} points, {} bytes → {}",
                        raw_n,
                        bytes.len(),
                        suggested_name
                    ));
                } else if let Some(ref err) = parse_error {
                    self.status = format!(
                        "已收到 {} KB 但解析失败: {err} / Got {} KB but parse failed: {err}",
                        bytes.len() / 1024,
                        bytes.len() / 1024
                    );
                    self.log(format!("WaveformSource parse error: {err}"));
                } else {
                    self.status = format!(
                        "已收到 {} KB，无波形点 / Got {} KB, no trace",
                        bytes.len() / 1024,
                        bytes.len() / 1024
                    );
                }

                let conversion_incomplete = channels.len() > 1 && parse_error.is_some() && effective_ext != "isf";
                let source_representation = if channels.len() <= 1 { "native_single" }
                    else if effective_ext == "isf" { "combined_isf" } else { "derived_csv" };
                let mut pending = PendingWaveformSave {
                    id,
                    job_id,
                    cancel,
                    secure_destination,
                    bytes,
                    effective_ext,
                    file_stem: stem
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("waveform")
                        .to_string(),
                    vendor,
                    traces,
                    channel_files,
                    conversion_incomplete,
                    source_parse_error: parse_error,
                    source_representation: source_representation.into(),
                    source_channels: channels,
                    metrics,
                };
                if let Some(destination) = pending.secure_destination.take() {
                    self.queue_waveform_save(pending, waveform_pipeline::SaveSelection::Secure { destination });
                } else if let Some(dir) = auto_dir.filter(|p| !p.as_os_str().is_empty()) {
                    self.auto_save_waveform_source(
                        pending,
                        &dir,
                        auto_filename.as_deref(),
                        overwrite,
                    );
                } else {
                    // Defer Save As so the plot/status paint first.
                    self.pending_waveform_save = Some(pending);
                    self.pending_save_delay_frames = 2;
                    ctx.request_repaint();
                }
            }
            Event::Progress { id: _, message } => {
                self.busy_label = message.clone();
                self.status = message;
                if self.busy_started.is_none() {
                    self.busy_started = Some(Instant::now());
                }
            }
            Event::ManualSaveFailed { pending, error } => {
                self.clear_busy();
                self.status = error.clone();
                self.save_recovery = Some(wave_dialog::Recovery::new(pending, &self.save_dir, error));
                ctx.request_repaint();
            }
            Event::WaveformSaved { id, job_id, result, bytes, metrics, update_save_dir, project_relative, source_parse_error, source_representation, source_channels } => {
                match result {
                    Ok(Some(saved)) => {
                        if let Some(path) = saved.first() {
                            if update_save_dir {
                                if let Some(parent) = path.parent() { self.save_dir = parent.to_path_buf(); }
                            }
                            self.status = format!("已保存波形源 / Waveform source saved: {}", path.display());
                            self.log(self.status.clone());
                        }
                        self.complete_job(job_id, true, "waveform_source", Some(id), serde_json::json!({
                            "path": saved.first().map(|p| p.display().to_string()),
                            "files": saved.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                            "project_relative": project_relative.map(|p| p.to_string_lossy().replace('\\', "/")),
                            "source_parse_error": source_parse_error,
                            "source_representation": source_representation,
                            "source_channels": source_channels,
                            "bytes": bytes, "metrics": metrics,
                        }));
                    }
                    Ok(None) => {
                        self.status = "波形已显示，另存为已取消 / Waveform shown; Save As cancelled".into();
                        self.complete_job(job_id, false, "waveform_source", Some(id), serde_json::json!({ "error": "save cancelled" }));
                    }
                    Err(error) => {
                        self.status = error.clone();
                        self.complete_job(job_id, false, "waveform_source", Some(id), serde_json::json!({ "error": error }));
                    }
                }
            }
            Event::Error {op,id,job_id,message}=>{
                let pending=job_id.and_then(|j|self.admission.pending.get(&j).copied());
                if pending.is_some_and(|(owner,_)|Some(owner)!=id){return}
                if pending.is_some_and(|(_,kind)|kind=="capture")&&self.busy_device==id{self.clear_busy();}
                if op==Op::Scan{self.scanning=false;}
                if let Some(id)=id{
                    match op{
                        Op::Connect=>{self.admission.connecting.remove(&id);if self.admission.focus.as_ref().is_some_and(|f|f.0==id){self.admission.focus=None;}}
                        Op::Poll=>{self.rtt_pending.remove(&id);}
                        Op::Preview=>{self.admission.previews.remove(&id);}
                        _=>{}
                    }
                    if let Some(d)=self.devices.iter_mut().find(|d|d.id==id){
                        d.last_error=Some(message.clone());
                        if op==Op::Measure{self.samples.push(id,Sample::error(self.admission.aliases.get(&id).unwrap_or(&d.resource),&message));}
                    }
                }
                self.complete_job(job_id,false,"error",id,serde_json::json!({"error":message,"operation":pending.map(|p|p.1),"physical_verified":false,"outcome":"unknown","retry":false}));
                self.status = message.clone();
                self.log(if let Some(id) = id {
                    format!("#{id} ERROR {message}")
                } else {
                    format!("ERROR {message}")
                });
            }
        }
    }

    pub fn live_active(&self) -> bool {
        self.devices
            .iter()
            .any(|device| device.acquiring && !device.paused)
    }

    fn display_address<'a>(&'a self,d:&'a DeviceUi)->&'a str{
        self.admission.aliases.get(&d.id).map(String::as_str).unwrap_or(&d.resource)
    }
    fn reading_caption(&self,id:u64,lang:Lang)->&'static str{
        if self.devices.iter().any(|d|d.id==id&&dispatch::is_demo(&d.resource)){text(lang,"模拟读数","Simulated readings")}
        else{text(lang,"实测读数","Measured readings")}
    }
    fn display_status(&self,lang:Lang)->String{
        if lang==Lang::Zh{
            for (en,zh) in [("Updated ","已更新 "),("Connected: ","已连接 · "),("Command completed","指令已返回"),("Disconnected","已断开")]{
                if let Some(rest)=self.status.strip_prefix(en){return format!("{zh}{rest}")}
            }
            if self.status.contains(" resource(s)"){
                let failed=self.resources.iter().filter(|r|r.probe_error.is_some()).count();
                let known=self.resources.iter().filter(|r|r.probe_error.is_none()&&r.kind.is_some_and(|k|k!=InstrumentKind::Generic)).count();
                return format!("发现 {} 台 · 已识别 {known} 台 · 探测失败 {failed} 台",self.resources.len())
            }
        }
        self.status.clone()
    }
    pub fn status_text(&self) -> &str {
        &self.status
    }

    /// Session status only. Waveform samples, screenshots and library paths stay local.
    pub(crate) fn ai_summary(&self) -> serde_json::Value {
        let clip = |text: &str, limit: usize| text.chars().take(limit).collect::<String>();
        let sessions: Vec<_> = self
            .devices
            .iter()
            .take(8)
            .map(|device| {
                serde_json::json!({
                    "device_id":device.id,"demo":dispatch::is_demo(&device.resource),"kind": kind_wire(device.kind),
                    "manufacturer": clip(&device.identity.manufacturer, 80),
                    "model": clip(&device.identity.model, 80),
                    "resource": clip(&device.resource, 80),
                    "acquiring": device.acquiring,
                    "paused": device.paused,
                    "last_error": device.last_error.as_ref().map(|error| clip(error, 160)),
                })
            })
            .collect();
        let recent_log: Vec<String> = self
            .logs
            .iter()
            .rev()
            .take(8)
            .map(|line| clip(line, 160))
            .collect();
        serde_json::json!({
            "status": clip(&self.status, 240),
            "selected_kind": kind_wire(self.selected_kind),
            "session_count": self.devices.len(),
            "scanning": self.scanning,
            "sessions": sessions,
            "recent_log": recent_log,
        })
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let update=ui.input(|input| !input.events.is_empty()).then(||self.source_lease.begin_update());
        self.ui_inner(ui,lang,tokens);
        if update.is_some() {self.publish_ai_summary();}
        drop(update);
    }
    fn ui_inner(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        // `pump` is called once from the app update loop while this tab is active.
        if ui.input(|input| !input.events.is_empty()) { self.invalidate_agent_inventory(); }
        let (full, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        if !full.is_positive() {
            return;
        }
        let gap = 4.0;
        let width = theme::resizable_sidebar_width(
            ui,
            "instrument_control",
            full,
            theme::SIDEBAR_W,
            theme::SIDEBAR_MIN_W,
            320.0,
            gap,
            tokens,
        );
        let side = egui::Rect::from_min_size(full.min, egui::vec2(width, full.height()));
        let main = egui::Rect::from_min_max(
            egui::pos2((side.right() + gap).min(full.right()), full.top()),
            full.max,
        );
        theme::scope_in_allocated_rect(
            ui,
            egui::UiBuilder::new()
                .max_rect(side)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| self.device_rack(ui, lang, tokens),
        );
        theme::scope_in_allocated_rect(
            ui,
            egui::UiBuilder::new()
                .max_rect(main)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| self.workspace(ui, lang, tokens),
        );
    }

    fn select_kind(&mut self, kind: InstrumentKind) {
        self.admission.editing=false;self.admission.focus=None;
        self.invalidate_agent_inventory();
        self.overview_open = false;
        let kind_changed = self.selected_kind != kind;
        self.selected_kind = kind;
        self.selected_id = self
            .selected_id
            .filter(|id| {
                self.devices
                    .iter()
                    .any(|device| device.id == *id && device.kind == kind)
            })
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|device| device.kind == kind)
                    .map(|device| device.id)
            });
        // Defer waveform/image for a couple frames so card clicks stay responsive.
        if kind_changed {
            self.scope_heavy_defer_frames = if kind == InstrumentKind::Oscilloscope {
                2
            } else {
                0
            };
        }
    }

    fn select_overview(&mut self) {
        self.admission.editing=false;self.admission.focus=None;
        self.invalidate_agent_inventory();
        self.overview_open = true;
        self.selected_id = None;
    }

    fn apply_discovered_resources(&mut self, resources: Vec<ResourceInfo>) {
        self.invalidate_agent_inventory();
        // A scan replaces the discovery list, never the user's address drafts.
        let mut unique=HashMap::<String,ResourceInfo>::new();
        for r in resources.into_iter().filter(|r|!r.address.trim().is_empty()){
            let k=dispatch::key(&r.address);
            if let Some(old)=unique.get_mut(&k){
                if old.kind!=r.kind || old.identity.as_ref().map(|x|&x.serial)!=r.identity.as_ref().map(|x|&x.serial){
                    old.kind=None;old.identity=None;old.probe_error=Some("身份冲突 / Conflicting identities".into());
                }
            }else{unique.insert(k,r);}
        }
        self.resources=unique.into_values().collect();
        self.resources.sort_by(|a, b| {
            kind_sort_key(a.kind)
                .cmp(&kind_sort_key(b.kind))
                .then_with(|| a.address.cmp(&b.address))
        });

        let identified = self
            .resources
            .iter()
            .filter(|item| item.probe_error.is_none()&&item.kind.is_some_and(|k|k!=InstrumentKind::Generic))
            .count();
        let failed = self
            .resources
            .iter()
            .filter(|item| item.probe_error.is_some())
            .count();
        self.status = if identified > 0 {
            format!(
                "{} resource(s), {} identified, {} probe failed",
                self.resources.len(),
                identified,
                failed
            )
        } else {
            format!(
                "{} resource(s) — select address in card, then Connect",
                self.resources.len()
            )
        };
        self.log(format!(
            "SCAN {} resource(s); select an explicit resource",
            self.resources.len()
        ));
    }

    fn resolve_card_resource(&self, kind: InstrumentKind) -> Option<String> {
        let slot = instrument_kind_slot(kind);
        let typed = self.resource_inputs[slot].trim();
        if !typed.is_empty() {
            return Some(typed.to_owned());
        }
        None
    }

    fn begin_connect(&mut self, kind: InstrumentKind, lang: Lang) {
        self.invalidate_agent_inventory();
        let Some(resource) = self.resolve_card_resource(kind) else {
            self.status = text(
                lang,
                "无可用资源，请先扫描或手动输入地址",
                "No resource available. Scan or enter an address first.",
            )
            .into();
            return;
        };
        self.begin_connect_address(kind, resource, lang, true);
    }

    fn begin_connect_address(
        &mut self,
        kind: InstrumentKind,
        resource: String,
        lang: Lang,
        select: bool,
    ) -> Option<u64> {
        let resource=resource.trim().to_owned();
        let id=self.next_id;
        if kind!=InstrumentKind::Generic&&self.resources.iter().any(|r|dispatch::key(&r.address)==dispatch::key(&resource)&&r.kind.is_some_and(|k|k!=kind&&k!=InstrumentKind::Generic)) {
            self.reject("设备类型不符 / Resource type mismatch");return None
        }
        let job=self.connect_job(id,resource.clone(),Some(kind));
        self.try_job(job).ok()?;
        self.next_id+=1;
        if select&&!self.overview_open{
            self.resource_inputs[instrument_kind_slot(kind)]=resource.clone();
            self.admission.editing=true;self.admission.focus=Some((id,kind,resource));
        }
        self.status=text(lang,"正在连接…","Connecting…").into();Some(id)
    }

    fn queue_connect_all(&mut self,lang:Lang)->Vec<serde_json::Value>{
        let mut queued=Vec::new();
        let mut jobs=Vec::new();
        for r in self.resources.iter().filter(|r|self.candidate(r)){
            let id=self.next_id+jobs.len() as u64;
            let kind=r.kind;
            jobs.push(self.connect_job(id,r.address.trim().into(),kind));
            queued.push(serde_json::json!({"device_id":id,"resource":r.address,"kind":r.kind}));
        }
        if jobs.is_empty(){self.status=text(lang,"没有已识别的新设备","No identified new devices").into();return vec![]}
        if self.try_job(Job::Group(jobs)).is_err(){return vec![]}
        self.next_id+=queued.len() as u64;
        self.status=format!("{} {}",text(lang,"正在连接","Connecting"),queued.len());
        queued
    }
    fn begin_connect_demo(&mut self,kind:InstrumentKind,lang:Lang){
        let id=self.next_id;
        if self.try_job(Job::ConnectDemo{id,kind}).is_ok(){
            self.next_id+=1;
            self.status=text(lang,"正在打开模拟连接…","Opening demo connection…").into();
        }
    }

    fn active_device_index(&self) -> Option<usize> {
        if self.admission.editing&&self.selected_id.is_none(){return None;}
        if let Some(id) = self.selected_id {
            if let Some(index) = self
                .devices
                .iter()
                .position(|device| device.id == id && device.kind == self.selected_kind)
            {
                return Some(index);
            }
        }
        self.devices
            .iter()
            .position(|device| device.kind == self.selected_kind)
    }

    fn discovered_resources_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        Frame::NONE
            .fill(tokens.surface_bg)
            .stroke(Stroke::new(1.0_f32, tokens.divider))
            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
            .inner_margin(Margin::symmetric(6, 6))
            .show(ui, |ui| {
                ui.set_width(CARD_PANEL_WIDTH);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(text(lang, "已发现资源", "Discovered"))
                            .strong()
                            .size(12.5),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{}", self.resources.len()))
                                .small()
                                .color(tokens.text_muted),
                        );
                        let pending = self
                            .resources
                            .iter()
                            .filter(|r| {
                                !r.address.trim().is_empty()
                                    && !self.devices.iter().any(|d| d.resource == r.address)
                            })
                            .count();
                        if ui
                            .add_enabled(
                                pending > 0,
                                egui::Button::new(text(lang, "连接全部", "Connect all")),
                            )
                            .clicked()
                        {
                            let _ = self.queue_connect_all(lang);
                        }
                    });
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt("discovered-resources")
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(CARD_PANEL_WIDTH - 8.0);
                        let mut fill_action: Option<(InstrumentKind, String)> = None;
                        let mut connect_action: Option<(InstrumentKind, String)> = None;
                        for i in 0..self.resources.len() {
                            if i > 0 {
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                            }
                            let resource = &self.resources[i];
                            let target = resource.kind.unwrap_or(self.selected_kind);
                            let kind_label = resource
                                .kind
                                .map(|kind| instrument_name(lang, kind))
                                .unwrap_or(text(lang, "未识别", "Unknown"));
                            let model = resource
                                .identity
                                .as_ref()
                                .map(|id| id.model.as_str())
                                .unwrap_or("");
                            ui.label(
                                RichText::new(kind_label)
                                    .small()
                                    .strong()
                                    .color(tokens.accent),
                            );
                            ui.label(
                                RichText::new(short_resource(&resource.address))
                                    .small()
                                    .monospace(),
                            );
                            if !model.is_empty() {
                                ui.label(RichText::new(model).small().color(tokens.text_muted));
                            }
                            if let Some(error) = &resource.probe_error {
                                ui.label(
                                    RichText::new(error)
                                        .small()
                                        .color(tokens.warning),
                                );
                            }
                            ui.add_space(3.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .add_sized(
                                        [ui.available_width() * 0.48, 22.0],
                                        egui::Button::new(text(lang, "填入", "Fill")),
                                    )
                                    .clicked()
                                {
                                    fill_action = Some((target, resource.address.clone()));
                                }
                                if ui
                                    .add_sized(
                                        [ui.available_width(), 22.0],
                                        egui::Button::new(RichText::new(text(lang, "连接", "Connect")).color(tokens.accent_text))
                                            .fill(tokens.accent_fill),
                                    )
                                    .clicked()
                                {
                                    connect_action = Some((target, resource.address.clone()));
                                }
                            });
                        }
                        if let Some((target, address)) = fill_action {
                            let slot = instrument_kind_slot(target);
                            self.resource_inputs[slot] = address;
                            self.select_kind(target);
                        }
                        if let Some((target, address)) = connect_action {
                            self.begin_connect_address(target, address, lang, false);
                        }
                    });
            });
    }

    fn device_rack(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        self.apple_sidebar(ui, lang, tokens);
    }

    fn workspace(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        if self.show_overview() {
            self.fleet_overview(ui, lang, tokens);
            return;
        }
        let Some(index) = self.active_device_index() else {
            self.connection_page(ui, lang, tokens);
            return;
        };
        self.selected_id = Some(self.devices[index].id);
        self.detail_header(ui, lang, tokens, index);
        let d=&self.devices[index];
        if matches!(d.kind,InstrumentKind::Oscilloscope|InstrumentKind::DcSource) {
            if d.capabilities.channels==0{ui.label(text(lang,"设备未声明通道，请核对型号","No channels advertised. Check model."));}
            if d.capabilities.channels>panel_channels(d){ui.label(format!("{} 1–{} / {}",text(lang,"面板通道","Panel channels"),panel_channels(d),d.capabilities.channels));}
        }
        self.industrial_workspace(ui, lang, tokens, index);
    }

    #[allow(dead_code)] // Keep the former front-panel renderer available for older audit integrations.
    fn overview_workspace(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        ui.ctx().request_repaint_after(Duration::from_millis(80));
        let t = ui.input(|i| i.time) as f32;
        let connected = self.devices.len();
        let live = self
            .devices
            .iter()
            .filter(|d| d.acquiring && !d.paused)
            .count();
        let busy = self.busy_device.is_some();
        let hud = hud_tokens(tokens);

        let avail = ui.available_size();
        let (rect, _resp) = ui.allocate_exact_size(avail, egui::Sense::hover());
        let painter = ui.painter_at(rect);
        paint_hud_backdrop(&painter, rect, &hud, t);

        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink(12.0))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(rect);

        child.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(text(lang, "设备控制总览", "DIGITAL TWIN"))
                    .strong()
                    .size(18.0)
                    .color(hud.cyan),
            );
            ui.label(
                RichText::new("  /  LAB BENCH")
                    .small()
                    .monospace()
                    .color(hud.dim),
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(Local::now().format("%H:%M:%S").to_string())
                        .monospace()
                        .color(hud.cyan),
                );
                hud_chip(
                    ui,
                    &hud,
                    format!("{connected} {}", text(lang, "会话", "SESSIONS")),
                    hud.cyan,
                );
                if live > 0 {
                    hud_chip(ui, &hud, format!("{live} LIVE"), hud.ok);
                }
                if busy {
                    hud_chip(ui, &hud, "BUSY", hud.warn);
                }
            });
        });
        child.add_space(8.0);
        paint_control_pipeline(&mut child, lang, &hud, t, connected, live, self.scanning);
        child.add_space(10.0);
        child.label(
            RichText::new(text(
                lang,
                "数字孪生工位：面板按真实通道/功能绘制，LCD 同步实测。点击设备进入控制台。实物图可放 device_photos/{序列号或型号}.png",
                "Digital twin bench — front panels follow real channels and live LCD readouts. Click a unit for its console. Photos: device_photos/{serial|model}.png",
            ))
            .small()
            .color(hud.dim),
        );
        child.add_space(6.0);

        let ids: Vec<u64> = self.devices.iter().map(|d| d.id).collect();
        for id in &ids {
            self.ensure_device_photo(*id, child.ctx());
        }

        let snaps: Vec<TwinSnap> = self
            .devices
            .iter()
            .map(|device| {
                let (status, status_color) = overview_runtime_status(
                    lang,
                    device,
                    self.busy_device,
                    self.busy_label.as_str(),
                );
                TwinSnap {
                    id: device.id,
                    kind: device.kind,
                    name: if device.identity.model.trim().is_empty() {
                        instrument_name(lang, device.kind).to_owned()
                    } else {
                        device.identity.model.clone()
                    },
                    manufacturer: device.identity.manufacturer.clone(),
                    serial: if device.identity.serial.trim().is_empty() {
                        short_resource(&device.resource)
                    } else {
                        format!("SN {}", device.identity.serial)
                    },
                    resource: short_resource(&device.resource),
                    status,
                    status_color,
                    params: overview_param_lines(lang, device, &self.latest),
                    activity: device.last_activity.clone(),
                    live: device.acquiring && !device.paused,
                    photo: self.device_photos.get(&device.id).cloned(),
                    face: twin_face_of(device, &self.latest, self.waveforms.get(&device.id)),
                }
            })
            .collect();

        let remain = child.available_size();
        // The orbit view requires space for full-size front panels. In smaller
        // workspaces a scrolling grid keeps every device readable and selectable.
        if remain.x < 900.0 || remain.y < 420.0 {
            let mut picked = None;
            egui::ScrollArea::vertical()
                .id_salt("compact-instrument-overview")
                .auto_shrink([false, false])
                .show(&mut child, |ui| {
                    let columns = ((ui.available_width() / 300.0).floor() as usize).max(1);
                    let gap = ui.spacing().item_spacing.x;
                    let tile_w = ((ui.available_width() - gap * (columns - 1) as f32)
                        / columns as f32)
                        .max(1.0);
                    for row in self.devices.chunks(columns) {
                        ui.horizontal_top(|ui| {
                            for device in row {
                                let opened = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(tile_w, 230.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_max_width(tile_w);
                                            overview_device_tile(
                                                ui,
                                                lang,
                                                tokens,
                                                &hud,
                                                t,
                                                tile_w,
                                                230.0,
                                                device,
                                                self.busy_device,
                                                &self.busy_label,
                                                &self.latest,
                                                self.device_photos.get(&device.id),
                                            )
                                        },
                                    )
                                    .inner;
                                if opened {
                                    picked = Some((device.kind, device.id));
                                }
                            }
                        });
                    }
                });
            if let Some((kind, id)) = picked {
                self.select_kind(kind);
                self.selected_id = Some(id);
            }
            return;
        }
        let (scene, _) =
            child.allocate_exact_size(remain.max(egui::vec2(120.0, 180.0)), egui::Sense::hover());
        if let Some(id) =
            paint_digital_twin_lab(&child, scene, lang, tokens, &hud, t, &snaps, self.scanning)
        {
            if let Some(device) = self.devices.iter().find(|d| d.id == id) {
                let kind = device.kind;
                self.select_kind(kind);
                self.selected_id = Some(id);
            }
        }
    }

    fn ensure_device_photo(&mut self, id: u64, ctx: &egui::Context) {
        if self.device_photos.contains_key(&id) || self.device_photo_tried.contains(&id) {
            return;
        }
        self.device_photo_tried.insert(id);
        let Some(device) = self.devices.iter().find(|d| d.id == id) else {
            return;
        };
        let dir = self.save_dir.join("device_photos");
        let serial = sanitize_photo_stem(&device.identity.serial);
        let model = sanitize_photo_stem(&device.identity.model);
        let candidates = [
            dir.join(format!("{serial}.png")),
            dir.join(format!("{model}.png")),
            dir.join(format!("{serial}.jpg")),
            dir.join(format!("{model}.jpg")),
        ];
        for path in candidates {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .trim();
            if stem.is_empty() {
                continue;
            }
            if path.is_file() {
                if let Ok(bytes) = std::fs::read(&path) {
                    if let Ok(image) = image::load_from_memory(&bytes) {
                        let rgba = image.into_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let color = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        let tex = ctx.load_texture(
                            format!("overview-photo-{id}"),
                            color,
                            Default::default(),
                        );
                        self.device_photos.insert(id, tex);
                        return;
                    }
                }
            }
        }
    }

    fn dispatch_scope_commands(&mut self, id: u64, commands: Vec<ControlCommand>) {
        if commands.is_empty(){return}
        let job_id=self.alloc_job_id();
        let job=if commands.len()==1{Job::Command{id,command:commands[0].clone(),job_id:Some(job_id)}}
            else{Job::Batch{id,commands:commands.clone(),job_id}};
        match self.try_job(job){
            Ok(())=>{for c in &commands{self.log_command(id,c);}self.status=format!("#{id} · 排队中 / Queued · {job_id}");}
            Err(e)=>if let Some(d)=self.devices.iter_mut().find(|d|d.id==id){d.last_error=Some(e);}
        }
    }

    fn scope_screenshot_ui(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        id: u64,
        index: usize,
        defer_heavy: bool,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let can_shot = self.devices[index].capabilities.screenshot;
            if !can_shot{ui.label(text(lang,"不支持截图","Screenshot unavailable"));}
            if !self.devices[index].capabilities.waveform{ui.label(text(lang,"不支持波形","Waveform unavailable"));}
            let has_png = self.screenshot_png.contains_key(&id);
            let busy = self.busy_device.is_some() || self.waveform_source_job.is_some();
            if ui
                .add_enabled(
                    can_shot && !busy,
                    egui::Button::new(RichText::new(text(lang, "屏幕截图", "Screenshot")).color(tokens.accent_text))
                        .fill(tokens.accent_fill)
                        .min_size(SCOPE_BTN_WIDE),
                )
                .clicked()
            {
                let job_id=Some(self.alloc_job_id());
                let _=self.try_job(Job::Capture{id,job_id,save_path:None});
            }
            let can_wave_src=self.devices[index].capabilities.waveform && !self.admission.pipeline_down;
            let vendor = self.devices[index].identity.manufacturer.as_str();
            let wave_tip = scope_waveform_source_tip(lang, vendor);
            if ui
                .add_enabled(
                    can_wave_src && !busy && self.waveform_source_job.is_none(),
                    egui::Button::new(text(lang, "读取波形源文件", "Read Wave Source"))
                        .min_size(egui::vec2(128.0, 28.0)),
                )
                .on_hover_text(wave_tip)
                .clicked()
            {
                let job_id = Some(self.alloc_job_id());
                if let Err(error) = self.try_job(Job::WaveformSource {
                    id,
                    job_id,
                    auto_dir: None,
                    auto_filename: None,
                    overwrite: false,
                    cancel: None,
                    secure_destination: None,
                }) {
                    self.complete_job(job_id, false, "waveform_source", Some(id), serde_json::json!({ "error": error.to_string() }));
                }
            }
            if ui
                .add_enabled(
                    has_png,
                    egui::Button::new(text(lang, "另存为…", "Save As…")).min_size(SCOPE_BTN),
                )
                .on_hover_text(text(
                    lang,
                    "将截图预览另存为 PNG",
                    "Save screenshot preview as PNG",
                ))
                .clicked()
            {
                let default = self.save_dir.join(format!(
                    "scope_{}.png",
                    Local::now().format("%Y%m%d_%H%M%S")
                ));
                if let Some(path) = rfd::FileDialog::new()
                    .set_directory(&self.save_dir)
                    .set_file_name(default.file_name().unwrap_or_default().to_string_lossy())
                    .add_filter("PNG", &["png"])
                    .save_file()
                {
                    if let Some(png) = self.screenshot_png.get(&id) {
                        match std::fs::write(&path, png) {
                            Ok(()) => {
                                self.status = format!(
                                    "{} {}",
                                    text(lang, "已保存", "Saved"),
                                    path.display()
                                );
                            }
                            Err(error) => self.status = error.to_string(),
                        }
                    }
                }
            }

        });
        ui.add_space(6.0);
        let preview_h = ui.available_height().max(80.0);
        if defer_heavy {
            media_slot_empty(ui, preview_h, tokens);
        } else if let Some(texture) = self.screenshots.get(&id) {
            paint_screenshot(ui, texture, preview_h, tokens);
        } else {
            placeholder_panel(
                ui,
                preview_h,
                text(
                    lang,
                    "点击「屏幕截图」抓取仪器画面",
                    "Click Screenshot for the scope display",
                ),
                tokens.plot_fg,
                tokens,
            );
        }
    }

    fn scope_waveform_data_ui(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        id: u64,
        index: usize,
        defer_heavy: bool,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(text(lang, "通道", "CH")).strong());
            let max_ch = self.devices[index].capabilities.channels.max(1);
            let selected = format!("CH{}", self.devices[index].controls.scope_channel);
            egui::ComboBox::from_id_salt(("scope-wave-ch", id))
                .selected_text(selected)
                .width(72.0)
                .show_ui(ui, |ui| {
                    for n in 1..=max_ch {
                        ui.selectable_value(
                            &mut self.devices[index].controls.scope_channel,
                            n,
                            format!("CH{n}"),
                        );
                    }
                });
            if ui
                .add_sized(
                    SCOPE_BTN,
                    egui::Button::new(RichText::new(text(lang, "读取屏幕", "Read Screen")).color(tokens.accent_text)).fill(tokens.accent_fill),
                )
                .on_hover_text(text(
                    lang,
                    "通过 VISA 读取屏幕完整波形（全部显示点，无抽样）",
                    "Read full on-screen waveform via VISA (all displayed points)",
                ))
                .clicked()
            {
                let channel = self.devices[index].controls.scope_channel;
                self.status = text(lang, "正在读取屏幕波形…", "Reading on-screen waveform…").into();
                if let Err(e) = self.try_job(Job::Waveform { id, channel, points: 0 }) {
                    self.status = e.to_string();
                }
            }
            let preview_only = self.wave_plots.get(&id).is_some_and(|p| p.original_points > p.stats.count);
            let has_trace = self.waveforms.contains_key(&id) && !preview_only;
            if ui
                .add_enabled(
                    has_trace,
                    egui::Button::new(text(lang, "导出…", "Export…")).min_size(SCOPE_BTN_WIDE),
                )
                .on_disabled_hover_text(text(lang, "请先读取完整波形，再导出", "Read the full trace before exporting"))
                .clicked()
            {
                if let Some(trace) = self.waveforms.get(&id) {
                    let vendor = self.devices[index].identity.manufacturer.as_str();
                    let default_ext = if manufacturer_is(vendor, "TEKTRONIX") {
                        "isf"
                    } else {
                        "csv"
                    };
                    let default = self.save_dir.join(format!(
                        "waveform_{}_{}.{default_ext}",
                        trace.channel.replace(['/', '\\', ':'], "_"),
                        Local::now().format("%Y%m%d_%H%M%S"),
                    ));
                    let choice = wave_dialog::choose(
                        vendor,
                        &self.save_dir,
                        default
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .as_ref(),
                        default_ext,
                    );
                    if let Ok(Some(path)) = choice {
                        match save_waveform_file(&path, None, None, Some(trace)) {
                            Ok(()) => {
                                self.status = format!(
                                    "{} {}",
                                    text(lang, "波形已导出", "Waveform exported"),
                                    path.display()
                                );
                            }
                            Err(error) => self.status = error.to_string(),
                        }
                    } else if let Err(error) = choice {
                        self.status = error;
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(text(lang, "CURVe 采样", "CURVe samples"))
                        .small()
                        .color(tokens.text_muted),
                );
            });
        });

        if let (Some(plot), Some(trace)) = (self.wave_plots.get(&id), self.waveforms.get(&id)) {
            let stats = plot.stats;
            ui.add_space(4.0);
            // Prefer a short CHx label; Tek WFID strings are long ("Ch1, AC coupling…").
            let label = short_wave_channel_label(&trace.channel);
            let stats_line = if plot.original_points > stats.count {
                format!("{label} · {} {}/{} · {}",
                    text(lang, "抽稀预览", "Preview"), stats.count, plot.original_points,
                    text(lang, "导出前请读取完整波形", "Read full trace to export"))
            } else { format!(
                "{label}  points={}  Δt={}{}  min={:.4}{}  max={:.4}{}  pp={:.4}{}",
                stats.count,
                format_scope_dt(stats.dt),
                trace.x_unit,
                stats.min,
                trace.y_unit,
                stats.max,
                trace.y_unit,
                stats.pp,
                trace.y_unit,
            ) };
            ui.add(
                egui::Label::new(
                    RichText::new(stats_line)
                        .small()
                        .monospace()
                        .color(tokens.text_muted),
                )
                .truncate(),
            );
            if trace.channel.len() > label.len() + 2 {
                ui.add(
                    egui::Label::new(
                        RichText::new(&trace.channel)
                            .small()
                            .color(tokens.text_muted),
                    )
                    .truncate(),
                );
            }
        }

        ui.add_space(6.0);
        let preview_h = ui.available_height().max(80.0);
        if defer_heavy {
            media_slot_empty(ui, preview_h, tokens);
        } else if let Some(cached) = self.wave_plots.get(&id) {
            paint_waveform(
                ui,
                &cached.columns,
                cached.bounds,
                preview_h,
                tokens.accent,
                tokens,
            );
        } else {
            placeholder_panel(
                ui,
                preview_h,
                text(
                    lang,
                    "读取后可看曲线、统计并导出 CSV",
                    "Read to plot, stats, and export CSV",
                ),
                tokens.plot_fg,
                tokens,
            );
        }
    }

    fn console_ui_compact(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        tokens: &Tokens,
        id: u64,
        index: usize,
    ) {
        let panel_w = ui.available_width().max(1.0);
        ui.set_max_width(panel_w);

        let command = &mut self.devices[index].controls.console;
        let mut to_send = None;
        ui.horizontal(|ui| {
            ui.set_max_width(panel_w);
            ui.spacing_mut().item_spacing.x = 8.0;
            let send_w = 96.0;
            let gap = ui.spacing().item_spacing.x;
            let edit_w = (ui.available_width() - send_w - gap).max(40.0);
            let response = ui.add_sized([edit_w, 32.0],
                egui::TextEdit::singleline(command)
                    .desired_width(edit_w).min_size(egui::vec2(0.0, 32.0))
                    .hint_text("*IDN?"),
            );
            let send = ui
                .add_sized([send_w, 32.0], egui::Button::new(text(lang, "发送", "Send")))
                .clicked()
                || (response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)));
            if send && !command.trim().is_empty() {
                let value = command.trim().to_owned();
                to_send = Some(if value.ends_with('?') {
                    ControlCommand::RawQuery(value)
                } else {
                    ControlCommand::RawWrite(value)
                });
            }
        });
        if let Some(scpi) = to_send {
            self.dispatch_scope_commands(id,vec![scpi]);
        }
        ui.add_space(6.0);

        // Exact leftover viewport so ScrollArea cannot grow the card past its cell.
        let log_h = ui.available_height().max(1.0);
        let log_w = ui.available_width().min(panel_w).max(1.0);
        let (log_rect, _) = ui.allocate_exact_size(egui::vec2(log_w, log_h), egui::Sense::hover());
        crate::theme::scope_in_allocated_rect(
            ui,
            egui::UiBuilder::new()
                .max_rect(log_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.set_clip_rect(log_rect.intersect(ui.clip_rect()));
                ui.set_min_size(log_rect.size());
                ui.set_max_size(log_rect.size());
                egui::ScrollArea::vertical()
                    .id_salt(("scope-scpi-log", id))
                    .max_height(log_rect.height())
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.set_max_width(log_rect.width());
                        let marker = format!(" #{id} ");
                        let lines: Vec<_> = self
                            .logs
                            .iter()
                            .rev()
                            .filter(|line| line.contains(&marker))
                            .take(80)
                            .collect();
                        if lines.is_empty() {
                            ui.label(
                                RichText::new(text(
                                    lang,
                                    "SCPI 收发日志显示在此",
                                    "SCPI traffic appears here",
                                ))
                                .small()
                                .color(tokens.text_muted),
                            );
                        } else {
                            for line in lines.into_iter().rev() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(line)
                                            .monospace()
                                            .small()
                                            .color(tokens.text_muted),
                                    )
                                    .truncate(),
                                );
                            }
                        }
                    });
            },
        );
    }

    fn device_io_log_ui(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, index: usize) {
        if ui.button(text(lang, "清空记录", "Clear log")).clicked() {
            self.devices[index].controls.io_log.clear();
        }
        let log = self.devices[index].controls.io_log.clone();
        egui::ScrollArea::vertical()
            .id_salt(("device-io-log", self.devices[index].id))
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if log.is_empty() {
                    ui.label(
                        RichText::new("—")
                            .monospace()
                            .small()
                            .color(tokens.text_muted),
                    );
                } else {
                    ui.label(
                        RichText::new(&log)
                            .monospace()
                            .small()
                            .color(tokens.text_muted),
                    );
                }
            });
    }

    fn acquisition_ui(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        _tokens: &Tokens,
        id: u64,
        index: usize,
    ) {
        self.acquisition_ui_with_readings(ui, lang, _tokens, id, index, true);
    }

    fn acquisition_ui_with_readings(
        &mut self, ui: &mut egui::Ui, lang: Lang, _tokens: &Tokens,
        id: u64, index: usize, show_readings: bool,
    ) {
        self.acquisition_ui_sized(ui, lang, _tokens, id, index, show_readings, false);
    }

    fn acquisition_ui_sized(
        &mut self, ui: &mut egui::Ui, lang: Lang, _tokens: &Tokens,
        id: u64, index: usize, show_readings: bool, fill_height: bool,
    ) {
        let resource = self.display_address(&self.devices[index]).to_owned();
        fn command_button(ui: &mut egui::Ui, t: &Tokens, label: &str, primary: bool, enabled: bool) -> egui::Response {
            let button = egui::Button::new(RichText::new(label).color(if primary { t.accent_text } else { t.text_primary }))
                .fill(if primary { t.accent_fill } else { t.button_bg }).stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(theme::RADIUS_CTRL)).wrap();
            ui.add_enabled(enabled, |ui: &mut egui::Ui| ui.add_sized([104.0, 32.0], button))
        }
        ui.horizontal(|ui| {
            ui.label(text(lang, "采样周期", "Sample interval"));
            ui.add_sized([112.0, 28.0], egui::DragValue::new(&mut self.sample_interval_ms).range(100..=60_000).suffix(" ms"));
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            let acquiring = self.devices[index].acquiring;
            if !acquiring {
                if command_button(ui, _tokens, text(lang, "开始", "Start"), true, true).clicked() {
                    self.devices[index].acquiring = true;
                    self.devices[index].paused = false;
                    self.last_sample = Instant::now() - Duration::from_millis(self.sample_interval_ms);
                }
            } else {
                let pause_label = if self.devices[index].paused { text(lang, "继续", "Resume") } else { text(lang, "暂停", "Pause") };
                if command_button(ui, _tokens, pause_label, false, true).clicked() {
                    self.devices[index].paused = !self.devices[index].paused;
                    if !self.devices[index].paused { self.last_sample = Instant::now() - Duration::from_millis(self.sample_interval_ms); }
                }
                if command_button(ui, _tokens, text(lang, "停止", "Stop"), false, true).clicked() {
                    self.devices[index].acquiring = false;
                    self.devices[index].paused = false;
                }
            }
            let waiting=self.measurement_pending.contains(&id);
            if command_button(ui,_tokens,if waiting{text(lang,"读取中…","Reading…")}else{text(lang,"单次读取","Read once")},false,!waiting).clicked(){
                let _=self.try_job(Job::Measure(id));
            }
            if command_button(ui, _tokens, text(lang, "清空", "Clear"), false, true).clicked() {
                self.clear_device_samples(id, &resource);
            }
            let rows=self.samples.count(id);
            if command_button(ui,_tokens,text(lang,"导出 CSV","Export CSV"),false,rows>0&&!self.export.busy()).clicked(){
                self.export.start(&self.samples,id,self.save_dir.clone());
            }
        });
        ui.add(egui::Label::new(format!("#{id} · {resource} · {} {}",self.samples.count(id),text(lang,"行","rows"))).truncate()).on_hover_text(&resource);
        if !self.export.note.is_empty(){ui.add(egui::Label::new(&self.export.note).truncate()).on_hover_text(&self.export.note);}
        ui.add_space(4.);
        if show_readings {
        let mut readings: Vec<_> = self.latest.iter().filter(|((device_id,_),_)| *device_id == id).collect();
        readings.sort_by_key(|((_, channel),_)| {
            let order = if channel.ends_with("Voltage") { 0 } else if channel.ends_with("Current") { 1 } else if channel.ends_with("Power") { 2 } else { 3 };
            (channel.split_whitespace().next().unwrap_or(""), order, channel.as_str())
        });
        let columns = (((ui.available_width() + 8.0) / 188.0).floor() as usize).clamp(1, 3);
        let tile_width = (ui.available_width() - 8.0 * (columns - 1) as f32) / columns as f32;
        for row in readings.chunks(columns) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for ((_, channel), reading) in row {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(tile_width, 76.0), egui::Sense::hover());
                    instrument_grid_cell(ui, rect, _tokens, channel, |ui| {
                        let value = if reading.value.is_finite() { format!("{:.4} {}", reading.value, reading.unit) } else { "—".into() };
                        ui.add(egui::Label::new(RichText::new(&value).monospace().size(20.0)).truncate()).on_hover_text(value);
                    });
                }
            });
        }
        }
        ui.add_space(12.0);
        let series=self.samples.series(id,ui.available_width() as usize);
        Plot::new(format!("acquisition-{id}"))
            .height(if fill_height { ui.available_height().max(80.0) } else { 260.0 })
            .legend(Legend::default())
            .show(ui, |plot_ui| {
                for (name, points) in series {
                    let mut line = Line::new(PlotPoints::from(points.clone())).name(name.clone());
                    if let Some(color) = crate::waveform_analysis::tek_channel_color(&name) {
                        line = line.color(color);
                    }
                    plot_ui.line(line);
                }
            });
    }

    fn clear_device_samples(&mut self,id:u64,_resource:&str){
        self.samples.clear(id);
        if self.measurement_pending.contains(&id){self.admission.discard.insert(id);}
        self.latest.retain(|(device_id, _), _| *device_id != id);
    }

    fn log_command(&mut self, id: u64, command: &ControlCommand) {
        self.log(format!("#{id} ▶ {command:?}"));
    }

    fn log(&mut self, message: String) {
        self.invalidate_agent_inventory();
        self.logs
            .push_back(format!("{} {message}", Local::now().format("%H:%M:%S%.3f")));
        while self.logs.len() > 1_000 {
            self.logs.pop_front();
        }
    }

    pub fn on_exit(&mut self) {
        for device in &mut self.devices {
            device.acquiring = false;
        }
        self.admission.shutdown.store(true,std::sync::atomic::Ordering::Release);
        // Wake an idle receiver. A full queue is already awake and checks the flag before executing.
        if let Err(e)=self.tx.try_send(Job::Shutdown){tracing::warn!(%e,"shutdown signalled out of band");}
        if !self.admission.pending.is_empty()||self.export.busy(){tracing::warn!(pending=?self.admission.pending,export=self.export.busy(),"shutdown: outstanding results unknown, verify before repeating");}
    }
}

#[cfg(test)]
fn worker_loop(jobs: Receiver<Job>, events: Sender<Event>, pipeline: Sender<PipelineJob>) {
    worker_main(jobs,events,pipeline,Default::default())
}
impl Drop for InstrumentControlPanel{
    fn drop(&mut self){self.admission.shutdown.store(true,std::sync::atomic::Ordering::Release);}
}
fn worker_main(jobs:Receiver<Job>,events:Sender<Event>,pipeline:Sender<PipelineJob>,stop:Arc<std::sync::atomic::AtomicBool>){
    let mut devices = HashMap::<u64, LiveSession>::new();
    let mut group=VecDeque::new();
    while let Some(job) = group.pop_front().or_else(||jobs.recv().ok()) {
        if stop.load(std::sync::atomic::Ordering::Acquire){break}
        retire_lost_sessions(&mut devices, &events);
        match job {
            Job::Group(batch)=>group.extend(batch),
            Job::Batch{id,commands,job_id}=>{
                let result=dispatch::batch(commands,|cmd|{
                    if stop.load(std::sync::atomic::Ordering::Acquire){return Err("Closing".into())}
                    devices.get_mut(&id).ok_or("device not connected")?.execute(cmd).map_err(|e|e.to_string())
                });
                match result {
                    Ok(response)=>{let _=events.send(Event::CommandDone{id,job_id:Some(job_id),response});}
                    Err(e)=>send_error_job(&events,Some(id),Some(job_id),e),
                }
            }
            Job::Scan {
                library,
                timeout_ms,
            } => {
                let known = prepare_scan(&mut devices, &events);
                match discover_resources_with_known_sessions(
                    (!library.trim().is_empty()).then_some(library.as_str()),
                    timeout_ms,
                    &known,
                ) {
                    Ok(resources) => {
                        let _ = events.send(Event::Resources(resources));
                    }
                    Err(error) => {
                        let _ = events.send(Event::Error {
                            op:Op::Scan,id: None,
                            job_id: None,
                            message: error.to_string(),
                        });
                    }
                }
            }
            Job::Connect {
                id,
                resource,
                kind,
                timeout_ms,
                library,
            } => {
                if devices.values().any(|session| matches!(session,
                    LiveSession::Scpi(device) if device.resource == resource)) {
                    operation_error(&events, Op::Connect, Some(id), None, "Resource already connected; disconnect the existing session before reconnecting");
                    continue;
                }
                match open_live_session(
                    resource.clone(),
                    kind,
                    timeout_ms,
                    (!library.trim().is_empty()).then_some(library.as_str()),
                ) {
                    Ok(session) => {
                        let event = connected_event(id,&session);
                        if !dispatch::identity_matches(kind,&event){
                            operation_error(&events,Op::Connect,Some(id),None,"Instrument type mismatch · 设备类型不符");continue;
                        }
                        devices.insert(id, session);
                        let _ = events.send(event);
                    }
                    Err(error) => operation_error(&events, Op::Connect, Some(id), None, error),
                }
            }
            Job::ConnectDemo { id, kind } => match open_demo_session(kind) {
                Ok(session) => {
                    let event = connected_event(id, &session);
                    devices.insert(id, session);
                    let _ = events.send(event);
                }
                Err(error) => operation_error(&events, Op::Connect, Some(id), None, error),
            },
            Job::Disconnect(id) => {
                devices.remove(&id);
                let _ = events.send(Event::Disconnected(id));
            }
            Job::Command {
                id,
                command,
                job_id,
            } => {
                if let Some(device) = devices.get_mut(&id) {
                    match device.execute(command) {
                        Ok(response) => {
                            let _ = events.send(Event::CommandDone {
                                id,
                                job_id,
                                response,
                            });
                        }
                        Err(error) => send_error_job(&events, Some(id), job_id, error),
                    }
                } else {
                    send_error_job(&events, Some(id), job_id, "device not connected");
                }
            }
            Job::PollRtt(id) => match devices.get_mut(&id) {
                Some(LiveSession::Probe(probe)) => {
                    match probe.execute(ControlCommand::ProbeRttRead) {
                        Ok(text) => {
                            let _ = events.send(Event::SessionOutput { id, text });
                        }
                        Err(error) => operation_error(&events, Op::Poll, Some(id), None, error),
                    }
                }
                Some(LiveSession::Dongle(dongle)) => {
                    let mut chunks = Vec::new();
                    match dongle.execute(ControlCommand::ProbeRttRead) {
                        Ok(Some(text)) => chunks.push(text),
                        Ok(None) => {}
                        Err(_) => {}
                    }
                    match dongle.execute(ControlCommand::DongleUartRead) {
                        Ok(Some(text)) => chunks.push(text),
                        Ok(None) => {}
                        Err(error) => {operation_error(&events, Op::Poll, Some(id), None, error);continue},
                    }
                    let text = if chunks.is_empty() {
                        None
                    } else {
                        Some(chunks.join("\n"))
                    };
                    let _ = events.send(Event::SessionOutput { id, text });
                }
                _ => {
                    let _ = events.send(Event::SessionOutput { id, text: None });
                }
            },
            Job::Measure(id) => match devices.get_mut(&id) {
                Some(LiveSession::Scpi(device)) => match device.read_measurements() {
                    Ok(readings) => {
                        let _ = events.send(Event::Measurements {
                            id,
                            resource: device.resource.clone(),
                            readings,
                        });
                    }
                    Err(error) => operation_error(&events, Op::Measure, Some(id), None, error),
                },
                Some(_) => operation_error(&events, Op::Measure, Some(id), None, "Measurement unsupported"),
                None => operation_error(&events, Op::Measure, Some(id), None, "device not connected"),
            },
            Job::Capture {
                id,
                job_id,
                save_path,
            } => {
                let _ = events.send(Event::Progress {
                    id: Some(id),
                    message: "正在截取屏幕… / Capturing screen…".into(),
                });
                if let Some(LiveSession::Scpi(device)) = devices.get_mut(&id) {
                    match device.capture_scope_png() {
                        Ok(png) => {
                            let _ = events.send(Event::Progress {
                                id: Some(id),
                                message: format!(
                                    "截图已收到 {} KB，正在解码… / Screenshot {} KB, decoding…",
                                    png.len() / 1024,
                                    png.len() / 1024
                                ),
                            });
                            match prepare_screenshot_preview(&png, SCOPE_PREVIEW_MAX_EDGE) {
                                Ok((width, height, rgba)) => {
                                    let _ = events.send(Event::Screenshot {
                                        id,
                                        job_id,
                                        save_path,
                                        width,
                                        height,
                                        rgba,
                                        png,
                                    });
                                }
                                Err(error) => send_error_job(
                                    &events,
                                    Some(id),
                                    job_id,
                                    format!("Invalid screenshot: {error}"),
                                ),
                            }
                        }
                        Err(error) => send_error_job(&events, Some(id), job_id, error),
                    }
                } else {
                    send_error_job(&events, Some(id), job_id, "device not connected");
                }
            }
            Job::WaveformSource {
                id,
                job_id,
                auto_dir,
                auto_filename,
                overwrite,
                cancel,
                secure_destination,
            } => {
                if cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                    send_error_job(&events, Some(id), job_id, "AI.CANCELLED_BEFORE_ACQUISITION");
                    continue;
                }
                let _ = events.send(Event::Progress {
                    id: Some(id),
                    message: "正在查询已打开通道并读取波形（采样率×屏幕时宽）… / Querying displayed channels, reading acquisition-density screen window…"
                        .into(),
                });
                if let Some(LiveSession::Scpi(device)) = devices.get_mut(&id) {
                    tracing::info!(id, ?job_id, "scope source read started");
                    match device.capture_scope_waveform_sources_displayed() {
                        Ok(parts) => {
                            tracing::info!(id, ?job_id, channels = parts.len(),
                                bytes = parts.iter().map(|(_, raw, _)| raw.len()).sum::<usize>(), "scope source transfer complete");
                            let request = SourceRequest { id, job_id, auto_dir, auto_filename, overwrite, cancel, secure_destination };
                            if pipeline.try_send(PipelineJob::Source { request, parts }).is_err() {
                                send_error_job(&events, Some(id), job_id, "Waveform processing queue is busy; retry after the current task completes");
                            }
                        }
                        Err(error) => send_error_job(&events, Some(id), job_id, error),
                    }
                } else {
                    send_error_job(&events, Some(id), job_id, "device not connected");
                }
            }
            Job::Waveform {
                id,
                channel,
                points,
            } => {
                if let Some(LiveSession::Scpi(device)) = devices.get_mut(&id) {
                    let started = Instant::now();
                    tracing::info!(id, channel, points, "scope waveform read started");
                    // Only a manual GUI acquisition uses the full-resolution sentinel.
                    let result = if points == 0 {
                        device.read_scope_source_waveform(channel).map(|trace| {
                            let count = trace.x.len();
                            (trace, count)
                        })
                    } else {
                        device.read_scope_preview(channel, points)
                    };
                    match result {
                        Ok((trace, original_points)) => {
                            tracing::info!(id, channel, original_points, returned = trace.x.len(),
                                elapsed_ms = started.elapsed().as_millis() as u64, "scope waveform decoded");
                            if pipeline.try_send(PipelineJob::Preview { id, trace, original_points }).is_err() {
                                operation_error(&events, Op::Preview, Some(id), None, "Waveform processing queue is busy");
                            }
                        }
                        Err(error) => operation_error(&events, Op::Preview, Some(id), None, error),
                    }
                } else {
                    operation_error(&events, Op::Preview, Some(id), None, "device not connected");
                }
            }
            Job::Shutdown => break,
        }
        retire_lost_sessions(&mut devices, &events);
    }
}

fn retire_session(devices: &mut HashMap<u64, LiveSession>, events: &Sender<Event>, id: u64, reason: &str) {
    // Drop VISA instrument + owning RM on this worker before reporting it free.
    devices.remove(&id);
    let _ = events.send(Event::Disconnected(id));
    send_error(events, Some(id), format!("连接已释放，请插好 USB 后重新连接 / Session closed; reconnect after USB is ready: {reason}"));
}

fn retire_lost_sessions(devices: &mut HashMap<u64, LiveSession>, events: &Sender<Event>) {
    let lost: Vec<_> = devices.iter().filter_map(|(id, session)| match session {
        LiveSession::Scpi(device) if device.connection_lost() => Some(*id),
        _ => None,
    }).collect();
    for id in lost {
        retire_session(devices, events, id, "VISA connection lost");
    }
}

fn prepare_scan(devices: &mut HashMap<u64, LiveSession>, events: &Sender<Event>) -> Vec<ResourceInfo> {
    let mut failed = Vec::new();
    let mut known = Vec::new();
    for (id, session) in devices.iter_mut() {
        if let LiveSession::Scpi(device) = session {
            // A cable can be removed while idle, without producing an I/O error.
            // Check the existing USB session, never a competing new session.
            if device.resource.to_ascii_uppercase().starts_with("USB") {
                if let Err(error) = device.check_connection() {
                    failed.push((*id, error.to_string()));
                    continue;
                }
            }
            known.push(ResourceInfo {
                address: device.resource.clone(),
                transport: String::new(),
                kind: Some(device.profile.kind),
                identity: Some(device.identity.clone()),
                probe_error: None,
            });
        }
    }
    for (id, reason) in failed {
        retire_session(devices, events, id, &reason);
    }
    known
}

enum LiveSession {
    Scpi(InstrumentDevice),
    Probe(ProbeSession),
    Bridge(Ft4222Session),
    Dongle(DongleSession),
}

impl LiveSession {
    fn execute(
        &mut self,
        command: ControlCommand,
    ) -> Result<Option<String>, wiparse_core::instrument::InstrumentError> {
        match self {
            Self::Scpi(device) => device.execute(command),
            Self::Probe(device) => device.execute(command),
            Self::Bridge(device) => device.execute(command),
            Self::Dongle(device) => device.execute(command),
        }
    }
}

fn open_demo_session(
    kind: InstrumentKind,
) -> Result<LiveSession, wiparse_core::instrument::InstrumentError> {
    match kind {
        InstrumentKind::DebugProbe => Ok(LiveSession::Probe(ProbeSession::demo(
            "probe://jlink/serial=DEMO",
        ))),
        InstrumentKind::UsbBridge => Ok(LiveSession::Bridge(Ft4222Session::demo(
            "bridge://ft4222/serial=DEMO",
        ))),
        InstrumentKind::WiparseDongle => Ok(LiveSession::Dongle(DongleSession::demo(
            "dongle://wiparse/serial=DEMO",
        ))),
        other => InstrumentDevice::connect_demo(other).map(LiveSession::Scpi),
    }
}

fn open_live_session(
    resource: String,
    kind: Option<InstrumentKind>,
    timeout_ms: u32,
    library: Option<&str>,
) -> Result<LiveSession, wiparse_core::instrument::InstrumentError> {
    if resource.starts_with("DEMO::") {
        let mut session=open_demo_session(kind.unwrap_or(InstrumentKind::Generic))?;
        if let LiveSession::Scpi(d)=&mut session{d.resource=resource;}
        return Ok(session);
    }
    if let Some(spec) = parse_usb_resource(&resource) {
        return match spec.iface {
            UsbIface::Ft4222 => Ft4222Session::open(&resource).map(LiveSession::Bridge),
            UsbIface::WiparseDongle => DongleSession::open(&resource).map(LiveSession::Dongle),
            _ => ProbeSession::open(&resource, None).map(LiveSession::Probe),
        };
    }
    match kind {
        Some(InstrumentKind::DebugProbe) => {
            ProbeSession::open(&resource, None).map(LiveSession::Probe)
        }
        Some(InstrumentKind::UsbBridge) => Ft4222Session::open(&resource).map(LiveSession::Bridge),
        Some(InstrumentKind::WiparseDongle) => {
            DongleSession::open(&resource).map(LiveSession::Dongle)
        }
        requested => {
            // Classify the fresh IDN independently of the requested/cached kind.
            InstrumentDevice::connect_with_library(resource, timeout_ms, requested.filter(|k|*k==InstrumentKind::Generic), library)
                .map(LiveSession::Scpi)
        }
    }
}

fn connected_event(id: u64, session: &LiveSession) -> Event {
    match session {
        LiveSession::Scpi(device) => Event::Connected {
            id,
            resource: device.resource.clone(),
            identity: device.identity.clone(),
            kind: device.profile.kind,
            profile: device.profile.name.clone(),
            capabilities: device.profile.capabilities.clone(),
        },
        LiveSession::Probe(device) => Event::Connected {
            id,
            resource: device.resource.clone(),
            identity: device.identity.clone(),
            kind: device.kind,
            profile: format!("{} {}", device.identity.manufacturer, device.identity.model),
            capabilities: Capabilities::default(),
        },
        LiveSession::Bridge(device) => Event::Connected {
            id,
            resource: device.resource.clone(),
            identity: device.identity.clone(),
            kind: device.kind,
            profile: format!("{} {}", device.identity.manufacturer, device.identity.model),
            capabilities: Capabilities::default(),
        },
        LiveSession::Dongle(device) => Event::Connected {
            id,
            resource: device.resource.clone(),
            identity: device.identity.clone(),
            kind: device.kind,
            profile: format!("{} {}", device.identity.manufacturer, device.identity.model),
            capabilities: Capabilities::default(),
        },
    }
}

fn send_error(events: &Sender<Event>, id: Option<u64>, error: impl std::fmt::Display) {
    send_error_job(events, id, None, error);
}

fn send_error_job(
    events: &Sender<Event>,
    id: Option<u64>,
    job_id: Option<u64>,
    error: impl std::fmt::Display,
) {
    operation_error(events,Op::Other,id,job_id,error);
}
fn operation_error(events:&Sender<Event>,op:Op,id:Option<u64>,job_id:Option<u64>,error:impl std::fmt::Display){
    let _ = events.send(Event::Error {
        op,id,
        job_id,
        message: error.to_string(),
    });
}

/// Save multi-channel sources into **one** file when possible:
/// - `.isf` → concatenated multi-curve Tek ISF
/// - `.csv` / `.txt` → `TIME,CH1,CH2,…`
/// - `.wfm` with Tek ISF natives → still one `.isf` (WFM has no simple multi join)
fn save_pending_waveform_source(
    path: &std::path::Path,
    pending: &PendingWaveformSave,
) -> Result<Vec<PathBuf>, String> {
    save_pending_waveform_source_with_policy(path, pending, true)
}

fn save_pending_waveform_source_with_policy(
    path: &std::path::Path,
    pending: &PendingWaveformSave,
    replace: bool,
) -> Result<Vec<PathBuf>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or(&pending.effective_ext)
        .to_ascii_lowercase();

    if pending.conversion_incomplete {
        return Err("INCOMPLETE_CHANNELS: refusing incomplete spreadsheet".into());
    }
    let multi = pending.traces.len() > 1 || pending.channel_files.len() > 1;
    let native = ext == pending.effective_ext && !pending.bytes.is_empty();
    let output = if !multi || native || matches!(ext.as_str(), "csv" | "txt") {
        path.to_path_buf()
    } else if matches!(ext.as_str(), "isf" | "wfm") {
        path.with_extension("isf")
    } else {
        path.with_extension("csv")
    };
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let temp = tempfile::Builder::new().suffix(&format!(".{ext}")).tempfile_in(parent).map_err(|e| e.to_string())?;
    // Stage in the same directory; a failed conversion/write must leave the previous capture intact.
    if native {
        use std::io::Write;
        temp.as_file().write_all(&pending.bytes).map_err(|e| e.to_string())?;
    } else {
        write_converted_source(temp.path(), pending, &ext, multi)?;
    }
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    // The user only confirmed the selected pathname. A format fallback can
    // choose another extension; do not replace an unconfirmed target.
    if replace && output == path {
        temp.persist(&output)
    } else {
        temp.persist_noclobber(&output)
    }.map_err(|e| e.error.to_string())?;
    Ok(vec![output])
}

fn write_converted_source(path: &std::path::Path, pending: &PendingWaveformSave, ext: &str, multi: bool) -> Result<(), String> {
    let first_trace = pending.traces.first();
    if !multi {
        save_waveform_file(
            path,
            Some(&pending.bytes),
            Some(&pending.effective_ext),
            first_trace,
        )
        .map_err(|e| e.to_string())?;
        return Ok(());
    }

    if ext == "isf" || ext == "wfm" {
        // A multi-curve WFM container is unsupported. Preserve the existing
        // fallback to one multi-curve ISF, and never discard channels or relabel CSV.
        if pending.effective_ext == "isf" && !pending.bytes.is_empty() {
            return std::fs::write(path, &pending.bytes).map_err(|e| e.to_string());
        }
        if pending.traces.is_empty() {
            return Err("no parsed multi-channel waveform data to convert".into());
        }
        use std::io::Write;
        let mut out = std::fs::File::create(path).map_err(|e| e.to_string())?;
        for (i, trace) in pending.traces.iter().enumerate() {
            if i > 0 { out.write_all(b"\n").map_err(|e| e.to_string())?; }
            let bytes = wiparse_core::waveform_file::waveform_isf_bytes(trace).map_err(|e| e.to_string())?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }

    // Other native formats: one multi-column CSV at the chosen stem.
    use std::io::Write;
    let mut writer = std::io::BufWriter::with_capacity(128 * 1024, std::fs::File::create(path).map_err(|e| e.to_string())?);
    wiparse_core::waveform_file::write_spreadsheet_csv(&mut writer, &pending.traces)
        .and_then(|()| writer.flush()).map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
struct WaveformStats {
    count: usize,
    dt: f64,
    min: f64,
    max: f64,
    pp: f64,
    mean: f64,
}

fn waveform_stats(trace: &WaveformTrace) -> WaveformStats {
    if let Some(s) = wiparse_core::automation::analysis::trace_stats(trace) {
        return WaveformStats {
            count: s.count,
            dt: s.dt,
            min: s.min,
            max: s.max,
            pp: s.max - s.min,
            mean: s.mean,
        };
    }
    // Invalid samples are not promoted to valid automation measurements. The
    // legacy plot remains display-only; the shared analyzer rejects them.
    let n = trace.x.len().min(trace.y.len());
    if n == 0 {
        return WaveformStats {
            count: 0,
            dt: 0.0,
            min: 0.0,
            max: 0.0,
            pp: 0.0,
            mean: 0.0,
        };
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for &y in &trace.y[..n] {
        min = min.min(y);
        max = max.max(y);
        sum += y;
    }
    let dt = if n >= 2 {
        (trace.x[n - 1] - trace.x[0]) / (n as f64 - 1.0)
    } else {
        0.0
    };
    WaveformStats {
        count: n,
        dt,
        min,
        max,
        pp: max - min,
        mean: sum / n as f64,
    }
}

fn export_waveform_csv(
    path: impl AsRef<std::path::Path>,
    trace: &WaveformTrace,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    writeln!(
        file,
        "channel,index,x({}),y({})",
        trace.x_unit, trace.y_unit
    )?;
    let n = trace.x.len().min(trace.y.len());
    for i in 0..n {
        writeln!(
            file,
            "{},{},{},{}",
            waveform_csv_cell(&trace.channel),
            i,
            trace.x[i],
            trace.y[i]
        )?;
    }
    Ok(())
}

fn waveform_csv_cell(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn short_wave_channel_label(channel: &str) -> String {
    let head = channel.split(',').next().unwrap_or(channel).trim();
    let upper = head.to_ascii_uppercase().replace(' ', "");
    if upper.starts_with("CH") && upper.len() <= 6 {
        upper
    } else if let Some(rest) = channel.to_ascii_uppercase().split("CH").nth(1) {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            format!("CH{digits}")
        } else {
            head.chars().take(24).collect()
        }
    } else {
        head.chars().take(24).collect()
    }
}

fn format_scope_dt(dt: f64) -> String {
    if !dt.is_finite() || dt == 0.0 {
        return "0".into();
    }
    let a = dt.abs();
    if a >= 1.0 {
        format!("{dt:.3}")
    } else if a >= 1e-3 {
        format!("{:.3}m", dt * 1e3)
    } else if a >= 1e-6 {
        format!("{:.3}µ", dt * 1e6)
    } else if a >= 1e-9 {
        format!("{:.3}n", dt * 1e9)
    } else {
        format!("{dt:.3e}")
    }
}

fn build_cached_wave_plot(trace: &WaveformTrace) -> CachedWavePlot {
    let columns = build_overview_envelope(&trace.x, &trace.y);
    let bounds = envelope_bounds(columns.as_slice());
    CachedWavePlot {
        original_points: trace.x.len(),
        channel: trace.channel.clone(),
        columns,
        bounds,
        stats: waveform_stats(trace),
    }
}

fn scope_panel(ui: &mut egui::Ui, tokens: &Tokens, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width();
    Frame::NONE
        .fill(tokens.surface_bg)
        .stroke(Stroke::new(1.0_f32, tokens.divider))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::symmetric(6, 6))
        .show(ui, |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            ui.label(RichText::new(title).strong().size(13.0));
            ui.add_space(6.0);
            add(ui);
        });
}

/// Card that fills the allocated cell exactly (no overflow); body uses leftover height.
fn instrument_grid_cell(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    tokens: &Tokens,
    title: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    if !rect.is_positive() {
        return;
    }
    crate::theme::scope_in_allocated_rect(
        ui,
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            ui.set_min_size(rect.size());
            ui.set_max_size(rect.size());
            scope_card_fill(ui, tokens, title, add);
        },
    );
}

fn scope_card_fill(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    // Paint fill/stroke on the *allocated* cell rect. Do not use Frame::show here:
    // Frame sizes its stroke from content min_rect; when SCPI/ScrollArea expands by
    // even a few px, the right/bottom stroke lands outside the cell clip and vanishes.
    let outer = ui.available_size();
    let (rect, _) = ui.allocate_exact_size(outer, egui::Sense::hover());
    if !rect.is_positive() {
        return;
    }

    const STROKE_W: f32 = 1.0;
    const PAD_X: f32 = 10.0;
    const PAD_Y: f32 = 8.0;
    let radius = CornerRadius::same(6);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, radius, tokens.surface_bg);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(STROKE_W, tokens.divider),
        egui::StrokeKind::Inside,
    );

    let content = rect.shrink2(egui::vec2(STROKE_W + PAD_X, STROKE_W + PAD_Y));
    if !content.is_positive() {
        return;
    }
    crate::theme::scope_in_allocated_rect(
        ui,
        egui::UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(content.intersect(ui.clip_rect()));
            ui.set_min_size(content.size());
            ui.set_max_size(content.size());
            ui.label(RichText::new(title).strong().size(13.0));
            ui.add_space(4.0);
            let body = ui.available_size();
            ui.allocate_ui_with_layout(body, egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(body);
                ui.set_max_size(body);
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                add(ui);
            });
        },
    );
}

fn media_slot_empty(ui: &mut egui::Ui, height: f32, tokens: &Tokens) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_CTRL), tokens.plot_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CTRL),
        Stroke::new(1.0_f32, tokens.plot_border),
        egui::StrokeKind::Inside,
    );
}

fn paint_waveform(
    ui: &mut egui::Ui,
    columns: &[ScopeEnvelopeColumn],
    bounds: (f64, f64, f64, f64),
    height: f32,
    color: Color32,
    tokens: &Tokens,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_CTRL), tokens.plot_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CTRL),
        Stroke::new(1.0_f32, tokens.plot_border),
        egui::StrokeKind::Inside,
    );
    if columns.is_empty() {
        return;
    }
    let (min_x, max_x, min_y, max_y) = bounds;
    let dx = (max_x - min_x).max(1e-12);
    let dy = (max_y - min_y).max(1e-12);
    let pad = 6.0;
    let inner = rect.shrink(pad);
    let stroke = Stroke::new(1.2_f32, color);
    let map = |p: [f64; 2]| {
        let x = inner.left() + ((p[0] - min_x) / dx) as f32 * inner.width();
        let y = inner.bottom() - ((p[1] - min_y) / dy) as f32 * inner.height();
        egui::pos2(x, y)
    };
    paint_envelope_columns(&painter, columns, map, inner, stroke);
}

fn paint_screenshot(
    ui: &mut egui::Ui,
    texture: &egui::TextureHandle,
    height: f32,
    tokens: &Tokens,
) {
    let width = ui.available_width().max(1.0);
    let height = height.max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_CTRL), tokens.plot_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CTRL),
        Stroke::new(1.0_f32, tokens.plot_border),
        egui::StrokeKind::Inside,
    );
    let source = texture.size_vec2();
    if source.x <= 0.0 || source.y <= 0.0 {
        return;
    }
    // Fit inside the slot (contain), keep aspect ratio, maximize size.
    let pad = 2.0;
    let inner = rect.shrink(pad);
    let scale = (inner.width() / source.x)
        .min(inner.height() / source.y)
        .max(0.0);
    let size = source * scale;
    let image_rect = egui::Rect::from_center_size(inner.center(), size);
    egui::Image::new(texture)
        .fit_to_exact_size(size)
        .paint_at(ui, image_rect);
}

fn placeholder_panel(
    ui: &mut egui::Ui,
    height: f32,
    message: &str,
    color: Color32,
    tokens: &Tokens,
) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_CTRL), tokens.plot_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CTRL),
        Stroke::new(1.0_f32, tokens.plot_border),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        message,
        egui::FontId::proportional(13.0),
        color,
    );
}

/// Reject absurd PNG dimensions before full decode (runaway VISA binary).
const MAX_SCREENSHOT_BYTES: usize = 32 * 1024 * 1024;
const MAX_SCREENSHOT_PIXELS: u64 = 64_000_000;

fn png_ihdr_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || png.get(0..8) != Some(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    if png.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let width = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    Some((width, height))
}

fn prepare_screenshot_preview(
    png: &[u8],
    max_edge: u32,
) -> Result<(usize, usize, Vec<u8>), String> {
    if png.len() > MAX_SCREENSHOT_BYTES {
        return Err(format!(
            "PNG exceeds {} MiB limit",
            MAX_SCREENSHOT_BYTES / (1024 * 1024)
        ));
    }
    match png_ihdr_dimensions(png) {
        Some((w, h)) => {
            let pixels = u64::from(w).saturating_mul(u64::from(h));
            if pixels == 0 || pixels > MAX_SCREENSHOT_PIXELS {
                return Err(format!("PNG dimensions {w}x{h} exceed safety limit"));
            }
        }
        None => {
            // Non-PNG hardcopies still go through the decoder with a size ceiling.
            if png.len() > 8 * 1024 * 1024 {
                return Err("screenshot payload is not a PNG and exceeds 8 MiB".into());
            }
        }
    }
    let image = image::load_from_memory(png)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    let image = if width.max(height) > max_edge {
        let (tw, th) = if width >= height {
            (
                max_edge,
                (max_edge as u64 * height as u64 / width as u64).max(1) as u32,
            )
        } else {
            (
                (max_edge as u64 * width as u64 / height as u64).max(1) as u32,
                max_edge,
            )
        };
        image::imageops::thumbnail(&image, tw, th)
    } else {
        image
    };
    let (width, height) = image.dimensions();
    Ok((width as usize, height as usize, image.into_raw()))
}


fn format_scope_meas_display(full: &str, meas_type: ScopeMeasType) -> String {
    let payload = full
        .split_once(": ")
        .map(|(_, rest)| rest)
        .unwrap_or(full)
        .trim();
    if payload.is_empty() || payload == "—" {
        return "—".into();
    }
    humanize_scope_reading_text(payload, meas_type)
}

fn store_scope_measure_result(controls: &mut ControlState, response: &str) {
    let trimmed = response.trim();
    if let Some(rest) = trimmed.strip_prefix("CH") {
        if let Some(ch_char) = rest.chars().next() {
            if let Some(ch) = ch_char.to_digit(10) {
                let idx = (ch as usize).saturating_sub(1);
                if idx < controls.scope_meas_results.len() {
                    controls.scope_meas_results[idx] = Some(trimmed.to_owned());
                }
            }
        }
    }
}

#[cfg(test)]
fn source_channel_controls(
    ui: &mut egui::Ui,
    lang: Lang,
    tokens: &Tokens,
    device: &mut DeviceUi,
) -> Vec<ControlCommand> {
    workbench::controls::source(ui, lang, tokens, device)
}

fn card(ui: &mut egui::Ui, tokens: &Tokens, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    Frame::NONE
        .fill(tokens.surface_bg)
        .stroke(Stroke::new(1.0_f32, tokens.divider))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).strong());
            ui.add_space(10.0);
            add(ui);
        });
    ui.add_space(7.0);
}

const CARD_PANEL_WIDTH: f32 = 258.0;
const CARD_CONTROL_HEIGHT: f32 = 26.0;
const CARD_ICON_COLUMN_WIDTH: f32 = 42.0;

#[derive(Default)]
struct InstrumentCardAction {
    selected: bool,
    connect: bool,
    disconnect: Option<u64>,
}

fn instrument_type_card(
    ui: &mut egui::Ui,
    lang: Lang,
    tokens: &Tokens,
    kind: InstrumentKind,
    selected: bool,
    model: Option<&str>,
    connected_count: usize,
    connected_id: Option<u64>,
    resource_input: &mut String,
    resources: &[ResourceInfo],
) -> InstrumentCardAction {
    let status = if connected_count == 0 {
        text(lang, "未连接", "Disconnected").to_owned()
    } else if connected_count == 1 {
        model
            .unwrap_or(text(lang, "已连接", "Connected"))
            .to_owned()
    } else {
        format!("{} ×{connected_count}", text(lang, "已连接", "Connected"))
    };
    let mut action = InstrumentCardAction::default();
    let matching_count = resources
        .iter()
        .filter(|item| item.kind == Some(kind))
        .count();
    let can_connect = !resource_input.trim().is_empty() || !resources.is_empty();
    // True when an interactive control handled the pointer this frame — blank-area
    // selection must not run in that case (Connect/Disconnect/Combo/TextEdit).
    let mut controls_used = false;

    let frame = Frame::NONE
        .fill(if selected {
            tokens.surface_bg
        } else {
            tokens.panel_bg
        })
        .stroke(Stroke::new(
            if selected { 2.0_f32 } else { 1.0_f32 },
            if selected {
                tokens.accent
            } else {
                tokens.border
            },
        ))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(6, 6))
        .show(ui, |ui| {
            let content_width = ui.available_width().max(1.0);
            ui.set_min_width(content_width);
            ui.set_max_width(content_width);

            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(CARD_ICON_COLUMN_WIDTH, 0.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.label(RichText::new(kind_icon(kind)).monospace().strong());
                    },
                );
                ui.vertical(|ui| {
                    ui.set_width(
                        (content_width - CARD_ICON_COLUMN_WIDTH - ui.spacing().item_spacing.x)
                            .max(1.0),
                    );
                    if ui
                        .selectable_label(
                            selected,
                            RichText::new(instrument_name(lang, kind)).strong(),
                        )
                        .clicked()
                    {
                        action.selected = true;
                        controls_used = true;
                    }
                    ui.label(RichText::new(status).small().color(if connected_count > 0 {
                        tokens.accent
                    } else {
                        tokens.text_muted
                    }));
                    if matching_count > 0 {
                        ui.label(
                            RichText::new(format!(
                                "{}: {matching_count}",
                                text(lang, "已匹配", "Matched"),
                            ))
                            .small()
                            .color(tokens.accent),
                        );
                    }
                });
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_width(content_width);
                let display = if resource_input.trim().is_empty() {
                    resource_empty_prompt(lang, kind).to_owned()
                } else {
                    short_resource(resource_input)
                };
                let combo = egui::ComboBox::from_id_salt(("card-visa-resource", kind.label()))
                    .selected_text(display)
                    .width(content_width)
                    .show_ui(ui, |ui| {
                        let mut wrote_matching = false;
                        for resource in resources.iter().filter(|item| item.kind == Some(kind)) {
                            if !wrote_matching {
                                ui.label(
                                    RichText::new(text(lang, "匹配本类型", "Matching this type"))
                                        .small()
                                        .color(tokens.text_muted),
                                );
                                wrote_matching = true;
                            }
                            let label = resource
                                .identity
                                .as_ref()
                                .map(|id| {
                                    format!(
                                        "{}  {} ({})",
                                        resource.transport,
                                        short_resource(&resource.address),
                                        id.model
                                    )
                                })
                                .unwrap_or_else(|| {
                                    format!(
                                        "{}  {}",
                                        resource.transport,
                                        short_resource(&resource.address)
                                    )
                                });
                            ui.selectable_value(resource_input, resource.address.clone(), label);
                        }
                        let mut wrote_others = false;
                        for resource in resources.iter().filter(|item| item.kind != Some(kind)) {
                            if !wrote_others {
                                if wrote_matching {
                                    ui.separator();
                                }
                                ui.label(
                                    RichText::new(text(lang, "其他资源", "Other resources"))
                                        .small()
                                        .color(tokens.text_muted),
                                );
                                wrote_others = true;
                            }
                            let kind_tag = resource.kind.map(|k| k.label()).unwrap_or("?");
                            ui.selectable_value(
                                resource_input,
                                resource.address.clone(),
                                format!(
                                    "[{kind_tag}] {}  {}",
                                    resource.transport,
                                    short_resource(&resource.address)
                                ),
                            );
                        }
                    });
                if combo.response.clicked() {
                    controls_used = true;
                    action.selected = true;
                }
                let edit = ui.add_sized(
                    [content_width, CARD_CONTROL_HEIGHT],
                    egui::TextEdit::singleline(resource_input)
                        .hint_text(resource_address_hint(kind))
                        .margin(egui::vec2(6.0, 4.0)),
                );
                if edit.clicked() || edit.gained_focus() {
                    controls_used = true;
                    action.selected = true;
                }
                ui.horizontal(|ui| {
                    ui.set_width(content_width);
                    let gap = ui.spacing().item_spacing.x;
                    let button_width = if connected_id.is_some() {
                        (content_width - gap) * 0.5
                    } else {
                        content_width
                    };
                    if ui
                        .add_enabled(
                            can_connect,
                            egui::Button::new(RichText::new(text(lang, "连接", "Connect")).color(tokens.accent_text))
                                .fill(tokens.accent_fill)
                                .min_size(egui::vec2(button_width, CARD_CONTROL_HEIGHT)),
                        )
                        .clicked()
                    {
                        controls_used = true;
                        action.connect = true;
                        action.selected = true;
                    }
                    if let Some(id) = connected_id {
                        if ui
                            .add(
                                egui::Button::new(text(lang, "断开", "Disconnect"))
                                    .min_size(egui::vec2(button_width, CARD_CONTROL_HEIGHT)),
                            )
                            .clicked()
                        {
                            controls_used = true;
                            action.disconnect = Some(id);
                        }
                    }
                });
            });
        });

    // Blank areas (icon, status, padding, separator): select the card.
    // Interactive controls set `controls_used` so Connect/edit/combo are unaffected.
    let bg = ui.interact(
        frame.response.rect,
        ui.id().with(("instrument-type-card", kind.label())),
        egui::Sense::click(),
    );
    if bg.clicked() && !controls_used {
        action.selected = true;
    }
    if bg.hovered() && !controls_used {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    action
}

fn manufacturer_is(manufacturer: &str, needle: &str) -> bool {
    manufacturer.to_uppercase().contains(needle)
}

fn scope_waveform_source_tip(lang: Lang, manufacturer: &str) -> String {
    if manufacturer_is(manufacturer, "TEKTRONIX") {
        text(
            lang,
            "读取已打开通道的屏幕时间窗波形（采样全密度，软件不砍点数，上限=示波器 Record Length；多通道同一 ISF）",
            "Read displayed channels over the screen time span (full sample density; no software point cap, limited by scope record length; multi-ch → one ISF)",
        )
        .into()
    } else if manufacturer_is(manufacturer, "RIGOL") || manufacturer_is(manufacturer, "SIGLENT") {
        text(
            lang,
            "读取已打开的全部通道屏幕波形→CSV（不受下方通道选择影响）；另存可转泰克 ISF/WFM",
            "Read all displayed channels via screen export→CSV (ignores selector); Save As→Tek ISF/WFM",
        )
        .into()
    } else if manufacturer_is(manufacturer, "KEYSIGHT") || manufacturer_is(manufacturer, "AGILENT")
    {
        text(
            lang,
            "读取已打开的全部通道屏幕波形→CSV（不受下方通道选择影响）；另存可转泰克 ISF/WFM",
            "Read all displayed channels→CSV (ignores selector); Save As→Tek ISF/WFM",
        )
        .into()
    } else {
        text(
            lang,
            "自动尝试 Keysight/Rigol/Tek 命令读取屏幕波形；另存可转换格式",
            "Auto-try Keysight/Rigol/Tek screen waveform; Save As converts formats",
        )
        .into()
    }
}

/// Vendor-aware Save As filters. Native formats listed first.
fn scope_waveform_save_dialog(
    manufacturer: &str,
    dir: &std::path::Path,
    file_name: &str,
    preferred_ext: &str,
) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new()
        .set_directory(dir)
        .set_file_name(file_name);
    if manufacturer_is(manufacturer, "TEKTRONIX") {
        dialog = match preferred_ext {
            "wfm" => dialog
                .add_filter("Tektronix WFM", &["wfm"])
                .add_filter("Tektronix ISF", &["isf"])
                .add_filter("CSV", &["csv"]),
            "csv" => dialog
                .add_filter("CSV", &["csv"])
                .add_filter("Tektronix ISF", &["isf"])
                .add_filter("Tektronix WFM", &["wfm"]),
            _ => dialog
                .add_filter("Tektronix ISF", &["isf"])
                .add_filter("Tektronix WFM", &["wfm"])
                .add_filter("CSV", &["csv"]),
        };
    } else if manufacturer_is(manufacturer, "RIGOL") || manufacturer_is(manufacturer, "SIGLENT") {
        dialog = match preferred_ext {
            "wfm" => dialog
                .add_filter("Rigol WFM", &["wfm"])
                .add_filter("CSV", &["csv"])
                .add_filter("Tektronix ISF (converted)", &["isf"])
                .add_filter("Tektronix WFM (converted)", &["wfm"]),
            _ => dialog
                .add_filter("CSV (native)", &["csv"])
                .add_filter("Tektronix ISF (converted)", &["isf"])
                .add_filter("Tektronix WFM (converted)", &["wfm"]),
        };
    } else if manufacturer_is(manufacturer, "KEYSIGHT") || manufacturer_is(manufacturer, "AGILENT")
    {
        dialog = dialog
            .add_filter("CSV", &["csv"])
            .add_filter("Tektronix ISF (converted)", &["isf"])
            .add_filter("Tektronix WFM (converted)", &["wfm"]);
    } else {
        dialog = dialog
            .add_filter("CSV", &["csv"])
            .add_filter("Tektronix ISF (converted)", &["isf"])
            .add_filter("Tektronix WFM (converted)", &["wfm"]);
    }
    dialog.add_filter("All", &["*"])
}

fn kind_sort_key(kind: Option<InstrumentKind>) -> u8 {
    kind.map_or(KINDS.len(),instrument_kind_slot) as u8
}
fn instrument_kind_slot(kind:InstrumentKind)->usize{KINDS.iter().position(|entry|entry.0==kind).expect("instrument catalogue")}
fn instrument_name(lang:Lang,kind:InstrumentKind)->&'static str{
    let (_,zh,en)=KINDS[instrument_kind_slot(kind)];
    text(lang,zh,en)
}

fn panel_channels(d:&DeviceUi)->u8{
    if matches!(d.kind,InstrumentKind::Oscilloscope|InstrumentKind::DcSource){d.capabilities.channels.min(4)}else{d.capabilities.channels}
}
fn instrument_control_hint(lang: Lang, kind: InstrumentKind) -> &'static str {
    match kind {
        InstrumentKind::Oscilloscope => text(
            lang,
            "运行/停止/单次/自动设置，以及通道、时基与触发控制。",
            "Run/stop/single/autoset plus channel, timebase and trigger controls.",
        ),
        InstrumentKind::DcSource => text(
            lang,
            "设置电压、电流、OVP/OCP，并控制输出开关。",
            "Set voltage, current, OVP/OCP and control the output state.",
        ),
        InstrumentKind::ElectronicLoad => text(
            lang,
            "选择 CC/CV/CR/CP 模式、设定电平并控制负载输入。",
            "Select CC/CV/CR/CP mode, set level and control load input.",
        ),
        InstrumentKind::Multimeter => text(
            lang,
            "配置测量功能、量程、NPLC，并执行单次测量。",
            "Configure function, range, NPLC and trigger a single reading.",
        ),
        InstrumentKind::Generic => text(
            lang,
            "请使用下方 SCPI 控制台发送命令。",
            "Use the SCPI console below to send commands.",
        ),
        InstrumentKind::DebugProbe => text(
            lang,
            "连接目标芯片，Halt/Run/复位，烧录 HEX/BIN/ELF，读写内存，打开 RTT。",
            "Attach a target, halt/run/reset, flash HEX/BIN/ELF, read/write memory, and stream RTT.",
        ),
        InstrumentKind::UsbBridge => text(
            lang,
            "FT4222 SPI / I2C / GPIO 收发。识别不需要 DLL，事务需要 LibFT4222。",
            "FT4222 SPI / I2C / GPIO. Scan needs no DLL; transactions need LibFT4222.",
        ),
        InstrumentKind::WiparseDongle => text(
            lang,
            "一块硬件上的 DAP / UART / I2C：USB CMSIS-DAP，WinUSB UART/I2C，TCP 回退 :1234 / :1236。",
            "One board, three channels: USB CMSIS-DAP, WinUSB UART/I2C, TCP fallback :1234 / :1236.",
        ),
    }
}

fn instrument_acquisition_hint(lang: Lang, kind: InstrumentKind) -> &'static str {
    match kind {
        InstrumentKind::Oscilloscope => text(
            lang,
            "截图看仪器画面；波形数据（CURVe）用于统计与 CSV 导出。",
            "Screenshot for the scope display; CURVe samples for stats and CSV export.",
        ),
        InstrumentKind::DcSource | InstrumentKind::ElectronicLoad => text(
            lang,
            "连续读取电压、电流、功率并绘制实时曲线，可导出 CSV。",
            "Continuously read voltage, current and power with live plots and CSV export.",
        ),
        InstrumentKind::Multimeter => text(
            lang,
            "按设定功能连续采样读数，并绘制实时曲线与 CSV 导出。",
            "Continuously sample readings for the selected function with plots and CSV export.",
        ),
        InstrumentKind::Generic => text(
            lang,
            "可通过 READ? 或自定义 SCPI 查询进行采样。",
            "Sample using READ? or custom SCPI queries.",
        ),
        InstrumentKind::DebugProbe => text(
            lang,
            "RTT 文本与内存/烧录结果写入右侧日志。",
            "RTT text and memory/flash results go to the log panel.",
        ),
        InstrumentKind::UsbBridge => text(
            lang,
            "SPI/I2C/GPIO 往返数据写入右侧日志。",
            "SPI/I2C/GPIO traffic is written to the log panel.",
        ),
        InstrumentKind::WiparseDongle => text(
            lang,
            "DAP RTT、UART 捕获和 I2C RPC 回复写入右侧日志。",
            "DAP RTT, UART capture and I2C RPC replies go to the log panel.",
        ),
    }
}

fn instrument_settings_hint(lang: Lang, kind: InstrumentKind) -> &'static str {
    match kind {
        InstrumentKind::Oscilloscope => text(
            lang,
            "查看设备信息、波形参数、通信超时与诊断命令。",
            "View identity, waveform parameters, timeout and diagnostics.",
        ),
        InstrumentKind::DcSource => text(
            lang,
            "查看电源能力、保护参数、通信设置与诊断命令。",
            "View source capabilities, protection, communication and diagnostics.",
        ),
        InstrumentKind::ElectronicLoad => text(
            lang,
            "查看负载模式能力、通信设置与诊断命令。",
            "View load-mode capabilities, communication and diagnostics.",
        ),
        InstrumentKind::Multimeter => text(
            lang,
            "查看测量能力、量程/NPLC 支持、通信设置与诊断命令。",
            "View measurement capabilities, range/NPLC support, communication and diagnostics.",
        ),
        InstrumentKind::Generic => text(
            lang,
            "查看设备信息与通信诊断命令。",
            "View device identity, communication and diagnostics.",
        ),
        InstrumentKind::DebugProbe => text(
            lang,
            "查看探针序列号、目标芯片与烧录/内存参数。",
            "View probe serial, target chip, flash and memory parameters.",
        ),
        InstrumentKind::UsbBridge => text(
            lang,
            "查看 FT4222 序列号与 SPI/I2C/GPIO 参数。",
            "View FT4222 serial and SPI/I2C/GPIO parameters.",
        ),
        InstrumentKind::WiparseDongle => text(
            lang,
            "查看 dongle 序列号、TCP 主机以及 DAP / UART / I2C 参数。",
            "View dongle serial, TCP host, and DAP / UART / I2C parameters.",
        ),
    }
}

fn instrument_features(lang: Lang, kind: InstrumentKind) -> [(&'static str, &'static str); 3] {
    let control = match kind {
        InstrumentKind::Oscilloscope => text(
            lang,
            "通道、时基、触发与运行控制",
            "Channels, timebase, trigger and run control",
        ),
        InstrumentKind::DcSource => text(
            lang,
            "电压、电流、保护与输出控制",
            "Voltage, current, protection and output control",
        ),
        InstrumentKind::ElectronicLoad => text(
            lang,
            "CC/CV/CR/CP 模式与输入控制",
            "CC/CV/CR/CP modes and input control",
        ),
        InstrumentKind::Multimeter => text(
            lang,
            "测量功能、量程、分辨率与 NPLC",
            "Functions, range, resolution and NPLC",
        ),
        InstrumentKind::Generic => text(lang, "原始 SCPI 控制", "Raw SCPI control"),
        InstrumentKind::DebugProbe => text(
            lang,
            "Halt/Run/复位、烧录、内存与 RTT",
            "Halt/run/reset, flash, memory and RTT",
        ),
        InstrumentKind::UsbBridge => {
            text(lang, "SPI / I2C / GPIO 收发", "SPI / I2C / GPIO transfers")
        }
        InstrumentKind::WiparseDongle => text(
            lang,
            "DAP Halt/烧录、UART 透传、I2C SCAN/读写",
            "DAP halt/flash, UART bridge, I2C scan/read/write",
        ),
    };
    [
        (
            text(lang, "参数设置", "Parameters"),
            text(
                lang,
                "设备信息、通信参数、能力与诊断",
                "Identity, communication, capabilities and diagnostics",
            ),
        ),
        (text(lang, "控制", "Control"), control),
        if matches!(
            kind,
            InstrumentKind::DebugProbe | InstrumentKind::UsbBridge | InstrumentKind::WiparseDongle
        ) {
            (
                text(lang, "日志", "Log"),
                instrument_acquisition_hint(lang, kind),
            )
        } else {
            (
                text(lang, "数据采集", "Data Acquisition"),
                text(
                    lang,
                    "单次/连续采样、实时曲线与 CSV",
                    "Single/continuous sampling, live plots and CSV",
                ),
            )
        },
    ]
}

fn setting_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).strong());
    ui.add(egui::Label::new(value).wrap());
    ui.end_row();
}

fn capability_badge(ui: &mut egui::Ui, tokens: &Tokens, label: impl Into<String>) {
    Frame::NONE
        .fill(tokens.surface_bg)
        .stroke(Stroke::new(1.0_f32, tokens.border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label.into()).small());
        });
}

fn kind_icon(kind: InstrumentKind) -> &'static str {
    match kind {
        InstrumentKind::Oscilloscope => "OSC",
        InstrumentKind::DcSource => "SRC",
        InstrumentKind::ElectronicLoad => "LOAD",
        InstrumentKind::Multimeter => "DMM",
        InstrumentKind::DebugProbe => "PROBE",
        InstrumentKind::UsbBridge => "FT42",
        InstrumentKind::WiparseDongle => "DONG",
        InstrumentKind::Generic => "SCPI",
    }
}

fn resource_address_hint(kind: InstrumentKind) -> &'static str {
    match kind {
        InstrumentKind::DebugProbe => "probe://jlink/serial=...",
        InstrumentKind::UsbBridge => "bridge://ft4222/serial=...",
        InstrumentKind::WiparseDongle => "dongle://wiparse/serial=...",
        _ => "USB0::0x0699::...::INSTR",
    }
}

fn resource_empty_prompt(lang: Lang, kind: InstrumentKind) -> &'static str {
    match kind {
        InstrumentKind::DebugProbe => {
            text(lang, "选择或输入探针地址", "Select or enter probe address")
        }
        InstrumentKind::UsbBridge => {
            text(lang, "选择或输入桥地址", "Select or enter bridge address")
        }
        InstrumentKind::WiparseDongle => text(
            lang,
            "选择或输入 dongle 地址",
            "Select or enter dongle address",
        ),
        _ => text(lang, "选择或输入 VISA 地址", "Select or enter VISA address"),
    }
}

fn append_io_log(log: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if !log.is_empty() && !log.ends_with('\n') {
        log.push('\n');
    }
    log.push_str(text);
    const MAX: usize = 32_768;
    if log.len() > MAX {
        let drain = log.len() - 24_576;
        log.drain(..drain);
    }
}

fn note_activity(slot: &mut String, text: &str) {
    let one = text.trim().replace('\n', " ");
    if one.is_empty() {
        return;
    }
    *slot = if one.chars().count() > 72 {
        format!("{}…", one.chars().take(71).collect::<String>())
    } else {
        one
    };
}

struct HudTokens {
    cyan: Color32,
    dim: Color32,
    ok: Color32,
    warn: Color32,
    panel: Color32,
    line: Color32,
}

fn hud_tokens(tokens: &Tokens) -> HudTokens {
    HudTokens {
        cyan: Color32::from_rgb(0x4A, 0xE3, 0xFF),
        dim: Color32::from_rgba_unmultiplied(0x7A, 0xC8, 0xE0, 160),
        ok: tokens.success,
        warn: tokens.warning,
        panel: Color32::from_rgb(0x07, 0x10, 0x18),
        line: Color32::from_rgba_unmultiplied(0x4A, 0xE3, 0xFF, 55),
    }
}

fn hud_chip(ui: &mut egui::Ui, hud: &HudTokens, label: impl Into<String>, color: Color32) {
    Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            28,
        ))
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label.into()).small().monospace().color(color));
        });
}

fn paint_hud_backdrop(painter: &egui::Painter, rect: Rect, hud: &HudTokens, t: f32) {
    painter.rect_filled(rect, CornerRadius::same(8), hud.panel);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, hud.line),
        egui::StrokeKind::Inside,
    );
    let step = 22.0;
    let mut x = rect.left();
    while x < rect.right() {
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 12)),
        );
        x += step;
    }
    let mut y = rect.top();
    while y < rect.bottom() {
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 10)),
        );
        y += step;
    }
    let scan = rect.top() + (t * 48.0).rem_euclid(rect.height().max(1.0));
    painter.line_segment(
        [
            egui::pos2(rect.left(), scan),
            egui::pos2(rect.right(), scan),
        ],
        Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 40)),
    );
}

fn paint_control_pipeline(
    ui: &mut egui::Ui,
    lang: Lang,
    hud: &HudTokens,
    t: f32,
    sessions: usize,
    live: usize,
    scanning: bool,
) {
    let nodes = [
        (
            text(lang, "扫描", "SCAN"),
            if scanning { hud.warn } else { hud.cyan },
            scanning,
        ),
        (text(lang, "识别", "IDENT"), hud.cyan, sessions > 0),
        (
            text(lang, "会话", "LINK"),
            if sessions > 0 { hud.ok } else { hud.dim },
            sessions > 0,
        ),
        (
            text(lang, "控制", "CTRL"),
            if live > 0 { hud.ok } else { hud.cyan },
            live > 0,
        ),
    ];
    let pulse = 0.55 + 0.45 * (t * 3.2).sin();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (i, (label, color, on)) in nodes.iter().enumerate() {
            if i > 0 {
                let w = 28.0;
                let (r, _) = ui.allocate_exact_size(egui::vec2(w, 28.0), egui::Sense::hover());
                let y = r.center().y;
                ui.painter().line_segment(
                    [
                        egui::pos2(r.left() + 2.0, y),
                        egui::pos2(r.right() - 2.0, y),
                    ],
                    Stroke::new(1.2_f32, hud.line),
                );
                let dash = r.left() + (t * 40.0).rem_euclid(w);
                ui.painter().circle_filled(
                    egui::pos2(dash, y),
                    2.2,
                    Color32::from_rgba_unmultiplied(hud.cyan.r(), hud.cyan.g(), hud.cyan.b(), 180),
                );
            }
            let fill = if *on {
                Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    (40.0 + 50.0 * pulse) as u8,
                )
            } else {
                Color32::from_rgba_unmultiplied(74, 227, 255, 16)
            };
            Frame::NONE
                .fill(fill)
                .stroke(Stroke::new(1.0_f32, *color))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(6, 5))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(*label)
                            .small()
                            .monospace()
                            .strong()
                            .color(*color),
                    );
                });
        }
    });
}

struct TwinSourceCh {
    on: bool,
    set_v: f64,
    set_i: f64,
    meas_v: Option<(f64, String)>,
    meas_i: Option<(f64, String)>,
    meas_w: Option<(f64, String)>,
}

enum TwinFace {
    Scope {
        channels: u8,
        channel_on: [bool; 4],
        timebase: f64,
        trigger: String,
        wave: Vec<f32>,
        meas: Option<String>,
    },
    DcSource {
        channels: u8,
        rows: Vec<TwinSourceCh>,
    },
    Load {
        mode: String,
        level: f64,
        input: bool,
        voltage: Option<(f64, String)>,
        current: Option<(f64, String)>,
        power: Option<(f64, String)>,
    },
    Dmm {
        function: String,
        unit: String,
        autorange: bool,
        reading: Option<(f64, String)>,
    },
    Probe {
        chip: String,
        rtt: bool,
        rtt_ch: u32,
        speed_khz: u32,
    },
    Bridge {
        tab: u8,
        spi_hz: u32,
        spi_mode: u8,
        i2c_addr: String,
        gpio_pin: u8,
        gpio_out: bool,
        gpio_value: bool,
    },
    Dongle {
        tab: u8,
        host: String,
        uart_baud: u32,
        i2c_hz: u32,
        rtt: bool,
    },
    Generic {
        cmd: String,
    },
}

struct TwinSnap {
    id: u64,
    kind: InstrumentKind,
    name: String,
    manufacturer: String,
    serial: String,
    resource: String,
    status: String,
    status_color: Color32,
    params: Vec<(String, String)>,
    activity: String,
    live: bool,
    photo: Option<egui::TextureHandle>,
    face: TwinFace,
}

fn latest_pair(
    latest: &HashMap<(u64, String), Reading>,
    id: u64,
    key: &str,
) -> Option<(f64, String)> {
    latest
        .get(&(id, key.to_string()))
        .map(|r| (r.value, r.unit.clone()))
}

fn twin_face_of(
    device: &DeviceUi,
    latest: &HashMap<(u64, String), Reading>,
    wave: Option<&WaveformTrace>,
) -> TwinFace {
    let id = device.id;
    match device.kind {
        InstrumentKind::Oscilloscope => TwinFace::Scope {
            channels: device.capabilities.channels.max(1).min(4),
            channel_on: device.controls.scope_channel_on,
            timebase: device.controls.scope_timebase,
            trigger: format!(
                "{} {}",
                device.controls.trigger_source, device.controls.trigger_slope
            ),
            wave: downsample_wave_y(wave, 48),
            meas: device
                .controls
                .scope_meas_results
                .iter()
                .flatten()
                .next()
                .cloned(),
        },
        InstrumentKind::DcSource => {
            let n = device.capabilities.channels.max(1).min(4);
            let mut rows = Vec::with_capacity(n as usize);
            for i in 0..n as usize {
                let ch = i + 1;
                rows.push(TwinSourceCh {
                    on: false, // no physical readback
                    set_v: device.controls.source_voltages[i],
                    set_i: device.controls.source_currents[i],
                    meas_v: latest_pair(latest, id, &format!("CH{ch} Voltage")),
                    meas_i: latest_pair(latest, id, &format!("CH{ch} Current")),
                    meas_w: latest_pair(latest, id, &format!("CH{ch} Power")),
                });
            }
            TwinFace::DcSource { channels: n, rows }
        }
        InstrumentKind::ElectronicLoad => TwinFace::Load {
            mode: device.controls.load_mode.clone(),
            level: device.controls.load_level,
            input: false, // no physical readback
            voltage: latest_pair(latest, id, "Voltage"),
            current: latest_pair(latest, id, "Current"),
            power: latest_pair(latest, id, "Power"),
        },
        InstrumentKind::Multimeter => TwinFace::Dmm {
            function: device.controls.dmm_function.label().to_owned(),
            unit: device.controls.dmm_function.unit().to_owned(),
            autorange: device.controls.dmm_autorange,
            reading: latest_pair(latest, id, device.controls.dmm_function.scpi()),
        },
        InstrumentKind::DebugProbe => TwinFace::Probe {
            chip: if device.controls.probe_chip.trim().is_empty() {
                "AUTO".into()
            } else {
                device.controls.probe_chip.clone()
            },
            rtt: device.controls.probe_rtt_on,
            rtt_ch: device.controls.probe_rtt_channel,
            speed_khz: device.controls.probe_speed_khz,
        },
        InstrumentKind::UsbBridge => TwinFace::Bridge {
            tab: device.controls.bridge_tab,
            spi_hz: device.controls.bridge_spi_hz,
            spi_mode: device.controls.bridge_spi_mode,
            i2c_addr: device.controls.bridge_i2c_addr.clone(),
            gpio_pin: device.controls.bridge_gpio_pin,
            gpio_out: device.controls.bridge_gpio_out,
            gpio_value: device.controls.bridge_gpio_value,
        },
        InstrumentKind::WiparseDongle => TwinFace::Dongle {
            tab: device.controls.dongle_tab,
            host: device.controls.dongle_host.clone(),
            uart_baud: device.controls.dongle_uart_baud,
            i2c_hz: device.controls.dongle_i2c_hz,
            rtt: device.controls.probe_rtt_on || device.controls.dongle_uart_listen,
        },
        InstrumentKind::Generic => TwinFace::Generic {
            cmd: device.controls.console.clone(),
        },
    }
}

fn downsample_wave_y(wave: Option<&WaveformTrace>, n: usize) -> Vec<f32> {
    let Some(trace) = wave else {
        return Vec::new();
    };
    if trace.y.is_empty() || n < 2 {
        return Vec::new();
    }
    let len = trace.y.len();
    let mut ymin = f64::INFINITY;
    let mut ymax = f64::NEG_INFINITY;
    for &y in trace.y.iter() {
        ymin = ymin.min(y);
        ymax = ymax.max(y);
    }
    let span = (ymax - ymin).max(1e-12);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let idx = i * (len.saturating_sub(1)) / (n - 1);
        out.push(((trace.y[idx] - ymin) / span) as f32);
    }
    out
}

fn twin_face_json(face: &TwinFace) -> serde_json::Value {
    let meas = |p: &Option<(f64, String)>| {
        p.as_ref()
            .map(|(v, u)| serde_json::json!({ "value": v, "unit": u }))
            .unwrap_or(serde_json::Value::Null)
    };
    match face {
        TwinFace::Scope {
            channels,
            channel_on,
            timebase,
            trigger,
            wave,
            meas: scope_meas,
        } => serde_json::json!({
            "type": "oscilloscope",
            "channels": channels,
            "channel_on": channel_on,
            "timebase_s": timebase,
            "trigger": trigger,
            "measure": scope_meas,
            "wave": wave,
        }),
        TwinFace::DcSource { channels, rows } => serde_json::json!({
            "type": "dc_source",
            "channels": channels,
            "rows": rows.iter().enumerate().map(|(i, r)| serde_json::json!({
                "channel": i + 1,
                "output": null, "physical_verified":false,
                "set_v": r.set_v,
                "set_i": r.set_i,
                "meas_v": meas(&r.meas_v),
                "meas_i": meas(&r.meas_i),
                "meas_w": meas(&r.meas_w),
            })).collect::<Vec<_>>(),
        }),
        TwinFace::Load {
            mode,
            level,
            input:_,
            voltage,
            current,
            power,
        } => serde_json::json!({
            "type": "electronic_load",
            "mode": mode,
            "level": level,
            "input": null,"physical_verified":false,
            "voltage": meas(voltage),
            "current": meas(current),
            "power": meas(power),
        }),
        TwinFace::Dmm {
            function,
            unit,
            autorange,
            reading,
        } => serde_json::json!({
            "type": "multimeter",
            "function": function,
            "unit": unit,
            "autorange": autorange,
            "reading": meas(reading),
        }),
        TwinFace::Probe {
            chip,
            rtt,
            rtt_ch,
            speed_khz,
        } => serde_json::json!({
            "type": "debug_probe",
            "chip": chip,
            "rtt": rtt,
            "rtt_channel": rtt_ch,
            "speed_khz": speed_khz,
        }),
        TwinFace::Bridge {
            tab,
            spi_hz,
            spi_mode,
            i2c_addr,
            gpio_pin,
            gpio_out,
            gpio_value,
        } => serde_json::json!({
            "type": "usb_bridge",
            "bus": match *tab { 1 => "i2c", 2 => "gpio", _ => "spi" },
            "spi_hz": spi_hz,
            "spi_mode": spi_mode,
            "i2c_addr": i2c_addr,
            "gpio_pin": gpio_pin,
            "gpio_out": gpio_out,
            "gpio_value": gpio_value,
        }),
        TwinFace::Dongle {
            tab,
            host,
            uart_baud,
            i2c_hz,
            rtt,
        } => serde_json::json!({
            "type": "wiparse_dongle",
            "channel": match *tab { 1 => "uart", 2 => "i2c", _ => "dap" },
            "host": host,
            "uart_baud": uart_baud,
            "i2c_hz": i2c_hz,
            "live": rtt,
        }),
        TwinFace::Generic { cmd } => serde_json::json!({
            "type": "generic",
            "scpi": cmd,
        }),
    }
}

fn twin_unit_size(face: &TwinFace) -> egui::Vec2 {
    match face {
        TwinFace::DcSource { channels, .. } => {
            let n = (*channels as f32).max(1.0);
            egui::vec2(248.0, 102.0 + n * 24.0 + 26.0)
        }
        TwinFace::Scope { .. } => egui::vec2(244.0, 154.0),
        TwinFace::Dmm { .. } => egui::vec2(224.0, 138.0),
        TwinFace::Load { .. } => egui::vec2(228.0, 146.0),
        TwinFace::Probe { .. } | TwinFace::Bridge { .. } | TwinFace::Dongle { .. } => {
            egui::vec2(216.0, 132.0)
        }
        TwinFace::Generic { .. } => egui::vec2(204.0, 122.0),
    }
}

fn paint_digital_twin_lab(
    ui: &egui::Ui,
    rect: Rect,
    lang: Lang,
    tokens: &Tokens,
    hud: &HudTokens,
    t: f32,
    snaps: &[TwinSnap],
    scanning: bool,
) -> Option<u64> {
    let painter = ui.painter_at(rect);
    paint_twin_floor(&painter, rect, t);

    let hub = Rect::from_center_size(
        egui::pos2(rect.center().x, rect.bottom() - rect.height() * 0.18),
        egui::vec2(132.0, 72.0),
    );
    paint_twin_hub(&painter, hub, hud, t, snaps.len(), scanning, lang);

    if snaps.is_empty() {
        painter.text(
            egui::pos2(rect.center().x, rect.center().y - 12.0),
            egui::Align2::CENTER_CENTER,
            text(
                lang,
                "等待链路  ·  扫描并连接后，工位孪生将在此展开",
                "AWAITING LINK  ·  scan and connect to populate the bench",
            ),
            egui::FontId::monospace(13.0),
            hud.dim,
        );
        return None;
    }

    let n = snaps.len() as f32;
    let scale = match snaps.len() {
        0..=3 => 1.0,
        4 => 0.92,
        5 => 0.86,
        _ => 0.78,
    };
    let rx = (rect.width() * 0.36).max(150.0);
    let ry = (rect.height() * 0.30).max(96.0);
    let origin = egui::pos2(rect.center().x, rect.center().y + rect.height() * 0.02);
    let hub_top = egui::pos2(hub.center().x, hub.top());
    let mut clicked = None;
    for (i, snap) in snaps.iter().enumerate() {
        let ang =
            -std::f32::consts::FRAC_PI_2 + (i as f32 + 0.5) * (std::f32::consts::TAU / n.max(1.0));
        let size = twin_unit_size(&snap.face) * scale;
        let mut center = egui::pos2(origin.x + rx * ang.cos(), origin.y + ry * ang.sin() * 0.72);
        center.x = center.x.clamp(
            rect.left() + size.x * 0.5 + 10.0,
            rect.right() - size.x * 0.5 - 10.0,
        );
        center.y = center
            .y
            .clamp(rect.top() + size.y * 0.5 + 8.0, hub.top() - size.y * 0.45);
        let card = Rect::from_center_size(center, size);
        let card_bottom = egui::pos2(card.center().x, card.bottom());
        paint_twin_link(&painter, hub_top, card_bottom, hud, t, i, snap.live);
        paint_iso_twin_unit(&painter, card, snap, hud, tokens, t);
        let hit = ui.interact(
            card.expand(6.0),
            ui.id().with(("twin-unit", snap.id)),
            egui::Sense::click(),
        );
        if hit.hovered() {
            painter.rect_stroke(
                card.expand(4.0),
                CornerRadius::same(6),
                Stroke::new(1.6_f32, hud.cyan),
                egui::StrokeKind::Outside,
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if hit.clicked() {
            clicked = Some(snap.id);
        }
    }
    clicked
}

fn paint_twin_floor(painter: &egui::Painter, rect: Rect, t: f32) {
    let floor = Rect::from_min_max(
        egui::pos2(rect.left() + 18.0, rect.top() + 8.0),
        egui::pos2(rect.right() - 18.0, rect.bottom() - 8.0),
    );
    painter.rect_filled(
        floor,
        CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(4, 14, 22, 160),
    );
    let vanish = egui::pos2(floor.center().x, floor.top() + 10.0);
    for i in 0..14 {
        let x = floor.left() + floor.width() * (i as f32 / 13.0);
        painter.line_segment(
            [egui::pos2(x, floor.bottom()), vanish],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 18)),
        );
    }
    for i in 0..8 {
        let k = i as f32 / 7.0;
        let y = floor.bottom() - (floor.height() * 0.72) * (k * k);
        let inset = 10.0 + k * floor.width() * 0.22;
        painter.line_segment(
            [
                egui::pos2(floor.left() + inset, y),
                egui::pos2(floor.right() - inset, y),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 22)),
        );
    }
    let scan = floor.top() + (t * 36.0).rem_euclid(floor.height().max(1.0));
    painter.line_segment(
        [
            egui::pos2(floor.left(), scan),
            egui::pos2(floor.right(), scan),
        ],
        Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 28)),
    );
}

fn paint_twin_hub(
    painter: &egui::Painter,
    rect: Rect,
    hud: &HudTokens,
    t: f32,
    sessions: usize,
    scanning: bool,
    lang: Lang,
) {
    let pulse = 0.45 + 0.55 * (t * 2.6).sin().abs();
    painter.circle_filled(
        rect.center(),
        46.0 + 4.0 * pulse,
        Color32::from_rgba_unmultiplied(74, 227, 255, (18.0 + 22.0 * pulse) as u8),
    );
    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(8, 22, 34));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.4_f32, hud.cyan),
        egui::StrokeKind::Inside,
    );
    painter.text(
        egui::pos2(rect.center().x, rect.top() + 16.0),
        egui::Align2::CENTER_CENTER,
        "WIPARSE",
        egui::FontId::monospace(12.0),
        hud.cyan,
    );
    painter.text(
        egui::pos2(rect.center().x, rect.center().y + 4.0),
        egui::Align2::CENTER_CENTER,
        text(lang, "工位核心", "STATION CORE"),
        egui::FontId::monospace(10.0),
        hud.dim,
    );
    painter.text(
        egui::pos2(rect.center().x, rect.bottom() - 14.0),
        egui::Align2::CENTER_CENTER,
        if scanning {
            text(lang, "扫描中…", "SCANNING…").to_owned()
        } else {
            format!("{sessions} LINK")
        },
        egui::FontId::monospace(10.0),
        if scanning { hud.warn } else { hud.ok },
    );
}

fn paint_twin_link(
    painter: &egui::Painter,
    from: egui::Pos2,
    to: egui::Pos2,
    hud: &HudTokens,
    t: f32,
    index: usize,
    live: bool,
) {
    let mid = egui::pos2((from.x + to.x) * 0.5, (from.y + to.y) * 0.5 - 18.0);
    painter.add(egui::Shape::line(
        vec![from, mid, to],
        Stroke::new(
            1.2_f32,
            if live {
                Color32::from_rgba_unmultiplied(48, 209, 88, 140)
            } else {
                hud.line
            },
        ),
    ));
    let phase = (t * 0.55 + index as f32 * 0.17).rem_euclid(1.0);
    let p = if phase < 0.5 {
        from.lerp(mid, phase * 2.0)
    } else {
        mid.lerp(to, (phase - 0.5) * 2.0)
    };
    painter.circle_filled(
        p,
        if live { 3.4 } else { 2.2 },
        if live { hud.ok } else { hud.cyan },
    );
}

fn paint_iso_twin_unit(
    painter: &egui::Painter,
    rect: Rect,
    snap: &TwinSnap,
    hud: &HudTokens,
    tokens: &Tokens,
    t: f32,
) {
    let depth = 10.0;
    let front = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top() + depth),
        egui::pos2(rect.right() - depth, rect.bottom()),
    );
    let top = [
        egui::pos2(front.left(), front.top()),
        egui::pos2(front.left() + depth, front.top() - depth),
        egui::pos2(front.right() + depth, front.top() - depth),
        egui::pos2(front.right(), front.top()),
    ];
    let side = [
        egui::pos2(front.right(), front.top()),
        egui::pos2(front.right() + depth, front.top() - depth),
        egui::pos2(front.right() + depth, front.bottom() - depth),
        egui::pos2(front.right(), front.bottom()),
    ];
    let (top_fill, side_fill, face_fill) = twin_chassis_colors(snap.kind);
    painter.add(egui::Shape::convex_polygon(
        top.to_vec(),
        top_fill,
        Stroke::new(1.0_f32, hud.line),
    ));
    painter.add(egui::Shape::convex_polygon(
        side.to_vec(),
        side_fill,
        Stroke::new(1.0_f32, hud.line),
    ));
    painter.rect_filled(front, CornerRadius::ZERO, face_fill);
    painter.rect_stroke(
        front,
        CornerRadius::ZERO,
        Stroke::new(1.0_f32, hud.line),
        egui::StrokeKind::Inside,
    );
    if let Some(tex) = &snap.photo {
        let stamp = Rect::from_min_size(
            egui::pos2(top[1].x + 4.0, top[1].y + 2.0),
            egui::vec2(28.0, 18.0),
        );
        painter.image(
            tex.id(),
            stamp,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    let header = Rect::from_min_size(front.min, egui::vec2(front.width(), 18.0));
    painter.text(
        egui::pos2(header.left() + 8.0, header.center().y),
        egui::Align2::LEFT_CENTER,
        format!(
            "{}  {}",
            kind_icon(snap.kind),
            truncate_chars(&snap.name, 16)
        ),
        egui::FontId::monospace(10.0),
        tokens.text_primary,
    );
    painter.text(
        egui::pos2(header.right() - 8.0, header.center().y),
        egui::Align2::RIGHT_CENTER,
        &snap.status,
        egui::FontId::monospace(9.0),
        snap.status_color,
    );

    let body = Rect::from_min_max(
        egui::pos2(front.left() + 6.0, front.top() + 20.0),
        egui::pos2(front.right() - 6.0, front.bottom() - 4.0),
    );
    paint_twin_face(painter, body, snap, hud, t);

    if snap.live {
        let pulse = 0.4 + 0.6 * (t * 4.0).sin().abs();
        painter.rect_filled(
            Rect::from_min_size(front.min, egui::vec2(3.0, front.height())),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(
                hud.ok.r(),
                hud.ok.g(),
                hud.ok.b(),
                (80.0 + 140.0 * pulse) as u8,
            ),
        );
    }
    let _ = (
        &snap.manufacturer,
        &snap.activity,
        &snap.params,
        &snap.serial,
        &snap.resource,
    );
}

fn twin_chassis_colors(kind: InstrumentKind) -> (Color32, Color32, Color32) {
    match kind {
        InstrumentKind::DcSource => (
            Color32::from_rgb(28, 32, 36),
            Color32::from_rgb(16, 18, 22),
            Color32::from_rgb(18, 20, 24),
        ),
        InstrumentKind::Oscilloscope => (
            Color32::from_rgb(10, 36, 52),
            Color32::from_rgb(6, 22, 34),
            Color32::from_rgb(5, 12, 20),
        ),
        InstrumentKind::ElectronicLoad => (
            Color32::from_rgb(36, 24, 16),
            Color32::from_rgb(22, 14, 10),
            Color32::from_rgb(16, 12, 10),
        ),
        InstrumentKind::Multimeter => (
            Color32::from_rgb(42, 36, 18),
            Color32::from_rgb(26, 22, 12),
            Color32::from_rgb(20, 18, 10),
        ),
        InstrumentKind::DebugProbe => (
            Color32::from_rgb(18, 40, 32),
            Color32::from_rgb(10, 24, 20),
            Color32::from_rgb(8, 16, 14),
        ),
        InstrumentKind::UsbBridge => (
            Color32::from_rgb(16, 32, 24),
            Color32::from_rgb(10, 20, 16),
            Color32::from_rgb(8, 14, 12),
        ),
        InstrumentKind::WiparseDongle => (
            Color32::from_rgb(20, 28, 44),
            Color32::from_rgb(12, 18, 32),
            Color32::from_rgb(8, 12, 22),
        ),
        InstrumentKind::Generic => (
            Color32::from_rgb(10, 36, 52),
            Color32::from_rgb(6, 22, 34),
            Color32::from_rgb(5, 12, 20),
        ),
    }
}

fn paint_twin_face(painter: &egui::Painter, rect: Rect, snap: &TwinSnap, hud: &HudTokens, t: f32) {
    match &snap.face {
        TwinFace::DcSource { channels, rows } => {
            paint_face_dc_source(painter, rect, *channels, rows, hud, snap.live, t);
        }
        TwinFace::Scope {
            channels,
            channel_on,
            timebase,
            trigger,
            wave,
            meas,
        } => {
            paint_face_scope(
                painter,
                rect,
                *channels,
                *channel_on,
                *timebase,
                trigger,
                wave,
                meas.as_deref(),
                hud,
                snap.live,
                t,
            );
        }
        TwinFace::Load {
            mode,
            level,
            input,
            voltage,
            current,
            power,
        } => {
            paint_face_load(
                painter,
                rect,
                mode,
                *level,
                *input,
                voltage.as_ref(),
                current.as_ref(),
                power.as_ref(),
                hud,
                snap.live,
                t,
            );
        }
        TwinFace::Dmm {
            function,
            unit,
            autorange,
            reading,
        } => {
            paint_face_dmm(
                painter,
                rect,
                function,
                unit,
                *autorange,
                reading.as_ref(),
                hud,
                snap.live,
                t,
            );
        }
        TwinFace::Probe {
            chip,
            rtt,
            rtt_ch,
            speed_khz,
        } => {
            paint_face_probe(painter, rect, chip, *rtt, *rtt_ch, *speed_khz, hud, t);
        }
        TwinFace::Bridge {
            tab,
            spi_hz,
            spi_mode,
            i2c_addr,
            gpio_pin,
            gpio_out,
            gpio_value,
        } => {
            paint_face_bridge(
                painter,
                rect,
                *tab,
                *spi_hz,
                *spi_mode,
                i2c_addr,
                *gpio_pin,
                *gpio_out,
                *gpio_value,
                hud,
                t,
            );
        }
        TwinFace::Dongle {
            tab,
            host,
            uart_baud,
            i2c_hz,
            rtt,
        } => {
            paint_face_dongle(painter, rect, *tab, host, *uart_baud, *i2c_hz, *rtt, hud);
        }
        TwinFace::Generic { cmd } => {
            paint_lcd_panel(painter, rect.shrink2(egui::vec2(0.0, 6.0)), LcdTint::Green);
            painter.text(
                egui::pos2(rect.left() + 8.0, rect.top() + 10.0),
                egui::Align2::LEFT_TOP,
                "SCPI",
                egui::FontId::monospace(9.0),
                lcd_dim(LcdTint::Green),
            );
            painter.text(
                egui::pos2(rect.left() + 8.0, rect.center().y + 4.0),
                egui::Align2::LEFT_CENTER,
                truncate_chars(cmd, 22),
                egui::FontId::monospace(11.0),
                lcd_lit(LcdTint::Green),
            );
        }
    }
}

#[derive(Clone, Copy)]
enum LcdTint {
    Amber,
    Green,
    Scope,
}

fn lcd_lit(tint: LcdTint) -> Color32 {
    match tint {
        LcdTint::Amber => Color32::from_rgb(0xFF, 0xC2, 0x4A),
        LcdTint::Green => Color32::from_rgb(0x5C, 0xFF, 0x8A),
        LcdTint::Scope => Color32::from_rgb(0x4A, 0xE3, 0xFF),
    }
}

fn lcd_dim(tint: LcdTint) -> Color32 {
    match tint {
        LcdTint::Amber => Color32::from_rgba_unmultiplied(0xFF, 0xC2, 0x4A, 120),
        LcdTint::Green => Color32::from_rgba_unmultiplied(0x5C, 0xFF, 0x8A, 120),
        LcdTint::Scope => Color32::from_rgba_unmultiplied(0x4A, 0xE3, 0xFF, 120),
    }
}

fn lcd_fill(tint: LcdTint) -> Color32 {
    match tint {
        LcdTint::Amber => Color32::from_rgb(18, 14, 6),
        LcdTint::Green => Color32::from_rgb(6, 20, 12),
        LcdTint::Scope => Color32::from_rgb(4, 16, 24),
    }
}

fn paint_lcd_panel(painter: &egui::Painter, rect: Rect, tint: LcdTint) {
    painter.rect_filled(rect, CornerRadius::same(2), lcd_fill(tint));
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(20, 20, 16, 180)),
        egui::StrokeKind::Inside,
    );
    let glass = Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.top() + 1.0),
        egui::pos2(rect.right() - 1.0, rect.top() + 5.0),
    );
    painter.rect_filled(
        glass,
        CornerRadius::same(1),
        Color32::from_rgba_unmultiplied(255, 255, 255, 12),
    );
}

fn paint_face_dc_source(
    painter: &egui::Painter,
    rect: Rect,
    channels: u8,
    rows: &[TwinSourceCh],
    hud: &HudTokens,
    live: bool,
    t: f32,
) {
    let jack_h = 22.0;
    let lcd = Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom() - jack_h));
    paint_lcd_panel(painter, lcd, LcdTint::Amber);
    let n = channels.max(1) as usize;
    let row_h = ((lcd.height() - 4.0) / n as f32).clamp(16.0, 24.0);
    for (i, row) in rows.iter().take(n).enumerate() {
        let y = lcd.top() + 4.0 + i as f32 * row_h;
        let (v, i_val, measured) = match (row.meas_v.as_ref(), row.meas_i.as_ref()) {
            (Some((v, _)), Some((a, _))) => (*v, *a, true),
            _ => (row.set_v, row.set_i, false),
        };
        let watts = row.meas_w.as_ref().map(|(w, _)| *w).unwrap_or(v * i_val);
        let tag = if measured {
            if live {
                "MEAS"
            } else {
                "HOLD"
            }
        } else {
            "SET"
        };
        let color = if row.on {
            lcd_lit(LcdTint::Amber)
        } else {
            lcd_dim(LcdTint::Amber)
        };
        painter.text(
            egui::pos2(lcd.left() + 6.0, y + 2.0),
            egui::Align2::LEFT_TOP,
            format!("CH{}", i + 1),
            egui::FontId::monospace(10.0),
            color,
        );
        painter.text(
            egui::pos2(lcd.left() + 34.0, y + 2.0),
            egui::Align2::LEFT_TOP,
            format!("{v:6.3}V  {i_val:5.3}A  {watts:5.2}W"),
            egui::FontId::monospace(10.0),
            color,
        );
        painter.text(
            egui::pos2(lcd.right() - 6.0, y + 2.0),
            egui::Align2::RIGHT_TOP,
            format!("? {tag}"),
            egui::FontId::monospace(10.0),
            if row.on {
                hud.ok
            } else {
                lcd_dim(LcdTint::Amber)
            },
        );
    }
    if live {
        let scan = lcd.top() + (t * 22.0).rem_euclid(lcd.height().max(1.0));
        painter.line_segment(
            [
                egui::pos2(lcd.left() + 2.0, scan),
                egui::pos2(lcd.right() - 2.0, scan),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 194, 74, 28)),
        );
    }
    let jack_area = Rect::from_min_max(egui::pos2(rect.left(), lcd.bottom() + 2.0), rect.max);
    let slot_w = jack_area.width() / n as f32;
    for i in 0..n {
        let cx = jack_area.left() + slot_w * (i as f32 + 0.5);
        let cy = jack_area.center().y;
        let on = rows.get(i).map(|r| r.on).unwrap_or(false);
        painter.circle_filled(
            egui::pos2(cx - 7.0, cy),
            4.2,
            Color32::from_rgb(176, 42, 42),
        );
        painter.circle_filled(egui::pos2(cx + 7.0, cy), 4.2, Color32::from_rgb(28, 28, 30));
        painter.circle_stroke(
            egui::pos2(cx - 7.0, cy),
            4.2,
            Stroke::new(1.0_f32, Color32::from_rgb(90, 20, 20)),
        );
        painter.circle_stroke(
            egui::pos2(cx + 7.0, cy),
            4.2,
            Stroke::new(1.0_f32, Color32::from_rgb(60, 60, 64)),
        );
        let led = if on {
            hud.ok
        } else {
            Color32::from_rgb(32, 40, 32)
        };
        painter.circle_filled(egui::pos2(cx, cy - 8.0), 2.2, led);
        painter.text(
            egui::pos2(cx, jack_area.bottom() - 1.0),
            egui::Align2::CENTER_BOTTOM,
            format!("{}", i + 1),
            egui::FontId::monospace(8.0),
            hud.dim,
        );
    }
}

const SCOPE_CH_COLORS: [Color32; 4] = [
    Color32::from_rgb(0xFF, 0xD6, 0x0A),
    Color32::from_rgb(0x4A, 0xE3, 0xFF),
    Color32::from_rgb(0xFF, 0x6B, 0xC9),
    Color32::from_rgb(0x30, 0xD1, 0x58),
];

fn paint_face_scope(
    painter: &egui::Painter,
    rect: Rect,
    channels: u8,
    channel_on: [bool; 4],
    timebase: f64,
    trigger: &str,
    wave: &[f32],
    meas: Option<&str>,
    hud: &HudTokens,
    live: bool,
    t: f32,
) {
    let n = channels.max(1).min(4) as usize;
    let knobs_w = 28.0;
    let screen = Rect::from_min_max(rect.min, egui::pos2(rect.right() - knobs_w, rect.bottom()));
    paint_lcd_panel(painter, screen, LcdTint::Scope);
    for g in 1..4 {
        let x = screen.left() + screen.width() * (g as f32 / 4.0);
        painter.line_segment(
            [
                egui::pos2(x, screen.top() + 2.0),
                egui::pos2(x, screen.bottom() - 2.0),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 28)),
        );
        let y = screen.top() + screen.height() * (g as f32 / 4.0);
        painter.line_segment(
            [
                egui::pos2(screen.left() + 2.0, y),
                egui::pos2(screen.right() - 2.0, y),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(74, 227, 255, 28)),
        );
    }
    let mut pts = Vec::new();
    if wave.len() >= 2 {
        for (i, y01) in wave.iter().enumerate() {
            let x =
                screen.left() + 3.0 + (screen.width() - 6.0) * (i as f32 / (wave.len() - 1) as f32);
            let y = screen.bottom() - 4.0 - (screen.height() - 8.0) * y01;
            pts.push(egui::pos2(x, y));
        }
    } else {
        let amp = if live { 0.32 } else { 0.08 };
        for i in 0..36 {
            let k = i as f32 / 35.0;
            let x = screen.left() + 3.0 + (screen.width() - 6.0) * k;
            let y = screen.center().y + (t * 3.2 + k * 8.0).sin() * screen.height() * amp;
            pts.push(egui::pos2(x, y));
        }
    }
    let wave_color = SCOPE_CH_COLORS
        .iter()
        .enumerate()
        .find(|(i, _)| *i < n && channel_on[*i])
        .map(|(_, c)| *c)
        .unwrap_or(lcd_lit(LcdTint::Scope));
    painter.add(egui::Shape::line(pts, Stroke::new(1.4_f32, wave_color)));
    painter.text(
        egui::pos2(screen.left() + 6.0, screen.top() + 4.0),
        egui::Align2::LEFT_TOP,
        fmt_timebase(timebase),
        egui::FontId::monospace(9.0),
        lcd_dim(LcdTint::Scope),
    );
    painter.text(
        egui::pos2(screen.right() - 6.0, screen.top() + 4.0),
        egui::Align2::RIGHT_TOP,
        truncate_chars(trigger, 10),
        egui::FontId::monospace(9.0),
        lcd_dim(LcdTint::Scope),
    );
    if let Some(meas) = meas {
        painter.text(
            egui::pos2(screen.left() + 6.0, screen.bottom() - 4.0),
            egui::Align2::LEFT_BOTTOM,
            truncate_chars(meas, 18),
            egui::FontId::monospace(9.0),
            lcd_lit(LcdTint::Scope),
        );
    }
    let knob_col = Rect::from_min_max(egui::pos2(screen.right() + 4.0, rect.top()), rect.max);
    for i in 0..n {
        let y = knob_col.top() + 10.0 + i as f32 * 18.0;
        let on = channel_on.get(i).copied().unwrap_or(false);
        let color = if on {
            SCOPE_CH_COLORS[i]
        } else {
            Color32::from_rgb(40, 48, 52)
        };
        painter.circle_filled(egui::pos2(knob_col.center().x, y), 5.4, color);
        painter.circle_stroke(
            egui::pos2(knob_col.center().x, y),
            5.4,
            Stroke::new(1.0_f32, hud.line),
        );
        painter.text(
            egui::pos2(knob_col.center().x, y + 8.0),
            egui::Align2::CENTER_TOP,
            format!("{}", i + 1),
            egui::FontId::monospace(7.0),
            if on { SCOPE_CH_COLORS[i] } else { hud.dim },
        );
    }
}

fn paint_face_load(
    painter: &egui::Painter,
    rect: Rect,
    mode: &str,
    level: f64,
    input: bool,
    voltage: Option<&(f64, String)>,
    current: Option<&(f64, String)>,
    power: Option<&(f64, String)>,
    hud: &HudTokens,
    live: bool,
    t: f32,
) {
    let lcd = Rect::from_min_max(rect.min, egui::pos2(rect.right() - 36.0, rect.bottom()));
    paint_lcd_panel(painter, lcd, LcdTint::Amber);
    let color = if input {
        lcd_lit(LcdTint::Amber)
    } else {
        lcd_dim(LcdTint::Amber)
    };
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.top() + 6.0),
        egui::Align2::LEFT_TOP,
        format!(
            "{}  LVL {:.4}  {}",
            mode,
            level,
            "INPUT ?"
        ),
        egui::FontId::monospace(10.0),
        color,
    );
    let v = voltage
        .map(|(v, _)| format!("{v:7.3} V"))
        .unwrap_or_else(|| "  —.--- V".into());
    let a = current
        .map(|(a, _)| format!("{a:7.3} A"))
        .unwrap_or_else(|| "  —.--- A".into());
    let w = power
        .map(|(w, _)| format!("{w:7.2} W"))
        .unwrap_or_else(|| "  —.--- W".into());
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.center().y - 2.0),
        egui::Align2::LEFT_CENTER,
        format!("{v}   {a}"),
        egui::FontId::monospace(13.0),
        color,
    );
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.bottom() - 8.0),
        egui::Align2::LEFT_BOTTOM,
        if live { format!("{w}  MEAS") } else { w },
        egui::FontId::monospace(11.0),
        color,
    );
    if live {
        let scan = lcd.top() + (t * 18.0).rem_euclid(lcd.height().max(1.0));
        painter.line_segment(
            [
                egui::pos2(lcd.left() + 2.0, scan),
                egui::pos2(lcd.right() - 2.0, scan),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 194, 74, 24)),
        );
    }
    let sink = Rect::from_min_max(egui::pos2(lcd.right() + 4.0, rect.top() + 8.0), rect.max);
    painter.line_segment(
        [
            egui::pos2(sink.center().x, sink.top()),
            egui::pos2(sink.center().x, sink.bottom() - 10.0),
        ],
        Stroke::new(1.4_f32, hud.cyan),
    );
    painter.line_segment(
        [
            egui::pos2(sink.center().x - 10.0, sink.center().y),
            egui::pos2(sink.center().x + 10.0, sink.center().y),
        ],
        Stroke::new(1.4_f32, hud.cyan),
    );
    painter.circle_filled(
        egui::pos2(sink.center().x, sink.bottom() - 6.0),
        4.0,
        if input {
            hud.ok
        } else {
            Color32::from_rgb(40, 40, 40)
        },
    );
}

fn paint_face_dmm(
    painter: &egui::Painter,
    rect: Rect,
    function: &str,
    unit: &str,
    autorange: bool,
    reading: Option<&(f64, String)>,
    hud: &HudTokens,
    live: bool,
    t: f32,
) {
    let lcd = Rect::from_min_max(rect.min, egui::pos2(rect.right() - 34.0, rect.bottom()));
    paint_lcd_panel(painter, lcd, LcdTint::Green);
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.top() + 5.0),
        egui::Align2::LEFT_TOP,
        format!(
            "{function}  {}  {}",
            if autorange { "AUTO" } else { "MAN" },
            if live { "MEAS" } else { "HOLD" }
        ),
        egui::FontId::monospace(9.0),
        lcd_dim(LcdTint::Green),
    );
    let (digits, shown_unit) = if let Some((v, u)) = reading {
        (fmt_dmm_digits(*v), u.clone())
    } else {
        ("------".into(), unit.to_owned())
    };
    let blink = if live {
        0.75 + 0.25 * (t * 2.0).sin()
    } else {
        1.0
    };
    let mut color = lcd_lit(LcdTint::Green);
    color = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), (220.0 * blink) as u8);
    painter.text(
        egui::pos2(lcd.left() + 10.0, lcd.center().y + 6.0),
        egui::Align2::LEFT_CENTER,
        digits,
        egui::FontId::monospace(22.0),
        color,
    );
    painter.text(
        egui::pos2(lcd.right() - 8.0, lcd.bottom() - 8.0),
        egui::Align2::RIGHT_BOTTOM,
        shown_unit,
        egui::FontId::monospace(12.0),
        lcd_lit(LcdTint::Green),
    );
    let knob_c = egui::pos2(rect.right() - 16.0, rect.center().y);
    painter.circle_filled(knob_c, 12.0, Color32::from_rgb(28, 24, 12));
    painter.circle_stroke(knob_c, 12.0, Stroke::new(1.2_f32, hud.line));
    let ang: f32 = match function {
        "DC V" => -1.2,
        "AC V" => -0.5,
        "DC A" => 0.2,
        "AC A" => 0.8,
        "Ω" => 1.4,
        _ => 2.0,
    };
    painter.line_segment(
        [
            knob_c,
            egui::pos2(knob_c.x + ang.cos() * 9.0, knob_c.y + ang.sin() * 9.0),
        ],
        Stroke::new(1.6_f32, lcd_lit(LcdTint::Amber)),
    );
}

fn paint_face_probe(
    painter: &egui::Painter,
    rect: Rect,
    chip: &str,
    rtt: bool,
    rtt_ch: u32,
    speed_khz: u32,
    hud: &HudTokens,
    t: f32,
) {
    let lcd = Rect::from_min_max(rect.min, egui::pos2(rect.right() - 52.0, rect.bottom()));
    paint_lcd_panel(painter, lcd, LcdTint::Green);
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.top() + 6.0),
        egui::Align2::LEFT_TOP,
        format!("TGT  {}", truncate_chars(chip, 14)),
        egui::FontId::monospace(11.0),
        lcd_lit(LcdTint::Green),
    );
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.center().y + 4.0),
        egui::Align2::LEFT_CENTER,
        format!("{speed_khz} kHz"),
        egui::FontId::monospace(12.0),
        lcd_lit(LcdTint::Green),
    );
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.bottom() - 8.0),
        egui::Align2::LEFT_BOTTOM,
        if rtt {
            format!("RTT CH{rtt_ch}")
        } else {
            "RTT OFF".into()
        },
        egui::FontId::monospace(10.0),
        if rtt { hud.ok } else { lcd_dim(LcdTint::Green) },
    );
    let header = Rect::from_min_max(egui::pos2(lcd.right() + 6.0, rect.top() + 6.0), rect.max);
    let labels = ["SWDIO", "SWCLK", "GND", "VTref"];
    for (i, label) in labels.iter().enumerate() {
        let y = header.top() + 8.0 + i as f32 * 16.0;
        let pulse = if rtt {
            0.45 + 0.55 * (t * 5.0 + i as f32).sin().abs()
        } else {
            0.25
        };
        painter.line_segment(
            [
                egui::pos2(header.left(), y),
                egui::pos2(header.right() - 4.0, y),
            ],
            Stroke::new(
                1.2_f32,
                Color32::from_rgba_unmultiplied(
                    hud.cyan.r(),
                    hud.cyan.g(),
                    hud.cyan.b(),
                    (80.0 + 140.0 * pulse) as u8,
                ),
            ),
        );
        painter.circle_filled(egui::pos2(header.right() - 4.0, y), 2.4, hud.cyan);
        painter.text(
            egui::pos2(header.left(), y - 7.0),
            egui::Align2::LEFT_BOTTOM,
            *label,
            egui::FontId::monospace(7.0),
            hud.dim,
        );
    }
}

fn paint_face_dongle(
    painter: &egui::Painter,
    rect: Rect,
    tab: u8,
    host: &str,
    uart_baud: u32,
    i2c_hz: u32,
    live: bool,
    hud: &HudTokens,
) {
    paint_lcd_panel(painter, rect, LcdTint::Scope);
    let ch = match tab {
        1 => "UART",
        2 => "I2C",
        _ => "DAP",
    };
    painter.text(
        egui::pos2(rect.left() + 8.0, rect.top() + 6.0),
        egui::Align2::LEFT_TOP,
        format!("WIPARSE  {ch}"),
        egui::FontId::monospace(10.0),
        lcd_lit(LcdTint::Scope),
    );
    let line = match tab {
        1 => format!("{uart_baud} baud"),
        2 => format!("{} kHz", i2c_hz / 1000),
        _ => truncate_chars(host, 16).into(),
    };
    painter.text(
        egui::pos2(rect.left() + 8.0, rect.center().y + 2.0),
        egui::Align2::LEFT_CENTER,
        line,
        egui::FontId::monospace(12.0),
        lcd_lit(LcdTint::Scope),
    );
    painter.text(
        egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0),
        egui::Align2::LEFT_BOTTOM,
        if live { "LIVE" } else { "IDLE" },
        egui::FontId::monospace(10.0),
        if live {
            hud.ok
        } else {
            lcd_dim(LcdTint::Scope)
        },
    );
}

fn paint_face_bridge(
    painter: &egui::Painter,
    rect: Rect,
    tab: u8,
    spi_hz: u32,
    spi_mode: u8,
    i2c_addr: &str,
    gpio_pin: u8,
    gpio_out: bool,
    gpio_value: bool,
    hud: &HudTokens,
    t: f32,
) {
    let lcd = Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom() - 28.0));
    paint_lcd_panel(painter, lcd, LcdTint::Green);
    let bus = match tab {
        1 => "I2C",
        2 => "GPIO",
        _ => "SPI",
    };
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.top() + 6.0),
        egui::Align2::LEFT_TOP,
        format!("FT4222  {bus}"),
        egui::FontId::monospace(11.0),
        lcd_lit(LcdTint::Green),
    );
    let detail = match tab {
        1 => format!("ADDR 0x{i2c_addr}"),
        2 => format!(
            "P{gpio_pin} {} {}",
            if gpio_out { "OUT" } else { "IN" },
            if gpio_value { "1" } else { "0" }
        ),
        _ => format!("MODE {spi_mode}  {spi_hz} Hz"),
    };
    painter.text(
        egui::pos2(lcd.left() + 8.0, lcd.center().y + 6.0),
        egui::Align2::LEFT_CENTER,
        detail,
        egui::FontId::monospace(12.0),
        lcd_lit(LcdTint::Green),
    );
    let buses = ["SPI", "I2C", "GPIO"];
    let slot_w = rect.width() / 3.0;
    for (i, label) in buses.iter().enumerate() {
        let cx = rect.left() + slot_w * (i as f32 + 0.5);
        let y = rect.bottom() - 12.0;
        let on = tab as usize == i;
        painter.circle_filled(
            egui::pos2(cx - 14.0, y),
            3.2,
            if on {
                hud.ok
            } else {
                Color32::from_rgb(40, 48, 40)
            },
        );
        painter.text(
            egui::pos2(cx - 8.0, y),
            egui::Align2::LEFT_CENTER,
            *label,
            egui::FontId::monospace(9.0),
            if on { hud.cyan } else { hud.dim },
        );
        if on {
            let pulse = 0.4 + 0.6 * (t * 3.4).sin().abs();
            painter.circle_filled(
                egui::pos2(cx - 14.0, y),
                3.2 + pulse,
                Color32::from_rgba_unmultiplied(hud.ok.r(), hud.ok.g(), hud.ok.b(), 80),
            );
        }
    }
}

fn fmt_timebase(s: f64) -> String {
    if s >= 1.0 {
        format!("{s:.3}s/div")
    } else if s >= 1e-3 {
        format!("{:.3}ms/div", s * 1e3)
    } else if s >= 1e-6 {
        format!("{:.1}µs/div", s * 1e6)
    } else {
        format!("{:.0}ns/div", s * 1e9)
    }
}

fn fmt_dmm_digits(v: f64) -> String {
    let a = v.abs();
    let s = if a >= 1000.0 {
        format!("{v:8.2}")
    } else if a >= 100.0 {
        format!("{v:8.3}")
    } else if a >= 10.0 {
        format!("{v:8.4}")
    } else {
        format!("{v:8.5}")
    };
    s
}

fn truncate_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        s.to_owned()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

fn overview_type_card(
    ui: &mut egui::Ui,
    lang: Lang,
    tokens: &Tokens,
    selected: bool,
    sessions: usize,
) -> bool {
    let mut clicked = false;
    let frame = Frame::NONE
        .fill(if selected {
            Color32::from_rgba_unmultiplied(0x07, 0x18, 0x24, 255)
        } else {
            tokens.panel_bg
        })
        .stroke(Stroke::new(
            if selected { 2.0_f32 } else { 1.0_f32 },
            if selected {
                Color32::from_rgb(0x4A, 0xE3, 0xFF)
            } else {
                tokens.border
            },
        ))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(6, 6))
        .show(ui, |ui| {
            let content_width = ui.available_width().max(1.0);
            ui.set_min_width(content_width);
            ui.set_max_width(content_width);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(CARD_ICON_COLUMN_WIDTH, 0.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(egui::vec2(36.0, 28.0), egui::Sense::hover());
                        paint_mesh_icon(ui.painter(), icon_rect, selected);
                    },
                );
                ui.vertical(|ui| {
                    if ui
                        .selectable_label(
                            selected,
                            RichText::new(text(lang, "设备总览", "Control Mesh")).strong(),
                        )
                        .clicked()
                    {
                        clicked = true;
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} · {sessions}",
                            text(lang, "已连接会话", "Live sessions")
                        ))
                        .small()
                        .color(if sessions > 0 {
                            Color32::from_rgb(0x4A, 0xE3, 0xFF)
                        } else {
                            tokens.text_muted
                        }),
                    );
                    ui.label(
                        RichText::new(text(
                            lang,
                            "全部设备与控制流",
                            "All devices and control flow",
                        ))
                        .small()
                        .color(tokens.text_muted),
                    );
                });
            });
        });
    let bg = ui.interact(
        frame.response.rect,
        ui.id().with("overview-type-card"),
        egui::Sense::click(),
    );
    if bg.clicked() {
        clicked = true;
    }
    if bg.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    clicked
}

#[allow(dead_code)]
fn overview_device_tile(
    ui: &mut egui::Ui,
    lang: Lang,
    tokens: &Tokens,
    hud: &HudTokens,
    t: f32,
    tile_w: f32,
    tile_h: f32,
    device: &DeviceUi,
    busy_device: Option<u64>,
    busy_label: &str,
    latest: &HashMap<(u64, String), Reading>,
    photo: Option<&egui::TextureHandle>,
) -> bool {
    let (status, status_color) = overview_runtime_status(lang, device, busy_device, busy_label);
    let params = overview_param_lines(lang, device, latest);
    let mut opened = false;
    let frame = Frame::NONE
        .fill(Color32::from_rgb(0x05, 0x0C, 0x14))
        .stroke(Stroke::new(1.0_f32, hud.line))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.set_width((tile_w - 22.0).max(1.0));
            ui.set_min_height((tile_h - 22.0).max(1.0));
            ui.horizontal(|ui| {
                let glyph = ui.allocate_exact_size(egui::vec2(84.0, 72.0), egui::Sense::hover());
                if let Some(tex) = photo {
                    let img = egui::Image::from_texture(tex)
                        .fit_to_exact_size(egui::vec2(84.0, 72.0))
                        .corner_radius(CornerRadius::same(4));
                    ui.put(glyph.0, img);
                } else {
                    paint_device_glyph(ui.painter(), glyph.0, device.kind, hud, t);
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(kind_icon(device.kind))
                                .small()
                                .monospace()
                                .color(hud.cyan),
                        );
                        hud_chip(ui, hud, status, status_color);
                    });
                    let name = if device.identity.model.trim().is_empty() {
                        instrument_name(lang, device.kind).to_owned()
                    } else {
                        device.identity.model.clone()
                    };
                    ui.label(
                        RichText::new(name)
                            .strong()
                            .color(tokens.text_primary)
                            .size(14.0),
                    );
                    ui.label(
                        RichText::new(&device.identity.manufacturer)
                            .small()
                            .color(hud.dim),
                    );
                });
            });
            ui.add_space(4.0);
            let serial = if device.identity.serial.trim().is_empty() {
                short_resource(&device.resource)
            } else {
                format!("SN {}", device.identity.serial)
            };
            ui.label(RichText::new(serial).small().monospace().color(hud.dim));
            ui.label(
                RichText::new(short_resource(&device.resource))
                    .small()
                    .monospace()
                    .color(Color32::from_rgba_unmultiplied(74, 227, 255, 90)),
            );
            ui.add_space(6.0);
            for (k, v) in params.iter().take(4) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).small().monospace().color(hud.dim));
                    ui.label(RichText::new(v).small().monospace().color(hud.cyan));
                });
            }
            if !device.last_activity.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("▶ {}", device.last_activity))
                        .small()
                        .monospace()
                        .color(status_color),
                );
            }
        });
    let hit = ui.interact(
        frame.response.rect,
        ui.id().with(("overview-tile", device.id)),
        egui::Sense::click(),
    );
    if hit.hovered() {
        ui.painter().rect_stroke(
            frame.response.rect,
            CornerRadius::same(6),
            Stroke::new(1.6_f32, hud.cyan),
            egui::StrokeKind::Outside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if device.acquiring && !device.paused {
        let pulse = 0.35 + 0.65 * (t * 4.2).sin().abs();
        let edge = Rect::from_min_size(
            frame.response.rect.min,
            egui::vec2(3.0, frame.response.rect.height()),
        );
        ui.painter().rect_filled(
            edge,
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(
                hud.ok.r(),
                hud.ok.g(),
                hud.ok.b(),
                (70.0 + 140.0 * pulse) as u8,
            ),
        );
    }
    if hit.clicked() {
        opened = true;
    }
    opened
}

fn overview_runtime_status(
    lang: Lang,
    device: &DeviceUi,
    busy_device: Option<u64>,
    busy_label: &str,
) -> (String, Color32) {
    if busy_device == Some(device.id) {
        let label = if busy_label.trim().is_empty() {
            text(lang, "作业中", "BUSY").to_owned()
        } else {
            busy_label.to_owned()
        };
        return (label, Color32::from_rgb(0xFF, 0xD6, 0x0A));
    }
    if device.last_error.is_some(){return (text(lang,"需核对","Check").into(),Color32::from_rgb(220,128,52));}
    if device.acquiring && device.paused {
        return (
            text(lang, "保持", "HOLD").into(),
            Color32::from_rgb(0xFF, 0x9F, 0x0A),
        );
    }
    if device.acquiring {
        return (
            text(lang, "采集", "LIVE").into(),
            Color32::from_rgb(0x30, 0xD1, 0x58),
        );
    }
    if device.controls.probe_rtt_on {
        return ("RTT".into(), Color32::from_rgb(0x4A, 0xE3, 0xFF));
    }
    (
        text(lang, "已连接", "Connected").into(),
        Color32::from_rgb(0x7A, 0xC8, 0xE0),
    )
}

fn overview_status_key(device: &DeviceUi, busy_device: Option<u64>) -> &'static str {
    if busy_device == Some(device.id) {
        "busy"
    } else if device.last_error.is_some(){
        "error"
    } else if device.acquiring && device.paused {
        "hold"
    } else if device.acquiring {
        "live"
    } else if device.controls.probe_rtt_on {
        "rtt"
    } else {
        "standby"
    }
}

fn overview_param_lines(
    lang: Lang,
    device: &DeviceUi,
    latest: &HashMap<(u64, String), Reading>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let id = device.id;
    let fmt = |r: &Reading| format!("{:.4} {}", r.value, r.unit);
    match device.kind {
        InstrumentKind::Oscilloscope => {
            let ch: String = (0..4)
                .filter(|&i| device.controls.scope_channel_on[i])
                .map(|i| format!("CH{}", i + 1))
                .collect::<Vec<_>>()
                .join(" ");
            out.push((
                text(lang, "通道", "CH").into(),
                if ch.is_empty() { "—".into() } else { ch },
            ));
            out.push((
                "s/div".into(),
                format!("{:.3e}", device.controls.scope_timebase),
            ));
            out.push((
                text(lang, "触发", "TRG").into(),
                format!(
                    "{} {} {:.3}V",
                    device.controls.trigger_source,
                    device.controls.trigger_slope,
                    device.controls.trigger_level
                ),
            ));
            if let Some(meas) = device.controls.scope_meas_results.iter().flatten().next() {
                out.push((text(lang, "测量", "MEAS").into(), meas.clone()));
            }
        }
        InstrumentKind::DcSource => {
            for i in 0..device.capabilities.channels.max(1).min(4) as usize {
                let ch = i + 1;
                let v=latest_pair(latest,id,&format!("CH{ch} Voltage")).map(|(v,_)|format!("{v:.3} V")).unwrap_or("—".into());
                let a=latest_pair(latest,id,&format!("CH{ch} Current")).map(|(a,_)|format!("{a:.3} A")).unwrap_or("—".into());
                out.push((format!("CH{ch}"),format!("{v}  {a}  {}",device.controls.output_request[i].label(lang))));
            }
        }
        InstrumentKind::ElectronicLoad => {
            out.push((
                text(lang, "模式", "MODE").into(),
                device.controls.load_mode.clone(),
            ));
            out.push((
                text(lang, "电平", "LVL").into(),
                format!("{:.4}", device.controls.load_level),
            ));
            out.push((
                text(lang, "输入", "INP").into(),
                device.controls.input_request.label(lang),
            ));
        }
        InstrumentKind::Multimeter => {
            out.push((
                text(lang, "功能", "FUNC").into(),
                device.controls.dmm_function.label().into(),
            ));
            if let Some(r)=latest.get(&(id,device.controls.dmm_function.scpi().to_owned())) {
                out.push((text(lang, "读数", "READ").into(), fmt(r)));
            }
        }
        InstrumentKind::DebugProbe => {
            out.push((
                text(lang, "目标", "TGT").into(),
                if device.controls.probe_chip.trim().is_empty() {
                    "DP / AUTO".into()
                } else {
                    device.controls.probe_chip.clone()
                },
            ));
            out.push((
                "RTT".into(),
                if device.controls.probe_rtt_on {
                    format!("CH{}", device.controls.probe_rtt_channel)
                } else {
                    "OFF".into()
                },
            ));
            if !device.controls.probe_flash_path.is_empty() {
                out.push((
                    text(lang, "烧录", "FW").into(),
                    device.controls.probe_flash_path.clone(),
                ));
            }
        }
        InstrumentKind::UsbBridge => {
            let mode = match device.controls.bridge_tab {
                1 => "I2C",
                2 => "GPIO",
                _ => "SPI",
            };
            out.push((text(lang, "总线", "BUS").into(), mode.into()));
            if device.controls.bridge_tab == 0 {
                out.push((
                    "SPI".into(),
                    format!(
                        "m{} {} Hz",
                        device.controls.bridge_spi_mode, device.controls.bridge_spi_hz
                    ),
                ));
            } else if device.controls.bridge_tab == 1 {
                out.push((
                    "I2C".into(),
                    format!("0x{}", device.controls.bridge_i2c_addr),
                ));
            } else {
                out.push((
                    "GPIO".into(),
                    format!("P{}", device.controls.bridge_gpio_pin),
                ));
            }
        }
        InstrumentKind::WiparseDongle => {
            let ch = match device.controls.dongle_tab {
                1 => "UART",
                2 => "I2C",
                _ => "DAP",
            };
            out.push((text(lang, "通道", "CH").into(), ch.into()));
            out.push((
                text(lang, "主机", "HOST").into(),
                device.controls.dongle_host.clone(),
            ));
            if device.controls.dongle_tab == 1 {
                out.push((
                    "UART".into(),
                    format!("{} baud", device.controls.dongle_uart_baud),
                ));
            } else if device.controls.dongle_tab == 2 {
                out.push((
                    "I2C".into(),
                    format!(
                        "0x{} {} Hz",
                        device.controls.dongle_i2c_addr, device.controls.dongle_i2c_hz
                    ),
                ));
            } else {
                out.push((
                    text(lang, "目标", "TGT").into(),
                    if device.controls.probe_chip.trim().is_empty() {
                        "DP / AUTO".into()
                    } else {
                        device.controls.probe_chip.clone()
                    },
                ));
            }
        }
        InstrumentKind::Generic => {
            out.push(("SCPI".into(), device.controls.console.clone()));
        }
    }
    for ((did, ch), reading) in latest {
        if *did != id || out.len() >= 4 {
            continue;
        }
        if out.iter().any(|(k, _)| k == ch) {
            continue;
        }
        out.push((ch.clone(), fmt(reading)));
    }
    out
}

fn paint_device_glyph(
    painter: &egui::Painter,
    rect: Rect,
    kind: InstrumentKind,
    hud: &HudTokens,
    t: f32,
) {
    let r = rect.shrink(4.0);
    painter.rect_filled(
        r,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(10, 28, 40, 180),
    );
    painter.rect_stroke(
        r,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, hud.line),
        egui::StrokeKind::Inside,
    );
    let c = r.center();
    let glow = 0.35 + 0.25 * (t * 2.4).sin();
    let accent = Color32::from_rgba_unmultiplied(
        hud.cyan.r(),
        hud.cyan.g(),
        hud.cyan.b(),
        (90.0 + 120.0 * glow) as u8,
    );
    let stroke = Stroke::new(1.4_f32, hud.cyan);
    match kind {
        InstrumentKind::Oscilloscope => {
            let screen = Rect::from_min_max(
                egui::pos2(r.left() + 8.0, r.top() + 8.0),
                egui::pos2(r.right() - 22.0, r.bottom() - 10.0),
            );
            painter.rect_filled(screen, CornerRadius::same(2), Color32::from_rgb(4, 18, 28));
            painter.rect_stroke(
                screen,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            let mut pts = Vec::new();
            for i in 0..24 {
                let x = screen.left() + screen.width() * (i as f32 / 23.0);
                let y =
                    screen.center().y + (t * 4.0 + i as f32 * 0.45).sin() * screen.height() * 0.28;
                pts.push(egui::pos2(x, y));
            }
            painter.add(egui::Shape::line(pts, Stroke::new(1.2_f32, accent)));
            for i in 0..3 {
                painter.circle_filled(
                    egui::pos2(r.right() - 11.0, r.top() + 16.0 + i as f32 * 14.0),
                    4.0,
                    hud.line,
                );
            }
        }
        InstrumentKind::DcSource => {
            for i in 0..3 {
                let y = r.top() + 14.0 + i as f32 * 16.0;
                let bar = Rect::from_min_size(
                    egui::pos2(r.left() + 10.0, y),
                    egui::vec2(r.width() * 0.62, 9.0),
                );
                painter.rect_filled(bar, CornerRadius::same(1), Color32::from_rgb(8, 32, 44));
                painter.rect_filled(
                    Rect::from_min_size(
                        bar.min,
                        egui::vec2(bar.width() * (0.35 + 0.15 * i as f32), bar.height()),
                    ),
                    CornerRadius::same(1),
                    accent,
                );
                painter.circle_filled(egui::pos2(r.right() - 14.0, y + 4.5), 4.0, hud.ok);
            }
        }
        InstrumentKind::ElectronicLoad => {
            let top = egui::pos2(c.x, r.top() + 10.0);
            let mid = egui::pos2(c.x, c.y + 4.0);
            painter.line_segment([top, mid], stroke);
            painter.line_segment(
                [egui::pos2(c.x - 18.0, mid.y), egui::pos2(c.x + 18.0, mid.y)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x - 10.0, mid.y),
                    egui::pos2(c.x - 4.0, mid.y + 10.0),
                    egui::pos2(c.x + 4.0, mid.y - 2.0),
                    egui::pos2(c.x + 10.0, mid.y + 16.0),
                ],
                Stroke::new(1.6_f32, accent),
            ));
        }
        InstrumentKind::Multimeter => {
            let face = Rect::from_center_size(c, egui::vec2(r.width() - 18.0, 28.0));
            painter.rect_filled(face, CornerRadius::same(2), Color32::from_rgb(4, 20, 16));
            painter.rect_stroke(
                face,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.text(
                face.center(),
                egui::Align2::CENTER_CENTER,
                "3.300",
                egui::FontId::monospace(13.0),
                hud.ok,
            );
        }
        InstrumentKind::DebugProbe => {
            let body = Rect::from_center_size(egui::pos2(c.x - 6.0, c.y), egui::vec2(40.0, 22.0));
            painter.rect_filled(body, CornerRadius::same(3), Color32::from_rgb(12, 36, 52));
            painter.rect_stroke(
                body,
                CornerRadius::same(3),
                stroke,
                egui::StrokeKind::Inside,
            );
            for i in 0..4 {
                let y = body.top() + 5.0 + i as f32 * 4.0;
                painter.line_segment(
                    [egui::pos2(body.right(), y), egui::pos2(r.right() - 8.0, y)],
                    Stroke::new(1.0_f32, accent),
                );
            }
            painter.rect_filled(
                Rect::from_min_size(
                    egui::pos2(body.left() - 10.0, body.top() + 4.0),
                    egui::vec2(10.0, 14.0),
                ),
                CornerRadius::same(1),
                hud.cyan,
            );
        }
        InstrumentKind::UsbBridge => {
            let chip = Rect::from_center_size(c, egui::vec2(36.0, 28.0));
            painter.rect_filled(chip, CornerRadius::same(2), Color32::from_rgb(12, 28, 20));
            painter.rect_stroke(
                chip,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            for i in 0..4 {
                let y = chip.top() + 5.0 + i as f32 * 6.0;
                painter.line_segment(
                    [
                        egui::pos2(chip.left() - 10.0, y),
                        egui::pos2(chip.left(), y),
                    ],
                    Stroke::new(1.1_f32, accent),
                );
                painter.line_segment(
                    [
                        egui::pos2(chip.right(), y),
                        egui::pos2(chip.right() + 10.0, y),
                    ],
                    Stroke::new(1.1_f32, accent),
                );
            }
        }
        InstrumentKind::WiparseDongle => {
            let body = Rect::from_center_size(c, egui::vec2(42.0, 22.0));
            painter.rect_filled(body, CornerRadius::same(3), Color32::from_rgb(10, 22, 40));
            painter.rect_stroke(
                body,
                CornerRadius::same(3),
                stroke,
                egui::StrokeKind::Inside,
            );
            for i in 0..3 {
                let x = body.left() + 10.0 + i as f32 * 11.0;
                painter.line_segment(
                    [
                        egui::pos2(x, body.bottom()),
                        egui::pos2(x, r.bottom() - 8.0),
                    ],
                    Stroke::new(1.2_f32, accent),
                );
            }
            painter.rect_filled(
                Rect::from_min_size(
                    egui::pos2(body.right() - 8.0, body.top() + 4.0),
                    egui::vec2(12.0, 14.0),
                ),
                CornerRadius::same(1),
                hud.cyan,
            );
        }
        InstrumentKind::Generic => {
            painter.text(
                c,
                egui::Align2::CENTER_CENTER,
                "SCPI",
                egui::FontId::monospace(12.0),
                hud.cyan,
            );
        }
    }
}

fn paint_mesh_icon(painter: &egui::Painter, rect: Rect, selected: bool) {
    let cyan = Color32::from_rgb(0x4A, 0xE3, 0xFF);
    let dim = Color32::from_rgba_unmultiplied(0x4A, 0xE3, 0xFF, if selected { 200 } else { 110 });
    let nodes = [
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::pos2(rect.center().x + 2.0, rect.top() + 6.0),
        egui::pos2(rect.center().x + 2.0, rect.bottom() - 6.0),
        egui::pos2(rect.right() - 6.0, rect.center().y),
    ];
    for (a, b) in [(0, 1), (0, 2), (1, 3), (2, 3)] {
        painter.line_segment([nodes[a], nodes[b]], Stroke::new(1.1_f32, dim));
    }
    for (i, p) in nodes.iter().enumerate() {
        painter.circle_filled(*p, if i == 0 { 3.4 } else { 2.6 }, cyan);
    }
}

fn sanitize_photo_stem(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

fn short_resource(resource: &str) -> String {
    const MAX: usize = 34;
    if resource.chars().count() <= MAX {
        resource.to_owned()
    } else {
        format!("{}…", resource.chars().take(MAX - 1).collect::<String>())
    }
}

fn preview_points(params: &serde_json::Value) -> Result<(u64, usize), ()> {
    use wiparse_core::instrument::drivers::MAX_PREVIEW_POINTS;
    let requested = params.get("points").filter(|v| !v.is_null()).map_or(Some(1000), |v| v.as_u64())
        .filter(|&n| n > 0).ok_or(())?;
    Ok((requested, requested.min(MAX_PREVIEW_POINTS as u64) as usize))
}

fn publish_instrument_event(bus: &crate::backend::EventBus, event: &Event, job_session: &str) {
    match event {
        Event::Resources(resources) => {
            bus.publish(
                "instrument.resources",
                serde_json::json!({ "count": resources.len(), "resources": resources }),
                None,
            );
        }
        Event::Connected {
            id,
            resource,
            identity,
            kind,
            profile,
            ..
        } => {
            bus.publish(
                "instrument.connected",
                serde_json::json!({
                    "device_id": id,
                    "resource": resource,
                    "identity": identity,
                    "kind": kind,
                    "profile": profile,
                }),
                None,
            );
        }
        Event::Disconnected(id) => {
            bus.publish(
                "instrument.disconnected",
                serde_json::json!({ "device_id": id }),
                None,
            );
        }
        Event::CommandDone {
            id,
            job_id,
            response,
        } => {
            bus.publish(
                "instrument.command_done",
                serde_json::json!({ "device_id": id, "job_session": job_session, "job_id": job_id, "response": response }),
                None,
            );
        }
        Event::SessionOutput { id, text } => {
            bus.publish(
                "instrument.output",
                serde_json::json!({ "device_id": id, "text": text }),
                None,
            );
        }
        Event::Measurements {
            id,
            resource,
            readings,
        } => {
            bus.publish(
                "instrument.measurements",
                serde_json::json!({
                    "device_id": id,
                    "resource": resource,
                    "readings": readings,
                }),
                None,
            );
        }
        Event::Screenshot {
            id,
            job_id,
            width,
            height,
            ..
        } => {
            bus.publish(
                "instrument.screenshot",
                serde_json::json!({
                    "device_id": id,
                    "job_session": job_session,
                    "job_id": job_id,
                    "width": width,
                    "height": height,
                }),
                None,
            );
        }
        Event::Waveform { payload, .. } => {
            bus.publish_payload("instrument.waveform", payload, None);
        }
        Event::WaveformSource {
            id,
            job_id,
            bytes,
            suggested_name,
            traces,
            metrics,
            channels,
            parse_error,
            ..
        } => {
            bus.publish(
                "instrument.waveform_source",
                serde_json::json!({
                    "device_id": id,
                    "job_session": job_session,
                    "job_id": job_id,
                    "bytes": bytes.len(),
                    "deferred_csv": bytes.is_empty() && suggested_name.ends_with(".csv") && !traces.is_empty(),
                    "suggested_name": suggested_name,
                    "points": traces.first().map(|t| t.x.len()),
                    "channels": channels,
                    "trace_count": traces.len(),
                    "parse_error": parse_error,
                    "metrics": metrics,
                }),
                None,
            );
        }
        Event::Progress { id, message } => {
            bus.publish(
                "instrument.progress",
                serde_json::json!({ "device_id": id, "message": message }),
                None,
            );
        }
        Event::WaveformSaved { .. } | Event::ManualSaveFailed { .. } => {} // Final result published through instrument.job_done.
        Event::Error {
            op,id,
            job_id,
            message,
        } => {
            bus.publish(
                "instrument.error",
                serde_json::json!({ "device_id": id, "operation":format!("{op:?}"), "job_session": job_session, "job_id": job_id, "message": message }),
                None,
            );
        }
    }
}

fn text(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    if lang == Lang::Zh {
        zh
    } else {
        en
    }
}

fn local(zh: bool, zh_text: &'static str, en_text: &'static str) -> &'static str {
    if zh {
        zh_text
    } else {
        en_text
    }
}

#[cfg(test)]
mod layout_audit {
    use super::*;

    struct HotplugTransport {
        detached: Arc<std::sync::atomic::AtomicBool>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Drop for HotplugTransport {
        fn drop(&mut self) {
            self.dropped.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl wiparse_core::instrument::Transport for HotplugTransport {
        fn connection_lost(&self) -> bool {
            self.detached.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn write(&mut self, _: &str) -> Result<(), wiparse_core::instrument::InstrumentError> {
            Ok(())
        }
        fn query(&mut self, _: &str) -> Result<String, wiparse_core::instrument::InstrumentError> {
            if self.connection_lost() {
                Err(wiparse_core::instrument::InstrumentError::Io("USB detached".into()))
            } else {
                Ok("RIGOL,DS1054Z,SN1,1.0".into())
            }
        }
        fn read_raw(&mut self) -> Result<Vec<u8>, wiparse_core::instrument::InstrumentError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn usb_hotplug_releases_old_session_and_scan_preserves_healthy_session() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let detached = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let device = InstrumentDevice::from_transport(
            "USB0::test::INSTR",
            Box::new(HotplugTransport { detached: detached.clone(), dropped: dropped.clone() }),
            Some(InstrumentKind::Oscilloscope),
        ).unwrap();
        let mut devices = HashMap::from([(7, LiveSession::Scpi(device))]);
        let (tx, rx) = unbounded();
        let known = prepare_scan(&mut devices, &tx);
        assert_eq!(known.len(), 1);
        assert_eq!(devices.len(), 1);
        assert!(!dropped.load(Ordering::SeqCst));
        assert!(rx.is_empty());

        detached.store(true, Ordering::SeqCst);
        assert!(prepare_scan(&mut devices, &tx).is_empty());
        assert!(devices.is_empty());
        assert!(dropped.load(Ordering::SeqCst));
        assert!(matches!(rx.recv().unwrap(), Event::Disconnected(7)));
        assert!(matches!(rx.recv().unwrap(), Event::Error { id: Some(7), .. }));

        // The same resource can now receive a fresh session; stale queued IDs
        // cannot address that replacement session.
        let replacement = InstrumentDevice::connect_demo(InstrumentKind::Oscilloscope).unwrap();
        devices.insert(8, LiveSession::Scpi(replacement));
        retire_lost_sessions(&mut devices, &tx);
        assert!(devices.contains_key(&8));
        assert!(!devices.contains_key(&7));
        assert!(rx.is_empty());
    }

    #[test]
    fn lost_session_cleanup_does_not_remove_other_instruments() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let detached = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let scope = InstrumentDevice::from_transport("USB0::test::INSTR", Box::new(HotplugTransport {
            detached: detached.clone(), dropped: dropped.clone(),
        }), Some(InstrumentKind::Oscilloscope)).unwrap();
        let mut devices = HashMap::from([
            (1, LiveSession::Scpi(scope)),
            (2, open_demo_session(InstrumentKind::DcSource).unwrap()),
        ]);
        let (tx, rx) = unbounded();
        detached.store(true, Ordering::SeqCst);
        retire_lost_sessions(&mut devices, &tx);
        assert!(dropped.load(Ordering::SeqCst));
        assert!(!devices.contains_key(&1));
        assert!(devices.contains_key(&2));
        assert!(matches!(rx.recv().unwrap(), Event::Disconnected(1)));
    }

    #[test]
    fn connected_demo_workspaces_and_overview_render_at_small_sizes() {
        let mut panel = InstrumentControlPanel::new(&AppConfig::default());
        let kinds = [
            InstrumentKind::Oscilloscope,
            InstrumentKind::DcSource,
            InstrumentKind::ElectronicLoad,
            InstrumentKind::Multimeter,
            InstrumentKind::DebugProbe,
            InstrumentKind::UsbBridge,
            InstrumentKind::WiparseDongle,
            InstrumentKind::Generic,
        ];
        let initial = egui::Context::default();
        for (i, kind) in kinds.iter().enumerate() {
            let session = open_demo_session(*kind).unwrap();
            panel.handle_event(&initial, connected_event(i as u64 + 1, &session));
        }
        // Presentation fixtures only; every rendered device is explicitly marked simulated.
        for (i, kind) in kinds.iter().enumerate() {
            let id = i as u64 + 1;
            let readings: Vec<(String, f64, &str)> = match kind {
                InstrumentKind::DcSource => (1..=3)
                    .flat_map(|ch| {
                        [
                            (format!("CH{ch} Voltage"), 9.0021, "V"),
                            (format!("CH{ch} Current"), 0.3205, "A"),
                            (format!("CH{ch} Power"), 2.8852, "W"),
                        ]
                    })
                    .collect(),
                InstrumentKind::ElectronicLoad => vec![
                    ("Voltage".into(), 8.9987, "V"),
                    ("Current".into(), 1.0021, "A"),
                    ("Power".into(), 9.0176, "W"),
                ],
                InstrumentKind::Multimeter => vec![("VOLT:DC".into(), 9.0012, "V")],
                _ => Vec::new(),
            };
            for (channel, value, unit) in readings {
                panel.latest.insert(
                    (id, channel.clone()),
                    Reading {
                        channel,
                        value,
                        unit: unit.into(),
                    },
                );
            }
            panel.devices[i].controls.scope_meas_results[0] =
                Some("CH1 Frequency: 150000 Hz".into());
        }
        let mut renders = 0;
        for lang in [Lang::Zh, Lang::En] {
            for light in [false, true] {
                for size in [
                    egui::vec2(640.0, 360.0),
                    egui::vec2(1100.0, 720.0),
                    egui::vec2(1920.0, 1080.0),
                ] {
                    for page in 0..=kinds.len() {
                        if page < kinds.len() {
                            panel.selected_kind = kinds[page];
                            panel.selected_id = Some(page as u64 + 1);
                            panel.overview_open = false;
                        } else {
                            panel.overview_open = true;
                        }
                        for tab in 0..if page == kinds.len() { 1 } else { 3 } {
                            let variants = if tab == 0 && page < kinds.len() {
                                match kinds[page] {
                                    InstrumentKind::Oscilloscope => 2,
                                    InstrumentKind::DebugProbe => 4,
                                    InstrumentKind::UsbBridge => 3,
                                    InstrumentKind::WiparseDongle => 6,
                                    _ => 1,
                                }
                            } else {
                                1
                            };
                            for mode in 0..variants {
                                if page < kinds.len() {
                                    let c = &mut panel.devices[page].controls;
                                    c.probe_page = 0;
                                    c.scope_setup_page = 0;
                                    c.bridge_tab = 0;
                                    c.dongle_tab = 0;
                                    match kinds[page] {
                                        InstrumentKind::Oscilloscope => c.scope_setup_page = mode,
                                        InstrumentKind::DebugProbe => c.probe_page = mode,
                                        InstrumentKind::UsbBridge => c.bridge_tab = mode,
                                        InstrumentKind::WiparseDongle => {
                                            if mode < 4 {
                                                c.probe_page = mode;
                                            } else {
                                                c.dongle_tab = mode - 3;
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                let ctx = egui::Context::default();
                                crate::fonts::install_cjk_fonts(&ctx);
                                ctx.data_mut(|d| {
                                    d.insert_temp(
                                        egui::Id::new(("instrument-task", page as u64 + 1)),
                                        tab as u8,
                                    )
                                });
                                let tokens = crate::theme::apply_theme(&ctx, light);
                                let mut output = ctx.run(
                                    egui::RawInput {
                                        screen_rect: Some(egui::Rect::from_min_size(
                                            egui::Pos2::ZERO,
                                            size,
                                        )),
                                        ..Default::default()
                                    },
                                    |ctx| {
                                        egui::CentralPanel::default().show(ctx, |ui| {
                                            panel.ui(ui, lang, &tokens);
                                        });
                                    },
                                );
                                for primitive in
                                    ctx.tessellate(output.shapes.clone(), output.pixels_per_point)
                                {
                                    assert!(primitive.clip_rect.is_finite());
                                    if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive
                                    {
                                        assert!(mesh.is_valid());
                                    }
                                }
                                if matches!(lang, Lang::Zh) && size.x == 1100.0 {
                                    if let Ok(dir) = std::env::var("WIPARSE_UI_AUDIT_OUTPUT") {
                                        // Export settled row heights, while retaining all texture uploads.
                                        for _ in 0..2 {
                                            let next = ctx.run(egui::RawInput {
                                                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                                                ..Default::default()
                                            }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| { panel.ui(ui,lang,&tokens); }); });
                                            output.textures_delta.append(next.textures_delta);
                                            output.shapes = next.shapes;
                                            output.pixels_per_point = next.pixels_per_point;
                                        }
                                        output.textures_delta.set.retain(|(id,_)| *id != egui::TextureId::Managed(0));
                                        output.textures_delta.set.push((egui::TextureId::Managed(0), egui::epaint::ImageDelta::full(ctx.fonts(|f| f.image()), egui::TextureOptions::LINEAR)));
                                        crate::ui_audit::export_frame(
                                            &ctx,
                                            output,
                                            &PathBuf::from(dir),
                                            &format!(
                                                "instrument-{page}-tab-{tab}-mode-{mode}-{}",
                                                if light { "light" } else { "dark" }
                                            ),
                                            size,
                                        );
                                    }
                                }
                                renders += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(renders, 432);
        assert!(panel.measurement_pending.is_empty());
        panel.on_exit();
    }

    #[test]
    fn source_setpoints_require_apply_and_do_not_enable_output() {
        let mut panel = InstrumentControlPanel::new(&AppConfig::default());
        let ctx = egui::Context::default();
        crate::fonts::install_cjk_fonts(&ctx);
        let session = open_demo_session(InstrumentKind::DcSource).unwrap();
        panel.handle_event(&ctx, connected_event(1, &session));
        panel.devices[0].controls.source_voltages[0] = 9.0;
        panel.devices[0].controls.source_currents[0] = 2.0;
        let tokens = Tokens::dark();
        let mut time = 0.0;
        let mut commands = Vec::new();
        let mut frame = |events| {
            time += 0.1;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(480.0, 850.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        commands.extend(source_channel_controls(
                            ui,
                            Lang::Zh,
                            &tokens,
                            &mut panel.devices[0],
                        ));
                    });
                },
            )
        };
        let output = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(t) = &shape.shape {
                    (t.galley.job.text == "应用设定").then_some(t.pos + t.galley.size() * 0.5)
                } else {
                    None
                }
            })
            .unwrap();
        frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            }]);
        }
        drop(frame);
        assert_eq!(commands.len(), 2);
        assert!(
            matches!(commands[0], ControlCommand::SourceVoltage {channel: 1, value} if value == 9.0)
        );
        assert!(
            matches!(commands[1], ControlCommand::SourceCurrent {channel: 1, value} if value == 2.0)
        );
        assert_eq!(panel.devices[0].controls.output_request[0].json()["desired"],serde_json::Value::Null);
        panel.on_exit();
    }
}

#[cfg(test)]
impl InstrumentControlPanel {
    pub(crate) fn prepare_compact_ui_preview(&mut self,ctx:&egui::Context,kind:InstrumentKind){
        let session=open_demo_session(kind).unwrap();self.handle_event(ctx,connected_event(1,&session));self.selected_kind=kind;self.selected_id=Some(1);self.overview_open=false;
    }
}

impl InstrumentControlPanel {
    pub(crate) fn agent_identity(&self)->String {
        serde_json::json!(self.devices.iter().map(|device| serde_json::json!({
            "id":device.id,"session":format!("{}:{}",self.job_session,device.id),
            "kind":kind_wire(device.kind),"capabilities":device.capabilities
        })).collect::<Vec<_>>()).to_string()
    }

    pub(crate) fn agent_review_target(&self, id: u64) -> Option<String> {
        self.devices.iter().find(|device| device.id == id).map(|device| {
            format!("{} · {} {} · {} · #{}", kind_wire(device.kind),
                device.identity.manufacturer, device.identity.model, device.resource, device.id)
        })
    }

    pub(crate) fn agent_validate_waveform_source(&self, id: u64) -> Result<(), String> {
        let device = self.devices.iter().find(|device| device.id == id).ok_or("DEVICE.NOT_CONNECTED")?;
        if device.kind != InstrumentKind::Oscilloscope || !device.capabilities.waveform {
            return Err("DEVICE.WAVEFORM_SOURCE_UNSUPPORTED".into());
        }
        Ok(())
    }
}

impl InstrumentControlPanel {
 pub(crate) fn agent_validate_device(&self,p:&serde_json::Value,capture:bool)->Result<(),String> {
  let id=p["device_id"].as_u64().ok_or("DEVICE.ID_REQUIRED")?;
  let d=self.devices.iter().find(|d|d.id==id).ok_or("DEVICE.NOT_CONNECTED")?;
  if capture{return if d.capabilities.screenshot{Ok(())}else{Err("DEVICE.SCREENSHOT_UNSUPPORTED".into())};}
  let c=&p["command"];let name=c.as_str().or_else(||c.as_object().and_then(|o|o.keys().next().map(String::as_str))).ok_or("DEVICE.INVALID_COMMAND")?;
  let expected=if name.starts_with("Scope"){InstrumentKind::Oscilloscope}else if name.starts_with("Source"){InstrumentKind::DcSource}else if name.starts_with("Load"){InstrumentKind::ElectronicLoad}else if name=="ProbeStatus"{InstrumentKind::DebugProbe}else if name=="BridgeInfo"{InstrumentKind::UsbBridge}else if name=="DongleInfo"{InstrumentKind::WiparseDongle}else{return Err("DEVICE.AI_COMMAND_UNSUPPORTED".into());};
  if d.kind!=expected{return Err("DEVICE.COMMAND_KIND_MISMATCH".into());}
  if let Some(ch)=c[name]["channel"].as_u64(){if ch==0||ch>d.capabilities.channels as u64{return Err("DEVICE.CHANNEL_UNSUPPORTED".into());}}
  if name=="ScopeTrigger" {if let Some(src)=c[name]["source"].as_str().and_then(|s|s.strip_prefix("CH")).and_then(|s|s.parse::<u8>().ok()){if src==0||src>d.capabilities.channels{return Err("DEVICE.TRIGGER_CHANNEL_UNSUPPORTED".into());}}}
  if name=="SourceOutput"&&!d.capabilities.source_output{return Err("DEVICE.OUTPUT_UNSUPPORTED".into());}
  if matches!(name,"SourceOvp"|"SourceOcp")&&!d.capabilities.source_protection{return Err("DEVICE.PROTECTION_UNSUPPORTED".into());}
  if name=="LoadMode"||name=="LoadLevel" {let mode=if name=="LoadMode"{c[name].as_str()}else{c[name]["mode"].as_str()}.ok_or("DEVICE.MODE_REQUIRED")?;if !d.capabilities.load_modes.iter().any(|s|s.eq_ignore_ascii_case(mode)){return Err("DEVICE.LOAD_MODE_UNSUPPORTED".into());}}
  Ok(())
 }
}

#[cfg(test)]mod summary_publication_tests{
 use super::*;
 #[test]fn agent_receipt_requires_current_session_identity(){
  let panel=InstrumentControlPanel::new(&AppConfig::default());
  assert!(!panel.agent_job_get(&serde_json::json!({"job_id":1})).ok);
  assert!(!panel.agent_job_get(&serde_json::json!({"job_id":1,"job_session":"old"})).ok);
  assert!(panel.agent_job_get(&serde_json::json!({"job_id":1,"job_session":panel.job_session})).ok);
 }
 #[test]fn published_instrument_summary_changes_only_on_commit(){
  let mut panel=InstrumentControlPanel::new(&AppConfig::default());
  let lease=wiparse_core::ai::source_lease::SourceLease::default();panel.set_source_lease(lease.clone());
  let previous=panel.published_ai_summary().clone();let (_,permit)=lease.snapshot(||()).unwrap();
  panel.invalidate_agent_inventory();panel.status="new instrument state".into();assert_eq!(panel.published_ai_summary(),&previous);
  panel.publish_ai_summary();assert_ne!(panel.published_ai_summary(),&previous);assert!(permit.commit_prepared(||()).is_none());
  let (_,unchanged)=lease.snapshot(||()).unwrap();panel.publish_ai_summary();assert_eq!(unchanged.commit_prepared(||()),Some(()));
  panel.log("fixture".into());assert!(panel.ai_summary_dirty);panel.publish_ai_summary();assert!(!panel.ai_summary_dirty);
 }
 #[test]fn instrument_receipt_invalidates_prior_source_permit(){
  let mut panel=InstrumentControlPanel::new(&AppConfig::default());
  let lease=wiparse_core::ai::source_lease::SourceLease::default();panel.set_source_lease(lease.clone());
  let (_,permit)=lease.snapshot(||()).unwrap();
  panel.complete_job(Some(42),true,"measure",None,serde_json::json!({"value":5}));
  assert!(permit.commit_prepared(||()).is_none());
  assert_eq!(panel.api_job_get(&serde_json::json!({"job_id":42})).data["state"],"completed");
  assert_eq!(panel.agent_job_get(&serde_json::json!({"job_id":42,"job_session":panel.job_session})).data["detail"]["value"],5);
  assert!(!panel.agent_job_get(&serde_json::json!({"job_id":42,"job_session":"old"})).ok);
 }
 #[test]fn inventory_is_published_on_demand_and_only_changed_values_invalidate(){
  let mut panel=InstrumentControlPanel::new(&AppConfig::default());
  let lease=wiparse_core::ai::source_lease::SourceLease::default();panel.set_source_lease(lease.clone());
  let params=serde_json::json!({});panel.agent_inventory(Lang::Zh,&params,false);
  let (_,unchanged)=lease.snapshot(||()).unwrap();panel.agent_inventory(Lang::Zh,&params,false);
  assert_eq!(unchanged.commit_prepared(||()),Some(()));
  let (_,old)=lease.snapshot(||()).unwrap();panel.scanning=true;
  let inventory=panel.agent_inventory(Lang::Zh,&params,false);
  assert_eq!(inventory["scanning"],true);assert!(old.commit_prepared(||()).is_none());
 }
 #[test]fn inventory_invalidation_cannot_be_undone_by_restoring_same_values(){
  let mut panel=InstrumentControlPanel::new(&AppConfig::default());
  let lease=wiparse_core::ai::source_lease::SourceLease::default();panel.set_source_lease(lease.clone());
  let params=serde_json::json!({});let before=panel.agent_inventory(Lang::Zh,&params,false);
  let (_,permit)=lease.snapshot(||()).unwrap();
  panel.invalidate_agent_inventory();panel.scanning=true;panel.scanning=false;
  assert_eq!(panel.agent_inventory(Lang::Zh,&params,false),before);
  assert!(permit.commit_prepared(||()).is_none());
 }
 #[test]fn internal_busy_and_selection_changes_invalidate_inventory(){
  let mut panel=InstrumentControlPanel::new(&AppConfig::default());
  let lease=wiparse_core::ai::source_lease::SourceLease::default();panel.set_source_lease(lease.clone());
  let params=serde_json::json!({});panel.agent_inventory(Lang::Zh,&params,false);
  let (_,busy)=lease.snapshot(||()).unwrap();panel.begin_busy(42,"running");assert!(busy.commit_prepared(||()).is_none());
  panel.agent_inventory(Lang::Zh,&params,false);let (_,selection)=lease.snapshot(||()).unwrap();
  panel.select_overview();assert!(selection.commit_prepared(||()).is_none());
 }
}
#[cfg(test)]mod agent_capability_regressions{
 use super::*;use serde_json::json;
 #[test]fn mismatched_kind_and_nonexistent_channels_never_enter_device_queue(){
  let mut panel=InstrumentControlPanel::new(&AppConfig::default());let scope=open_demo_session(InstrumentKind::Oscilloscope).unwrap();panel.handle_event(&egui::Context::default(),connected_event(10,&scope));
  assert!(panel.agent_validate_device(&json!({"device_id":10,"command":"ScopeStop"}),false).is_ok());
  assert!(panel.agent_validate_device(&json!({"device_id":10,"command":{"ScopeScale":{"channel":8,"volts_per_div":1.}}}),false).is_err());
  assert!(panel.agent_validate_device(&json!({"device_id":10,"command":{"SourceOutput":{"channel":1,"enabled":true}}}),false).is_err());
  assert!(panel.agent_validate_device(&json!({"device_id":999,"command":"ScopeStop"}),false).is_err());
 }
}

impl InstrumentControlPanel {
 pub(crate) fn agent_capture(&mut self,p:&serde_json::Value)->crate::backend::InvokeReply {let mut p=p.clone();p["wait"]=serde_json::json!(true);self.api_capture(&p)}
}
#[cfg(test)]mod agent_capture_regression{
 use super::*;use serde_json::json;
 #[test]fn ai_capture_waits_for_actual_demo_screenshot_completion(){
  let mut p=InstrumentControlPanel::new(&AppConfig::default());let ctx=egui::Context::default();p.begin_connect_demo(InstrumentKind::Oscilloscope,Lang::Zh);let end=Instant::now()+Duration::from_secs(10);
  while p.devices.is_empty()&&Instant::now()<end{p.pump(&ctx);std::thread::sleep(Duration::from_millis(5));}
  let id=p.devices.iter().find(|d|d.kind==InstrumentKind::Oscilloscope).expect("demo scope connected").id;
  let accepted=p.agent_capture(&json!({"device_id":id}));assert!(accepted.ok);let job=accepted.data["job_id"].as_u64().expect("durable job ID required");
  let result=loop{p.pump(&ctx);let r=p.api_job_get(&json!({"job_id":job}));if r.data["state"]=="completed"{break r;}assert!(Instant::now()<end,"screenshot did not complete");std::thread::sleep(Duration::from_millis(5));};
  assert_eq!(result.data["ok"],true);assert_eq!(result.data["device_id"],id);
 }
}

#[cfg(test)]
impl InstrumentControlPanel{
    pub(crate) fn global_pair()->(Self,impl Fn()->Option<(u64,u64,Option<PathBuf>)>){
        let mut p=Self::new(&AppConfig::default());
        let(tx,rx)=crossbeam_channel::bounded(1);p.tx=tx;
        for id in [1,2]{
            let event=connected_event(id,&open_demo_session(InstrumentKind::Oscilloscope).unwrap());
            p.handle_event(&Default::default(),event);
        }
        p.selected_id=Some(1);
        (p,move||match rx.try_recv().ok()?{Job::Capture{id,job_id,save_path}=>Some((id,job_id.unwrap(),save_path)),_=>panic!("unexpected operation")})
    }
    pub(crate) fn global_remove_scope(&mut self){self.handle_event(&Default::default(),Event::Disconnected(2));}
}
