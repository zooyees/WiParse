//! Offline waveform analysis — folder browser, open scope sources, zoom/pan, measure.

use crate::plot::{
    bus_lane_from_screen_y, bus_stack_packet_screen_y, PlotTextLabel, ScopeEnvelopePlotItem,
    ScopeVectorPlotItem, LANE_BIT, LANE_BYTE, LANE_CHIP, LANE_PACKET,
};
use crate::sidebar_file_tree;
use crate::theme::{self as ui_theme, Tokens};
use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2b};
use egui_plot::{
    CoordinatesFormatter, Corner, GridMark, HLine, Legend, Plot, PlotBounds, PlotPoints, Points,
    VLine,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use crossbeam_channel::{Receiver, Sender, unbounded};
use rayon::prelude::*;
use wiparse_core::bus_decode::{
    compact_bus_decode_indices, decode_bus, explain_frame, BusChannelMap, BusDecodeResult, BusDecodeSettings,
    BusFrameError, BusKind, MAX_DECODE_BYTES, DdsssExtension, DdsssSequence, I2sFormat, SpiMode, SpiWire,
    UartParity,
};
mod protocol_view;
mod workspace;
#[cfg(test)]
use crate::waveform_protocol_html::{
    ProtocolReportField, ProtocolReportFrame,
    ProtocolReportLane, ProtocolReportWave,
};
use wiparse_core::protocol::describe_ask_bytes;
use wiparse_core::config::{load_config, save_config, AppConfig};
use wiparse_core::i18n::Lang;
use wiparse_core::instrument::WaveformTrace;
use wiparse_core::paths::project_path;
use wiparse_core::wave_display::{
    build_load_snapshot, build_viewport_series_ex, quantize_view_cache_key,
    viewport_column_count, WaveViewportSeries,
};
use wiparse_core::waveform_file::{
    load_waveform_file_with_budget, measure_waveform, measure_waveform_range, save_waveform_file,
    WaveformMeasurements,
};

const PANEL_GAP: f32 = 4.0;
const SIDE_W: f32 = ui_theme::SIDEBAR_W;
/// Compact Y-axis strip width (scope-style, right of plot).
const AXIS_READOUT_PT: f32 = 11.0;
const AXIS_HANDLE_RADIUS: f32 = 5.5;
const AXIS_TICK_LEN: f32 = 4.0;
const BTN: egui::Vec2 = egui::vec2(108.0, 28.0);
const BTN_SM: egui::Vec2 = egui::vec2(72.0, 28.0);
/// Cursor grab distance as a fraction of visible axis span.
const CURSOR_GRAB_FRAC: f64 = 0.012;
/// Max zoom-out: view may extend this factor beyond full data extent (X axis).
const VIEW_MAX_PAD: f64 = 1.25;
/// Min zoom-in on X: visible span ≥ full data span / this factor.
const VIEW_MAX_ZOOM_X: f64 = 50_000.0;
/// Max zoom-out padding for global Y viewport (per-channel scale handles trace sizing).
const VIEW_MAX_PAD_Y: f64 = 50.0;
const VIEW_MIN_SPAN_ABS: f64 = 1e-15;

#[derive(Clone, Copy, PartialEq, Eq)]
enum InteractMode {
    /// Scroll pan, right-drag box zoom. Clicks do not set cursors.
    Pan,
    /// Click places cursors; drag near a cursor to move it.
    Cursor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CursorAxis {
    /// Vertical cursors X1 / X2 (time).
    X,
    /// Horizontal cursors Y1 / Y2 (voltage).
    Y,
}

#[derive(serde::Serialize,serde::Deserialize)]
struct TraceWindow {
    trace_sha256: String,
    channel: String,
    first_sample: usize,
    last_sample: usize,
}
struct LoadedWave {
    hidden: bool,
    load_instance: uuid::Uuid,
    trace_sha256: String,
    path: PathBuf,
    label: String,
    trace: WaveformTrace,
    /// Global overview envelope (display-only; measure uses `trace`).
    overview: Arc<Vec<wiparse_core::wave_display::ScopeEnvelopeColumn>>,
    /// Cached full-trace extents (avoids O(N) scans every frame).
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    measures: WaveformMeasurements,
    /// True until tier-2 frequency / robust extent finish.
    measures_pending: bool,
    color: Color32,
    /// Plot-Y of channel ground (native 0). Display y = raw × scale + offset.
    /// Measurements use the raw trace.
    y_offset: f64,
    /// Per-channel vertical scale (1.0 = native); zoom expands around ground.
    y_scale: f64,
    /// Full-trace X is non-decreasing (viewport decimate can skip a second scan).
    x_monotonic: bool,
}

/// Immutable decoded samples captured from the current in-process view.
/// This does not authenticate the original file or an instrument acquisition.
pub(crate) struct ReviewedWaveSnapshot {
    channels: Vec<ReviewedWaveChannel>,
}
pub(crate) struct ReviewedProtocolSnapshot {
    id: uuid::Uuid,
    kind: BusKind,
    result: BusDecodeResult,
    configuration: String,
    source_binding: String,
    generation: u64,
    lane: usize,
}
impl ReviewedProtocolSnapshot {
    pub(crate) fn manifest(&self)->serde_json::Value {
        serde_json::json!({"snapshot_id":self.id.to_string(),"protocol":self.kind.label(),"configuration":self.configuration,
            "source_binding":self.source_binding,"generation":self.generation,"lane":self.lane,"pending":false,"clock_domain":"capture_local","external_alignment_verified":false,"decoder_truncated":self.result.truncated,"decoder_error":self.result.error,
            "scope":"frozen cached decode of in-memory wave samples; not proof of file integrity, physical capture or protocol compliance"})
    }
    pub(crate) fn frames(&self,params:&serde_json::Value)->serde_json::Value {
        let query=params["contains"].as_str().unwrap_or("").to_lowercase();let errors=params["errors_only"]==true;
        let offset=params["offset"].as_u64().unwrap_or(0) as usize;let limit=params["limit"].as_u64().unwrap_or(10).clamp(1,20) as usize;
        let rows:Vec<_>=self.result.frames.iter().enumerate().filter(|(_,frame)|protocol_view::is_data_frame(self.kind,frame)
            && (!errors||frame.has_error()) && protocol_view::matches_query(frame,&query)).collect();
        let end=offset.saturating_add(limit).min(rows.len());
        serde_json::json!({"ok":true,"data":{"protocol":self.kind.label(),"snapshot_id":self.id.to_string(),"provenance":self.manifest(),
            "protocol_statistics":{"all_data_frames":self.result.frames.iter().filter(|frame|protocol_view::is_data_frame(self.kind,frame)).count(),
                "integrity_error_frames":self.result.frames.iter().filter(|frame|protocol_view::is_data_frame(self.kind,frame)&&frame.has_error()).count(),"ping_frames_excluded":self.kind==BusKind::Scp},
            "total_matches":rows.len(),"partial":offset>0 || end<rows.len() || self.result.truncated || self.result.error.is_some() || errors || !query.is_empty(),"page_offset":offset,"page_filter":{"contains":query,"errors_only":errors},"decoder_truncated":self.result.truncated,"decoder_error":self.result.error,
            "next_offset":(end<rows.len()).then_some(end),"frames":rows[offset.min(end)..end].iter().map(|(index,frame)|serde_json::json!({
                "index":index,"start_s":frame.t_start,"end_s":frame.t_end,"summary":frame.summary,"integrity":integrity_text(frame.error,true),
                "bytes":frame.bytes.iter().take(128).collect::<Vec<_>>(),"bytes_total":frame.bytes.len(),"frame_payload_complete":frame.bytes.len()<=128,
                "fields":if frame.bytes.len()<=256 {explain_frame(self.kind,&self.result.frames,*index,true)}else{vec!["超长帧：未对截断内容重新解释字段".into()]}
            })).collect::<Vec<_>>()}})
    }
    pub(crate) fn matches_receipt(&self,result:&serde_json::Value)->bool {
        result["ok"]==true && result["data"]["snapshot_id"]==self.id.to_string()
            && result["data"]["decoder_truncated"]==self.result.truncated && result["data"]["protocol"]==self.kind.label()
    }
}
struct ReviewedWaveChannel {
    instance: uuid::Uuid,
    digest: String,
    trace: WaveformTrace,
}
impl ReviewedWaveSnapshot {
    pub(crate) fn manifest(&self)->serde_json::Value {
        serde_json::json!({"scope":"immutable decoded in-memory samples; original file and physical acquisition not verified",
            "channels":self.channels.iter().enumerate().map(|(index,c)|serde_json::json!({
                "index":index,"trace_id":format!("trace-{}",c.instance),"trace_sha256":c.digest,
                "channel":c.trace.channel,"sample_count":c.trace.y.len(),"x_unit":c.trace.x_unit,"y_unit":c.trace.y_unit
            })).collect::<Vec<_>>(),"raw_samples_included":false})
    }
    pub(crate) fn measure(&self,params:&serde_json::Value,ctx:&egui::Context,cancel:Arc<std::sync::atomic::AtomicBool>)->crate::ai::agent::HostReply {
        let Some(channel)=params["channel"].as_u64().and_then(|index|self.channels.get(index as usize)) else {
            return crate::ai::agent::HostReply::value(crate::ai::agent::failure("WAVE.CHANNEL_NOT_IN_SNAPSHOT"));
        };
        let other=if let Some(index)=params.get("other_channel") {
            let Some(other)=index.as_u64().and_then(|index|self.channels.get(index as usize)).filter(|other|other.instance!=channel.instance) else {
                return crate::ai::agent::HostReply::value(crate::ai::agent::failure("WAVE.SECOND_CHANNEL_MISSING_OR_IDENTICAL"));
            };
            if params["threshold"].as_f64().is_none() || params["other_threshold"].as_f64().is_none() {
                return crate::ai::agent::HostReply::value(crate::ai::agent::failure("WAVE.DEADTIME_REQUIRES_TWO_EXPLICIT_THRESHOLDS"));
            }
            Some((other.trace.clone(),other.digest.clone(),format!("trace-{}",other.instance)))
        } else {None};
        let trace=channel.trace.clone();let digest=channel.digest.clone();let trace_id=format!("trace-{}",channel.instance);let params=params.clone();
        crate::ai::agent::spawn_work(ctx,move||match wiparse_core::engineering_wave::analyze(&trace,other.as_ref().map(|other|&other.0),&params,&cancel) {
            Ok(mut data)=>{
                data["source_window"]=serde_json::json!({"trace_sha256":digest,"channel":trace.channel,"first_sample":data["first_sample_index"],"last_sample":data["last_sample_index"]});
                data["trace_id"]=serde_json::json!(trace_id);data["snapshot_total_samples"]=serde_json::json!(trace.y.len());
                if let Some((other,digest,id))=other {
                    data["other_source_window"]=serde_json::json!({"trace_sha256":digest,"trace_id":id,"channel":other.channel,"first_sample":data["first_sample_index"],"last_sample":data["last_sample_index"],"total_samples":other.y.len()});
                    data["alignment_scope"]=serde_json::json!("sample coordinates checked in requested window; external clock synchronization and probe deskew are not verified");
                }
                data["source_scope"]=serde_json::json!("frozen decoded samples; original file and acquisition not verified");
                serde_json::json!({"ok":true,"data":data})
            },Err(error)=>crate::ai::agent::failure(error)
        })
    }
    pub(crate) fn matches_receipt(&self,params:&serde_json::Value,result:&serde_json::Value)->bool {
        let Some(channel)=params["channel"].as_u64().and_then(|index|self.channels.get(index as usize)) else{return false;};
        let data=&result["data"];let first=data["source_window"]["first_sample"].as_u64();let last=data["source_window"]["last_sample"].as_u64();
        let second=if let Some(index)=params.get("other_channel") {
            index.as_u64().and_then(|index|self.channels.get(index as usize)).is_some_and(|other|
                other.instance!=channel.instance && data["other_source_window"]["trace_id"]==format!("trace-{}",other.instance)
                    && data["other_source_window"]["trace_sha256"]==other.digest
                    && data["other_source_window"]["first_sample"]==data["source_window"]["first_sample"]
                    && data["other_source_window"]["last_sample"]==data["source_window"]["last_sample"]
                    && data["other_source_window"]["total_samples"].as_u64()==Some(other.trace.y.len() as u64))
        } else {data["other_source_window"].is_null()};
        result["ok"]==true && second && data["trace_id"]==format!("trace-{}",channel.instance)
            && data["source_window"]["trace_sha256"]==channel.digest && data["snapshot_total_samples"].as_u64()==Some(channel.trace.y.len() as u64)
            && first.zip(last).is_some_and(|(first,last)|first<=last && last<channel.trace.y.len() as u64)
            && data["sample_count"].as_u64().is_some_and(|count|count>0 && count<=channel.trace.y.len() as u64)
    }
}

/// Viewport envelope cache: one entry per visible wave when zoomed.
struct ViewLineCache {
    view_key: u64,
    /// X window this cache was built for (used to reuse during zoom-in).
    x0: f64,
    x1: f64,
    per_wave: HashMap<usize, WaveViewportSeries>,
}

/// Parsed channel payload from a background file load (colors assigned on UI thread).
struct LoadedChannelDraft {
    trace_sha256: String,
    trace: WaveformTrace,
    measures: WaveformMeasurements,
    overview: Arc<Vec<wiparse_core::wave_display::ScopeEnvelopeColumn>>,
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    label: String,
    x_monotonic: bool,
}

struct PendingWaveLoad {
    path: PathBuf,
    rx: Receiver<WaveLoadEvent>,
    /// Wave indices inserted by tier-1 preview (updated when preview arrives).
    wave_range: Option<(usize, usize)>,
    wave_ids: Vec<uuid::Uuid>,
}

enum WaveLoadEvent {
    Preview {
        channels: Vec<LoadedChannelDraft>,
        max_pts: usize,
    },
    Final {
        measures: Vec<WaveformMeasurements>,
        extents: Vec<(f64, f64, f64, f64)>,
    },
    Error(String),
}

struct PendingViewportBuild {
    width:f32,
    view_key: u64,
    x0: f64,
    x1: f64,
    rx: Receiver<(u64, HashMap<usize, WaveViewportSeries>)>,
}

struct LaneDecodeJob {
    id: u64,
    traces: Vec<WaveformTrace>,
    settings: BusDecodeSettings,
}

struct PendingBusDecode {
    rx: Receiver<(u64, Vec<(u64, BusDecodeResult)>)>,
}

/// One protocol assignment. Several lanes decode at the same time.
struct ProtocolLane {
    id: u64,
    settings: BusDecodeSettings,
    uart_baud_text: String,
    ddsss_fop_text: String,
    result: Option<BusDecodeResult>,
}

const MAX_BUS_LANES: usize = 16;

/// Finished viewport LOD waiting for zoom/pan to settle (avoids flash while wheeling).
struct DeferredViewportCache {
    view_key: u64,
    x0: f64,
    x1: f64,
    per_wave: HashMap<usize, WaveViewportSeries>,
}

/// After the last viewport rebuild request, wait this long before swapping paint LOD.
const VIEWPORT_SETTLE_SECS: f64 = 0.08;

pub struct WaveformAnalysisPanel {
    workspace: workspace::Workspace,
    waves: Vec<LoadedWave>,
    source_lease: wiparse_core::ai::source_lease::SourceLease,
    sample_review_lease: wiparse_core::ai::source_lease::SourceLease,
    protocol_review_lease: wiparse_core::ai::source_lease::SourceLease,
    selected: Option<usize>,
    status: String,
    open_dir: PathBuf,
    /// Vertical cursors (time axis).
    x1: Option<f64>,
    x2: Option<f64>,
    /// Horizontal cursors (voltage axis).
    y1: Option<f64>,
    y2: Option<f64>,
    /// Space toggles X ↔ Y cursor measurement.
    cursor_axis: CursorAxis,
    next_color: usize,
    /// Configurable root for the sidebar folder browser.
    browser_dir: String,
    browser_scanned_dir: String,
    export_job: Option<Receiver<Result<Option<PathBuf>, String>>>,
    browser_folders: sidebar_file_tree::Browser,
    mode: InteractMode,
    /// Which cursor is being dragged (`1` or `2` on the active axis).
    dragging_cursor: Option<u8>,
    /// Request auto-fit on next plot frame.
    fit_request: bool,
    /// One-shot explicit X/Y bounds (e.g. zoom-to-cursors).
    pending_bounds: Option<PlotBounds>,
    /// Last frame plot X range — used for viewport-aware resampling.
    last_x_range: Option<(f64, f64)>,
    /// Last frame plot Y range.
    last_y_range: Option<(f64, f64)>,
    /// Cached selected-wave viewport polyline.
    view_line_cache: Option<ViewLineCache>,
    /// Cached X1–X2 gated measurements `(wave_idx, gate_key, measures)`.
    gated_measure_cache: Option<(usize, u64, WaveformMeasurements)>,
    /// Cached union extent of all loaded waves (avoids per-frame scans).
    cached_extent: Option<(f64, f64, f64, f64)>,
    extent_dirty: bool,
    /// Background file parse in progress.
    pending_load: Option<PendingWaveLoad>,
    report_window: Option<TraceWindow>,
    /// Background viewport LOD rebuild.
    pending_viewport: Option<PendingViewportBuild>,
    /// Latest pan/zoom request while a viewport job is already running.
    viewport_retry:Option<u64>,viewport_failed:Option<u64>,
    queued_viewport: Option<(u64, f64, f64, f32)>,
    /// Completed LOD pending settle (do not paint-swap mid-wheel).
    deferred_viewport: Option<DeferredViewportCache>,
    /// `ctx.input(|i| i.time)` when the *target* view key last changed.
    last_viewport_request_at: f64,
    /// Last view key we asked the worker to build (settle is keyed off this).
    last_viewport_request_key: Option<u64>,
    /// Dragging a channel position handle on the right axis strip.
    dragging_channel_offset: Option<usize>,
    /// Ctrl+drag on channel strip adjusts vertical scale.
    dragging_channel_scale: Option<usize>,
    /// Bus decode configuration and results.
    bus_settings: BusDecodeSettings,
    bus_result: Option<BusDecodeResult>,
    bus_decode_gen: u64,
    pending_bus_decode: Option<PendingBusDecode>,
    selected_bus_frame: Option<usize>,
    bus_frame_popup: Option<usize>,
    bus_lanes: Vec<ProtocolLane>,
    active_bus_lane: usize,
    next_bus_lane_id: u64,
    protocol_results_open: bool,
    protocol_search:String,
    protocol_errors_only:bool,
    protocol_show_details:bool,
    protocol_rows_cache:Option<protocol_view::RowCache>,
    bus_decode_dirty: bool,
    /// Optional manual UART baud entry (empty = auto).
    uart_baud_text: String,
    /// Optional manual DDSSS FOP in Hz (empty = auto).
    ddsss_fop_text: String,
}

impl WaveformAnalysisPanel {
    pub(crate) fn set_source_lease(&mut self, lease: wiparse_core::ai::source_lease::SourceLease) { self.source_lease = lease; }
    pub fn new(cfg: &AppConfig) -> Self {
        let open_dir = PathBuf::from(&cfg.apps.instruments.save_dir);
        let open_dir = if open_dir.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            open_dir
        };
        let browser_dir = if cfg.apps.instruments.waveform_browser_dir.trim().is_empty() {
            String::new()
        } else {
            cfg.apps.instruments.waveform_browser_dir.clone()
        };
        let mut panel = Self {
            workspace: Default::default(),
            waves: Vec::new(),
            source_lease: Default::default(),
            sample_review_lease: Default::default(),
            protocol_review_lease: Default::default(),
            selected: None,
            status: String::new(),
            open_dir,
            x1: None,
            x2: None,
            y1: None,
            y2: None,
            cursor_axis: CursorAxis::X,
            next_color: 0,
            browser_dir,
            browser_scanned_dir: String::new(),
            view_line_cache: None,
            gated_measure_cache: None,
            export_job: None,
            browser_folders: sidebar_file_tree::Browser::new(sidebar_file_tree::view::Kind::Waveform),
            mode: InteractMode::Pan,
            dragging_cursor: None,
            fit_request: false,
            pending_bounds: None,
            last_x_range: None,
            last_y_range: None,
            cached_extent: None,
            extent_dirty: true,
            pending_load: None,
            report_window: None,
            pending_viewport: None,
            viewport_retry:None,viewport_failed:None,queued_viewport: None,
            deferred_viewport: None,
            last_viewport_request_at: 0.0,
            last_viewport_request_key: None,
            dragging_channel_offset: None,
            dragging_channel_scale: None,
            bus_settings: BusDecodeSettings::default(),
            bus_result: None,
            bus_decode_gen: 0,
            pending_bus_decode: None,
            selected_bus_frame: None,
            bus_frame_popup: None,
            bus_lanes: vec![ProtocolLane {
                id: 0,
                settings: BusDecodeSettings::default(),
                uart_baud_text: String::new(),
                ddsss_fop_text: String::new(),
                result: None,
            }],
            active_bus_lane: 0,
            next_bus_lane_id: 1,
            protocol_results_open:true,
            protocol_search:String::new(),
            protocol_errors_only:false,
            protocol_show_details:false,
            protocol_rows_cache:None,
            bus_decode_dirty: false,
            uart_baud_text: String::new(),
            ddsss_fop_text: String::new(),
        };
        panel.refresh_wave_browser();
        panel
    }

    pub fn status_text(&self) -> &str {
        &self.status
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        if let Some(rx) = &self.export_job {
            match rx.try_recv() {
                Ok(result) => {
                    self.status = match result {
                        Ok(Some(path)) => format!("{} {}", t(lang, "已导出", "Exported"), path.display()),
                        Ok(None) => t(lang, "已取消导出", "Export cancelled").into(),
                        Err(error) => error,
                    };
                    self.export_job = None;
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.export_job = None;
                    self.status = t(lang, "导出任务意外退出", "Export worker stopped").into();
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
        self.poll_pending_loads(lang);
        self.poll_pending_viewport();
        self.poll_pending_bus_decode();
        if self.bus_decode_dirty && self.schedule_bus_decode() {
            self.bus_decode_dirty = false;
        }
        if self.pending_load.is_some() || self.pending_bus_decode.is_some() {ui.ctx().request_repaint_after(std::time::Duration::from_millis(70));}
        let typing = ui.ctx().wants_keyboard_input();
        if !typing && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.bus_frame_popup.take().is_none() && self.selected.is_some() {
                self.selected = None;
            }
        }
        let avail = ui.available_size();
        let (full, _) = ui.allocate_exact_size(avail, egui::Sense::hover());
        if !full.is_positive() {
            return;
        }

        self.workspace_ui(ui, full, lang, tokens);
    }

    /// Plot + toolbar + measurements for the Test Report right pane (no file browser).
    pub fn ui_embedded(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        self.poll_pending_loads(lang);
        self.poll_pending_viewport();
        self.poll_pending_bus_decode();
        if self.bus_decode_dirty && self.schedule_bus_decode() {
            self.bus_decode_dirty = false;
        }
        let avail = ui.available_size();
        let (full, _) = ui.allocate_exact_size(avail, egui::Sense::hover());
        if !full.is_positive() {
            return;
        }
        let meas_h=96.0_f32.min(full.height()*0.25);
        let toolbar_rect=egui::Rect::from_min_size(full.min,full.size());
        let mut toolbar_h=0.0;
        panel_in_rect(ui,toolbar_rect,|ui|{toolbar_h=self.toolbar(ui,lang,tokens);});
        let plot_top=(full.top()+toolbar_h+PANEL_GAP).min(full.bottom());
        let plot_bottom=(full.bottom()-meas_h-PANEL_GAP).max(plot_top);
        let plot_rect=egui::Rect::from_min_max(egui::pos2(full.left(),plot_top),egui::pos2(full.right(),plot_bottom));
        let meas_rect=egui::Rect::from_min_max(egui::pos2(full.left(),(plot_bottom+PANEL_GAP).min(full.bottom())),full.max);
        panel_in_rect(ui,plot_rect,|ui|self.plot_area(ui,lang,tokens,true));
        card_in_rect(
            ui,
            meas_rect,
            tokens,
            &t(lang, "测量", "Measurements"),
            |ui| self.measures_panel(ui, lang, tokens),
        );
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) -> f32 {
        Frame::NONE
            .fill(tokens.surface_bg)
            .stroke(Stroke::new(1.0_f32, tokens.divider))
            .corner_radius(CornerRadius::same(ui_theme::RADIUS_CARD))
            .inner_margin(Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_max_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(ui_theme::SPACE_SM, 4.0);
                    if ui_theme::primary_btn_sized(
                        ui,
                        tokens,
                        t(lang, "打开波形…", "Open Waveform…"),
                        BTN,
                    )
                    .clicked()
                    {
                        self.open_files(lang);
                    }
                    let has = self.selected.is_some();
                    if ui_theme::secondary_btn_sized_enabled(
                        ui,
                        tokens,
                        t(lang, "关闭", "Close"),
                        BTN_SM,
                        has,
                    )
                    .clicked()
                    {
                        self.close_selected_document(lang);
                    }
                    if ui_theme::secondary_btn_sized_enabled(
                        ui,
                        tokens,
                        t(lang, "导出…", "Export…"),
                        BTN_SM,
                        has && self.export_job.is_none(),
                    )
                    .clicked()
                    {
                        self.export_selected(ui.ctx(), lang);
                    }

                    ui.separator();

                    let pan_on = self.mode == InteractMode::Pan;
                    if let Some(want_pan) = ui_theme::segmented_two(
                        ui,
                        tokens,
                        &t(lang, "平移", "Pan"),
                        &t(lang, "光标", "Cursor"),
                        pan_on,
                        egui::vec2(112.0, ui_theme::CTRL_H),
                    ) {
                        if want_pan {
                            self.mode = InteractMode::Pan;
                            self.dragging_cursor = None;
                        } else {
                            self.mode = InteractMode::Cursor;
                        }
                    }

                    ui.separator();

                    if ui_theme::secondary_btn_sized(
                        ui,
                        tokens,
                        t(lang, "适应", "Fit"),
                        egui::vec2(52.0, ui_theme::CTRL_H),
                    )
                    .on_hover_text(t(lang, "显示全部波形", "Show full waveform"))
                    .clicked()
                    {
                        self.fit_document();
                    }
                    // Each zoom button participates in the toolbar's wrapping layout.
                    {
                        let z = egui::vec2(32.0, ui_theme::CTRL_H);
                        if ui_theme::ghost_btn_sized(ui, tokens, "X+", z, false)
                            .on_hover_text(t(lang, "横向放大", "Zoom in X"))
                            .clicked()
                        {
                            self.request_zoom_axis(true, 0.5);
                        }
                        if ui_theme::ghost_btn_sized(ui, tokens, "X−", z, false)
                            .on_hover_text(t(lang, "横向缩小", "Zoom out X"))
                            .clicked()
                        {
                            self.request_zoom_axis(true, 2.0);
                        }
                        if ui_theme::ghost_btn_sized(ui, tokens, "Y+", z, false)
                            .on_hover_text(t(lang, "纵向放大", "Zoom in Y"))
                            .clicked()
                        {
                            self.apply_y_zoom_factor(2.0);
                        }
                        if ui_theme::ghost_btn_sized(ui, tokens, "Y−", z, false)
                            .on_hover_text(t(lang, "纵向缩小", "Zoom out Y"))
                            .clicked()
                        {
                            self.apply_y_zoom_factor(0.5);
                        }
                    }

                    ui.menu_button(t(lang, "测量", "Measure"), |ui| {
                    let axis_label = match self.cursor_axis {
                        CursorAxis::X => t(lang, "光标:X", "Cursors:X"),
                        CursorAxis::Y => t(lang, "光标:Y", "Cursors:Y"),
                    };
                    if ui_theme::ghost_btn_sized(
                        ui,
                        tokens,
                        axis_label,
                        egui::vec2(72.0, ui_theme::CTRL_H),
                        false,
                    )
                    .on_hover_text(t(
                        lang,
                        "空格键切换 X1/X2 与 Y1/Y2 测量",
                        "Space toggles X1/X2 vs Y1/Y2 measure",
                    ))
                    .clicked()
                    {
                        self.toggle_cursor_axis();
                    }

                    let has_pair = match self.cursor_axis {
                        CursorAxis::X => self.x1.is_some() && self.x2.is_some(),
                        CursorAxis::Y => self.y1.is_some() && self.y2.is_some(),
                    };
                    let zoom_cursors = ui_theme::secondary_btn_sized_enabled(
                        ui,
                        tokens,
                        t(lang, "缩放到光标", "Zoom Cursors"),
                        egui::vec2(96.0, ui_theme::CTRL_H),
                        has_pair,
                    );
                    if zoom_cursors.clicked() {
                        self.request_zoom_to_cursors();
                    }

                    if ui_theme::ghost_btn_sized(
                        ui,
                        tokens,
                        t(lang, "清除光标", "Clear"),
                        egui::vec2(72.0, ui_theme::CTRL_H),
                        false,
                    )
                    .clicked()
                    {
                        self.clear_active_cursors();
                    }
                    });
                    ui.menu_button(t(lang, "复位", "Reset"), |ui| {
                    if ui_theme::ghost_btn_sized_enabled(
                        ui,
                        tokens,
                        t(lang, "当前通道", "Selected CH"),
                        egui::vec2(72.0, ui_theme::CTRL_H),
                        self.selected.is_some(),
                    )
                    .clicked()
                    {
                        if let Some(i) = self.selected {
                            self.reset_channel_display(i);
                        }
                    }
                    if ui_theme::ghost_btn_sized_enabled(
                        ui,
                        tokens,
                        t(lang, "全部通道", "All channels"),
                        egui::vec2(72.0, ui_theme::CTRL_H),
                        !self.waves.is_empty(),
                    )
                    .clicked()
                    {
                        self.reset_all_channel_display();
                    }
                    });



                });
            }).response.on_hover_text(t(lang,
                "Ctrl+滚轮=X · Ctrl+Shift+滚轮=Y",
                "Ctrl+wheel=X · Ctrl+Shift+wheel=Y")).rect.height()
    }

    fn reset_channel_display(&mut self, index: usize) {
        if let Some(w) = self.waves.get_mut(index) {
            w.y_offset = 0.0;
            w.y_scale = 1.0;
            self.mark_extent_dirty();
        }
    }

    fn reset_all_channel_display(&mut self) {
        for w in &mut self.waves {
            w.y_offset = 0.0;
            w.y_scale = 1.0;
        }
        self.mark_extent_dirty();
    }

    fn toggle_cursor_axis(&mut self) {
        self.cursor_axis = match self.cursor_axis {
            CursorAxis::X => CursorAxis::Y,
            CursorAxis::Y => CursorAxis::X,
        };
        self.mode = InteractMode::Cursor;
        self.dragging_cursor = None;
        self.status = match self.cursor_axis {
            CursorAxis::X => "光标模式: X1/X2 (空格切换 Y)".into(),
            CursorAxis::Y => "光标模式: Y1/Y2 (空格切换 X)".into(),
        };
    }

    fn clear_active_cursors(&mut self) {
        let redecode = self.cursor_axis == CursorAxis::X && self.x_cursors_should_redecode();
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| match self.cursor_axis {
            CursorAxis::X => {
                self.x1 = None;
                self.x2 = None;
                if redecode { self.bus_decode_dirty = true; }
            }
            CursorAxis::Y => {
                self.y1 = None;
                self.y2 = None;
            }
        });
        self.dragging_cursor = None;
        self.gated_measure_cache = None;
    }

    fn request_zoom_to_cursors(&mut self) {
        let Some(extent) = self.data_extent() else {
            return;
        };
        let bounds = match self.cursor_axis {
            CursorAxis::X => {
                let (Some(a), Some(b)) = (self.x1, self.x2) else {
                    return;
                };
                let (lo, hi) = ordered(a, b);
                if (hi - lo).abs() < f64::EPSILON {
                    return;
                }
                let pad = (hi - lo) * 0.05;
                let x0 = lo - pad;
                let x1 = hi + pad;
                let (y0, y1) = self.y_range_in_x(x0, x1).unwrap_or((extent.min()[1], extent.max()[1]));
                let ypad = ((y1 - y0).abs() * 0.08).max(1e-12);
                PlotBounds::from_min_max([x0, y0 - ypad], [x1, y1 + ypad])
            }
            CursorAxis::Y => {
                let (Some(a), Some(b)) = (self.y1, self.y2) else {
                    return;
                };
                let (lo, hi) = ordered(a, b);
                if (hi - lo).abs() < f64::EPSILON {
                    return;
                }
                let pad = (hi - lo) * 0.05;
                let (x0, x1) = self
                    .last_x_range
                    .unwrap_or((extent.min()[0], extent.max()[0]));
                PlotBounds::from_min_max([x0, lo - pad], [x1, hi + pad])
            }
        };
        self.pending_bounds = Some(self.clamp_view_bounds(bounds));
        self.fit_request = false;
    }

    fn request_zoom_axis(&mut self, zoom_x: bool, factor: f64) {
        let Some(extent) = self.data_extent() else {
            return;
        };
        let (x0, x1) = self
            .last_x_range
            .unwrap_or((extent.min()[0], extent.max()[0]));
        let (y0, y1) = self
            .last_y_range
            .unwrap_or((extent.min()[1], extent.max()[1]));
        let (nx0, nx1, ny0, ny1) = if zoom_x {
            let mid = 0.5 * (x0 + x1);
            let half = 0.5 * (x1 - x0) * factor;
            if !half.is_finite() || half <= 0.0 {
                return;
            }
            (mid - half, mid + half, y0, y1)
        } else {
            let mid = 0.5 * (y0 + y1);
            let half = 0.5 * (y1 - y0) * factor;
            if !half.is_finite() || half <= 0.0 {
                return;
            }
            (x0, x1, mid - half, mid + half)
        };
        let bounds = PlotBounds::from_min_max([nx0, ny0], [nx1, ny1]);
        self.pending_bounds = Some(self.clamp_view_bounds(bounds));
        self.fit_request = false;
    }

    /// Y zoom using egui_plot convention: `zoom > 1` zooms in, `zoom < 1` zooms out.
    ///
    /// Selected channel → multiply `y_scale` around ground (native 0 / `y_offset`).
    /// No selection → shrink/expand plot Y span (inverse of `zoom`).
    fn apply_y_zoom_factor(&mut self, zoom: f64) {
        if !zoom.is_finite() || (zoom - 1.0).abs() <= 1e-6 {
            return;
        }
        if let Some(i) = self.selected {
            if let Some(w) = self.waves.get_mut(i) {
                w.y_scale = (w.y_scale * zoom).clamp(1e-12, 1e12);
                self.mark_extent_dirty();
                return;
            }
        }
        self.request_zoom_axis(false, 1.0 / zoom);
    }

    fn data_extent(&self) -> Option<PlotBounds> {
        let (xmin, xmax, ymin, ymax) = self.cached_extent?;
        if (xmax - xmin).abs() < VIEW_MIN_SPAN_ABS {
            return None;
        }
        let xpad = ((xmax - xmin).abs() * 0.02).max(VIEW_MIN_SPAN_ABS);
        let floor=self.waves.iter().map(|wave|default_voltage_span(&wave.trace.y_unit,wave.y_scale)).fold(0.0_f64,f64::max);
        let (ymin,ymax)=auto_y_bounds(ymin,ymax,floor);
        Some(PlotBounds::from_min_max([xmin-xpad,ymin],[xmax+xpad,ymax]))
    }

    fn mark_extent_dirty(&mut self) {
        self.extent_dirty = true;
    }

    fn refresh_cached_extent(&mut self) {
        if self.waves.is_empty() {
            self.cached_extent = None;
            return;
        }
        let mut xmin = f64::INFINITY;
        let mut xmax = f64::NEG_INFINITY;
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for w in &self.waves {
            xmin = xmin.min(w.x_min);
            xmax = xmax.max(w.x_max);
            let (dy0, dy1) = wave_display_y_bounds(w);
            ymin = ymin.min(dy0);
            ymax = ymax.max(dy1);
        }
        if !xmin.is_finite() {
            self.cached_extent = None;
            return;
        }
        if (xmax - xmin).abs() < VIEW_MIN_SPAN_ABS {
            xmax = xmin + VIEW_MIN_SPAN_ABS;
        }
        if (ymax - ymin).abs() < VIEW_MIN_SPAN_ABS {
            ymax = ymin + VIEW_MIN_SPAN_ABS;
        }
        self.cached_extent = Some((xmin, xmax, ymin, ymax));
    }

    /// Extent of the selected wave only.
    fn selected_extent(&self) -> Option<PlotBounds> {
        let w = self.selected.and_then(|i| self.waves.get(i))?;
        extent_of_traces(&[w])
    }

    /// Channel used for Y-cursor / hover readout (selected, else first).
    fn y_measure_wave_index(&self) -> Option<usize> {
        self.selected
            .filter(|&i| self.waves.get(i).is_some_and(|w|!w.hidden))
            .or_else(|| self.waves.iter().position(|w|!w.hidden))
    }

    /// Extent of every channel that belongs to the selected file (multi-channel WFM).
    fn document_extent(&self) -> Option<PlotBounds> {
        let path = self.selected.and_then(|i| self.waves.get(i)).map(|w| w.path.as_path())?;
        let peers: Vec<&LoadedWave> = self
            .waves
            .iter()
            .filter(|w| same_wave_path(&w.path, path))
            .collect();
        if peers.is_empty() {
            return None;
        }
        extent_of_traces(&peers)
    }

    /// Clamp view so it cannot zoom/pan to infinity.
    fn clamp_view_bounds(&self, bounds: PlotBounds) -> PlotBounds {
        let Some(extent) = self.data_extent() else {
            return bounds;
        };
        if !bounds.is_valid() {
            return extent;
        }
        let ex0 = extent.min()[0];
        let ex1 = extent.max()[0];
        let ey0 = extent.min()[1];
        let ey1 = extent.max()[1];
        let x_span_data = (ex1 - ex0).abs().max(VIEW_MIN_SPAN_ABS);
        let y_span_data = (ey1 - ey0).abs().max(VIEW_MIN_SPAN_ABS);

        let outer_x0 = ex0 - x_span_data * (VIEW_MAX_PAD - 1.0);
        let outer_x1 = ex1 + x_span_data * (VIEW_MAX_PAD - 1.0);
        let outer_y0 = ey0 - y_span_data * (VIEW_MAX_PAD_Y - 1.0);
        let outer_y1 = ey1 + y_span_data * (VIEW_MAX_PAD_Y - 1.0);

        let min_x_span = (x_span_data / VIEW_MAX_ZOOM_X).max(VIEW_MIN_SPAN_ABS);
        let min_y_span = VIEW_MIN_SPAN_ABS;
        let max_x_span = (outer_x1 - outer_x0).abs();

        let mut x0 = bounds.min()[0];
        let mut x1 = bounds.max()[0];
        let mut y0 = bounds.min()[1];
        let mut y1 = bounds.max()[1];
        if x1 < x0 {
            std::mem::swap(&mut x0, &mut x1);
        }
        if y1 < y0 {
            std::mem::swap(&mut y0, &mut y1);
        }

        let mut x_span = (x1 - x0).max(min_x_span).min(max_x_span);
        let mut y_span = (y1 - y0).max(min_y_span);
        let mut cx = 0.5 * (x0 + x1);
        let mut cy = 0.5 * (y0 + y1);

        // Keep center inside outer box. When span ≈ outer width, float error can make
        // (outer0 + span/2) > (outer1 - span/2); f64::clamp panics if min > max.
        let clamp_center = |c: f64, outer0: f64, outer1: f64, span: f64| -> (f64, f64) {
            let half = span * 0.5;
            let lo = outer0 + half;
            let hi = outer1 - half;
            if lo <= hi && lo.is_finite() && hi.is_finite() {
                (c.clamp(lo, hi), span)
            } else {
                ((outer0 + outer1) * 0.5, (outer1 - outer0).abs().max(VIEW_MIN_SPAN_ABS))
            }
        };
        (cx, x_span) = clamp_center(cx, outer_x0, outer_x1, x_span);
        (cy, y_span) = clamp_center(cy, outer_y0, outer_y1, y_span);

        PlotBounds::from_min_max(
            [cx - x_span * 0.5, cy - y_span * 0.5],
            [cx + x_span * 0.5, cy + y_span * 0.5],
        )
    }

    fn y_range_in_x(&self, x0: f64, x1: f64) -> Option<(f64, f64)> {
        let w = self.selected.and_then(|i| self.waves.get(i))?;
        let n = w.trace.x.len().min(w.trace.y.len());
        if n == 0 {
            return None;
        }
        let (lo, hi) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let xs = &w.trace.x[..n];
        let start = xs.partition_point(|&x| x < lo);
        let end = xs.partition_point(|&x| x <= hi);
        if start >= end {
            return None;
        }
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for &yv in &w.trace.y[start..end] {
            ymin = ymin.min(yv);
            ymax = ymax.max(yv);
        }
        if ymin.is_finite() && ymax.is_finite() {
            Some((ymin, ymax))
        } else {
            None
        }
    }

    fn browser_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        use sidebar_file_tree::view;
        view::panel(ui, ui.max_rect(), tokens, |ui| {
            let actions = view::header(ui, tokens, lang, view::Kind::Waveform, &mut self.browser_dir);
            if actions.commit {
                self.refresh_wave_browser();
                self.persist_browser_dir();
            }
            if actions.browse { self.browse_wave_browser_dir(); }
            if actions.refresh && !actions.commit { self.refresh_wave_browser(); }

            self.ensure_wave_browser_fresh();
            let selected = self.selected.and_then(|i| self.waves.get(i))
                .map(|w| w.path.to_string_lossy());
            if let Some(path) = self.browser_folders.show(ui, tokens, lang, selected.as_deref()) {
                self.open_browser_file(&path, lang);
            }
        });
    }

    fn browse_wave_browser_dir(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        let start = if !self.browser_dir.trim().is_empty() {
            project_path(&self.browser_dir)
        } else if self.open_dir.is_dir() {
            self.open_dir.clone()
        } else {
            PathBuf::new()
        };
        if start.is_dir() {
            dialog = dialog.set_directory(start);
        }
        if let Some(dir) = dialog.pick_folder() {
            self.browser_dir = dir.to_string_lossy().into_owned();
            self.refresh_wave_browser();
            self.persist_browser_dir();
        }
    }

    fn refresh_wave_browser(&mut self) {
        let raw = self.browser_dir.trim();
        self.browser_scanned_dir = raw.to_owned();
        self.browser_folders.reset((!raw.is_empty()).then(|| project_path(raw)));
    }

    fn ensure_wave_browser_fresh(&mut self) {
        if self.browser_dir.trim() != self.browser_scanned_dir.trim() {
            self.refresh_wave_browser();
        }
    }

    fn persist_browser_dir(&self) {
        match load_config() {
            Ok(mut cfg) => {
                cfg.apps.instruments.waveform_browser_dir = self.browser_dir.clone();
                if let Err(error) = save_config(&cfg) {
                    tracing::warn!("failed to save waveform browser config: {error}");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "Configuration unreadable; preserving existing file");
            }
        }
    }

    fn open_browser_file(&mut self, path: &Path, lang: Lang) {
        if let Some(parent) = path.parent() {
            self.open_dir = parent.to_path_buf();
        }
        if self.waves.iter().any(|w| same_wave_path(&w.path, path)) {
            // Browser = single-document switch: keep every channel from this file
            // (multi-channel WFM expands to N LoadedWave entries sharing one path).
            let remove_mask: Vec<bool> = self.waves.iter().map(|w| !same_wave_path(&w.path, path)).collect();
            if remove_mask.iter().any(|remove| *remove) { self.remove_wave_mask(&remove_mask); }
            self.next_color = self.waves.len();
            self.activate_wave(0);
            self.status = format!(
                "{} {} ({} ch)",
                t(lang, "已打开", "Opened"),
                path.display(),
                self.waves.len()
            );
            return;
        }
        // Replace current document with the newly loaded file.
        let remove_mask = vec![true; self.waves.len()];
        self.remove_wave_mask(&remove_mask);
        let old_load = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| self.pending_load.take());
        drop(old_load);
        self.next_color = 0;
        self.last_x_range = None;
        self.last_y_range = None;
        self.pending_bounds = None;
        self.clear_viewport_lod_state();
        self.gated_measure_cache = None;
        self.start_load_path(path.to_path_buf(), lang);
    }

    // Channel indices may shift after a document is removed. Invalidate all
    // decoded lanes together with the channel swap, then recompute for survivors.
    fn remove_wave_mask(&mut self, remove_mask: &[bool]) {
        let shared=self.source_lease.clone();let samples=self.sample_review_lease.clone();let protocol=self.protocol_review_lease.clone();
        let (removed, old_results, old_pending) = wiparse_core::ai::source_lease::SourceLease::mutate_three_always(&shared,&samples,&protocol,|| {
            let mut next=0usize;
            let remap: Vec<Option<usize>> = (0..self.waves.len()).map(|i| {
                if remove_mask.get(i).copied().unwrap_or(false) { None } else { let n=next; next+=1; Some(n) }
            }).collect();
            let (keep, removed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waves)
                .into_iter().enumerate().partition(|(idx, _)| !remove_mask.get(*idx).copied().unwrap_or(false));
            self.waves = keep.into_iter().map(|(_, wave)| wave).collect();
            self.dragging_channel_offset = None;
            self.dragging_channel_scale = None;
            remap_bus_channels(&mut self.bus_settings.channels, &remap);
            let mut results=Vec::new();
            if let Some(result)=self.bus_result.take(){results.push(result);}
            for lane in &mut self.bus_lanes {remap_bus_channels(&mut lane.settings.channels, &remap);if let Some(result)=lane.result.take(){results.push(result);}}
            let pending=self.pending_bus_decode.take();
            self.bus_decode_dirty=!self.waves.is_empty();
            self.selected=None; self.selected_bus_frame=None; self.bus_frame_popup=None;
            (removed.into_iter().map(|(_,wave)|wave).collect::<Vec<_>>(), results, pending)
        });
        drop((removed,old_results,old_pending));
    }

    fn remaining_axis_bytes(&self) -> usize {
        let mut axes = std::collections::HashSet::new();
        let mut remaining = wiparse_core::waveform_file::DEFAULT_AXIS_BYTES;
        for wave in &self.waves {
            for axis in [&wave.trace.x, &wave.trace.y] {
                if axes.insert((axis.as_ptr(), axis.len())) {
                    remaining = remaining.saturating_sub(axis.len().saturating_mul(8));
                }
            }
        }
        remaining
    }

    fn start_load_path(&mut self, path: PathBuf, lang: Lang) {
        if self.pending_load.is_some() {
            self.status = t(lang, "正在加载上一文件…", "Previous file still loading…").into();
            return;
        }
        let (tx, rx) = unbounded();
        let shared=self.source_lease.clone();let samples=self.sample_review_lease.clone();let protocol=self.protocol_review_lease.clone();
        wiparse_core::ai::source_lease::SourceLease::mutate_three_always(&shared,&samples,&protocol,|| self.pending_load = Some(PendingWaveLoad {
            path: path.clone(),
            rx,
            wave_range: None,
            wave_ids: Vec::new(),
        }));
        self.status = format!(
            "{} {}…",
            t(lang, "正在加载", "Loading"),
            path.display()
        );
        tracing::info!(path = %path.display(), "waveform load started");
        let remaining = self.remaining_axis_bytes();
        thread::spawn(move || {
            load_waveform_file_worker(&path, tx, remaining);
        });
    }

    fn apply_preview_channels(
        &mut self,
        path: &Path,
        channels: Vec<LoadedChannelDraft>,
        max_pts: usize,
        lang: Lang,
    ) -> (usize, usize) {
        let nch = channels.len();
        let shared=self.source_lease.clone();let samples=self.sample_review_lease.clone();let protocol=self.protocol_review_lease.clone();
        let (first_idx, end) = wiparse_core::ai::source_lease::SourceLease::mutate_three_always(&shared,&samples,&protocol,|| {
        let first_idx = self.waves.len();
        for draft in channels {
            let color = color_for_channel(&draft.trace.channel).unwrap_or_else(|| {
                let c = TRACE_COLORS[self.next_color % TRACE_COLORS.len()];
                self.next_color += 1;
                c
            });
            self.waves.push(LoadedWave {
                hidden: false,
                load_instance: uuid::Uuid::new_v4(),
                trace_sha256: draft.trace_sha256,
                path: path.to_path_buf(),
                label: draft.label,
                trace: draft.trace,
                overview: draft.overview,
                x_min: draft.x_min,
                x_max: draft.x_max,
                y_min: draft.y_min,
                y_max: draft.y_max,
                measures: draft.measures,
                measures_pending: true,
                color,
                y_offset: 0.0,
                y_scale: 1.0,
                x_monotonic: draft.x_monotonic,
            });
        }
        let end = self.waves.len();
        if nch > 1 {
            auto_stagger_channel_offsets(&mut self.waves, first_idx..end);
        }
        self.bus_decode_dirty = true;
        (first_idx, end)
        });
        self.clear_viewport_lod_state();
        self.gated_measure_cache = None;
        self.mark_extent_dirty();
        self.activate_wave(first_idx);
        self.fit_request = true;
        self.status = format!(
            "{} {} ({} ch, {} pts/ch)",
            t(lang, "已加载", "Loaded"),
            path.display(),
            nch,
            max_pts
        );
        tracing::info!(channels = nch, points_per_channel = max_pts, "waveform preview loaded");
        (first_idx, end)
    }

    fn apply_final_measures(&mut self, wave_range: (usize, usize), measures: Vec<WaveformMeasurements>, extents: Vec<(f64, f64, f64, f64)>, expected: Option<&[uuid::Uuid]>) -> bool {
        let (first, end) = wave_range;
        let applied = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
        if end < first || end > self.waves.len() || measures.len() != end-first || extents.len() != end-first { return false; }
        if let Some(ids) = expected {
            if end - first != ids.len()
                || self.waves[first..end].iter().zip(ids).any(|(wave,id)| wave.load_instance != *id) { return false; }
        }
        for (i, (m, (x_min, x_max, y_min, y_max))) in (first..end)
            .zip(measures.into_iter().zip(extents.into_iter()))
        {
            if let Some(w) = self.waves.get_mut(i) {
                w.measures = m;
                w.x_min = x_min;
                w.x_max = x_max;
                w.y_min = y_min;
                w.y_max = y_max;
                w.measures_pending = false;
            }
        }
        true
        });
        if !applied { return false; }
        self.mark_extent_dirty();
        self.gated_measure_cache = None;
        true
    }

    fn poll_pending_loads(&mut self, lang: Lang) {
        loop {
            let event = {
                let Some(load) = self.pending_load.as_ref() else {
                    return;
                };
                match load.rx.try_recv() {
                    Ok(ev) => ev,
                    Err(crossbeam_channel::TryRecvError::Empty) => return,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| self.pending_load.take());
                        drop(old);self.report_window=None;
                        self.status=t(lang,"波形加载线程退出，测量结果未完成","Waveform loader stopped; measurements are incomplete").into();
                        return;
                    }
                }
            };
            let path = self
                .pending_load
                .as_ref()
                .map(|l| l.path.clone())
                .unwrap_or_default();
            match event {
                WaveLoadEvent::Preview { channels, max_pts } => {
                    let (first, end) =
                        self.apply_preview_channels(&path, channels, max_pts, lang);
                    let ids = self.waves[first..end].iter().map(|wave| wave.load_instance).collect();
                    if let Some(load) = self.pending_load.as_mut() {
                        load.wave_range = Some((first, end));
                        load.wave_ids = ids;
                    }
                }
                WaveLoadEvent::Final {
                    measures,
                    extents,
                } => {
                    if let Some(((first, end), ids)) = self.pending_load.as_ref().and_then(|l| l.wave_range.map(|range| (range, l.wave_ids.clone()))) {
                        if self.apply_final_measures((first, end), measures, extents, Some(&ids)) {
                            if let Some(window)=self.report_window.take() {
                                if !self.show_trace_window(&window){self.status="所选文件的通道或采样内容与报告不一致".into();}
                            }
                        } else {
                            self.report_window=None;
                            self.status=t(lang,"波形通道已变化，旧测量结果未应用","Waveform channels changed; stale measurements discarded").into();
                        }
                    }
                    let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| self.pending_load.take());drop(old);
                }
                WaveLoadEvent::Error(err) => {
                    self.report_window=None;
                    let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| self.pending_load.take());drop(old);
                    self.status = format!(
                        "{} {}: {err}",
                        t(lang, "加载失败", "Load failed"),
                        path.display()
                    );
                }
            }
        }
    }

    fn poll_pending_viewport(&mut self) {
        let Some(pending) = self.pending_viewport.as_ref() else {
            return;
        };
        let (key,per_wave)=match pending.rx.try_recv(){
            Ok(v)=>v,
            Err(crossbeam_channel::TryRecvError::Empty)=>return,
            Err(crossbeam_channel::TryRecvError::Disconnected)=>{
                let latest=self.queued_viewport.take().unwrap_or((pending.view_key,pending.x0,pending.x1,pending.width));
                self.pending_viewport=None;
                if self.viewport_retry==Some(latest.0){
                    self.viewport_failed=Some(latest.0);
                    self.status="精细视图更新失败，缩放或按 F5 重试 / Detail unavailable · zoom or F5 to retry".into();
                }else{
                    self.viewport_retry=Some(latest.0);
                    self.status="精细视图已断开，重试中 / Retrying detail".into();
                    self.schedule_viewport_build(latest.0,latest.1,latest.2,latest.3);
                }
                return
            }
        };
        if self.viewport_retry.take().is_some(){self.status="精细视图已恢复 / Detail restored".into();}
        let expected_key = pending.view_key;
        let (bx0, bx1) = (pending.x0, pending.x1);
        self.pending_viewport = None;
        let queued = self.queued_viewport.take();
        let latest = queued.as_ref().map(|q| q.0).unwrap_or(expected_key);
        if key == expected_key && key == latest {
            // Hold until zoom/pan settles — applying mid-gesture flashes overview↔LOD.
            self.deferred_viewport = Some(DeferredViewportCache {
                view_key: key,
                x0: bx0,
                x1: bx1,
                per_wave,
            });
        } else if self
            .deferred_viewport
            .as_ref()
            .is_some_and(|d| d.view_key != latest)
        {
            self.deferred_viewport = None;
        }
        if let Some((qk, x0, x1, plot_width_px)) = queued {
            if qk != key {
                self.schedule_viewport_build(qk, x0, x1, plot_width_px);
            }
        }
    }

    /// Drop paint cache and in-flight / deferred viewport work (file switch, close).
    fn clear_viewport_lod_state(&mut self) {
        self.viewport_retry=None;self.viewport_failed=None;
        self.view_line_cache = None;
        self.deferred_viewport = None;
        self.pending_viewport = None;
        self.queued_viewport = None;
        self.last_viewport_request_key = None;
    }

    /// True while a viewport LOD rebuild is in flight or settle has not elapsed.
    /// During this window we must not paint full-trace overview into a zoomed view
    /// (that looks like a flash of blocky / chaotic envelopes).
    fn viewport_lod_transient(&self, now: f64) -> bool {
        self.pending_viewport.is_some()
            || self.queued_viewport.is_some()
            || self.deferred_viewport.is_some()
            || (self.last_viewport_request_key.is_some()
                && now - self.last_viewport_request_at < VIEWPORT_SETTLE_SECS)
    }

    /// Promote deferred LOD after the view stops changing (cheap; no rebuild).
    fn promote_deferred_viewport(&mut self, now: f64, current_key: Option<u64>) {
        let settled = now - self.last_viewport_request_at >= VIEWPORT_SETTLE_SECS;
        let idle = self.pending_viewport.is_none() && self.queued_viewport.is_none();
        if !settled || !idle {
            return;
        }
        let Some(ready) = self.deferred_viewport.take() else {
            return;
        };
        if current_key == Some(ready.view_key) {
            self.view_line_cache = Some(ViewLineCache {
                view_key: ready.view_key,
                x0: ready.x0,
                x1: ready.x1,
                per_wave: ready.per_wave,
            });
        }
        // Else discarded — a newer window already superseded this result.
    }

    fn schedule_viewport_build(&mut self, key: u64, x0: f64, x1: f64, plot_width_px: f32) {
        if self.viewport_failed==Some(key){return}
        self.viewport_failed=None;
        // Caller should bump `last_viewport_request_at` when requesting a new window.
        if self
            .pending_viewport
            .as_ref()
            .is_some_and(|p| p.view_key == key)
        {
            self.queued_viewport = None;
            return;
        }
        if self.pending_viewport.is_some() {
            self.queued_viewport = Some((key, x0, x1, plot_width_px));
            return;
        }
        self.queued_viewport = None;
        let jobs: Vec<ViewportBuildJob> = self
            .waves
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                if view_covers_overview(x0, x1, w.x_min, w.x_max) {
                    return None;
                }
                let lo = x0.min(x1);
                let hi = x0.max(x1);
                let pad = (hi - lo).abs() * 0.02;
                if w.x_max < lo - pad || w.x_min > hi + pad {
                    return None;
                }
                let prev_uniform = self
                    .view_line_cache
                    .as_ref()
                    .and_then(|c| c.per_wave.get(&i))
                    .is_some_and(|s| s.is_uniform());
                Some(ViewportBuildJob {
                    index: i,
                    x: Arc::clone(&w.trace.x),
                    y: Arc::clone(&w.trace.y),
                    x0,
                    x1,
                    plot_width_px,
                    prev_uniform,
                    x_monotonic: w.x_monotonic,
                })
            })
            .collect();
        if jobs.is_empty() {
            self.deferred_viewport = None;
            self.view_line_cache = Some(ViewLineCache {
                view_key: key,
                x0,
                x1,
                per_wave: HashMap::new(),
            });
            return;
        }
        let (tx, rx) = unbounded();
        self.pending_viewport = Some(PendingViewportBuild {
            width:plot_width_px,
            view_key: key,
            x0,
            x1,
            rx,
        });
        thread::spawn(move || {
            let per_wave: HashMap<usize, WaveViewportSeries> = jobs
                .into_par_iter()
                .map(|job| {
                    let n = job.x.len().min(job.y.len());
                    (
                        job.index,
                        build_viewport_series_ex(
                            &job.x[..n],
                            &job.y[..n],
                            job.x0,
                            job.x1,
                            job.plot_width_px,
                            job.prev_uniform,
                            job.x_monotonic,
                        ),
                    )
                })
                .collect();
            let _ = tx.send((key, per_wave));
        });
    }

    fn bus_overlay_channel(&self) -> Option<usize> {
        let ch = &self.bus_settings.channels;
        match self.bus_settings.kind {
            BusKind::Off => None,
            BusKind::Uart => ch.uart_signal,
            BusKind::I2c => ch.i2c_sda.or(ch.i2c_scl),
            BusKind::Spi => ch.spi_mosi.or(ch.spi_clk),
            BusKind::I2s => ch.i2s_data.or(ch.i2s_ws).or(ch.i2s_bclk),
            BusKind::Ddsss => ch.ddsss_signal,
            BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs => ch.charging_signal,
        }
    }

    fn x_cursors_should_redecode(&self) -> bool {
        self.bus_lanes.iter().enumerate().any(|(index, lane)| {
            let kind = if index == self.active_bus_lane { self.bus_settings.kind } else { lane.settings.kind };
            !matches!(kind, BusKind::Off | BusKind::Ddsss)
        })
    }

    fn commit_active_lane(&mut self) {
        if self.bus_lanes.is_empty() {
            let lane = ProtocolLane {
                id: self.next_bus_lane_id,
                settings: self.bus_settings.clone(),
                uart_baud_text: self.uart_baud_text.clone(),
                ddsss_fop_text: self.ddsss_fop_text.clone(),
                result: self.bus_result.clone(),
            };
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
                self.bus_lanes.push(lane);
                self.next_bus_lane_id = self.next_bus_lane_id.wrapping_add(1);
                self.active_bus_lane = 0;
            });
            return;
        }
        let index = self.active_bus_lane.min(self.bus_lanes.len() - 1);
        let settings=self.bus_settings.clone();
        let baud=self.uart_baud_text.clone();
        let fop=self.ddsss_fop_text.clone();
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            self.active_bus_lane = index;
            let lane = &mut self.bus_lanes[index];
            lane.settings = settings;
            lane.uart_baud_text = baud;
            lane.ddsss_fop_text = fop;
        });
    }

    fn load_bus_lane(&mut self, index: usize) {
        let Some(lane) = self.bus_lanes.get(index) else { return };
        let settings=lane.settings.clone();
        let baud=lane.uart_baud_text.clone();
        let fop=lane.ddsss_fop_text.clone();
        let result=lane.result.clone();
        let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            self.bus_settings = settings;
            self.uart_baud_text = baud;
            self.ddsss_fop_text = fop;
            let old=std::mem::replace(&mut self.bus_result,result);
            self.active_bus_lane = index;
            self.selected_bus_frame = None;
            self.bus_frame_popup = None;
            old
        });
        drop(old);
    }

    fn show_protocol_lane(&mut self, index: usize) {
        if index == self.active_bus_lane || index >= self.bus_lanes.len() {
            return;
        }
        self.commit_active_lane();
        self.load_bus_lane(index);
    }

    fn add_protocol_lane(&mut self) {
        if self.bus_lanes.len() >= MAX_BUS_LANES {
            return;
        }
        self.commit_active_lane();
        let mut settings = self.bus_settings.clone();
        settings.channels = BusChannelMap::default();
        let id = self.next_bus_lane_id;
        let lane = ProtocolLane {
            id,
            settings,
            uart_baud_text: self.uart_baud_text.clone(),
            ddsss_fop_text: self.ddsss_fop_text.clone(),
            result: None,
        };
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            self.next_bus_lane_id = self.next_bus_lane_id.wrapping_add(1);
            self.bus_lanes.push(lane);
        });
        self.load_bus_lane(self.bus_lanes.len() - 1);
    }

    fn decode_remaining_channels(&mut self) {
        if !single_signal_kind(self.bus_settings.kind) || self.waves.is_empty() {
            return;
        }
        self.commit_active_lane();
        let kind = self.bus_settings.kind;
        let mut used = std::collections::HashSet::new();
        for (index, lane) in self.bus_lanes.iter().enumerate() {
            if index == self.active_bus_lane {
                continue;
            }
            if lane.settings.kind == kind {
                if let Some(channel) = primary_signal(&lane.settings) {
                    used.insert(channel);
                }
            }
        }
        if let Some(channel) = primary_signal(&self.bus_settings) {
            used.insert(channel);
        } else if let Some(channel) = (0..self.waves.len()).find(|index| !used.contains(index)) {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {assign_primary(&mut self.bus_settings, channel);self.bus_decode_dirty = true;});
            used.insert(channel);
            self.commit_active_lane();
        }
        for channel in 0..self.waves.len() {
            if used.contains(&channel) || self.bus_lanes.len() >= MAX_BUS_LANES {
                continue;
            }
            let mut settings = self.bus_settings.clone();
            settings.channels = BusChannelMap::default();
            assign_primary(&mut settings, channel);
            let id = self.next_bus_lane_id;
            let lane = ProtocolLane {
                id,
                settings,
                uart_baud_text: self.uart_baud_text.clone(),
                ddsss_fop_text: self.ddsss_fop_text.clone(),
                result: None,
            };
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
                self.next_bus_lane_id = self.next_bus_lane_id.wrapping_add(1);
                self.bus_lanes.push(lane);
                self.bus_decode_dirty = true;
            });
            used.insert(channel);
        }
    }

    fn remove_protocol_lane(&mut self) {
        if self.bus_lanes.len() <= 1 {
            return;
        }
        let removed = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {self.bus_decode_dirty = true;self.bus_lanes.remove(self.active_bus_lane)});
        drop(removed);
        let index = self.active_bus_lane.min(self.bus_lanes.len() - 1);
        self.load_bus_lane(index);
    }

    fn schedule_bus_decode(&mut self) -> bool {
        self.commit_active_lane();
        if self.waves.is_empty() {
            let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
                let mut old=Vec::new();
                if let Some(result)=self.bus_result.take(){old.push(result);}
                self.pending_bus_decode = None;
                self.selected_bus_frame = None;
                self.bus_frame_popup = None;
                for lane in &mut self.bus_lanes {if let Some(result)=lane.result.take(){old.push(result);}}
                old
            });
            drop(old);
            return true;
        }
        if self.pending_bus_decode.is_some() {
            return false;
        }
        let wave_count = self.waves.len();
        let x1 = self.x1;
        let x2 = self.x2;
        let mut prepared = Vec::new();
        for lane in &mut self.bus_lanes {
            let settings = settings_for_decode(&lane.settings, &lane.uart_baud_text, &lane.ddsss_fop_text, x1, x2);
            if !channels_ready(&settings) {
                let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease,&self.protocol_review_lease,|| lane.result.take());
                drop(old);
                continue;
            }
            let (indices, settings) = compact_bus_decode_indices(wave_count, &settings);
            prepared.push((lane.id, indices, settings));
        }
        let active_id = self.bus_lanes.get(self.active_bus_lane).map(|lane| lane.id);
        let active_ready = active_id.is_some_and(|id| prepared.iter().any(|(lane_id, _, _)| *lane_id == id));
        if !active_ready {
            let old=wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
                self.selected_bus_frame = None;
                self.bus_frame_popup = None;
                self.bus_result.take()
            });
            drop(old);
        }
        if prepared.is_empty() {
            return true;
        }
        let jobs: Vec<LaneDecodeJob> = prepared
            .into_iter()
            .map(|(id, indices, settings)| LaneDecodeJob {
                id,
                traces: indices.iter().filter_map(|&index| self.waves.get(index).map(|wave| wave.trace.clone())).collect(),
                settings,
            })
            .collect();
        let (tx, rx) = unbounded();
        let generation = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            let generation = self.bus_decode_gen.wrapping_add(1);
            self.bus_decode_gen = generation;
            self.pending_bus_decode = Some(PendingBusDecode { rx });
            generation
        });
        tracing::info!(lanes = jobs.len(), generation, "bus decode started");
        thread::spawn(move || {
            let results: Vec<(u64, BusDecodeResult)> = jobs
                .into_par_iter()
                .map(|job| (job.id, decode_bus(&job.traces, &job.settings)))
                .collect();
            let _ = tx.send((generation, results));
        });
        true
    }

    fn poll_pending_bus_decode(&mut self) {
        let Some(pending) = self.pending_bus_decode.as_ref() else {
            return;
        };
        let (gen,results)=match pending.rx.try_recv(){
            Ok(done)=>done,
            Err(crossbeam_channel::TryRecvError::Empty)=>return,
            Err(crossbeam_channel::TryRecvError::Disconnected)=>{
                wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),||{
                    self.pending_bus_decode=None;
                    self.bus_result=Some(BusDecodeResult{error:Some("解码任务中断 / Decode worker stopped".into()),..Default::default()});
                    self.selected_bus_frame=None;
                    self.bus_frame_popup=None;
                    self.protocol_rows_cache=None;
                });
                return;
            }
        };
        // Settings, source or cursor changes while a decode is running set the
        // dirty flag. Never publish those obsolete results under the new state.
        if gen != self.bus_decode_gen || self.bus_decode_dirty {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| self.pending_bus_decode = None);
            return;
        }
        let frames: usize = results.iter().map(|(_, result)| result.frames.len()).sum();
        tracing::info!(generation = gen, lanes = results.len(), frames, "bus decode completed");
        let active_id = self.bus_lanes.get(self.active_bus_lane).map(|lane| lane.id);
        let active_result = active_id.and_then(|id| results.iter().find(|(candidate, _)| *candidate == id).map(|(_, result)| result.clone())
            .or_else(|| self.bus_lanes.iter().find(|lane| lane.id == id).and_then(|lane| lane.result.clone())));
        let old = wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            self.pending_bus_decode = None;
            let mut old = Vec::new();
            for (id, result) in results {
                if let Some(lane) = self.bus_lanes.iter_mut().find(|lane| lane.id == id) {
                    if let Some(previous) = lane.result.replace(result) { old.push(previous); }
                }
            }
            if let Some(previous) = std::mem::replace(&mut self.bus_result, active_result) { old.push(previous); }
            self.selected_bus_frame = None;
            self.bus_frame_popup = None;
            old
        });
        drop(old);
    }

    #[cfg(test)]
    fn protocol_report_lanes(&self, zh: bool) -> Vec<ProtocolReportLane> {
        self.bus_lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.settings.kind != BusKind::Off)
            .map(|(index, lane)| {
                let ready = channels_ready(&lane.settings);
                let frames = lane.result.as_ref().map(|result| {
                    let origin = result.frames.first().map(|frame| frame.t_start).unwrap_or(0.0);
                    result.frames.iter().enumerate().filter(|(_,frame)|protocol_view::is_data_frame(lane.settings.kind,frame)).map(|(frame_index, frame)| {
                        let mut fields = Vec::new();
                        report_field(&mut fields, if zh { "相对时间" } else { "Time" }, rel_stamp(origin, frame.t_start), false, zh);
                        report_field(&mut fields, if zh { "时长" } else { "Duration" }, duration_text(frame.t_start, frame.t_end), false, zh);
                        report_field(&mut fields, if zh { "时间轴" } else { "Timeline" }, format!("{:.9} s … {:.9} s", frame.t_start, frame.t_end), false, zh);
                        report_field(&mut fields, if zh { "完整性" } else { "Integrity" }, integrity_text(frame.error, zh), false, zh);
                        for line in explain_frame(lane.settings.kind, &result.frames, frame_index, zh) {
                            let (name, value, raw) = field_parts(&line, zh);
                            report_field(&mut fields, &name, value, raw, zh);
                        }
                        ProtocolReportFrame {
                            index: frame_index,
                            t0: frame.t_start,
                            t1: frame.t_end,
                            summary: frame.summary.clone(),
                            error: frame.has_error(),
                            fields,
                        }
                    }).collect::<Vec<_>>()
                }).unwrap_or_default();
                ProtocolReportLane {
                    id: lane.id,
                    title: protocol_lane_chip(&lane.settings, &self.waves, zh),
                    channels: protocol_channel_text(&lane.settings, &self.waves, zh),
                    wave: lane_wave_index(&lane.settings).filter(|index| *index < self.waves.len().min(12)),
                    ready,
                    on_plot: index == self.active_bus_lane,
                    brief: protocol_brief(lane.settings.kind, zh),
                    info: lane.result.as_ref().map(|result| result.info.clone()).unwrap_or_default(),
                    error: lane.result.as_ref().and_then(|result| result.error.clone()),
                    truncated: lane.result.as_ref().is_some_and(|result| result.truncated),
                    frames,
                }
            })
            .collect()
    }

    #[cfg(test)]
    fn report_waves(&self, lanes: &[ProtocolReportLane]) -> Vec<ProtocolReportWave> {
        let windows = detail_windows(lanes);
        let count = self.waves.len().min(12).max(1);
        let budget = (600_000 / count).clamp(120_000, 300_000);
        self.waves.iter().take(12).map(|wave| {
            let unit = if wave.trace.y_unit.is_empty() { "V".into() } else { wave.trace.y_unit.clone() };
            ProtocolReportWave::new(
                wave.label.clone(),
                unit,
                wave_overview_columns(wave),
                detail_columns(&wave.trace.x, &wave.trace.y, &windows, budget),
            )
        }).collect()
    }

    fn protocol_lane_bar(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let zh = matches!(lang, Lang::Zh);
        let rows: Vec<(String, String)> = (0..self.bus_lanes.len())
            .map(|index| {
                let settings = if index == self.active_bus_lane { &self.bus_settings } else { &self.bus_lanes[index].settings };
                let count = if index == self.active_bus_lane {
                    self.bus_result.as_ref().map(|result| protocol_view::data_count(settings.kind,result))
                } else {
                    self.bus_lanes[index].result.as_ref().map(|result| protocol_view::data_count(settings.kind,result))
                };
                (protocol_lane_chip(settings, &self.waves, zh), count.map(|count| count.to_string()).unwrap_or_default())
            })
            .collect();
        let unused = self.unused_single_channels();
        let mut switch = None;
        let mut add = false;
        let mut remove = false;
        let mut fill = false;
        let mut open = false;
        let width = ui.available_width();
        let list_h = (rows.len() as f32 * 30.0).min(120.0);
        egui::ScrollArea::vertical().id_salt("protocol-lanes").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(width);
            for (index, (name, count)) in rows.iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
                if index == self.active_bus_lane {
                    ui.painter().rect_filled(rect, 4.0, tokens.accent_soft);
                    ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())), 0.0, tokens.accent);
                }
                let font = egui::FontId::proportional(13.0);
                let count_w = if count.is_empty() { 0.0 } else { 36.0 };
                let name = fit_text(ui, name, font.clone(), tokens.text_primary, (rect.width() - count_w - 20.0).max(24.0));
                ui.painter().text(egui::pos2(rect.left() + 10.0, rect.center().y), egui::Align2::LEFT_CENTER, name, font.clone(), tokens.text_primary);
                if !count.is_empty() {
                    ui.painter().text(egui::pos2(rect.right() - 8.0, rect.center().y), egui::Align2::RIGHT_CENTER, count, font, tokens.text_muted);
                }
                if response.clicked() {
                    switch = Some(index);
                }
            }
        });
        ui.add_space(6.0);
        let gap = 6.0_f32;
        let half = ((width - gap) / 2.0).max(40.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if ui.add_sized([half, 28.0], egui::Button::new(t(lang, "添加一路", "Add lane"))).clicked() && self.bus_lanes.len() < MAX_BUS_LANES {
                add = true;
            }
            if ui.add_enabled_ui(self.bus_lanes.len() > 1, |ui| ui.add_sized([half, 28.0], egui::Button::new(t(lang, "移除", "Remove")))).inner.clicked() {
                remove = true;
            }
        });
        if unused > 0 && ui.add_sized([width, 28.0], egui::Button::new(t(lang, "其余通道同时解析", "Decode the other channels"))).clicked() {
            fill = true;
        }
        if self.has_decoded_rows() && ui.add_sized([width, 28.], egui::Button::new(
            if self.protocol_results_open { t(lang,"收起报文列表","Hide frames") } else { t(lang,"显示报文列表","Show frames") }
        )).clicked() { open = true; }
        if let Some(index) = switch {
            self.show_protocol_lane(index);
        }
        if add {
            self.add_protocol_lane();
        }
        if remove {
            self.remove_protocol_lane();
        }
        if fill {
            self.decode_remaining_channels();
        }
        if open {
            self.protocol_results_open=!self.protocol_results_open;
        }
    }

    fn unused_single_channels(&self) -> usize {
        if !single_signal_kind(self.bus_settings.kind) {
            return 0;
        }
        let kind = self.bus_settings.kind;
        let mut used = std::collections::HashSet::new();
        for (index, lane) in self.bus_lanes.iter().enumerate() {
            let settings = if index == self.active_bus_lane { &self.bus_settings } else { &lane.settings };
            if settings.kind == kind {
                if let Some(channel) = primary_signal(settings) {
                    used.insert(channel);
                }
            }
        }
        (0..self.waves.len()).filter(|index| !used.contains(index)).count()
    }

    fn bus_decode_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        let mut changed = false;
        if self.waves.is_empty() {
            ui.label(
                RichText::new(t(lang, "加载波形后可用", "Load a waveform first"))
                    .small()
                    .color(tokens.text_muted),
            );
            return;
        }

        if self.bus_settings.kind != BusKind::Off || self.bus_lanes.len() > 1 {
            self.protocol_lane_bar(ui, lang, tokens);
            ui.separator();
        }

        let mut settings = self.bus_settings.clone();
        let mut baud_text = self.uart_baud_text.clone();
        let mut fop_text = self.ddsss_fop_text.clone();
        let layout = bus_form_layout(ui);
        ui.spacing_mut().item_spacing.y = 4.0;

        egui::Grid::new("bus_decode_form")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                let prev = settings.kind;
                bus_grid_label(ui, layout, &t(lang, "协议", "Protocol"));
                egui::ComboBox::from_id_salt("bus_kind")
                    .selected_text(settings.kind.label())
                    .width(layout.field_w)
                    .show_ui(ui, |ui| {
                        for kind in BusKind::all_selectable() {
                            if ui
                                .selectable_label(settings.kind == *kind, kind.label())
                                .clicked()
                            {
                                settings.kind = *kind;
                                changed = true;
                            }
                        }
                    });
                if settings.kind != prev {
                    changed = true;
                }
                ui.end_row();

                match settings.kind {
                    BusKind::Off => {}
                    BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs => {
                        changed |= bus_grid_channel_combo(ui, layout, "charging_sig",
                            if settings.kind == BusKind::UsbPd { "CC" } else if settings.kind == BusKind::Scp { "D- (SCP)" } else { "D+ (UFCS)" },
                            &self.waves, &mut settings.channels.charging_signal);
                        bus_grid_label(ui, layout, &t(lang, "阈值 V", "Threshold V"));
                        ui.allocate_ui_with_layout(
                            egui::vec2(layout.field_w, layout.row_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_max_width(layout.field_w);
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let mut manual = settings.threshold.is_some();
                                if ui.checkbox(&mut manual, t(lang, "手动", "Manual")).changed() {
                                    settings.threshold = if manual { Some(match settings.kind {BusKind::Scp=>wiparse_core::bus_decode::SCP_DEFAULT_THRESHOLD_V,BusKind::UsbPd=>wiparse_core::bus_decode::USB_PD_DEFAULT_THRESHOLD_V,_=>0.6}) } else { None };
                                    changed = true;
                                }
                                if let Some(value) = settings.threshold.as_mut() {
                                    changed |= ui.add(egui::DragValue::new(value).speed(0.01).range(-20.0..=20.0)).changed();
                                } else {
                                    let value=match settings.kind{BusKind::UsbPd=>Some(wiparse_core::bus_decode::USB_PD_DEFAULT_THRESHOLD_V),BusKind::Scp=>Some(wiparse_core::bus_decode::SCP_DEFAULT_THRESHOLD_V),_=>None};
                                    ui.label(RichText::new(value.map(|v|format!("{v:.2} V")).unwrap_or_else(||t(lang,"自动","Auto").into())).size(12.)).on_hover_text(t(lang,"协议默认阈值，勾选后可手动调整","Protocol default threshold; enable Manual to override"));
                                }
                            },
                        );
                        ui.end_row();
                        if settings.kind == BusKind::Ufcs {
                            bus_grid_label(ui, layout, &t(lang, "波特率", "Baud"));
                            egui::ComboBox::from_id_salt("ufcs_baud").selected_text(settings.ufcs.baud.to_string())
                                .width(layout.field_w)
                                .show_ui(ui, |ui| {
                                    for baud in [38400, 57600, 115200, 230400] {
                                        changed |= ui.selectable_value(&mut settings.ufcs.baud, baud, baud.to_string()).changed();
                                    }
                                });
                            ui.end_row();
                        }
                        if settings.kind == BusKind::Scp {
                            bus_grid_label(ui, layout, "UI (µs)");
                            changed |= ui.add(egui::DragValue::new(&mut settings.scp.ui_us).range(120.0..=200.0).speed(1.0)).changed();
                            ui.end_row();
                        }
                    }
                    BusKind::Uart => {
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "uart_sig",
                            &t(lang, "信号", "Signal"),
                            &self.waves,
                            &mut settings.channels.uart_signal,
                        );
                        bus_grid_label(ui, layout, &t(lang, "波特率", "Baud"));
                        let baud_hint = t(lang, "自动", "auto");
                        let resp = ui.add_sized(
                            [layout.field_w, layout.row_h],
                            egui::TextEdit::singleline(&mut baud_text)
                                .hint_text(baud_hint),
                        );
                        let enter = ui.input(|i| {
                            i.events.iter().any(|e| {
                                matches!(
                                    e,
                                    egui::Event::Key {
                                        key: egui::Key::Enter,
                                        pressed: true,
                                        ..
                                    }
                                )
                            })
                        });
                        if resp.lost_focus() || (resp.has_focus() && enter) {
                            changed = true;
                        }
                        ui.end_row();
                        changed |= bus_grid_buttons(
                            ui,
                            layout,
                            &t(lang, "数据位", "Data"),
                            &mut settings.uart.data_bits,
                            &[("5", 5), ("6", 6), ("7", 7), ("8", 8), ("9", 9)],
                            22.0,
                        );
                        changed |= bus_grid_parity(
                            ui,
                            layout,
                            &t(lang, "校验", "Parity"),
                            &mut settings.uart.parity,
                        );
                        changed |= bus_grid_buttons(
                            ui,
                            layout,
                            &t(lang, "停止位", "Stop"),
                            &mut settings.uart.stop_bits,
                            &[("1", 1), ("2", 2)],
                            28.0,
                        );
                        changed |= bus_grid_bool_pair(
                            ui,
                            layout,
                            &t(lang, "极性", "Polarity"),
                            &mut settings.uart.inverted,
                            ("TTL", "Inv"),
                        );
                    }
                    BusKind::I2c => {
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "i2c_scl",
                            "SCL",
                            &self.waves,
                            &mut settings.channels.i2c_scl,
                        );
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "i2c_sda",
                            "SDA",
                            &self.waves,
                            &mut settings.channels.i2c_sda,
                        );
                        let mut bits = if settings.i2c.reg_addr_bits == 16 { 16u8 } else { 8 };
                        changed |= bus_segment(ui, layout, &t(lang, "寄存器位宽", "Reg bits"), &mut bits, &[("8", 8), ("16", 16)]);
                        settings.i2c.reg_addr_bits = bits;
                    }
                    BusKind::Spi => {
                        changed |= bus_grid_spi_wire(
                            ui,
                            layout,
                            &t(lang, "线制", "Wires"),
                            &mut settings.spi.wire,
                        );
                        changed |= bus_grid_spi_mode(
                            ui,
                            layout,
                            &t(lang, "模式", "Mode"),
                            &mut settings.spi.mode,
                        );
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "spi_clk",
                            "CLK",
                            &self.waves,
                            &mut settings.channels.spi_clk,
                        );
                        let packed = settings.spi.wire.is_packed();
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "spi_mosi",
                            if packed { "IO0" } else { "MOSI" },
                            &self.waves,
                            &mut settings.channels.spi_mosi,
                        );
                        if settings.spi.wire != SpiWire::TwoWire {
                            changed |= bus_grid_channel_combo(
                                ui,
                                layout,
                                "spi_miso",
                                if packed { "IO1" } else { "MISO" },
                                &self.waves,
                                &mut settings.channels.spi_miso,
                            );
                        }
                        if settings.spi.wire == SpiWire::Quad {
                            changed |= bus_grid_channel_combo(
                                ui,
                                layout,
                                "spi_io2",
                                "IO2",
                                &self.waves,
                                &mut settings.channels.spi_io2,
                            );
                            changed |= bus_grid_channel_combo(
                                ui,
                                layout,
                                "spi_io3",
                                "IO3",
                                &self.waves,
                                &mut settings.channels.spi_io3,
                            );
                        }
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "spi_cs",
                            "CS",
                            &self.waves,
                            &mut settings.channels.spi_cs,
                        );
                        changed |= bus_grid_buttons(
                            ui,
                            layout,
                            &t(lang, "位宽", "Word"),
                            &mut settings.spi.word_bits,
                            &[("8", 8), ("16", 16), ("24", 24), ("32", 32)],
                            28.0,
                        );
                        changed |= bus_grid_bool_pair(
                            ui,
                            layout,
                            &t(lang, "位序", "Bit order"),
                            &mut settings.spi.msb_first,
                            ("LSB", "MSB"),
                        );
                        changed |= bus_grid_bool_pair(
                            ui,
                            layout,
                            &t(lang, "片选", "Chip sel"),
                            &mut settings.spi.cs_active_low,
                            ("High", "Low"),
                        );
                    }
                    BusKind::I2s => {
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "i2s_bclk",
                            "BCLK",
                            &self.waves,
                            &mut settings.channels.i2s_bclk,
                        );
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "i2s_ws",
                            "WS",
                            &self.waves,
                            &mut settings.channels.i2s_ws,
                        );
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "i2s_data",
                            "DATA",
                            &self.waves,
                            &mut settings.channels.i2s_data,
                        );
                        let mut bits = settings.i2s.bits_per_sample;
                        changed |= bus_segment(ui, layout, &t(lang, "位宽", "Bits"), &mut bits, &[("16", 16u8), ("24", 24), ("32", 32)]);
                        settings.i2s.bits_per_sample = bits;
                        changed |= bus_grid_i2s_format(
                            ui,
                            layout,
                            &t(lang, "格式", "Format"),
                            &mut settings.i2s.format,
                        );
                    }
                    BusKind::Ddsss => {
                        changed |= bus_grid_channel_combo(
                            ui,
                            layout,
                            "ddsss_sig",
                            &t(lang, "信号", "Signal"),
                            &self.waves,
                            &mut settings.channels.ddsss_signal,
                        );
                        bus_grid_label(ui, layout, &t(lang, "序列", "Sequence"));
                        egui::ComboBox::from_id_salt("ddsss_seq")
                            .selected_text(settings.ddsss.sequence.label())
                            .width(layout.field_w)
                            .show_ui(ui, |ui| {
                                for seq in DdsssSequence::all_selectable() {
                                    if ui
                                        .selectable_label(
                                            settings.ddsss.sequence == *seq,
                                            seq.label(),
                                        )
                                        .clicked()
                                    {
                                        settings.ddsss.sequence = *seq;
                                        changed = true;
                                    }
                                }
                            });
                        ui.end_row();
                        changed |= bus_grid_ddsss_extension(
                            ui,
                            layout,
                            &t(lang, "扩展码", "Extension"),
                            &mut settings.ddsss.extension,
                        );
                        bus_grid_label(ui, layout, &t(lang, "FOP Hz", "FOP Hz"));
                        let fop_hint = t(lang, "自动 85k–1.78M", "auto 85k–1.78M");
                        let resp = ui.add_sized(
                            [layout.field_w, layout.row_h],
                            egui::TextEdit::singleline(&mut fop_text)
                                .hint_text(fop_hint),
                        );
                        let enter = ui.input(|i| {
                            i.events.iter().any(|e| {
                                matches!(
                                    e,
                                    egui::Event::Key {
                                        key: egui::Key::Enter,
                                        pressed: true,
                                        ..
                                    }
                                )
                            })
                        });
                        if resp.lost_focus() || (resp.has_focus() && enter) {
                            changed = true;
                        }
                        ui.end_row();
                    }
                }
            });
        if changed || baud_text != self.uart_baud_text || fop_text != self.ddsss_fop_text {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
                self.bus_settings = settings;
                self.uart_baud_text = baud_text;
                self.ddsss_fop_text = fop_text;
                if changed { self.bus_decode_dirty = true; }
            });
        }

        if self.bus_settings.kind == BusKind::Off {
            ui.label(
                RichText::new(t(lang, "选择协议后配置通道，解码报文将显示在波形下方。", "Choose a protocol and map channels to see frames below the plot."))
                    .small()
                    .color(tokens.text_muted),
            );
            return;
        }

        ui.add_space(4.0);
        if self.pending_bus_decode.is_some() || self.bus_decode_dirty {
            ui.label(
                RichText::new(t(lang, "解码中…", "Decoding…"))
                    .small()
                    .color(tokens.text_muted),
            );
            return;
        }
        if let Some(result) = &self.bus_result {
            if let Some(err) = &result.error {
                let no_edges = err.starts_with("No ") && err.contains("edges detected");
                let label = if no_edges { t(lang,"未检测到边沿，请检查通道与阈值","No edges · check channels and threshold") } else { err.clone() };
                ui.label(RichText::new(label).size(13.).color(if no_edges {tokens.warning} else {tokens.stop_bg})).on_hover_text(err);
            }
            if result.truncated {
                ui.label(
                    RichText::new(t(
                        lang,
                        &format!("已达 {MAX_DECODE_BYTES} 字节上限，后续数据未解析"),
                        &format!("Stopped at {MAX_DECODE_BYTES}-byte limit; remaining data was not decoded"),
                    ))
                    .small()
                    .color(tokens.text_muted),
                );
            }
            if !result.info.is_empty() {
                let info=if self.bus_settings.kind==BusKind::Scp{format!("SCP · {} {} · {} PING",protocol_view::data_count(BusKind::Scp,result),t(lang,"报文","frames"),result.frames.iter().filter(|frame|!protocol_view::is_data_frame(BusKind::Scp,frame)).count())}else{result.info.clone()};
                ui.label(RichText::new(info).small().color(tokens.text_muted));
            }
            if !self.has_decoded_rows() && result.error.is_none() && result.chips.is_empty() && result.byte_spans.is_empty() {
                ui.label(
                    RichText::new(t(lang, "无解码帧", "No decoded frames"))
                        .small()
                        .color(tokens.text_muted),
                );
            } else if !result.frames.is_empty() || !result.byte_spans.is_empty() {
                let nerr = result.frames.iter().filter(|f| protocol_view::is_data_frame(self.bus_settings.kind,f)&&f.has_error()).count();
                let nchip_err = result.chips.iter().filter(|c| c.error).count();
                let err_zh = match (nerr, nchip_err) {
                    (0, 0) => String::new(),
                    (n, 0) => format!(" · 误码 {n}"),
                    (0, c) => format!(" · chip误 {c}"),
                    (n, c) => format!(" · 误码 {n} · chip误 {c}"),
                };
                let err_en = match (nerr, nchip_err) {
                    (0, 0) => String::new(),
                    (n, 0) => format!(" · {n} errors"),
                    (0, c) => format!(" · {c} chip errors"),
                    (n, c) => format!(" · {n} errors · {c} chip errors"),
                };
                // Byte/chip spans are optional annotations, not the payload length.
                let count = protocol_view::data_count(self.bus_settings.kind, result);
                let mut summary = t(lang, &format!("报文 {count}{err_zh}"), &format!("{count} frames{err_en}"));
                if !result.byte_spans.is_empty() {
                    let bytes = result.byte_spans.len();
                    summary.push_str(&t(lang, &format!(" · 字节标注 {bytes}"), &format!(" · {bytes} byte labels")));
                }
                if !result.chips.is_empty() {
                    let chips = result.chips.len();
                    summary.push_str(&t(lang, &format!(" · 码片 {chips}"), &format!(" · {chips} chips")));
                }
                summary.push_str(&t(lang, "（点击标注定位）", " (click a label to zoom)"));
                ui.label(
                    RichText::new(summary)
                    .small()
                    .color(if nerr + nchip_err == 0 {
                        tokens.text_muted
                    } else {
                        tokens.stop_bg
                    }),
                );
            }
        }
    }

    fn open_bus_frame(&mut self, index: usize) {
        self.selected_bus_frame = Some(index);
        self.bus_frame_popup = Some(index);
        self.protocol_results_open=true;
        if let Some(frame) = self.bus_result.as_ref().and_then(|result| result.frames.get(index)).cloned() {
            self.zoom_to_bus_frame(&frame);
        }
    }

    fn zoom_to_bus_frame(&mut self, frame: &wiparse_core::bus_decode::BusFrame) {
        let pad = (frame.t_end - frame.t_start).abs().max(1e-6) * 6.0;
        let x0 = frame.t_start - pad;
        let x1 = frame.t_end + pad;
        if let Some(ext) = self.document_extent().or_else(|| self.data_extent()) {
            let y0 = ext.min()[1];
            let y1 = ext.max()[1];
            self.pending_bounds = Some(PlotBounds::from_min_max([x0, y0], [x1, y1]));
            self.last_x_range = Some((x0, x1));
            self.last_y_range = Some((y0, y1));
        } else {
            self.pending_bounds = Some(PlotBounds::from_min_max([x0, -1.0], [x1, 1.0]));
        }
    }

    fn load_path_sync(&mut self, path: &Path) -> Result<usize, String> {
        if self.pending_load.is_some() { return Err("正在加载上一文件 / Waveform load in progress".into()); }
        let (tx, rx) = unbounded();
        load_waveform_file_worker(path, tx, self.remaining_axis_bytes());
        let (channels, max_pts) = match rx.recv().map_err(|e| e.to_string())? {
            WaveLoadEvent::Preview { channels, max_pts } => (channels, max_pts),
            WaveLoadEvent::Error(error) => return Err(error),
            _ => return Err("unexpected load event".into()),
        };
        let shared=self.source_lease.clone();let samples=self.sample_review_lease.clone();let protocol=self.protocol_review_lease.clone();
        let (first, end) = wiparse_core::ai::source_lease::SourceLease::mutate_three_always(&shared,&samples,&protocol,|| {
            let nch = channels.len();
            let first_idx = self.waves.len();
            for draft in channels {
                let color = color_for_channel(&draft.trace.channel).unwrap_or_else(|| {
                    let c = TRACE_COLORS[self.next_color % TRACE_COLORS.len()];
                    self.next_color += 1;
                    c
                });
                self.waves.push(LoadedWave {
                hidden: false,
                    load_instance: uuid::Uuid::new_v4(),
                trace_sha256: draft.trace_sha256,
                    path: path.to_path_buf(),
                    label: draft.label,
                    trace: draft.trace,
                    overview: draft.overview,
                    x_min: draft.x_min,
                    x_max: draft.x_max,
                    y_min: draft.y_min,
                    y_max: draft.y_max,
                    measures: draft.measures,
                    measures_pending: true,
                    color,
                    y_offset: 0.0,
                    y_scale: 1.0,
                    x_monotonic: draft.x_monotonic,
                });
            }
            let end = self.waves.len();
            if nch > 1 {
                auto_stagger_channel_offsets(&mut self.waves, first_idx..end);
            }
            (first_idx, end)
        });
        if let Ok(WaveLoadEvent::Final { measures, extents }) = rx.recv() {
            self.apply_final_measures((first, end), measures, extents, None);
        }
        self.clear_viewport_lod_state();
        self.gated_measure_cache = None;
        self.mark_extent_dirty();
        self.activate_wave(first);
        Ok(max_pts)
    }

    #[cfg(test)]
    pub(crate) fn test_load_wave_without_persisting(&mut self, path: &Path) -> Result<usize, String> {
        self.load_path_sync(path)
    }

    #[allow(dead_code)]
    fn load_path(&mut self, path: &Path) -> Result<usize, String> {
        self.load_path_sync(path)
    }

    /// Select a loaded wave and reset the plot viewport to the whole document.
    fn activate_wave(&mut self, index: usize) {
        if index >= self.waves.len() {
            return;
        }
        let redecode=(self.x1.is_some() || self.x2.is_some()) && self.x_cursors_should_redecode();
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            self.selected = Some(index);
            self.waves[index].hidden = false;
            self.x1 = None; self.x2 = None; self.y1 = None; self.y2 = None;
            if redecode {self.bus_decode_dirty=true;}
        });
        self.fit_request = true;
        self.pending_bounds = None;
        self.clear_viewport_lod_state();
        self.gated_measure_cache = None;
        // Pre-seed viewport from all channels of this file. egui_plot's plot_bounds()
        // returns *last frame* until draw finishes, so we must not read it for Fit.
        if let Some(ext) = self.document_extent().or_else(|| self.selected_extent()) {
            self.last_x_range = Some((ext.min()[0], ext.max()[0]));
            self.last_y_range = Some((ext.min()[1], ext.max()[1]));
            self.pending_bounds = Some(ext);
        } else {
            self.last_x_range = None;
            self.last_y_range = None;
        }
        self.dragging_cursor = None;
    }

    fn measures_panel(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens) {
        egui::ScrollArea::vertical()
            .id_salt("waveform-measures")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let Some(i) = self.selected else {
                    ui.label(
                        RichText::new(t(lang, "无选中波形", "No waveform selected"))
                            .color(tokens.text_muted)
                            .small(),
                    );
                    return;
                };
                let gated = self.cached_gated_measures(i);
                let Some(w) = self.waves.get(i) else {
                    return;
                };
                ui.add(egui::Label::new(RichText::new(&w.label).size(13.).strong().color(tokens.text_primary)).truncate()).on_hover_text(w.path.display().to_string());
                let yu = w.trace.y_unit.as_str();
                let xu = w.trace.x_unit.as_str();
                let m = gated.as_ref().unwrap_or(&w.measures);
                let scope = if gated.is_some() {
                    t(lang, "X1–X2 区间", "X1–X2 gate")
                } else {
                    t(lang, "全波形", "Full wave")
                };
                ui.label(
                    RichText::new(scope)
                        .small()
                        .color(tokens.text_muted),
                );
                if w.measures_pending && gated.is_none() {
                    ui.label(
                        RichText::new(t(
                            lang,
                            "精确测量计算中…",
                            "Refining measurements…",
                        ))
                        .small()
                        .color(tokens.text_muted),
                    );
                }
                ui.separator();
                measure_row(ui, tokens, &t(lang,"峰峰值","Peak–peak"), &format_eng(m.pp, yu));
                measure_row(ui, tokens, &t(lang,"有效值","RMS"), &format_eng(m.rms, yu));
                measure_row(ui, tokens, &t(lang,"频率","Frequency"), &m.freq_hz.map(|f|format_eng(f,"Hz")).unwrap_or_else(||"—".into()));
                ui.separator();
                ui.strong(t(lang,"统计","Statistics"));
                measure_row(ui, tokens, &t(lang,"采样点","Samples"), &m.count.to_string());
                measure_row(ui, tokens, &t(lang,"最小值","Minimum"), &format_eng(m.min, yu));
                measure_row(ui, tokens, &t(lang,"最大值","Maximum"), &format_eng(m.max, yu));
                measure_row(ui, tokens, &t(lang,"平均值","Mean"), &format_eng(m.mean, yu));
                ui.separator();
                ui.strong(t(lang,"时间","Time"));
                measure_row(ui, tokens, "Δt", &format_eng(m.dt, xu));
                measure_row(ui, tokens, &t(lang,"周期","Period"), &m.period.map(|p|format_eng(p,xu)).unwrap_or_else(||"—".into()));
                ui.separator();
                let title = match self.cursor_axis {
                    CursorAxis::X => t(lang, "光标 X（空格→Y）", "Cursors X (Space→Y)"),
                    CursorAxis::Y => t(lang, "光标 Y（空格→X）", "Cursors Y (Space→X)"),
                };
                ui.label(RichText::new(title).strong().size(12.0));
                ui.add_space(4.0);
                match self.cursor_axis {
                    CursorAxis::X => self.draw_x_cursor_measures(ui, tokens, lang, &w.trace, xu, yu),
                    CursorAxis::Y => self.draw_y_cursor_measures(ui, tokens, lang, Some(i)),
                }
            });
    }

    /// X1–X2 gated measures, cached while cursors / selection are unchanged.
    fn cached_gated_measures(&mut self, wave_index: usize) -> Option<WaveformMeasurements> {
        let (a, b) = (self.x1?, self.x2?);
        let key = f64_pair_key(a, b);
        if let Some((wi, k, m)) = &self.gated_measure_cache {
            if *wi == wave_index && *k == key {
                return Some(m.clone());
            }
        }
        let w = self.waves.get(wave_index)?;
        let m = measure_waveform_range(&w.trace, a, b);
        self.gated_measure_cache = Some((wave_index, key, m.clone()));
        Some(m)
    }

    fn draw_x_cursor_measures(
        &self,
        ui: &mut egui::Ui,
        tokens: &Tokens,
        lang: Lang,
        trace: &WaveformTrace,
        xu: &str,
        yu: &str,
    ) {
        match (self.x1, self.x2) {
            (Some(a), Some(b)) => {
                let dx = b - a;
                measure_row(ui, tokens, "X1", &format_eng(a, xu));
                if let Some(ya) = interpolate_y(trace, a) {
                    measure_row(ui, tokens, "Y@X1", &format_eng(ya, yu));
                }
                measure_row(ui, tokens, "X2", &format_eng(b, xu));
                if let Some(yb) = interpolate_y(trace, b) {
                    measure_row(ui, tokens, "Y@X2", &format_eng(yb, yu));
                }
                measure_row(ui, tokens, "ΔX", &format_eng(dx, xu));
                measure_row(ui, tokens, "|ΔX|", &format_eng(dx.abs(), xu));
                if let (Some(ya), Some(yb)) = (interpolate_y(trace, a), interpolate_y(trace, b)) {
                    measure_row(ui, tokens, "ΔY", &format_eng(yb - ya, yu));
                }
                if dx.abs() > f64::EPSILON {
                    measure_row(ui, tokens, "freq", &format_freq(1.0 / dx.abs()));
                    measure_row(ui, tokens, "period", &format_eng(dx.abs(), xu));
                }
            }
            (Some(a), None) => {
                measure_row(ui, tokens, "X1", &format_eng(a, xu));
                if let Some(ya) = interpolate_y(trace, a) {
                    measure_row(ui, tokens, "Y@X1", &format_eng(ya, yu));
                }
                ui.label(
                    RichText::new(t(lang, "再点击设置 X2", "Click again to set X2"))
                        .small()
                        .color(tokens.text_muted),
                );
            }
            _ => {
                ui.label(
                    RichText::new(t(
                        lang,
                        "光标模式点击设置 X1 / X2",
                        "In Cursor mode, click to set X1 / X2",
                    ))
                    .small()
                    .color(tokens.text_muted),
                );
            }
        }
    }

    fn draw_y_cursor_measures(
        &self,
        ui: &mut egui::Ui,
        tokens: &Tokens,
        lang: Lang,
        measure_idx: Option<usize>,
    ) {
        let measure_idx = measure_idx.or_else(|| self.y_measure_wave_index());
        match (self.y1, self.y2) {
            (Some(y1_plot), Some(y2_plot)) => {
                // Always lead with the active channel (GND = 0 for that channel).
                let order: Vec<usize> = {
                    let mut idx: Vec<usize> = (0..self.waves.len()).collect();
                    if let Some(sel) = measure_idx {
                        if let Some(pos) = idx.iter().position(|&i| i == sel) {
                            idx.swap(0, pos);
                        }
                    }
                    idx
                };
                for (k, idx) in order.iter().enumerate() {
                    let w = &self.waves[*idx];
                    let ch = short_channel_label(&w.trace.channel);
                    let yu = w.trace.y_unit.as_str();
                    let y1 = plot_y_to_native(y1_plot, w.y_scale, w.y_offset);
                    let y2 = plot_y_to_native(y2_plot, w.y_scale, w.y_offset);
                    let dy = y2 - y1;
                    ui.label(
                        RichText::new(&ch)
                            .small()
                            .strong()
                            .color(ui_theme::readable_on(w.color,tokens.surface_bg)),
                    );
                    measure_row(ui, tokens, "Y1", &format_eng(y1, yu));
                    measure_row(ui, tokens, "Y2", &format_eng(y2, yu));
                    measure_row(ui, tokens, "ΔY", &format_eng(dy, yu));
                    measure_row(ui, tokens, "|ΔY|", &format_eng(dy.abs(), yu));
                    if k + 1 < order.len() {
                        ui.add_space(6.0);
                    }
                }
            }
            (Some(y1_plot), None) => {
                if let Some(w) = measure_idx.and_then(|i| self.waves.get(i)) {
                    let yu = w.trace.y_unit.as_str();
                    let y1 = plot_y_to_native(y1_plot, w.y_scale, w.y_offset);
                    measure_row(ui, tokens, "Y1", &format_eng(y1, yu));
                }
                ui.label(
                    RichText::new(t(lang, "再点击设置 Y2", "Click again to set Y2"))
                        .small()
                        .color(tokens.text_muted),
                );
            }
            _ => {
                ui.label(
                    RichText::new(t(
                        lang,
                        "光标模式点击设置 Y1 / Y2",
                        "In Cursor mode, click to set Y1 / Y2",
                    ))
                    .small()
                    .color(tokens.text_muted),
                );
            }
        }
    }

    /// The shared Y rail draws and hit-tests the same disjoint channel rows.
    fn channel_offset_axes(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &Tokens,
        lang: Lang,
        y0: f64,
        y1: f64,
    ) {
        if self.waves.is_empty() {
            return;
        }
        let (y_lo, y_hi) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        let y_span = (y_hi - y_lo).max(1e-30);
        let strip_h = ui.available_height();
        let strip_w = ui.available_width();
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        let y_unit = self
            .y_measure_wave_index()
            .and_then(|i| self.waves.get(i))
            .map(|w| w.trace.y_unit.as_str())
            .or_else(|| self.waves.first().map(|w| w.trace.y_unit.as_str()))
            .unwrap_or("V");

        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(strip_w, strip_h),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        // Scope-style axis rail: subtle fill + left edge line.
        painter.rect_filled(rect, CornerRadius::same(2), tokens.surface_bg);
        painter.line_segment(
            [rect.left_top(), rect.left_bottom()],
            Stroke::new(1.0_f32, tokens.border),
        );
        let handles = workspace::ground_handles(&self.waves, self.selected, y_lo, y_span, rect);
        let tick_x0 = rect.left() + 1.0;
        let tick_x1 = tick_x0 + AXIS_TICK_LEN;
        let show_tick_labels = resp.hovered() || self.selected.is_some();
        for frac in [0.0_f32, 0.5, 1.0] {
            let y = egui::lerp(rect.top()..=rect.bottom(), frac);
            painter.line_segment(
                [egui::pos2(tick_x0, y), egui::pos2(tick_x1, y)],
                Stroke::new(0.5_f32, tokens.border.gamma_multiply(0.65)),
            );
            if show_tick_labels {
                let y_plot = y_lo + (1.0 - f64::from(frac)) * (y_hi - y_lo);
                let tick_ch = self.y_measure_wave_index();
                let y_val = tick_ch
                    .and_then(|i| self.waves.get(i))
                    .map(|w| plot_y_to_native(y_plot, w.y_scale, w.y_offset))
                    .unwrap_or(y_plot);
                let label_y = y.clamp(rect.top()+7., (rect.bottom()-22.).max(rect.top()+7.));
                if handles.iter().any(|h| (h.y - label_y).abs() < 19.) { continue; }
                painter.text(
                    egui::pos2(rect.right() - 1.0, label_y),
                    egui::Align2::RIGHT_CENTER,
                    workspace::axis_label(y_val, y_unit, y_span / self.waves[tick_ch.unwrap_or(0)].y_scale.abs().max(1e-30)),
                    egui::FontId::monospace(AXIS_READOUT_PT),
                    tokens.text_muted,
                );
            }
        }

        let pick = |p: egui::Pos2| handles.iter().find(|h| h.hit.contains(p)).map(|h| h.index);
        let hover_ch = resp.hover_pos().and_then(pick);
        let visible = |i: &usize| self.waves.get(*i).is_some_and(|w| !w.hidden);
        self.dragging_channel_scale = self.dragging_channel_scale.filter(visible);
        self.dragging_channel_offset = self.dragging_channel_offset.filter(visible);
        for h in &handles {
            let w = &self.waves[h.index];
            let active = [self.selected, self.dragging_channel_offset, self.dragging_channel_scale, hover_ch]
                .contains(&Some(h.index));
            let color = ui_theme::readable_on(w.color, tokens.surface_bg);
            h.paint(&painter, &short_channel_label(&w.trace.channel), color, active);
        }

        if let Some(i) = self.y_measure_wave_index().filter(|_| handles.iter().all(|h| h.y < rect.bottom() - 26.)) {
            let div = compact_div(&self.waves[i], y_span);
            let font = egui::FontId::monospace(AXIS_READOUT_PT);
            let text = painter.layout_no_wrap(div, font, tokens.text_muted);
            if text.size().x + 4. <= rect.width() {
                let pos = rect.right_bottom() - text.size() - egui::vec2(2., 2.);
                painter.galley(pos, text, tokens.text_muted);
            }
        }

        let active_ch = self
            .dragging_channel_offset
            .or(self.dragging_channel_scale)
            .or(hover_ch)
            .or(self.y_measure_wave_index());

        if resp.hovered() {
            if let Some(scroll) = {
                // Use physical events only. An inertial tail can land on a different channel.
                let s = ui.input(|inp| inp.raw_scroll_delta.y as f64);
                if s.abs() > 0.0 { Some(s) } else { None }
            } {
                let Some(i) = active_ch else {
                    return;
                };
                if shift {
                    self.waves[i].y_offset += -(scroll / 120.0) * y_span * 0.08;
                } else {
                    let factor = (scroll * 0.002).exp();
                    self.waves[i].y_scale =
                        (self.waves[i].y_scale * factor).clamp(1e-12, 1e12);
                }
                self.mark_extent_dirty();
                self.select_visible_channel(i);
            }
        }

        if resp.drag_started() {
            if let Some(i) = ui.input(|input| input.pointer.press_origin()).and_then(pick) {
                self.select_visible_channel(i);
                if ctrl {
                    self.dragging_channel_scale = Some(i);
                } else {
                    self.dragging_channel_offset = Some(i);
                }
            }
        }
        if let Some(i) = self.dragging_channel_scale {
            if resp.dragged() {
                let dy = resp.drag_delta().y as f64;
                let factor = (-dy * 0.008).exp();
                self.waves[i].y_scale =
                    (self.waves[i].y_scale * factor).clamp(1e-12, 1e12);
                self.mark_extent_dirty();
            }
        } else if let Some(i) = self.dragging_channel_offset {
            if resp.dragged() {
                let dy = resp.drag_delta().y;
                self.waves[i].y_offset += -(dy as f64 / rect.height() as f64) * y_span;
                self.mark_extent_dirty();
            }
        }
        if resp.double_clicked() {
            if let Some(i) = hover_ch.or(self.y_measure_wave_index()) {
                if ctrl {
                    self.waves[i].y_scale = 1.0;
                } else {
                    self.waves[i].y_offset = 0.0;
                }
                self.mark_extent_dirty();
                self.select_visible_channel(i);
            }
        }
        if resp.clicked() && !resp.dragged() {
            if let Some(i) = hover_ch {
                self.select_visible_channel(i);
            }
        }
        if resp.hovered() {
            if let Some(i) = active_ch {
                let y_unit = self.waves[i].trace.y_unit.clone();
                let sc = self.waves[i].y_scale;
                let ch = short_channel_label(&self.waves[i].trace.channel);
                let div = format_channel_div(&self.waves[i], y_span);
                let tip = format!(
                    "{}\n{}\n{}\n{}\n{}: {}\n{}: {}\n{}: {}",
                    ch,
                    t(lang, "拖动：移动零基准（GND）", "Drag: move ground (0)"),
                    t(lang, "滚轮：比例（绕零基准） · Shift+滚轮：位移", "Wheel: scale about ground · Shift+wheel: offset"),
                    t(lang, "Ctrl+拖动：比例缩放", "Ctrl+drag: scale"),
                    t(lang, "零基准", "Ground"),
                    format_eng(0.0, &y_unit),
                    t(lang, "比例", "Scale"),
                    format_scale(sc),
                    t(lang, "量程", "Range"),
                    div,
                );
                resp.on_hover_text(tip);
            }
        }

        if !ui.input(|i| i.pointer.primary_down()) {
            self.dragging_channel_offset = None;
            self.dragging_channel_scale = None;
        }
    }

    fn plot_area(&mut self, ui: &mut egui::Ui, lang: Lang, tokens: &Tokens, embedded: bool) {
        let height = ui.available_height().max(80.0);
        #[cfg(test)]
        ui.ctx().data_mut(|data|data.insert_temp(egui::Id::new("wave-layout-region"),ui.available_rect_before_wrap()));
        if self.waves.is_empty() {
            if !embedded { self.empty_workspace(ui,lang,tokens); return; }
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), height),
                egui::Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    ui.label(
                        RichText::new(t(
                            lang,
                            "从左侧目录打开示波器源文件（CSV / TXT / ISF / WFM）",
                            "Open a scope source from the left browser (CSV / TXT / ISF / WFM)",
                        ))
                        .color(tokens.text_muted),
                    );
                },
            );
            return;
        }

        if self.extent_dirty {
            self.refresh_cached_extent();
            self.extent_dirty = false;
        }

        // Space toggles X/Y cursor measure (when not typing in a text field).
        let typing = ui.ctx().wants_keyboard_input();
        if !typing && ui.input(|i| i.key_pressed(egui::Key::Space)) {
            self.toggle_cursor_axis();
        }

        let (ctrl, shift) = ui.input(|i| {
            (
                i.modifiers.ctrl || i.modifiers.command || i.modifiers.mac_cmd,
                i.modifiers.shift,
            )
        });
        // Ctrl+wheel → X zoom via egui_plot.
        // Ctrl+Shift+wheel → Y zoom MUST be manual: egui remaps Shift+wheel to
        // horizontal scroll (delta.y=0), so zoom_delta never fires for Y.
        // egui_plot applies wheel zoom after the plot closure and draws the
        // resulting bounds before we can clamp them. At extreme zoom its f64
        // endpoints can collapse or reverse and paint_grid panics in clamp().
        // Apply X zoom here, through our bounded view path, before painting.
        let x_wheel_zoom = if ctrl && !shift {
            ui.input(|i| i.zoom_delta_2d().x as f64)
        } else {
            1.0
        };
        let y_wheel = if ctrl && shift {
            ctrl_shift_wheel_scroll(ui)
        } else {
            0.0
        };

        let fit = self.fit_request;
        let pending = self.pending_bounds.take();
        let mode = self.mode;
        let axis = self.cursor_axis;
        let x_view = self
            .last_x_range
            .filter(|&(x0, x1)| x0.is_finite() && x1.is_finite() && x1 > x0);
        let mut next_x_range = None;
        let mut next_y_range = None;
        let mut click_val = None;
        let mut click_bus_frame: Option<usize> = None;
        let mut click_bus_span: Option<(f64, f64)> = None;
        let mut drag_cursor: Option<(u8, f64)> = None;
        let mut end_drag = false;
        let mut needs_clamp = false;

        let total_w = ui.available_width();
        let strip_w = self.y_measure_wave_index().and_then(|i| self.waves.get(i)).map_or(0.0, |w| {
            let (low, high) = self.last_y_range.unwrap_or((-1., 1.));
            let span=(high-low).abs()/w.y_scale.abs().max(1e-30);
            let width = [workspace::axis_label(plot_y_to_native(high,w.y_scale,w.y_offset), &w.trace.y_unit,span),
                workspace::axis_label(plot_y_to_native(low,w.y_scale,w.y_offset), &w.trace.y_unit,span),
                if embedded && total_w >= 760. { compact_div(w,(high-low).abs()) } else { String::new() }, short_channel_label(&w.trace.channel)]
                .iter().map(|s| ui.painter().layout_no_wrap(s.to_owned(), egui::FontId::monospace(AXIS_READOUT_PT), tokens.text_muted).size().x)
                .fold(0.0_f32,f32::max);
            (width+10.).clamp(48., (total_w*0.14).clamp(48.,120.))
        });
        let plot_w = (total_w - strip_w - 3.0).max(80.0);
        let plot_width_px = plot_w.max(256.0);
        let mut y_for_axes = self.last_y_range;
        let mut plot_response = None;
        let hover_readout = std::cell::RefCell::new(None);
        let xu = self
            .y_measure_wave_index()
            .and_then(|i| self.waves.get(i))
            .or(self.waves.first())
            .map(|w| w.trace.x_unit.clone())
            .unwrap_or_else(|| "s".into());
        let y_maps: Vec<(String, f64, f64, String)> = self
            .waves
            .iter()
            .enumerate().map(|(i,w)| {
                (
                    if embedded {w.label.clone()} else {format!("#{} {}",i+1,w.label)},
                    w.y_scale,
                    w.y_offset,
                    w.trace.y_unit.clone(),
                )
            })
            .collect();
        let y_prefer = self.y_measure_wave_index();
        let y_axis_map = y_prefer.and_then(|i| y_maps.get(i).cloned()).or_else(|| {
            y_maps.first().cloned()
        });

        let grid_layer = ui.painter().add(egui::Shape::Noop);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            plot_response = Some(
                ui.allocate_ui_with_layout(
                    egui::vec2(plot_w, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(plot_w);
                        ui.set_max_width(plot_w);

        // Rebuild viewport envelope cache when pan/zoom moves by ≥1 display column.
        let now = ui.ctx().input(|i| i.time);
        let (data_xmin, data_xmax) = self
            .cached_extent
            .map(|(a, b, _, _)| (a, b))
            .unwrap_or((0.0, 1.0));
        let zoom_cols = viewport_column_count(plot_width_px);
        let current_view_key = x_view.map(|(x0, x1)| {
            quantize_view_cache_key(x0, x1, data_xmin, data_xmax, zoom_cols)
        });
        if let Some((x0, x1)) = x_view {
            let key = current_view_key.expect("x_view present");
            let cache_hit = self
                .view_line_cache
                .as_ref()
                .is_some_and(|c| c.view_key == key);
            let deferred_hit = self
                .deferred_viewport
                .as_ref()
                .is_some_and(|d| d.view_key == key);
            let in_flight = self
                .pending_viewport
                .as_ref()
                .is_some_and(|p| p.view_key == key)
                || self
                    .queued_viewport
                    .as_ref()
                    .is_some_and(|q| q.0 == key);
            // Do not reschedule while deferred already holds this key — that reset the
            // settle clock every frame and blocked promote (rebuild storm).
            if !cache_hit && !deferred_hit && !in_flight {
                if self.last_viewport_request_key != Some(key) {
                    self.last_viewport_request_at = now;
                    self.last_viewport_request_key = Some(key);
                }
                if self
                    .deferred_viewport
                    .as_ref()
                    .is_some_and(|d| d.view_key != key)
                {
                    self.deferred_viewport = None;
                }
                if self.viewport_failed.is_some() && ui.input(|i|i.key_pressed(egui::Key::F5)){self.viewport_failed=None;self.viewport_retry=None;}
                self.schedule_viewport_build(key, x0, x1, plot_width_px);
            }
        } else {
            self.clear_viewport_lod_state();
        }
        self.promote_deferred_viewport(now, current_view_key);
        let lod_transient = self.viewport_lod_transient(now);
        // Paint LOD selection:
        // 1) promoted cache that matches or still covers the window
        // 2) deferred result for the live key (correct LOD as soon as ready)
        // 3) while gesturing: hold last promoted map (may not cover — better than overview)
        // Never use full-trace overview as an interim when zoomed — it flashes as
        // a few fat envelope columns ("混乱波形").
        let paint_per_wave: Option<&HashMap<usize, WaveViewportSeries>> = {
            let covering = self.view_line_cache.as_ref().filter(|c| {
                if current_view_key == Some(c.view_key) {
                    return true;
                }
                match x_view {
                    Some((vx0, vx1)) => viewport_cache_covers_view(c.x0, c.x1, vx0, vx1),
                    None => false,
                }
            });
            if let Some(c) = covering {
                Some(&c.per_wave)
            } else if let Some(d) = self
                .deferred_viewport
                .as_ref()
                .filter(|d| current_view_key == Some(d.view_key))
            {
                Some(&d.per_wave)
            } else if lod_transient {
                self.view_line_cache.as_ref().map(|c| &c.per_wave)
            } else {
                None
            }
        };

        let x1 = self.x1;
        let x2 = self.x2;
        let y1 = self.y1;
        let y2 = self.y2;
        let dragging = self.dragging_cursor;
        let overlay_top_plot = self
            .bus_overlay_channel()
            .and_then(|i| self.waves.get(i))
            .map(wave_display_y_top);
        // Decode results can contain millions of marks. Never clone the entire
        // result into per-frame plot data: keep work proportional to screen pixels.
        let overlay_range = if fit {
            None
        } else {
            pending.map(|b| (b.min()[0], b.max()[0])).or(x_view)
        };
        let mark_budget = ((plot_width_px as usize).saturating_mul(2)).clamp(256, 4096);
        let bus_markers: Vec<(usize, f64, f64, bool, String)> = self
            .bus_result
            .as_ref()
            .map(|r| {
                sampled_visible_indices(&r.frames, overlay_range, mark_budget, self.selected_bus_frame, |f| if protocol_view::is_data_frame(self.bus_settings.kind,f){(f.t_start,f.t_end)}else{(f64::NAN,f64::NAN)})
                    .into_iter()
                    .map(|i| (i, &r.frames[i]))
                    .map(|(i, f)| {
                        (
                            i,
                            f.t_start,
                            f.t_end,
                            self.selected_bus_frame == Some(i),
                            f.plot_label(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let bus_bytes: Vec<(f64, f64, String, bool)> = self
            .bus_result
            .as_ref()
            .map(|r| {
                sampled_visible_indices(&r.byte_spans, overlay_range, mark_budget, None, |b| (b.t_start, b.t_end))
                    .into_iter()
                    .map(|i| &r.byte_spans[i])
                    .map(|b| {
                        (
                            b.t_start,
                            b.t_end,
                            b.label(),
                            b.error != wiparse_core::bus_decode::BusByteError::None,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let bus_bits: Vec<(f64, f64, String, bool, bool)> = self
            .bus_result
            .as_ref()
            .map(|r| {
                sampled_visible_indices(&r.bits, overlay_range, mark_budget, None, |b| (b.t_start, b.t_end))
                    .into_iter()
                    .map(|i| &r.bits[i])
                    .map(|b| (b.t_start, b.t_end, b.label(), b.one, b.error))
                    .collect()
            })
            .unwrap_or_default();
        let bus_chips: Vec<(f64, f64, Option<bool>, bool)> = self
            .bus_result
            .as_ref()
            .map(|r| {
                sampled_visible_indices(&r.chips, overlay_range, mark_budget, None, |c| (c.t_start, c.t_end))
                    .into_iter()
                    .map(|i| &r.chips[i])
                    .map(|c| (c.t_start, c.t_end, c.one, c.error))
                    .collect()
            })
            .unwrap_or_default();

        ui_theme::with_plot_well_visuals(ui, tokens, |ui| {
        let plot = Plot::new("waveform-analysis-plot")
            .show_grid(false).show_background(false)
            .grid_spacing(16.0..=320.0)
            .x_grid_spacer(|input| workspace::ticks(input.bounds, input.base_step_size*6.))
            .y_grid_spacer(|input| workspace::vertical_marks(input.bounds))
            .x_axis_formatter({
                let unit = xu.clone();
                move |mark, range| format_axis_tick(mark.value,&unit,(range.end()-range.start()).abs())
            })
            .height(height)
            .allow_zoom(Vec2b::FALSE)
            .allow_drag(mode == InteractMode::Pan)
            .allow_scroll(!ctrl)
            .allow_boxed_zoom(mode == InteractMode::Pan)
            ;
        let plot = if embedded { plot.legend(Legend::default()) } else { plot };
        plot
            .y_axis_formatter({
                let map = y_axis_map.clone();
                move |mark: GridMark, range| {
                    let y = match &map {
                        Some((_, sc, off, _)) => plot_y_to_native(mark.value, *sc, *off),
                        None => mark.value,
                    };
                    let (unit, scale) = map.as_ref().map_or(("", 1.), |(_, scale, _, unit)| (unit.as_str(), scale.abs().max(1e-30)));
                    // Endpoints are already labelled on the rail. Avoid drawing half a
                    // glyph at the clipped top edge. Round ticks only below pixel precision.
                    if mark.value == *range.end() || mark.value == *range.start() {return String::new();}
                    workspace::axis_label(y,unit,(range.end()-range.start()).abs()/scale)
                }
            })
            .label_formatter({
                let hover_readout = &hover_readout;
                let xu = xu.clone();
                let maps = y_maps.clone();
                let prefer = y_prefer;
                move |name, value| {
                    let (y, yu) = native_y_for_series(value.y, name, &maps, prefer);
                    let text = if name.is_empty() {
                        format!(
                            "t={}\nv={}",
                            format_eng(value.x, &xu),
                            format_eng(y, &yu)
                        )
                    } else {
                        format!(
                            "{name}\nt={}\nv={}",
                            format_eng(value.x, &xu),
                            format_eng(y, &yu)
                        )
                    };
                    hover_readout.replace(Some((*value, text)));
                    String::new()
                }
            })
            .coordinates_formatter(
                Corner::LeftBottom,
                CoordinatesFormatter::new({
                    let xu = xu.clone();
                    let maps = y_maps.clone();
                    let prefer = y_prefer;
                    move |value, _bounds| {
                        let (y, yu) = native_y_for_series(value.y, "", &maps, prefer);
                        format!(
                            "t={}   v={}",
                            format_eng(value.x, &xu),
                            format_eng(y, &yu)
                        )
                    }
                }),
            )
            .show(ui, |plot_ui| {
                // IMPORTANT: `plot_ui.plot_bounds()` returns *last frame* until the plot
                // is drawn. `set_plot_bounds` only queues a modification. Never seed
                // last_x_range from plot_bounds() on a Fit frame — that re-applies the
                // previous file's window and makes the new waveform "disappear".
                let mut applied: Option<PlotBounds> = None;
                if fit {
                    if let Some(ext) = self
                        .document_extent()
                        .or_else(|| self.selected_extent())
                        .or_else(|| self.data_extent())
                    {
                        let clamped = self.clamp_view_bounds(ext);
                        plot_ui.set_plot_bounds(clamped);
                        applied = Some(clamped);
                    } else {
                        plot_ui.set_auto_bounds(Vec2b::new(true, true));
                    }
                }
                if let Some(b) = pending {
                    let clamped = self.clamp_view_bounds(b);
                    plot_ui.set_plot_bounds(clamped);
                    applied = Some(clamped);
                }

                if x_wheel_zoom.is_finite()
                    && x_wheel_zoom > 0.0
                    && (x_wheel_zoom - 1.0).abs() > f64::EPSILON
                    && plot_ui.response().contains_pointer()
                {
                    let base = applied.unwrap_or_else(|| plot_ui.plot_bounds());
                    let anchor = plot_ui
                        .pointer_coordinate()
                        .map(|p| p.x)
                        .unwrap_or((base.min()[0] + base.max()[0]) * 0.5);
                    if let Some(zoomed) = zoom_x_around(base, x_wheel_zoom, anchor) {
                        let clamped = self.clamp_view_bounds(zoomed);
                        plot_ui.set_plot_bounds(clamped);
                        applied = Some(clamped);
                    }
                }

                let bounds = applied.unwrap_or_else(|| plot_ui.plot_bounds());
                next_x_range = Some((bounds.min()[0], bounds.max()[0]));
                next_y_range = Some((bounds.min()[1], bounds.max()[1]));
                let x_span = (bounds.max()[0] - bounds.min()[0]).abs().max(1e-30);
                let y_span = (bounds.max()[1] - bounds.min()[1]).abs().max(1e-30);
                let grab_x = x_span * CURSOR_GRAB_FRAC;
                let grab_y = y_span * CURSOR_GRAB_FRAC;

                let x_view_lo = x_view.map(|(a, b)| a.min(b));
                let x_view_hi = x_view.map(|(a, b)| a.max(b));

                for (i, w) in self.waves.iter().enumerate() {
                    if w.hidden { continue; }
                    let stroke = if self.selected == Some(i) {
                        2.0_f32
                    } else {
                        1.2_f32
                    };
                    let highlighted = self.selected == Some(i);
                    let max_chars = 28;
                    let legend_name = if !embedded { format!("#{} {}", i+1, w.label) } else if w.label.chars().count() > max_chars {
                        let suffix: String = w.label.chars().rev().take(max_chars - 8).collect::<Vec<_>>().into_iter().rev().collect();
                        format!("{} · …{}", i+1, suffix)
                    } else { w.label.clone() };
                    let use_overview = match (x_view_lo, x_view_hi) {
                        (Some(lo), Some(hi)) => view_covers_overview(lo, hi, w.x_min, w.x_max),
                        _ => true,
                    };
                    if use_overview {
                        if !w.overview.is_empty() {
                            plot_ui.add(ScopeEnvelopePlotItem::new(
                                Arc::clone(&w.overview),
                                ui_theme::readable_on(w.color,tokens.plot_bg),
                                stroke,
                                legend_name.clone(),
                                highlighted,
                                w.y_scale,
                                w.y_offset,
                            ));
                        }
                    } else if let Some(series) = paint_per_wave.and_then(|m| m.get(&i)) {
                        match series {
                            WaveViewportSeries::Envelope(cols) if !cols.is_empty() => {
                                plot_ui.add(ScopeEnvelopePlotItem::new(
                                    Arc::clone(cols),
                                    ui_theme::readable_on(w.color,tokens.plot_bg),
                                    stroke,
                                    legend_name.clone(),
                                    highlighted,
                                    w.y_scale,
                                    w.y_offset,
                                ));
                            }
                            WaveViewportSeries::Uniform(pts) if pts.len() >= 2 => {
                                plot_ui.add(ScopeVectorPlotItem::new(
                                    Arc::clone(pts),
                                    ui_theme::readable_on(w.color,tokens.plot_bg),
                                    stroke,
                                    legend_name.clone(),
                                    highlighted,
                                    w.y_scale,
                                    w.y_offset,
                                ));
                            }
                            _ => {
                                // Empty series during gesture: leave blank (no overview flash).
                                if !lod_transient && !w.overview.is_empty() {
                                    plot_ui.add(ScopeEnvelopePlotItem::new(
                                        Arc::clone(&w.overview),
                                        ui_theme::readable_on(w.color,tokens.plot_bg),
                                        stroke,
                                        legend_name.clone(),
                                        highlighted,
                                        w.y_scale,
                                        w.y_offset,
                                    ));
                                }
                            }
                        }
                    } else if lod_transient {
                        // Zoom/pan in progress and no usable viewport LOD yet: skip waves
                        // (grid / cursors / bus overlays still draw). Avoids blocky overview.
                    } else if !w.overview.is_empty() {
                        plot_ui.add(ScopeEnvelopePlotItem::new(
                            Arc::clone(&w.overview),
                            ui_theme::readable_on(w.color,tokens.plot_bg),
                            stroke,
                            legend_name.clone(),
                            highlighted,
                            w.y_scale,
                            w.y_offset,
                        ));
                    }
                }

                if let Some(v) = x1 {
                    plot_ui.vline(
                        VLine::new(v)
                            .color(ui_theme::readable_on(Color32::from_rgb(0xF5, 0xA6, 0x23),tokens.plot_bg))
                            .width(1.5_f32)
                            .name("X1"),
                    );
                }
                if let Some(v) = x2 {
                    plot_ui.vline(
                        VLine::new(v)
                            .color(ui_theme::readable_on(Color32::from_rgb(0x2E, 0xC4, 0xB6),tokens.plot_bg))
                            .width(1.5_f32)
                            .name("X2"),
                    );
                }
                if let Some(v) = y1 {
                    plot_ui.hline(
                        HLine::new(v)
                            .color(ui_theme::readable_on(Color32::from_rgb(0xF5, 0xA6, 0x23),tokens.plot_bg))
                            .width(1.5_f32)
                            .name("Y1"),
                    );
                }
                if let Some(v) = y2 {
                    plot_ui.hline(
                        HLine::new(v)
                            .color(ui_theme::readable_on(Color32::from_rgb(0x2E, 0xC4, 0xB6),tokens.plot_bg))
                            .width(1.5_f32)
                            .name("Y2"),
                    );
                }

                let min_label_dt = x_span * (64.0 / plot_width_px as f64);
                let min_byte_dt = x_span * (36.0 / plot_width_px as f64);
                let min_marker_dt = x_span * (32.0 / plot_width_px as f64);
                let x_lo = bounds.min()[0];
                let x_hi = bounds.max()[0];
                let is_ctrl_event = |summary: &str| {
                    matches!(summary, "START" | "Sr" | "STOP" | "CS" | "CS#")
                };
                let mut last_marker = f64::NEG_INFINITY;
                for (_i, t0, t1, selected, summary) in &bus_markers {
                    if *t1 < x_lo || *t0 > x_hi {
                        continue;
                    }
                    if *selected || *t0 - last_marker >= min_marker_dt {
                        let color = ui_theme::readable_on(bus_packet_color(*selected, summary),tokens.plot_bg);
                        plot_ui.vline(
                            VLine::new(*t0)
                                .color(if *selected { color } else { color.gamma_multiply(0.38) })
                                .width(if *selected { 2.0_f32 } else { 0.8_f32 })
                                .name(""),
                        );
                        last_marker = *t0;
                    }
                }
                let wave_top = overlay_top_plot.unwrap_or_else(|| bounds.max()[1]);
                let far_enough = |t: f64, shown: &[f64], min_dt: f64| {
                    shown.iter().all(|u| (t - *u).abs() >= min_dt)
                };
                let paint_label = |plot_ui: &mut egui_plot::PlotUi,
                                       t_label: f64,
                                       lane: u8,
                                       summary: &str,
                                       selected: bool,
                                       color: Color32,
                                       font: f32| {
                    plot_ui.add(
                        PlotTextLabel::lane(t_label, lane, summary, color, font, wave_top)
                            .highlight(selected),
                    );
                };
                let marker_color = |selected: bool, summary: &str| ui_theme::readable_on(bus_packet_color(selected, summary),tokens.plot_bg);
                let mut shown_pkt: Vec<f64> = Vec::new();
                for (_i, t0, t1, selected, summary) in &bus_markers {
                    if *t1 < x_lo || *t0 > x_hi {
                        continue;
                    }
                    if is_ctrl_event(summary) || summary == "BREAK" {
                        continue;
                    }
                    let t_label = (*t0 + *t1) * 0.5;
                    if *selected || far_enough(t_label, &shown_pkt, min_label_dt) {
                        paint_label(
                            plot_ui,
                            t_label,
                            LANE_PACKET,
                            summary,
                            *selected,
                            marker_color(*selected, summary),
                            15.0,
                        );
                        shown_pkt.push(t_label);
                    }
                }
                for (_i, t0, t1, selected, summary) in &bus_markers {
                    if *t1 < x_lo || *t0 > x_hi {
                        continue;
                    }
                    if !is_ctrl_event(summary) {
                        continue;
                    }
                    if *selected || far_enough(*t0, &shown_pkt, min_label_dt) {
                        paint_label(
                            plot_ui,
                            *t0,
                            LANE_PACKET,
                            summary,
                            *selected,
                            marker_color(*selected, summary),
                            15.0,
                        );
                        shown_pkt.push(*t0);
                    }
                }
                for (_i, t0, t1, selected, summary) in &bus_markers {
                    if *t1 < x_lo || *t0 > x_hi || summary != "BREAK" {
                        continue;
                    }
                    if *selected || far_enough(*t0, &shown_pkt, min_label_dt) {
                        paint_label(
                            plot_ui,
                            *t0,
                            LANE_PACKET,
                            summary,
                            *selected,
                            marker_color(*selected, summary),
                            15.0,
                        );
                        shown_pkt.push(*t0);
                    }
                }

                let byte_ok = ui_theme::readable_on(Color32::from_rgb(0x38, 0xBD, 0xF8),tokens.plot_bg);
                let byte_bad = ui_theme::readable_on(Color32::from_rgb(0xF9, 0x73, 0x16),tokens.plot_bg);
                let mut shown_byte: Vec<f64> = Vec::new();
                for (t0, t1, hex, bad) in &bus_bytes {
                    if *t1 < x_lo || *t0 > x_hi {
                        continue;
                    }
                    let byte_color = if *bad { byte_bad } else { byte_ok };
                    let byte_px = ((*t1 - *t0).abs() / x_span) * plot_width_px as f64;
                    if byte_px >= 28.0 {
                        plot_ui.vline(
                            VLine::new(*t0)
                                .color(byte_color.gamma_multiply(0.35))
                                .width(0.75_f32)
                                .name(""),
                        );
                    }
                    let t_mid = (*t0 + *t1) * 0.5;
                    if byte_px >= 32.0 && far_enough(t_mid, &shown_byte, min_byte_dt) {
                        paint_label(plot_ui, t_mid, LANE_BYTE, hex, false, byte_color, 13.0);
                        shown_byte.push(t_mid);
                    }
                }

                let chip_px = if !bus_chips.is_empty() {
                    let n = bus_chips.len().min(16);
                    let w = bus_chips
                        .iter()
                        .take(n)
                        .map(|(t0, t1, _, _)| (*t1 - *t0).abs())
                        .sum::<f64>()
                        / n as f64;
                    (w / x_span) * plot_width_px as f64
                } else {
                    0.0
                };
                let bit_px = if !bus_bits.is_empty() {
                    let n = bus_bits.len().min(8);
                    let w = bus_bits
                        .iter()
                        .take(n)
                        .map(|(t0, t1, _, _, _)| (*t1 - *t0).abs())
                        .sum::<f64>()
                        / n as f64;
                    (w / x_span) * plot_width_px as f64
                } else {
                    0.0
                };
                let min_bit_dt = x_span * (28.0 / plot_width_px as f64);
                // Chip→bit: one correlator bit is Nseq chips. Show the bit name (St/b0–b7/P/Sp)
                // whenever the group is readable, and always if the chip lane is on.
                let show_bit_lane = !bus_bits.is_empty() && bit_px >= 18.0;
                if show_bit_lane {
                    let mut shown_bit: Vec<f64> = Vec::new();
                    for (t0, t1, kind, one, bit_err) in &bus_bits {
                        if *t1 < x_lo || *t0 > x_hi {
                            continue;
                        }
                        let color = if *bit_err {
                            Color32::from_rgb(0xF9, 0x73, 0x16)
                        } else {
                            ddsss_bit_color(kind.trim_end_matches('!'))
                        };
                        let color=ui_theme::readable_on(color,tokens.plot_bg);
                        let ctrl = kind.starts_with("St") || kind.starts_with("Sp") || kind.starts_with("P");
                        if bit_px >= 24.0 {
                            plot_ui.vline(
                                VLine::new(*t0)
                                    .color(color.gamma_multiply(if ctrl { 0.55 } else { 0.3 }))
                                    .width(if ctrl { 1.0_f32 } else { 0.7_f32 })
                                    .name(""),
                            );
                        }
                        let t_mid = (*t0 + *t1) * 0.5;
                        if bit_px < 28.0 || !far_enough(t_mid, &shown_bit, min_bit_dt) {
                            continue;
                        }
                        let label = if bit_px >= 26.0 {
                            format!("{}={}", kind, if *one { 1 } else { 0 })
                        } else {
                            kind.clone()
                        };
                        plot_ui.add(PlotTextLabel::lane(t_mid, LANE_BIT, label, color, 11.0, wave_top));
                        shown_bit.push(t_mid);
                    }
                }

                // SEQA: 31 chips/bit. Chip fence lines are useful when each chip is
                // wide enough; when denser they wash out bit labels — draw faintly
                // or skip, and keep orange mismatch marks only when readable.
                if show_bit_lane {
                    let err_col = ui_theme::readable_on(Color32::from_rgb(0xF9, 0x73, 0x16),tokens.plot_bg);
                    let mut chip_shown = 0usize;
                    let mut bit_i = 0usize;
                    // Soften / gate chip separators by on-screen chip width.
                    let draw_chip_vlines = chip_px >= 18.0;
                    for (t0, t1, one, err) in &bus_chips {
                        if *t1 < x_lo || *t0 > x_hi {
                            continue;
                        }
                        let mid = (*t0 + *t1) * 0.5;
                        while bit_i < bus_bits.len() && bus_bits[bit_i].1 < mid {
                            bit_i += 1;
                        }
                        let kind = bus_bits.get(bit_i).and_then(|(a, b, k, _, _)| {
                            if mid >= *a && mid <= *b {
                                Some(k.trim_end_matches('!'))
                            } else {
                                None
                            }
                        });
                        let color = if *err {
                            err_col
                        } else {
                            ddsss_chip_color(kind, *one)
                        };
                        let text = if *err {
                            "x"
                        } else {
                            match one {
                                Some(true) => "1",
                                Some(false) => "0",
                                None => "?",
                            }
                        };
                        if *err {
                            // Mismatch: thin orange tick only when not a solid fence.
                            if chip_px >= 12.0 {
                                plot_ui.vline(
                                    VLine::new(*t0)
                                        .color(err_col.gamma_multiply(0.55))
                                        .width(0.85_f32)
                                        .name(""),
                                );
                            }
                        } else if draw_chip_vlines {
                            plot_ui.vline(
                                VLine::new(*t0)
                                    .color(color.gamma_multiply(0.25))
                                    .width(0.5_f32)
                                    .name(""),
                            );
                        }
                        let show_text = if *err {
                            chip_px >= 18.0
                        } else {
                            chip_px >= 20.0
                        };
                        if show_text && chip_shown < 480 {
                            plot_ui.add(PlotTextLabel::lane(
                                mid,
                                LANE_CHIP,
                                text,
                                color,
                                if *err { 12.0 } else { 11.0 },
                                wave_top,
                            ));
                            chip_shown += 1;
                        }
                    }
                }

                let resp = plot_ui.response().clone();
                let primary_down = plot_ui.ctx().input(|i| i.pointer.primary_down());
                if let Some(ptr) = plot_ui.pointer_coordinate() {
                    plot_ui.points(
                        Points::new(PlotPoints::from(vec![[ptr.x, ptr.y]]))
                            .radius(0.01_f32)
                            .color(Color32::TRANSPARENT),
                    );

                    let hover_lane = resp.hover_pos().and_then(|p| {
                        let tf = plot_ui.transform();
                        let packet_sy = bus_stack_packet_screen_y(
                            tf.position_from_point_y(wave_top),
                            *tf.frame(),
                        );
                        bus_lane_from_screen_y(packet_sy, p.y)
                    });
                    let pick_bus = || {
                        if hover_lane != Some(LANE_PACKET) {
                            return None;
                        }
                        let mut best: Option<(f64, usize)> = None;
                        let hit = grab_x * 4.0;
                        for (i, t0, t1, _, _) in &bus_markers {
                            let lo = t0.min(*t1);
                            let hi = t0.max(*t1);
                            let dist = if ptr.x >= lo && ptr.x <= hi {
                                0.0
                            } else {
                                (ptr.x - *t0).abs().min((ptr.x - *t1).abs())
                            };
                            if dist <= hit && best.map(|(d, _)| dist < d).unwrap_or(true) {
                                best = Some((dist, *i));
                            }
                        }
                        best.map(|(_, i)| i)
                    };
                    let pick_byte = || {
                        if hover_lane != Some(LANE_BYTE) {
                            return None;
                        }
                        let mut best: Option<(f64, f64, f64)> = None;
                        let hit = grab_x * 4.0;
                        for (t0, t1, _, _) in &bus_bytes {
                            let lo = t0.min(*t1);
                            let hi = t0.max(*t1);
                            let dist = if ptr.x >= lo && ptr.x <= hi {
                                0.0
                            } else {
                                (ptr.x - *t0).abs().min((ptr.x - *t1).abs())
                            };
                            if dist <= hit && best.map(|(d, _, _)| dist < d).unwrap_or(true) {
                                best = Some((dist, *t0, *t1));
                            }
                        }
                        best.map(|(_, a, b)| (a, b))
                    };

                    if mode == InteractMode::Cursor {
                        if resp.drag_started()
                            || (primary_down && dragging.is_none() && resp.hovered())
                        {
                            match axis {
                                CursorAxis::X => {
                                    let near1 = x1
                                        .map(|a| (ptr.x - a).abs() <= grab_x)
                                        .unwrap_or(false);
                                    let near2 = x2
                                        .map(|b| (ptr.x - b).abs() <= grab_x)
                                        .unwrap_or(false);
                                    if near1 {
                                        drag_cursor = Some((1, ptr.x));
                                    } else if near2 {
                                        drag_cursor = Some((2, ptr.x));
                                    }
                                }
                                CursorAxis::Y => {
                                    let near1 = y1
                                        .map(|a| (ptr.y - a).abs() <= grab_y)
                                        .unwrap_or(false);
                                    let near2 = y2
                                        .map(|b| (ptr.y - b).abs() <= grab_y)
                                        .unwrap_or(false);
                                    if near1 {
                                        drag_cursor = Some((1, ptr.y));
                                    } else if near2 {
                                        drag_cursor = Some((2, ptr.y));
                                    }
                                }
                            }
                        }
                        if primary_down {
                            if let Some(which) = dragging {
                                let v = match axis {
                                    CursorAxis::X => ptr.x,
                                    CursorAxis::Y => ptr.y,
                                };
                                drag_cursor = Some((which, v));
                            }
                        } else if dragging.is_some() {
                            end_drag = true;
                        }
                        if resp.clicked() && dragging.is_none() && drag_cursor.is_none() {
                            if let Some(i) = pick_bus() {
                                click_bus_frame = Some(i);
                            } else if let Some(span) = pick_byte() {
                                click_bus_span = Some(span);
                            } else {
                                click_val = Some(match axis {
                                    CursorAxis::X => ptr.x,
                                    CursorAxis::Y => ptr.y,
                                });
                            }
                        }
                    } else if resp.clicked() {
                        if let Some(i) = pick_bus() {
                            click_bus_frame = Some(i);
                        } else if let Some(span) = pick_byte() {
                            click_bus_span = Some(span);
                        }
                    }
                } else if dragging.is_some() && !primary_down {
                    end_drag = true;
                }

                // Clamp after user zoom/pan — skip on Fit frames so we don't overwrite
                // the queued Set(bounds) with a clamp of the *previous* viewport.
                if applied.is_none() {
                    let after = plot_ui.plot_bounds();
                    let clamped = self.clamp_view_bounds(after);
                    if clamped.min() != after.min() || clamped.max() != after.max() {
                        plot_ui.set_plot_bounds(clamped);
                        needs_clamp = true;
                    }
                }
            })
        })
                    })
                .inner,
            );

            if !self.waves.is_empty() {
                if let Some((y0, y1)) = next_y_range.or(y_for_axes) {
                    y_for_axes = Some((y0, y1));
                    ui.allocate_ui_with_layout(
                        egui::vec2(strip_w, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            let plot = *plot_response.as_ref().expect("wave plot allocated").transform.frame();
                            ui.add_space((plot.top()-ui.cursor().top()).max(0.));
                            ui.set_max_height(plot.height());
                            self.channel_offset_axes(ui, tokens, lang, y0, y1);
                        },
                    );
                }
            }
        });

        let response = plot_response.expect("waveform plot");
        workspace::paint_grid(ui, grid_layer, &response.transform, tokens, self.y_measure_wave_index().and_then(|i|self.waves.get(i)).map_or(0.,wave_display_y_zero));
        // egui_plot anchors its default cursor text to the upper right of
        // the sample. Place the same sample and formatted values inside the plot.
        if let Some((point, text)) = hover_readout.into_inner() {
            let bounds = response.transform.frame().shrink(3.).intersect(ui.clip_rect());
            let painter = ui.painter_at(bounds);
            let color = tokens.plot_fg;
            let label = painter.layout(text, egui::TextStyle::Body.resolve(ui.style()), color, bounds.width().max(1.));
            let size = label.size();
            if bounds.width() >= size.x && bounds.height() >= size.y {
                let p = response.transform.position_from_point(&point);
                let x = if p.x + 5. + size.x <= bounds.right() { p.x + 5. } else { p.x - 5. - size.x };
                let y = if p.y - 4. - size.y >= bounds.top() { p.y - 4. - size.y } else { p.y + 4. };
                let pos = egui::pos2(x.clamp(bounds.left(), bounds.right()-size.x),
                                     y.clamp(bounds.top(), bounds.bottom()-size.y));
                painter.rect_filled(egui::Rect::from_min_size(pos,size).expand(3.),4,tokens.surface_bg);
                painter.galley(pos, label, color);
            }
        }
        #[cfg(test)]
        ui.ctx().data_mut(|data|data.insert_temp(egui::Id::new("wave-layout-plot-rect"),*response.transform.frame()));

        if fit {
            self.fit_request = false;
        }
        if let Some(r) = next_x_range {
            self.last_x_range = Some(r);
        }
        if let Some(r) = next_y_range {
            self.last_y_range = Some(r);
        }
        let _ = needs_clamp;

        // Apply Ctrl+Shift+wheel Y zoom after ranges are captured for this frame.
        if y_wheel != 0.0 && response.response.hovered() {
            let zoom_speed = ui.ctx().options(|o| o.scroll_zoom_speed);
            // Same sign as egui Ctrl+wheel → X zoom: positive wheel delta zooms in.
            // (Previously this path fed a range-multiplier into apply_y_zoom_factor,
            // so selected-channel scale moved opposite to the Y+/Y− buttons.)
            let zoom = (zoom_speed * y_wheel).exp() as f64;
            self.apply_y_zoom_factor(zoom);
        }

        if let Some((which, v)) = drag_cursor {
            self.dragging_cursor = Some(which);
            let redecode = self.cursor_axis == CursorAxis::X && self.x_cursors_should_redecode();
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| { match (self.cursor_axis, which) {
                (CursorAxis::X, 1) => self.x1 = Some(v),
                (CursorAxis::X, 2) => self.x2 = Some(v),
                (CursorAxis::Y, 1) => self.y1 = Some(v),
                (CursorAxis::Y, 2) => self.y2 = Some(v),
                _ => {}
            } if redecode { self.bus_decode_dirty = true; } });
        }
        if end_drag {
            self.dragging_cursor = None;
        }
        if let Some(v) = click_val {
            let redecode = self.cursor_axis == CursorAxis::X && self.x_cursors_should_redecode();
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| { match self.cursor_axis {
                CursorAxis::X => match (self.x1, self.x2) {
                    (None, _) => self.x1 = Some(v),
                    (Some(_), None) => self.x2 = Some(v),
                    (Some(_), Some(_)) => {
                        self.x1 = Some(v);
                        self.x2 = None;
                    }
                },
                CursorAxis::Y => match (self.y1, self.y2) {
                    (None, _) => self.y1 = Some(v),
                    (Some(_), None) => self.y2 = Some(v),
                    (Some(_), Some(_)) => {
                        self.y1 = Some(v);
                        self.y2 = None;
                    }
                },
            } if redecode { self.bus_decode_dirty = true; } });
        }
        if let Some(i) = click_bus_frame {
            self.open_bus_frame(i);
        } else if let Some((t0, t1)) = click_bus_span {
            self.zoom_to_bus_frame(&wiparse_core::bus_decode::BusFrame {
                t_start: t0,
                t_end: t1,
                summary: String::new(),
                bytes: Vec::new(),
            ..Default::default()
        });
        }

        // On-plot measurement overlay (X1/X2 or Y1/Y2 + delta).
        let overlay = match self.cursor_axis {
            CursorAxis::X => match (self.x1, self.x2) {
                (Some(a), Some(b)) => {
                    let dx = b - a;
                    let freq = if dx.abs() > f64::EPSILON {
                        format!("   f={}", format_freq(1.0 / dx.abs()))
                    } else {
                        String::new()
                    };
                    Some(format!(
                        "X1={}   X2={}   ΔX={}{freq}",
                        format_eng(a, &xu),
                        format_eng(b, &xu),
                        format_eng(dx, &xu),
                    ))
                }
                (Some(a), None) => Some(format!("X1={}   X2=—", format_eng(a, &xu))),
                _ => None,
            },
            CursorAxis::Y => {
                let sel = self.y_measure_wave_index();
                match (sel, self.y1, self.y2) {
                    (Some(i), Some(y1p), Some(y2p)) if self.waves.get(i).is_some() => {
                        let w = &self.waves[i];
                        let yu = w.trace.y_unit.as_str();
                        let y1 = plot_y_to_native(y1p, w.y_scale, w.y_offset);
                        let y2 = plot_y_to_native(y2p, w.y_scale, w.y_offset);
                        Some(format!(
                            "Y1={}   Y2={}   ΔY={} ({})",
                            format_eng(y1, yu),
                            format_eng(y2, yu),
                            format_eng(y2 - y1, yu),
                            short_channel_label(&w.trace.channel),
                        ))
                    }
                    (Some(i), Some(y1p), None) => {
                        if let Some(w) = self.waves.get(i) {
                            let y1 = plot_y_to_native(y1p, w.y_scale, w.y_offset);
                            Some(format!(
                                "Y1={}   Y2=— ({})",
                                format_eng(y1, w.trace.y_unit.as_str()),
                                short_channel_label(&w.trace.channel),
                            ))
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }
        };
        if let Some(text) = overlay {
            let rect = *response.transform.frame();
            let pos = egui::pos2(rect.left() + 10.0, rect.top() + 8.0);
            let p=ui.painter_at(rect);
            let label=p.layout(text,egui::FontId::monospace(13.),tokens.plot_fg,(rect.width()-20.).max(1.));
            p.rect_filled(egui::Rect::from_min_size(pos,label.size()).expand(3.),4,tokens.surface_bg);
            p.galley(pos,label,tokens.plot_fg);
        }
        let _ = lang;
    }

    fn open_files(&mut self, lang: Lang) {
        let paths = rfd::FileDialog::new()
            .set_directory(&self.open_dir)
            .add_filter(
                t(lang, "波形源文件", "Waveform sources"),
                &["csv", "isf", "wfm", "txt"],
            )
            .add_filter("CSV (Tek/Rigol/WiParse)", &["csv", "txt"])
            .add_filter("Tektronix ISF", &["isf"])
            .add_filter("Tektronix WFM", &["wfm"])
            .pick_files();
        let Some(paths) = paths else {
            return;
        };
        // Multi-open from dialog may overlay; browser clicks use single-document switch.
        for path in paths {
            if let Some(parent) = path.parent() {
                self.open_dir = parent.to_path_buf();
            }
            if self
                .waves
                .iter()
                .any(|w| same_wave_path(&w.path, &path))
            {
                continue;
            }
            self.start_load_path(path, lang);
        }
    }

    /// Load a path programmatically (e.g. deep-link / automation).
    pub fn open_path(&mut self, path: &Path, lang: Lang) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            self.open_dir = parent.to_path_buf();
        }
        if let Some(i) = self
            .waves
            .iter()
            .position(|w| same_wave_path(&w.path, path))
        {
            self.selected = Some(i);
            self.waves[i].hidden = false;
            self.status = format!("{} {}", t(lang, "已打开", "Opened"), path.display());
            return Ok(());
        }
        match self.load_path_sync(path) {
            Ok(n) => {
                self.status = format!(
                    "{} {} · {} pts/ch",
                    t(lang, "已加载", "Loaded"),
                    path.display(),
                    n
                );
                Ok(())
            }
            Err(err) => {
                self.status = format!(
                    "{} {}: {err}",
                    t(lang, "加载失败", "Load failed"),
                    path.display()
                );
                Err(err)
            }
        }
    }

    /// Report-tree open: click replaces the current document; Ctrl/Cmd overlays.
    pub fn open_path_maybe_overlay(
        &mut self,
        path: &Path,
        lang: Lang,
        overlay: bool,
    ) -> Result<(), String> {
        if overlay {
            self.open_path(path, lang)
        } else {
            self.open_browser_file(path, lang);
            Ok(())
        }
    }

    /// Cached, bounded summary only; raw samples are not uploaded by this helper.
    pub(crate) fn ai_summary(&self) -> serde_json::Value {
        let channels: Vec<_> = self.waves.iter().enumerate().take(16).map(|(index,wave)| serde_json::json!({
            "index":index,"trace_id":format!("trace-{}",wave.load_instance),"source_file":wave.path.file_name().map(|p|p.to_string_lossy()),
            "channel": wave.trace.channel, "points": wave.measures.count, "sample_interval_s": wave.measures.dt,
            "unit": wave.trace.y_unit, "min": wave.measures.min, "max": wave.measures.max,
            "peak_to_peak": wave.measures.pp, "mean": wave.measures.mean, "rms": wave.measures.rms,
            "frequency_hz": wave.measures.freq_hz, "period_s": wave.measures.period,
            "measurements_pending": wave.measures_pending,
        })).collect();
        let frames: Vec<_> = self.bus_result.as_ref().map(|result| result.frames.iter().filter(|frame|protocol_view::is_data_frame(self.bus_settings.kind,frame)).take(20).map(|frame| serde_json::json!({"start_s":frame.t_start,"end_s":frame.t_end,"summary":frame.summary.chars().take(240).collect::<String>(),"integrity":format!("{:?}", frame.error),"bytes":frame.bytes.iter().take(64).copied().collect::<Vec<_>>()})).collect()).unwrap_or_default();
        serde_json::json!({"decode_provenance":self.agent_provenance(),"decoded_frame_sample":frames, "channels": channels, "protocol": self.bus_settings.kind.label(), "cursors": {"x1":self.x1,"x2":self.x2,"y1":self.y1,"y2":self.y2}, "raw_samples_included": false})
    }

    pub fn api_snapshot(&self) -> serde_json::Value {
        let files: Vec<_> = self
            .waves
            .iter()
            .map(|w| {
                serde_json::json!({
                    "path": w.path.display().to_string(),
                    "channel": w.trace.channel,
                })
            })
            .collect();
        serde_json::json!({
            "status": self.status,
            "selected": self.selected,
            "files": files,
            "browser_dir": self.browser_dir,
            "bus": self.bus_settings.kind.label(),
            "bus_ddsss": {
                "signal": self.bus_settings.channels.ddsss_signal,
                "sequence": self.bus_settings.ddsss.sequence.label(),
                "extension": self.bus_settings.ddsss.extension.label(),
                "fop": self.bus_settings.ddsss.fop_hz,
            },
            "bus_charging": {
                "signal": self.bus_settings.channels.charging_signal,
                "threshold": self.bus_settings.threshold,
                "ufcs_baud": self.bus_settings.ufcs.baud,
                "scp_ui_us": self.bus_settings.scp.ui_us,
            },
            "cursors": {
                "x1": self.x1, "x2": self.x2, "y1": self.y1, "y2": self.y2
            }
        })
    }

    pub fn api_open(&mut self, lang: Lang, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let Some(path) = params.get("path").and_then(|v| v.as_str()) else {
            return err("ui.wave.open", "missing path");
        };
        match self.open_path(Path::new(path), lang) {
            Ok(()) => ok("ui.wave.open", self.api_snapshot()),
            Err(e) => err("ui.wave.open", &e),
        }
    }

    pub fn api_close(&mut self, lang: Lang) -> crate::backend::InvokeReply {
        use crate::backend::invoke_ok as ok;
        let shared=self.source_lease.clone();let samples=self.sample_review_lease.clone();let protocol=self.protocol_review_lease.clone();
        let (old_waves, old_load, old_results) = wiparse_core::ai::source_lease::SourceLease::mutate_three_always(&shared,&samples,&protocol,|| {
            self.selected = None;
            let mut results=Vec::new();
            if let Some(result)=self.bus_result.take(){results.push(result);}
            for lane in &mut self.bus_lanes {if let Some(result)=lane.result.take(){results.push(result);}}
            self.pending_bus_decode=None;
            self.bus_decode_dirty=false;
            self.selected_bus_frame=None;
            self.bus_frame_popup=None;
            (std::mem::take(&mut self.waves), self.pending_load.take(), results)
        });
        drop(old_waves);
        drop(old_load);
        drop(old_results);
        self.next_color = 0;
        self.clear_viewport_lod_state();
        self.gated_measure_cache = None;
        self.status = t(lang, "已关闭", "Closed").into();
        ok("ui.wave.close", self.api_snapshot())
    }

    pub fn api_cursors(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::invoke_ok as ok;
        let redecode = self.x_cursors_should_redecode() && (params.get("x1").and_then(|x|x.as_f64()).is_some() || params.get("x2").and_then(|x|x.as_f64()).is_some() || params.get("clear").and_then(|x|x.as_bool()) == Some(true));
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
        if let Some(v) = params.get("x1").and_then(|x| x.as_f64()) {
            self.x1 = Some(v);
        }
        if let Some(v) = params.get("x2").and_then(|x| x.as_f64()) {
            self.x2 = Some(v);
        }
        if let Some(v) = params.get("y1").and_then(|x| x.as_f64()) {
            self.y1 = Some(v);
        }
        if let Some(v) = params.get("y2").and_then(|x| x.as_f64()) {
            self.y2 = Some(v);
        }
        if params.get("clear").and_then(|x| x.as_bool()) == Some(true) {
            self.x1 = None;
            self.x2 = None;
            self.y1 = None;
            self.y2 = None;
        }
        if redecode { self.bus_decode_dirty = true; }
        });
        ok("ui.wave.cursor", self.api_snapshot())
    }

    pub fn api_fit(&mut self) -> crate::backend::InvokeReply {
        use crate::backend::invoke_ok as ok;
        self.fit_request = true;
        ok("ui.wave.fit", serde_json::json!({ "fit": true }))
    }

    pub fn api_bus(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let mut settings = self.bus_settings.clone();
        let mut baud_text = self.uart_baud_text.clone();
        let mut fop_text = self.ddsss_fop_text.clone();
        if let Some(kind) = params.get("kind").and_then(|v| v.as_str()) {
            settings.kind = match kind.trim().to_ascii_lowercase().as_str() {
                "off" | "none" => BusKind::Off,
                "uart" => BusKind::Uart,
                "i2c" => BusKind::I2c,
                "spi" => BusKind::Spi,
                "i2s" => BusKind::I2s,
                "ddsss" | "dsss" => BusKind::Ddsss,
                "usbpd" | "usb_pd" | "usb-pd" | "pd" => BusKind::UsbPd,
                "scp" => BusKind::Scp,
                "ufcs" => BusKind::Ufcs,
                _ => return err("ui.wave.bus", "kind must be off|uart|i2c|spi|i2s|ddsss|usbpd|scp|ufcs"),
            };
        }
        let ch = &mut settings.channels;
        fn idx(v: &serde_json::Value, key: &str) -> Option<usize> {
            v.get(key).and_then(|x| x.as_u64()).map(|n| n as usize)
        }
        if let Some(n) = idx(params, "uart") {
            ch.uart_signal = Some(n);
        }
        if let Some(n) = idx(params, "signal") {
            ch.ddsss_signal = Some(n);
            ch.charging_signal = Some(n);
        }
        if let Some(n) = idx(params, "scl") {
            ch.i2c_scl = Some(n);
        }
        if let Some(n) = idx(params, "sda") {
            ch.i2c_sda = Some(n);
        }
        if let Some(n) = idx(params, "clk") {
            ch.spi_clk = Some(n);
        }
        if let Some(n) = idx(params, "mosi") {
            ch.spi_mosi = Some(n);
        }
        if let Some(n) = idx(params, "miso") {
            ch.spi_miso = Some(n);
        }
        if let Some(n) = idx(params, "cs") {
            ch.spi_cs = Some(n);
        }
        if let Some(n) = idx(params, "bclk") {
            ch.i2s_bclk = Some(n);
        }
        if let Some(n) = idx(params, "ws") {
            ch.i2s_ws = Some(n);
        }
        if let Some(n) = idx(params, "data") {
            ch.i2s_data = Some(n);
        }
        if let Some(v) = params.get("threshold").and_then(|x| x.as_f64()) {
            settings.threshold = Some(v);
        }
        if params.get("threshold").is_some_and(|v| v.is_null()) {
            settings.threshold = None;
        }
        if let Some(v) = params.get("ui_us").and_then(|x| x.as_f64()) {
            if !(120.0..=200.0).contains(&v) { return err("ui.wave.bus", "ui_us must be 120..200"); }
            settings.scp.ui_us = v;
        }
        if let Some(v) = params.get("baud").and_then(|x| x.as_f64()) {
            if settings.kind == BusKind::Ufcs {
                if ![38400.0,57600.0,115200.0,230400.0].contains(&v) { return err("ui.wave.bus", "unsupported UFCS baud"); }
                settings.ufcs.baud = v as u32;
            }
            settings.uart.baud = Some(v);
            baud_text = format!("{v}");
        }
        if let Some(s) = params.get("sequence").and_then(|x| x.as_str()) {
            let Some(seq) = DdsssSequence::parse_label(s) else {
                return err("ui.wave.bus", "sequence must be auto|seqa|seqb|seqc|seqd");
            };
            settings.ddsss.sequence = seq;
        }
        if let Some(s) = params.get("extension").and_then(|x| x.as_str()) {
            let Some(ext) = DdsssExtension::parse_label(s) else {
                return err("ui.wave.bus", "extension must be auto|off|on");
            };
            settings.ddsss.extension = ext;
        }
        if let Some(v) = params.get("fop").and_then(|x| x.as_f64()) {
            if v > 0.0 {
                settings.ddsss.fop_hz = Some(v);
                fop_text = format!("{v}");
            }
        }
        wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| {
            self.bus_settings = settings;
            self.uart_baud_text = baud_text;
            self.ddsss_fop_text = fop_text;
            self.bus_decode_dirty = true;
        });
        ok("ui.wave.bus", self.api_snapshot())
    }

    pub fn api_select(&mut self, params: &serde_json::Value) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let Some(index) = params
            .get("index")
            .or_else(|| params.get("selected"))
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
        else {
            return err("ui.wave.select", "missing index");
        };
        if index >= self.waves.len() {
            return err("ui.wave.select", "index out of range");
        }
        self.activate_wave(index);
        ok("ui.wave.select", self.api_snapshot())
    }

    pub fn api_set_browser_dir(
        &mut self,
        params: &serde_json::Value,
    ) -> crate::backend::InvokeReply {
        use crate::backend::{invoke_err as err, invoke_ok as ok};
        let Some(dir) = params.get("dir").and_then(|v| v.as_str()) else {
            return err("ui.wave.browser", "missing dir");
        };
        self.browser_dir = dir.to_string();
        self.persist_browser_dir();
        self.refresh_wave_browser();
        ok("ui.wave.browser", self.api_snapshot())
    }

    fn export_selected(&mut self, ctx: &egui::Context, lang: Lang) {
        if self.export_job.is_some() { return; }
        let Some(wave) = self.selected.and_then(|index| self.waves.get(index)) else { return };
        let trace = wave.trace.clone();
        let dir = self.open_dir.clone();
        let name = format!("waveform_{}.isf", trace.channel.replace(['/', '\\', ':'], "_"));
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        match thread::Builder::new().name("wave-export".into()).spawn(move || {
            let result = crate::instrument_control::wave_dialog::choose("TEKTRONIX", &dir, &name, "isf")
                .and_then(|path| path.map(|path| {
                    export_trace_atomic(&path, &trace)?;
                    Ok(path)
                }).transpose());
            let _ = tx.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => {
                self.export_job = Some(rx);
                self.status = t(lang, "正在导出所选波形…", "Exporting selected waveform…").into();
            }
            Err(error) => self.status = error.to_string(),
        }
    }
}

fn export_trace_atomic(path: &Path, trace: &WaveformTrace) -> Result<(), String> {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("csv");
    let tmp = tempfile::Builder::new().suffix(&format!(".{ext}"))
        .tempfile_in(path.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    save_waveform_file(tmp.path(), None, None, Some(trace)).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
#[test]
fn export_failure_preserves_previous_waveform() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("中文.isf");
    std::fs::write(&path, b"old").unwrap();
    let trace = WaveformTrace { channel: "CH1".into(), x: Arc::from([]), y: Arc::from([]),
                                x_unit: "s".into(), y_unit: "V".into() };
    assert!(export_trace_atomic(&path, &trace).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
}

struct ViewportBuildJob {
    index: usize,
    x: Arc<[f64]>,
    y: Arc<[f64]>,
    x0: f64,
    x1: f64,
    plot_width_px: f32,
    prev_uniform: bool,
    x_monotonic: bool,
}

fn load_waveform_file_worker(path: &Path, tx: Sender<WaveLoadEvent>, remaining: usize) {
    let result = (|| -> Result<(), String> {
        let traces = load_waveform_file_with_budget(path, remaining).map_err(|e| e.to_string())?;
        if traces.is_empty() {
            return Err("empty waveform".into());
        }
        let max_pts = traces.iter().map(|t| t.x.len()).max().unwrap_or(0);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("wave");

        let channels: Vec<LoadedChannelDraft> = traces
            .par_iter()
            .map(|trace| {
                let (overview, snap) = build_load_snapshot(&trace.x, &trace.y);
                LoadedChannelDraft {
                    trace_sha256: wiparse_core::engineering_wave::trace_digest(trace),
                    label: format!("{file_name} · {}", trace.channel),
                    trace: trace.clone(),
                    overview,
                    x_min: snap.x_min,
                    x_max: snap.x_max,
                    y_min: snap.y_min,
                    y_max: snap.y_max,
                    measures: snap.to_quick_measures(),
                    x_monotonic: snap.x_monotonic,
                }
            })
            .collect();

        tx.send(WaveLoadEvent::Preview { channels, max_pts })
            .map_err(|e| e.to_string())?;

        let (measures, extents): (Vec<_>, Vec<_>) = traces
            .par_iter()
            .map(|t| (measure_waveform(t), trace_extent(t)))
            .unzip();

        tx.send(WaveLoadEvent::Final { measures, extents })
            .map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Err(err) = result {
        let _ = tx.send(WaveLoadEvent::Error(err));
    }
}

/// Tektronix default channel colors (2/3/4/5/6 Series FAQ):
/// CH1 Yellow, CH2 Cyan, CH3 Red, CH4 Green, CH5 Orange, CH6 Blue, CH7 Magenta, CH8 Mint.
const TEK_CHANNEL_COLORS: [Color32; 8] = [
    Color32::from_rgb(0xF7, 0xD6, 0x18), // CH1 Yellow
    Color32::from_rgb(0x00, 0xD4, 0xFF), // CH2 Cyan
    Color32::from_rgb(0xFF, 0x3B, 0x30), // CH3 Red
    Color32::from_rgb(0x2E, 0xD1, 0x58), // CH4 Green
    Color32::from_rgb(0xFF, 0x9F, 0x0A), // CH5 Orange
    Color32::from_rgb(0x3B, 0x82, 0xF6), // CH6 Blue
    Color32::from_rgb(0xE0, 0x40, 0xFB), // CH7 Magenta
    Color32::from_rgb(0x6E, 0xF7, 0xC8), // CH8 Mint
];

/// Fallback palette when the channel name is not CH1…CH8.
const TRACE_COLORS: [Color32; 6] = [
    TEK_CHANNEL_COLORS[0],
    TEK_CHANNEL_COLORS[1],
    TEK_CHANNEL_COLORS[2],
    TEK_CHANNEL_COLORS[3],
    TEK_CHANNEL_COLORS[4],
    TEK_CHANNEL_COLORS[5],
];

/// Public helper for Tek-style CH1…CH8 colors (shared with instrument plots).
pub fn tek_channel_color(channel: &str) -> Option<Color32> {
    color_for_channel(channel)
}

/// Distinct hue per Qi serial bit so chip glyphs under that bit match the bit label.
fn ddsss_bit_color(kind: &str) -> Color32 {
    match kind {
        "St" => Color32::from_rgb(0xFB, 0xBF, 0x24),
        "b0" => Color32::from_rgb(0x38, 0xBD, 0xF8),
        "b1" => Color32::from_rgb(0xA7, 0x8B, 0xFA),
        "b2" => Color32::from_rgb(0xF4, 0x72, 0xB6),
        "b3" => Color32::from_rgb(0x34, 0xD3, 0x99),
        "b4" => Color32::from_rgb(0xFB, 0x92, 0x3C),
        "b5" => Color32::from_rgb(0x22, 0xD3, 0xEE),
        "b6" => Color32::from_rgb(0xE8, 0x79, 0xF9),
        "b7" => Color32::from_rgb(0xA3, 0xE6, 0x35),
        "P" => Color32::from_rgb(0xFB, 0x71, 0x85),
        "Sp" => Color32::from_rgb(0xE2, 0xE8, 0xF0),
        _ => Color32::from_rgb(0x94, 0xA3, 0xB8),
    }
}

fn ddsss_chip_color(kind: Option<&str>, one: Option<bool>) -> Color32 {
    let Some(kind) = kind else {
        return Color32::from_rgb(0x94, 0xA3, 0xB8);
    };
    let color = ddsss_bit_color(kind);
    match one {
        Some(true) | None => color,
        Some(false) => color.gamma_multiply(0.58),
    }
}

/// Short label for per-channel offset axis (e.g. CH1).
fn short_channel_label(channel: &str) -> String {
    let s = channel.trim();
    if s.len() <= 4 {
        return s.to_ascii_uppercase();
    }
    let upper = s.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("CHANNEL") {
        return format!("CH{}", rest.trim().chars().take(4).collect::<String>());
    }
    if upper.starts_with("CH") && upper.len() <= 4 {
        return upper;
    }
    if s.len() > 6 {
        format!("{}…", s.chars().take(5).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Map `CH1`…`CH8` (also `C1`, `Channel 1`) to Tek default colors.
fn color_for_channel(channel: &str) -> Option<Color32> {
    let s = channel.trim();
    let upper = s.to_ascii_uppercase();
    let num = if let Some(rest) = upper.strip_prefix("CHANNEL") {
        rest.trim().parse::<usize>().ok()
    } else if let Some(rest) = upper.strip_prefix("CH") {
        rest.trim().parse::<usize>().ok()
    } else if let Some(rest) = upper.strip_prefix('C') {
        // Avoid matching bare letters; require a digit start.
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            rest.parse::<usize>().ok()
        } else {
            None
        }
    } else {
        upper.parse::<usize>().ok()
    }?;
    if (1..=TEK_CHANNEL_COLORS.len()).contains(&num) {
        Some(TEK_CHANNEL_COLORS[num - 1])
    } else {
        None
    }
}

pub(crate) fn is_waveform_source_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "csv" | "isf" | "wfm" | "txt"
    )
}

fn same_wave_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(aa), Ok(bb)) => aa == bb,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

/// Read Ctrl+Shift+wheel scroll for Y zoom.
///
/// egui converts Shift+wheel into horizontal scroll (`delta.y = 0`) before building
/// `zoom_delta`, so plot Y-zoom via `allow_zoom(y)` never sees a non-1 factor.
/// We read the original `Event::MouseWheel` (pre-remap) and also accept horizontal
/// deltas that some Windows drivers already emit when Shift is held.
fn ctrl_shift_wheel_scroll(ui: &egui::Ui) -> f32 {
    let line_speed = ui.ctx().options(|o| o.line_scroll_speed);
    let screen_h = ui.ctx().screen_rect().height();
    ui.input(|i| {
        let mut scroll = 0.0_f32;
        for ev in &i.events {
            let egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } = ev
            else {
                continue;
            };
            let zoom_mod = modifiers.ctrl || modifiers.command || modifiers.mac_cmd;
            if !(zoom_mod && modifiers.shift) {
                continue;
            }
            // Prefer vertical notch; fall back to horizontal (Shift remap / OS).
            let notches = if delta.y.abs() >= delta.x.abs() {
                delta.y
            } else {
                delta.x
            };
            scroll += match unit {
                egui::MouseWheelUnit::Point => notches,
                egui::MouseWheelUnit::Line => notches * line_speed,
                egui::MouseWheelUnit::Page => notches * screen_h,
            };
        }
        scroll
    })
}

fn ordered(a: f64, b: f64) -> (f64, f64) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Select only on-screen decode marks, with a hard cap on plot items per frame.
/// The decoder owns the full result; the UI must not clone it on every repaint.
fn sampled_visible_indices<T>(
    items: &[T],
    view: Option<(f64, f64)>,
    budget: usize,
    selected: Option<usize>,
    span: impl Fn(&T) -> (f64, f64),
) -> Vec<usize> {
    let view = view.filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| ordered(a, b));
    let visible = |item: &T| {
        let (a, b) = span(item);
        if !a.is_finite() || !b.is_finite() {
            return false;
        }
        let (lo, hi) = ordered(a, b);
        view.is_none_or(|(x0, x1)| hi >= x0 && lo <= x1)
    };
    let count = items.iter().filter(|item| visible(item)).count();
    let stride = count.div_ceil(budget.max(1)).max(1);
    let mut result = Vec::with_capacity(count.min(budget.max(1)) + usize::from(selected.is_some()));
    let mut visible_index = 0;
    for (i, item) in items.iter().enumerate() {
        if !visible(item) {
            continue;
        }
        if visible_index % stride == 0 || selected == Some(i) {
            result.push(i);
        }
        visible_index += 1;
    }
    result
}

/// Compute a pointer-anchored X zoom without passing invalid bounds to egui_plot.
fn zoom_x_around(bounds: PlotBounds, factor: f64, anchor: f64) -> Option<PlotBounds> {
    if !bounds.is_valid() || !factor.is_finite() || factor <= 0.0 || !anchor.is_finite() {
        return None;
    }
    let x0 = anchor + (bounds.min()[0] - anchor) / factor;
    let x1 = anchor + (bounds.max()[0] - anchor) / factor;
    let result = PlotBounds::from_min_max([x0, bounds.min()[1]], [x1, bounds.max()[1]]);
    result.is_valid().then_some(result)
}

/// X1/X2 measurement cursors can gate UART/I2C/SPI/I2S decode to a window.
/// DDSSS correlator lock needs the full ASK burst; using the same pair as a
/// time gate would replace a good overlay with an empty gated result.
fn cursor_measure_time_gate(kind: BusKind, x1: Option<f64>, x2: Option<f64>) -> Option<(f64, f64)> {
    if kind == BusKind::Ddsss {
        return None;
    }
    match (x1, x2) {
        (Some(a), Some(b)) => Some((a, b)),
        _ => None,
    }
}

fn bus_packet_color(selected: bool, summary: &str) -> Color32 {
    if selected {
        Color32::from_rgb(0xFF, 0x6B, 0x6B)
    } else if summary == "START" || summary == "Sr" || summary == "CS" {
        Color32::from_rgb(0x22, 0xC5, 0x5E)
    } else if summary == "STOP"
        || summary == "CS#"
        || summary == "BREAK"
        || summary.ends_with('!')
    {
        Color32::from_rgb(0xF9, 0x73, 0x16)
    } else {
        Color32::from_rgb(0xA7, 0x8B, 0xFA)
    }
}

/// Plot-Y of channel ground (native 0 V after scale/offset).
///
/// Display mapping is `y_plot = y_raw * y_scale + y_offset`, so ground is `y_offset`.
/// Scale zoom must not move this value — the marker stays locked to 0 V.
fn wave_display_y_zero(w: &LoadedWave) -> f64 {
    w.y_offset
}

/// Plot-Y of the analog trace's upper edge (follows `y_offset` / `y_scale`).
fn wave_display_y_top(w: &LoadedWave) -> f64 {
    let a = w.y_min * w.y_scale + w.y_offset;
    let b = w.y_max * w.y_scale + w.y_offset;
    a.max(b)
}

/// Screen Y of a channel ground marker, plus whether ground is inside the current Y view.
fn channel_gnd_screen_y(y_zero_plot: f64, y_lo: f64, y_span: f64, rect: egui::Rect) -> (f32, bool) {
    let t = ((y_zero_plot - y_lo) / y_span) as f32;
    let hy = egui::lerp(rect.bottom()..=rect.top(), t);
    if hy >= rect.top() && hy <= rect.bottom() {
        (hy, true)
    } else if hy < rect.top() {
        (rect.top() + 7.0, false)
    } else {
        (rect.bottom() - 7.0, false)
    }
}

/// Voltage-only default floor: 500 mV/div across ten vertical divisions.
/// Manual zoom remains independent (including 1 mV/div and below).
fn default_voltage_span(unit:&str,scale:f64)->f64{
    let volts_per_unit=match unit.trim(){"V"|"v"=>1.0,"mV"|"mv"=>1e-3,"uV"|"µV"|"μV"=>1e-6,_=>return 0.0};
    5.0/volts_per_unit*scale.abs()
}
fn auto_y_bounds(minimum:f64,maximum:f64,min_span:f64)->(f64,f64){
    let span=(maximum-minimum).abs().max(VIEW_MIN_SPAN_ABS);
    let padded=(span*1.16).max(min_span).max(VIEW_MIN_SPAN_ABS);
    let center=minimum*0.5+maximum*0.5;
    (center-padded*0.5,center+padded*0.5)
}

/// Display-space Y bounds for a loaded wave (scale + offset applied).
fn wave_display_y_bounds(w: &LoadedWave) -> (f64, f64) {
    let y0 = w.y_min * w.y_scale + w.y_offset;
    let y1 = w.y_max * w.y_scale + w.y_offset;
    (y0.min(y1), y0.max(y1))
}

/// Stack multi-channel traces vertically on first load (avoids overlap).
fn auto_stagger_channel_offsets(waves: &mut [LoadedWave], range: std::ops::Range<usize>) {
    if range.end <= range.start + 1 {
        return;
    }
    let avg_pp: f64 = waves[range.clone()]
        .iter()
        .map(|w| (w.y_max - w.y_min).abs())
        .sum::<f64>()
        / (range.end - range.start) as f64;
    let default_gap=waves[range.clone()].iter().map(|wave|default_voltage_span(&wave.trace.y_unit,wave.y_scale)/20.0).fold(0.0_f64,f64::max);
    let gap = (avg_pp * 0.12).max(default_gap).max(1e-12);
    let start = range.start;
    let mut top =
        waves[start].y_max * waves[start].y_scale + waves[start].y_offset;
    for i in range.start + 1..range.end {
        let y_min = waves[i].y_min;
        let scale = waves[i].y_scale;
        waves[i].y_offset = top + gap - y_min * scale;
        top = waves[i].y_max * scale + waves[i].y_offset;
    }
}

/// Effective native units per vertical division for the selected channel.
fn format_channel_div(w: &LoadedWave, plot_y_span: f64) -> String {
    let native_span = plot_y_span / w.y_scale.abs().max(1e-30);
    let per_div = workspace::vertical_step(native_span);
    format!("{}/div", format_eng(per_div, w.trace.y_unit.as_str()))
}

/// Convert plot Y coordinate to native channel value (0 = that channel's GND).
fn plot_y_to_native(y_plot: f64, y_scale: f64, y_offset: f64) -> f64 {
    if y_scale.abs() < f64::EPSILON {
        y_plot
    } else {
        (y_plot - y_offset) / y_scale
    }
}

/// Native Y for a plot coordinate: match series name, else the preferred channel.
fn native_y_for_series(
    y_plot: f64,
    series_name: &str,
    maps: &[(String, f64, f64, String)],
    prefer: Option<usize>,
) -> (f64, String) {
    if !series_name.is_empty() {
        if let Some((_, sc, off, unit)) = maps.iter().find(|(label, ..)| label == series_name) {
            return (plot_y_to_native(y_plot, *sc, *off), unit.clone());
        }
    }
    let i = prefer.filter(|i| *i < maps.len()).unwrap_or(0);
    if let Some((_, sc, off, unit)) = maps.get(i) {
        (plot_y_to_native(y_plot, *sc, *off), unit.clone())
    } else {
        (y_plot, "V".into())
    }
}

/// Keep the engineering prefix attached to the number on every tick. Only
/// normalize arithmetic residue within a few ULPs of the visible span.
fn format_axis_tick(value: f64, unit: &str, native_span: f64) -> String {
    if !value.is_finite() { return "—".into(); }
    let value = if native_span.is_finite() && value.abs() <= native_span.abs() * (8. * f64::EPSILON) { 0. } else { value };
    let (value, unit) = normalized_display_unit(value, unit);
    if value != 0. && value.abs() < 1e-12 { return format!("{value:.3e} {unit}"); }
    let full = format_eng(value, unit);
    let (digits, suffix) = full.split_once(' ').unwrap_or((&full, ""));
    let compact = if digits.contains('.') { digits.trim_end_matches('0').trim_end_matches('.') } else { digits };
    format!("{compact} {suffix}").trim_end().to_owned()
}

fn compact_div(w: &LoadedWave, plot_span: f64) -> String {
    let span = plot_span / w.y_scale.abs().max(1e-30);
    format!("{}/div", format_axis_tick(workspace::vertical_step(span), &w.trace.y_unit, span))
}

/// Adaptive frequency label (Hz / kHz / MHz / GHz via engineering prefix).
fn format_freq(hz: f64) -> String {
    if !hz.is_finite() || hz <= 0.0 {
        return "—".into();
    }
    format_eng(hz, "Hz")
}

fn format_scale(scale: f64) -> String {
    if !scale.is_finite() {
        return "×—".into();
    }
    if (scale - 1.0).abs() < 1e-6 {
        "×1".into()
    } else if scale >= 10.0 {
        format!("×{scale:.1}")
    } else if scale >= 1.0 {
        format!("×{scale:.2}")
    } else {
        format!("×{scale:.3}")
    }
}

fn normalized_display_unit(value: f64, unit: &str) -> (f64, &str) {
    let Some(prefix) = unit.chars().next() else { return (value, unit); };
    let base = &unit[prefix.len_utf8()..];
    if !matches!(base, "V" | "A" | "W" | "s" | "Hz" | "Ω" | "F" | "H") { return (value, unit); }
    let factor = match prefix {
        'p' => 1e-12, 'n' => 1e-9, 'µ' | 'μ' | 'u' => 1e-6, 'm' => 1e-3,
        'k' => 1e3, 'M' => 1e6, 'G' => 1e9, _ => return (value, unit),
    };
    let scaled = value * factor;
    if scaled.is_finite() && (scaled != 0. || value == 0.) { (scaled, base) } else { (value, unit) }
}

/// Engineering notation for scope values (ns / µs / ms / s, mV / V, …).
fn format_eng(value: f64, unit: &str) -> String {
    if !value.is_finite() {
        return format!("— {unit}");
    }
    // A source may already express its samples in mV, µA or ms. Convert
    // recognized native SI units before choosing a display prefix.
    let (value, unit) = normalized_display_unit(value, unit);
    let a = value.abs();
    let (scaled, prefix) = if a == 0.0 {
        (0.0, "")
    } else if a >= 1e9 {
        (value / 1e9, "G")
    } else if a >= 1e6 {
        (value / 1e6, "M")
    } else if a >= 1e3 {
        (value / 1e3, "k")
    } else if a >= 1.0 {
        (value, "")
    } else if a >= 1e-3 {
        (value * 1e3, "m")
    } else if a >= 1e-6 {
        (value * 1e6, "µ")
    } else if a >= 1e-9 {
        (value * 1e9, "n")
    } else if a >= 1e-12 {
        (value * 1e12, "p")
    } else {
        (value, "")
    };
    if prefix.is_empty() && a >= 1.0 {
        format!("{scaled:.4} {unit}")
    } else if prefix.is_empty() {
        format!("{value:.6} {unit}")
    } else {
        format!("{scaled:.4} {prefix}{unit}")
    }
}

fn interpolate_y(trace: &WaveformTrace, x: f64) -> Option<f64> {
    let n = trace.x.len().min(trace.y.len());
    if n == 0 {
        return None;
    }
    if n == 1 {
        return Some(trace.y[0]);
    }
    let xs = &trace.x[..n];
    if x <= xs[0] {
        return Some(trace.y[0]);
    }
    if x >= xs[n - 1] {
        return Some(trace.y[n - 1]);
    }
    let i = xs.partition_point(|&t| t < x).max(1).min(n - 1);
    let x0 = xs[i - 1];
    let x1 = xs[i];
    let y0 = trace.y[i - 1];
    let y1 = trace.y[i];
    let t = if (x1 - x0).abs() < f64::EPSILON {
        0.0
    } else {
        (x - x0) / (x1 - x0)
    };
    Some(y0 + t * (y1 - y0))
}

fn measure_row(ui: &mut egui::Ui, tokens: &Tokens, key: &str, value: &str) {
    let row_w = ui.available_width();
    ui.horizontal(|ui| {
        ui.set_min_width(row_w);
        ui.set_max_width(row_w);
        ui.label(
            RichText::new(key)
                .size(ui_theme::FONT_CAPTION)
                .monospace()
                .color(tokens.text_muted),
        );
        ui.add_space(ui_theme::SPACE_XS + 2.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(value)
                    .size(ui_theme::FONT_BODY)
                    .monospace()
                    .color(tokens.text_primary),
            );
        });
    });
}

fn extent_of_traces(waves: &[&LoadedWave]) -> Option<PlotBounds> {
    let mut xmin = f64::INFINITY;
    let mut xmax = f64::NEG_INFINITY;
    let mut ymin = f64::INFINITY;
    let mut ymax = f64::NEG_INFINITY;
    let mut any = false;
    for w in waves {
        if w.trace.x.is_empty() || w.trace.y.is_empty() {
            continue;
        }
        any = true;
        xmin = xmin.min(w.x_min);
        xmax = xmax.max(w.x_max);
        let (dy0, dy1) = wave_display_y_bounds(w);
        ymin = ymin.min(dy0);
        ymax = ymax.max(dy1);
    }
    if !any || !xmin.is_finite() {
        return None;
    }
    if (xmax - xmin).abs() < VIEW_MIN_SPAN_ABS {
        xmax = xmin + VIEW_MIN_SPAN_ABS;
    }
    if (ymax - ymin).abs() < VIEW_MIN_SPAN_ABS {
        ymax = ymin + VIEW_MIN_SPAN_ABS;
    }
    let xpad = ((xmax - xmin).abs() * 0.02).max(VIEW_MIN_SPAN_ABS);
    let floor=waves.iter().map(|wave|default_voltage_span(&wave.trace.y_unit,wave.y_scale)).fold(0.0_f64,f64::max);
    let (ymin,ymax)=auto_y_bounds(ymin,ymax,floor);
    Some(PlotBounds::from_min_max([xmin-xpad,ymin],[xmax+xpad,ymax]))
}

fn trace_extent(trace: &WaveformTrace) -> (f64, f64, f64, f64) {
    let n = trace.x.len().min(trace.y.len());
    if n == 0 {
        return (0.0, 1.0, 0.0, 1.0);
    }
    let mut xmin = f64::INFINITY;
    let mut xmax = f64::NEG_INFINITY;
    for i in 0..n {
        let x = trace.x[i];
        if x.is_finite() {
            xmin = xmin.min(x);
            xmax = xmax.max(x);
        }
    }
    if !xmin.is_finite() {
        xmin = 0.0;
        xmax = 1.0;
    }
    let (mut ymin, mut ymax) = robust_y_range(&trace.y[..n]);
    if (xmax - xmin).abs() < VIEW_MIN_SPAN_ABS {
        xmax = xmin + VIEW_MIN_SPAN_ABS;
    }
    if (ymax - ymin).abs() < VIEW_MIN_SPAN_ABS {
        ymax = ymin + VIEW_MIN_SPAN_ABS;
    }
    (xmin, xmax, ymin, ymax)
}

/// Robust Y extent for autoscale — ignores NaN/Inf and extreme outliers (0.1–99.9%).
fn robust_y_range(y: &[f64]) -> (f64, f64) {
    const SAMPLE: usize = 65_536;
    let n = y.len();
    if n == 0 {
        return (0.0, 1.0);
    }
    let mut vals: Vec<f64> = if n <= SAMPLE {
        y.iter().copied().filter(|v| v.is_finite()).collect()
    } else {
        let step = n as f64 / SAMPLE as f64;
        let mut f = 0.0;
        let mut out = Vec::with_capacity(SAMPLE);
        while out.len() < SAMPLE {
            let i = (f as usize).min(n - 1);
            let v = y[i];
            if v.is_finite() {
                out.push(v);
            }
            f += step;
        }
        out
    };
    if vals.is_empty() {
        return (0.0, 1.0);
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let lo_i = ((vals.len() as f64) * 0.001).floor() as usize;
    let hi_i = ((vals.len() as f64) * 0.999).ceil() as usize;
    let lo_i = lo_i.min(vals.len() - 1);
    let hi_i = hi_i.saturating_sub(1).max(lo_i);
    let mut lo = vals[lo_i];
    let mut hi = vals[hi_i];
    if (hi - lo).abs() < VIEW_MIN_SPAN_ABS {
        lo -= VIEW_MIN_SPAN_ABS * 0.5;
        hi += VIEW_MIN_SPAN_ABS * 0.5;
    } else {
        let pad = (hi - lo).abs() * 0.04;
        lo -= pad;
        hi += pad;
    }
    (lo, hi)
}

#[inline]
fn f64_pair_key(a: f64, b: f64) -> u64 {
    a.to_bits().wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.to_bits()
}

/// True when `view` lies inside the cached X window (zoom-in / slight pan).
/// Zoom-out past the cache fails this check so we fall back to overview instead
/// of painting a partial strip with empty gutters.
fn viewport_cache_covers_view(cx0: f64, cx1: f64, vx0: f64, vx1: f64) -> bool {
    let (clo, chi) = if cx0 <= cx1 { (cx0, cx1) } else { (cx1, cx0) };
    let (vlo, vhi) = if vx0 <= vx1 { (vx0, vx1) } else { (vx1, vx0) };
    let cspan = (chi - clo).abs().max(1e-30);
    let slack = cspan * 0.03;
    vlo >= clo - slack && vhi <= chi + slack
}

/// True when the plot window spans (almost) the entire trace — use overview envelope.
fn view_covers_overview(x0: f64, x1: f64, data_xmin: f64, data_xmax: f64) -> bool {
    let (lo, hi) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
    let data_span = (data_xmax - data_xmin).abs().max(VIEW_MIN_SPAN_ABS);
    let view_span = (hi - lo).abs();
    view_span >= data_span * 0.985
        && lo <= data_xmin + data_span * 0.02
        && hi >= data_xmax - data_span * 0.02
}


fn panel_in_rect(ui: &mut egui::Ui, rect: egui::Rect, add: impl FnOnce(&mut egui::Ui)) {
    if !rect.is_positive() {
        return;
    }
    crate::theme::scope_in_allocated_rect(ui,
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            ui.set_min_size(rect.size());
            ui.set_max_size(rect.size());
            add(ui);
        },
    );
}

fn card_in_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    tokens: &Tokens,
    title: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    panel_in_rect(ui, rect, |ui| {
        Frame::NONE.fill(tokens.surface_bg).corner_radius(CornerRadius::same(ui_theme::RADIUS_CARD)).inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.set_max_size(ui.available_size());
                ui.label(RichText::new(title).size(ui_theme::FONT_SECTION).strong().color(tokens.text_primary));
                ui.add_space(2.0);
                let body = ui.available_size();
                ui.allocate_ui_with_layout(body, egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_size(body);
                    ui.set_max_size(body);
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    add(ui);
                });
            });
    });
}

/// Keep the decode form usable while prioritising the waveform canvas.
fn protocol_column_width(total:f32)->f32 {
    (total*0.20).clamp(200.0,280.0)
}

fn bus_form_layout(ui: &egui::Ui) -> BusFormLayout {
    let w = ui.available_width().max(140.0);
    let label_w = 78.0_f32.min(w * 0.36).max(54.0);
    BusFormLayout {
        label_w,
        field_w: (w - label_w - 6.0).max(76.0),
        row_h: 24.0,
    }
}

#[derive(Clone, Copy)]
struct BusFormLayout {
    label_w: f32,
    field_w: f32,
    row_h: f32,
}

fn bus_grid_label(ui: &mut egui::Ui, layout: BusFormLayout, text: &str) {
    // Tokens passed via ambient style text; keep muted via small+default.
    ui.add_sized(
        [layout.label_w, layout.row_h],
        egui::Label::new(RichText::new(text).size(ui_theme::FONT_BODY)),
    );
}

fn bus_grid_channel_combo(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    id: &str,
    label: &str,
    waves: &[LoadedWave],
    current: &mut Option<usize>,
) -> bool {
    let mut changed = false;
    bus_grid_label(ui, layout, label);
    let selected = current
        .and_then(|i| waves.get(i))
        .map(|w| w.label.as_str())
        .unwrap_or("—");
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(layout.field_w)
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "—").clicked() {
                *current = None;
                changed = true;
            }
            for (i, w) in waves.iter().enumerate() {
                if ui
                    .selectable_label(*current == Some(i), &w.label)
                    .clicked()
                {
                    *current = Some(i);
                    changed = true;
                }
            }
        });
    ui.end_row();
    changed
}

fn bus_segment<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut T,
    options: &[(&str, T)],
) -> bool {
    let mut changed = false;
    bus_grid_label(ui, layout, label);
    let count = options.len().max(1) as f32;
    let gap = 4.0_f32;
    let btn_w = ((layout.field_w - gap * (count - 1.0)) / count).max(18.0);
    ui.allocate_ui_with_layout(
        egui::vec2(layout.field_w, layout.row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(layout.field_w);
            ui.set_max_width(layout.field_w);
            ui.spacing_mut().item_spacing.x = gap;
            let cur = *current;
            for (text, value) in options {
                if ui.add_sized([btn_w, layout.row_h], egui::Button::new(*text).selected(cur == *value)).clicked() && cur != *value {
                    *current = *value;
                    changed = true;
                }
            }
        },
    );
    ui.end_row();
    changed
}

fn bus_grid_buttons(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut u8,
    options: &[(&str, u8)],
    btn_w: f32,
) -> bool {
    let _ = btn_w;
    bus_segment(ui, layout, label, current, options)
}

fn bus_grid_parity(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut UartParity,
) -> bool {
    bus_segment(ui, layout, label, current, &[("N", UartParity::None), ("E", UartParity::Even), ("O", UartParity::Odd)])
}

fn bus_grid_ddsss_extension(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut DdsssExtension,
) -> bool {
    bus_segment(ui, layout, label, current, &[("Auto", DdsssExtension::Auto), ("Off", DdsssExtension::Off), ("On", DdsssExtension::On)])
}

fn bus_grid_spi_wire(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut SpiWire,
) -> bool {
    bus_segment(ui, layout, label, current, &[("2", SpiWire::TwoWire), ("4", SpiWire::FourWire), ("Dual", SpiWire::Dual), ("Quad", SpiWire::Quad)])
}

fn bus_grid_spi_mode(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut SpiMode,
) -> bool {
    bus_segment(ui, layout, label, current, &[("0", SpiMode::Mode0), ("1", SpiMode::Mode1), ("2", SpiMode::Mode2), ("3", SpiMode::Mode3)])
}

fn bus_grid_bool_pair(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut bool,
    (false_l, true_l): (&str, &str),
) -> bool {
    bus_segment(ui, layout, label, current, &[(false_l, false), (true_l, true)])
}

fn bus_grid_i2s_format(
    ui: &mut egui::Ui,
    layout: BusFormLayout,
    label: &str,
    current: &mut I2sFormat,
) -> bool {
    bus_segment(ui, layout, label, current, &[("Philips", I2sFormat::Philips), ("Left-J", I2sFormat::LeftJustified)])
}

fn rel_stamp(origin: f64, t: f64) -> String {
    let dt = t - origin;
    let sign = if dt < 0.0 { "-" } else { "+" };
    let abs = dt.abs();
    if abs < 1e-3 {
        format!("{sign}{:.1} µs", abs * 1e6)
    } else if abs < 1.0 {
        format!("{sign}{:.3} ms", abs * 1e3)
    } else {
        format!("{sign}{:.6} s", abs)
    }
}

fn fit_text(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, max_w: f32) -> String {
    let full = ui.painter().layout(text.to_string(), font.clone(), color, f32::INFINITY);
    if full.size().x <= max_w {
        return text.to_string();
    }
    let count = text.chars().count().max(1);
    let keep = ((count as f32) * (max_w / full.size().x.max(1.0))).floor() as usize;
    let kept: String = text.chars().take(keep.saturating_sub(1).max(1).min(count)).collect();
    format!("{kept}…")
}

fn duration_text(start: f64, end: f64) -> String {
    let text = rel_stamp(start, end);
    text.strip_prefix('+').unwrap_or(&text).to_string()
}

fn integrity_text(error: BusFrameError, zh: bool) -> String {
    match error {
        BusFrameError::None => if zh { "正常" } else { "OK" },
        BusFrameError::Checksum => if zh { "校验错误" } else { "Checksum error" },
        BusFrameError::Parity => if zh { "奇偶错误" } else { "Parity error" },
        BusFrameError::Framing => if zh { "帧格式错误" } else { "Framing error" },
    }
    .into()
}

fn lane_wave_index(settings: &BusDecodeSettings) -> Option<usize> {
    primary_signal(settings).or(match settings.kind {
        BusKind::I2c => settings.channels.i2c_sda.or(settings.channels.i2c_scl),
        BusKind::Spi => settings.channels.spi_clk.or(settings.channels.spi_mosi),
        BusKind::I2s => settings.channels.i2s_data.or(settings.channels.i2s_bclk),
        _ => None,
    })
}

#[cfg(test)]
fn decimate_series(x: &[f64], y: &[f64], max_cols: usize) -> Vec<[f64; 4]> {
    let n = x.len().min(y.len());
    if n == 0 || max_cols == 0 {
        return Vec::new();
    }
    if n <= max_cols {
        return (0..n).map(|index| {
            let end = if index + 1 < n { x[index + 1] } else { x[index] };
            [x[index], end.max(x[index]), y[index], y[index]]
        }).collect();
    }
    let mut out = Vec::with_capacity(max_cols);
    for bucket in 0..max_cols {
        let start = bucket * n / max_cols;
        let end = ((bucket + 1) * n / max_cols).max(start + 1).min(n);
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for index in start..end {
            ymin = ymin.min(y[index]);
            ymax = ymax.max(y[index]);
        }
        out.push([x[start], x[end - 1].max(x[start]), ymin, ymax]);
    }
    out
}

#[cfg(test)]
fn thin_columns(columns: &[[f64; 4]], max_cols: usize) -> Vec<[f64; 4]> {
    if columns.len() <= max_cols || max_cols == 0 {
        return columns.iter().copied().filter(|col| col.iter().all(|value| value.is_finite())).collect();
    }
    let mut out = Vec::with_capacity(max_cols);
    for bucket in 0..max_cols {
        let start = bucket * columns.len() / max_cols;
        let end = ((bucket + 1) * columns.len() / max_cols).max(start + 1).min(columns.len());
        let mut x0 = f64::INFINITY;
        let mut x1 = f64::NEG_INFINITY;
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for col in &columns[start..end] {
            if !col.iter().all(|value| value.is_finite()) {
                continue;
            }
            x0 = x0.min(col[0]);
            x1 = x1.max(col[1]);
            ymin = ymin.min(col[2]);
            ymax = ymax.max(col[3]);
        }
        if x0.is_finite() {
            out.push([x0, x1.max(x0), ymin, ymax]);
        }
    }
    out
}

#[cfg(test)]
fn wave_overview_columns(wave: &LoadedWave) -> Vec<[f64; 4]> {
    const MAX_COLS: usize = 4800;
    if !wave.overview.is_empty() {
        let columns: Vec<[f64; 4]> = wave.overview.iter().map(|column| [column.x0, column.x1, column.y_min, column.y_max]).collect();
        return thin_columns(&columns, MAX_COLS);
    }
    decimate_series(&wave.trace.x, &wave.trace.y, MAX_COLS)
}

/// Time spans that need sample-level edges: each decoded frame, plus one frame of context.
#[cfg(test)]
fn detail_windows(lanes: &[ProtocolReportLane]) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = lanes.iter().flat_map(|lane| lane.frames.iter()).filter_map(|frame| {
        if frame.t0.is_finite() && frame.t1.is_finite() {
            Some((frame.t0.min(frame.t1), frame.t0.max(frame.t1)))
        } else {
            None
        }
    }).collect();
    if spans.is_empty() {
        return spans;
    }
    spans.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut widths: Vec<f64> = spans.iter().map(|(start, end)| end - start).filter(|width| *width > 0.0).collect();
    widths.sort_by(|left, right| left.total_cmp(right));
    let typical = widths.get(widths.len() / 2).copied().unwrap_or(0.0);
    let pad = (typical * 2.0).max(1e-12);
    let mut merged = Vec::<(f64, f64)>::new();
    for (start, end) in spans {
        let start = start - pad;
        let end = end + pad;
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// High-resolution min/max columns around decoded frames. The overview stays coarse.
#[cfg(test)]
fn detail_columns(x: &[f64], y: &[f64], windows: &[(f64, f64)], budget: usize) -> Vec<[f64; 4]> {
    let n = x.len().min(y.len());
    if n == 0 || budget == 0 {
        return Vec::new();
    }
    if windows.is_empty() || n <= budget {
        return decimate_series(&x[..n], &y[..n], budget.min(n));
    }
    let mut ranges = Vec::<(usize, usize)>::new();
    let mut covered = 0usize;
    for (start_t, end_t) in windows {
        let start = x[..n].partition_point(|time| *time < *start_t);
        let end = x[..n].partition_point(|time| *time <= *end_t).max(start).min(n);
        if start < end {
            covered += end - start;
            ranges.push((start, end));
        }
    }
    if ranges.is_empty() {
        return decimate_series(&x[..n], &y[..n], budget.min(n));
    }
    if covered <= budget {
        let mut out = Vec::with_capacity(covered);
        for (start, end) in ranges {
            out.extend(decimate_series(&x[start..end], &y[start..end], end - start));
        }
        return out;
    }
    let lengths: Vec<usize> = ranges.iter().map(|(start, end)| end - start).collect();
    let shares = share_columns(&lengths, budget);
    let mut out = Vec::new();
    for ((start, end), share) in ranges.iter().zip(shares) {
        if share == 0 {
            continue;
        }
        out.extend(decimate_series(&x[*start..*end], &y[*start..*end], share));
    }
    if out.is_empty() { decimate_series(&x[..n], &y[..n], budget.min(n)) } else { out }
}

/// Split a sample budget across frame windows without dropping a later frame to zero.
#[cfg(test)]
fn share_columns(lengths: &[usize], budget: usize) -> Vec<usize> {
    let covered: usize = lengths.iter().sum();
    if covered == 0 || budget == 0 {
        return vec![0; lengths.len()];
    }
    let mut shares: Vec<usize> = lengths.iter().map(|len| {
        let raw = ((budget as f64) * (*len as f64) / (covered as f64)).round() as usize;
        raw.clamp(1, *len)
    }).collect();
    let mut sum: usize = shares.iter().sum();
    while sum > budget {
        let Some((index, _)) = shares.iter().enumerate().filter(|(_, share)| **share > 1).max_by_key(|(_, share)| *share) else {
            break;
        };
        shares[index] -= 1;
        sum -= 1;
    }
    shares
}

#[cfg(test)]
fn report_field(fields: &mut Vec<ProtocolReportField>, name: &str, value: String, raw: bool, zh: bool) {
    let (code, value) = split_code_value(&value);
    fields.push(ProtocolReportField { name: name.to_string(), value, code, raw, note: field_note(name, zh) });
}

fn split_code_value(value: &str) -> (String, String) {
    if let Some((code, actual)) = value.split_once("  →  ") {
        let code = code.trim().trim_start_matches("码").trim();
        return (code.to_string(), actual.trim().to_string());
    }
    (String::new(), value.to_string())
}

fn protocol_brief(kind: BusKind, zh: bool) -> String {
    let (zh_text, en_text) = match kind {
        BusKind::Uart => ("异步串口。一帧是一个字符，含起始位、数据位、可选校验和停止位。脉宽是这个字符在波形上的宽度。", "Asynchronous serial. One frame is a character: start, data, optional parity, and stop. Width is how long that character occupies."),
        BusKind::I2c => ("两线总线。地址帧给出 7 位地址和读/写，数据帧是一个字节。ACK 表示从机应答，NAK 表示无应答。", "Two-wire bus. An address frame carries the 7-bit address and read/write; a data frame is one byte. ACK means the slave answered."),
        BusKind::Spi => ("同步串行。时钟沿上移出数据。位宽和位序决定这些字节如何拼成一个字，片选标出这一次传输。", "Synchronous serial. Data shifts on the clock edge. Word size and bit order group the bytes; chip-select bounds the transfer."),
        BusKind::I2s => ("音频串行口。BCLK 是位时钟，WS 区分左右声道，DATA 是采样值。", "Digital audio. BCLK is the bit clock, WS selects the channel, and DATA is the sample."),
        BusKind::UsbPd => ("USB 功率协商。一条消息含 SOP、消息头、数据对象和 CRC-32。电压和电流已按规范步进换算。", "USB power negotiation. A message has SOP, a header, data objects, and CRC-32. Voltage and current are scaled to physical units."),
        BusKind::Scp => ("单线超级充电。首字节是命令，随后是寄存器地址或数据，末字节是 CRC-8。寄存器值已按该寄存器的单位换算。", "Single-wire charging. The first byte is the command, then a register or data, and the last byte is CRC-8. Register values use that register's unit."),
        BusKind::Ufcs => ("融合快充，承载在 UART 上。请求帧中的电压、电流已按 0.01 V 和 0.01 A 换算。", "Fused charging over UART. Requested voltage and current are scaled by 0.01 V and 0.01 A."),
        BusKind::Ddsss => ("Qi 的 ASK/FSK 包。能识别的包列出规格字段；识别不了的只保留原始字节。", "Qi ASK/FSK packet. Recognized packets list specification fields; others keep the raw bytes."),
        BusKind::Off => ("未选择协议。", "No protocol selected."),
    };
    if zh { zh_text } else { en_text }.to_string()
}

fn field_note(name: &str, zh: bool) -> String {
    let (zh_text, en_text) = if name.starts_with("PDO") || name.starts_with("APDO") {
        ("电源数据对象。电压和电流已按 USB PD 的步进换算，不是原始码。", "Power data object. Voltage and current use the USB PD step size, not the raw code.")
    } else if name.contains("CRC") {
        ("按协议多项式重算校验。一致表示这帧字节没有传错。", "Checksum recalculated with the protocol polynomial. A match means these bytes arrived intact.")
    } else if name == "原始字节" || name == "Raw" {
        ("线上字节，按时间顺序排列，不含起始位和停止位。", "Bytes on the wire, in time order, without start or stop bits.")
    } else if name == "相对时间" || name == "Time" {
        ("从这一路第一帧的起点算起。", "Measured from the start of the first frame on this lane.")
    } else if name == "时长" || name == "Duration" {
        ("这一帧起止时刻之差，也就是它在波形上的宽度。", "End minus start: how wide this frame is on the waveform.")
    } else if name == "时间轴" || name == "Timeline" {
        ("捕获时间轴上的绝对起止，用来和光标对照。", "Absolute start and end on the capture timeline, for comparison with the cursors.")
    } else if name == "完整性" || name == "Integrity" {
        ("解码器对校验、奇偶或帧格式的判断。", "The decoder's check of the checksum, parity, or frame shape.")
    } else if name == "数据" || name == "Data" || name == "数据字节" || name == "Data byte" || name == "9 位数据" || name == "9-bit data" {
        ("这一帧的数据。十进制便于读，十六进制便于对照规格。", "The frame's data. Decimal is easier to read; hex matches the specification.")
    } else if name == "字符" || name == "Character" {
        ("这个数据字节对应的可打印字符。", "The printable character for this data byte.")
    } else if name.contains("电压") || name.to_ascii_lowercase().contains("voltage") {
        ("已换算成伏特，不是寄存器里的原码。", "Scaled to volts, not the raw register code.")
    } else if name.contains("电流") || name.to_ascii_lowercase().contains("current") {
        ("已换算成安培，不是寄存器里的原码。", "Scaled to amperes, not the raw register code.")
    } else if name.contains("地址") || name.to_ascii_lowercase().contains("address") {
        ("总线上的器件地址或寄存器地址。", "A device address or register address on the bus.")
    } else if name.contains("ACK") || name.contains("NAK") {
        ("从机是否应答。ACK 表示收到，NAK 表示没有设备或拒绝。", "Whether the slave answered. ACK means accepted; NAK means no device or a refusal.")
    } else if name == "说明" || name == "Note" {
        ("解码器对这一帧的直接说明。", "The decoder's plain-language note for this frame.")
    } else if zh {
        ("协议字段。右侧是解码并换算后的值。", "Protocol field. The value is decoded and scaled.")
    } else {
        ("Protocol field. The value is decoded and scaled.", "Protocol field. The value is decoded and scaled.")
    };
    if zh { zh_text } else { en_text }.to_string()
}

fn remap_bus_channels(channels: &mut BusChannelMap, remap: &[Option<usize>]) {
    for slot in [&mut channels.uart_signal,&mut channels.i2c_scl,&mut channels.i2c_sda,
        &mut channels.spi_clk,&mut channels.spi_mosi,&mut channels.spi_miso,&mut channels.spi_cs,
        &mut channels.spi_io2,&mut channels.spi_io3,&mut channels.i2s_bclk,&mut channels.i2s_ws,
        &mut channels.i2s_data,&mut channels.ddsss_signal,&mut channels.charging_signal] {
        *slot=(*slot).and_then(|index|remap.get(index).copied().flatten());
    }
}

fn channels_ready(settings: &BusDecodeSettings) -> bool {
    match settings.kind {
        BusKind::Off => false,
        BusKind::Uart => settings.channels.uart_signal.is_some(),
        BusKind::I2c => settings.channels.i2c_scl.is_some() && settings.channels.i2c_sda.is_some(),
        BusKind::Spi => {
            let clk = settings.channels.spi_clk.is_some();
            let io0 = settings.channels.spi_mosi.is_some();
            match settings.spi.wire {
                SpiWire::TwoWire | SpiWire::FourWire => clk && io0,
                SpiWire::Dual => clk && io0 && settings.channels.spi_miso.is_some(),
                SpiWire::Quad => {
                    clk && io0 && settings.channels.spi_miso.is_some() && settings.channels.spi_io2.is_some() && settings.channels.spi_io3.is_some()
                }
            }
        }
        BusKind::I2s => settings.channels.i2s_bclk.is_some() && settings.channels.i2s_ws.is_some() && settings.channels.i2s_data.is_some(),
        BusKind::Ddsss => settings.channels.ddsss_signal.is_some(),
        BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs => settings.channels.charging_signal.is_some(),
    }
}

fn settings_for_decode(settings: &BusDecodeSettings, uart_text: &str, fop_text: &str, x1: Option<f64>, x2: Option<f64>) -> BusDecodeSettings {
    let mut settings = settings.clone();
    settings.uart.baud = uart_text.trim().parse::<f64>().ok().filter(|&baud| baud > 0.0).or(settings.uart.baud);
    settings.ddsss.fop_hz = fop_text.trim().parse::<f64>().ok().filter(|&fop| fop > 0.0).or(settings.ddsss.fop_hz);
    settings.time_gate = cursor_measure_time_gate(settings.kind, x1, x2);
    settings
}

fn single_signal_kind(kind: BusKind) -> bool {
    matches!(kind, BusKind::Uart | BusKind::Ddsss | BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs)
}

fn primary_signal(settings: &BusDecodeSettings) -> Option<usize> {
    match settings.kind {
        BusKind::Uart => settings.channels.uart_signal,
        BusKind::Ddsss => settings.channels.ddsss_signal,
        BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs => settings.channels.charging_signal,
        _ => None,
    }
}

fn assign_primary(settings: &mut BusDecodeSettings, index: usize) {
    match settings.kind {
        BusKind::Uart => settings.channels.uart_signal = Some(index),
        BusKind::Ddsss => settings.channels.ddsss_signal = Some(index),
        BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs => settings.channels.charging_signal = Some(index),
        _ => {}
    }
}

fn wave_label(waves: &[LoadedWave], index: Option<usize>) -> Option<String> {
    index.and_then(|index| waves.get(index).map(|wave| wave.label.clone()))
}

fn role_channel(waves: &[LoadedWave], index: Option<usize>, role: &str, zh: bool) -> String {
    match wave_label(waves, index) {
        Some(label) => format!("{role} {label}"),
        None => format!("{role} {}", if zh { "未选" } else { "unset" }),
    }
}

fn protocol_channel_text(settings: &BusDecodeSettings, waves: &[LoadedWave], zh: bool) -> String {
    let unset = if zh { "未选通道" } else { "No channel" };
    match settings.kind {
        BusKind::Off => if zh { "未选协议" } else { "No protocol" }.into(),
        BusKind::Uart => wave_label(waves, settings.channels.uart_signal).unwrap_or_else(|| unset.into()),
        BusKind::Ddsss => wave_label(waves, settings.channels.ddsss_signal).unwrap_or_else(|| unset.into()),
        BusKind::UsbPd | BusKind::Scp | BusKind::Ufcs => wave_label(waves, settings.channels.charging_signal).unwrap_or_else(|| unset.into()),
        BusKind::I2c => format!("{} + {}", role_channel(waves, settings.channels.i2c_scl, "SCL", zh), role_channel(waves, settings.channels.i2c_sda, "SDA", zh)),
        BusKind::I2s => format!(
            "{} + {} + {}",
            role_channel(waves, settings.channels.i2s_bclk, "BCLK", zh),
            role_channel(waves, settings.channels.i2s_ws, "WS", zh),
            role_channel(waves, settings.channels.i2s_data, "DATA", zh)
        ),
        BusKind::Spi => {
            let mut parts = vec![
                role_channel(waves, settings.channels.spi_clk, "CLK", zh),
                role_channel(waves, settings.channels.spi_mosi, if settings.spi.wire.is_packed() { "IO0" } else { "MOSI" }, zh),
            ];
            if settings.spi.wire != SpiWire::TwoWire {
                parts.push(role_channel(waves, settings.channels.spi_miso, if settings.spi.wire.is_packed() { "IO1" } else { "MISO" }, zh));
            }
            if settings.spi.wire == SpiWire::Quad {
                parts.push(role_channel(waves, settings.channels.spi_io2, "IO2", zh));
                parts.push(role_channel(waves, settings.channels.spi_io3, "IO3", zh));
            }
            if settings.channels.spi_cs.is_some() {
                parts.push(role_channel(waves, settings.channels.spi_cs, "CS", zh));
            }
            parts.join(" + ")
        }
    }
}

fn protocol_lane_chip(settings: &BusDecodeSettings, waves: &[LoadedWave], zh: bool) -> String {
    if settings.kind == BusKind::Off {
        return if zh { "未选协议".into() } else { "No protocol".into() };
    }
    format!("{} · {}", settings.kind.label(), protocol_channel_text(settings, waves, zh))
}

fn field_parts(line: &str, zh: bool) -> (String, String, bool) {
    let raw = line.starts_with("原始字节") || line.starts_with("Raw");
    if let Some((name, value)) = line.split_once("  ") {
        let name = if raw { if zh { "原始字节" } else { "Raw" } } else { name.trim() };
        return (name.to_string(), value.trim().to_string(), raw);
    }
    (if zh { "说明" } else { "Note" }.to_string(), line.trim().to_string(), false)
}

fn t(lang: Lang, zh: &str, en: &str) -> String {
    match lang {
        Lang::Zh => zh.to_string(),
        Lang::En => en.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn regular_and_reviewed_protocol_queries_use_same_byte_filter_and_payload_flag() {
        use super::*;
        use wiparse_core::bus_decode::BusFrame;
        let result=BusDecodeResult {frames:vec![BusFrame{summary:"frame".into(),bytes:vec![0xaa,0xbb],..Default::default()},
            BusFrame{summary:"long".into(),bytes:vec![0xcc;129],..Default::default()}],..Default::default()};
        let snapshot=ReviewedProtocolSnapshot{id:uuid::Uuid::new_v4(),kind:BusKind::Scp,result:result.clone(),configuration:String::new(),source_binding:String::new(),generation:1,lane:0};
        let mut panel=WaveformAnalysisPanel::new(&AppConfig::default());
        panel.bus_settings.kind=BusKind::Scp;panel.bus_result=Some(result);panel.bus_decode_dirty=false;
        for query in ["aa bb","cc"] {
            let params=serde_json::json!({"contains":query,"limit":20});
            let normal=panel.agent_frames(&params);let reviewed=snapshot.frames(&params);
            assert_eq!(normal["data"]["total_matches"],reviewed["data"]["total_matches"]);
            assert_eq!(normal["data"]["frames"][0]["frame_payload_complete"],reviewed["data"]["frames"][0]["frame_payload_complete"]);
        }
    }

    #[test]
    fn reviewed_protocol_pages_exclude_ping_and_disclose_partial_results() {
        use super::*;
        use wiparse_core::bus_decode::BusFrame;
        let snapshot=ReviewedProtocolSnapshot {
            id:uuid::Uuid::new_v4(),kind:BusKind::Scp,
            result:BusDecodeResult {frames:vec![
                BusFrame {summary:"PING".into(),..Default::default()},
                BusFrame {summary:"frame one".into(),bytes:vec![0xaa],..Default::default()},
                BusFrame {summary:"frame two".into(),bytes:vec![0xbb;129],..Default::default()},
            ],truncated:true,..Default::default()},
            configuration:String::new(),source_binding:String::new(),generation:1,lane:0,
        };
        let first=snapshot.frames(&serde_json::json!({"limit":1}));
        assert_eq!(first["data"]["total_matches"],2);
        assert_eq!(first["data"]["next_offset"],1);
        assert_eq!(first["data"]["partial"],true);
        assert!(snapshot.matches_receipt(&first));
        let second=snapshot.frames(&serde_json::json!({"offset":1,"limit":1}));
        assert_eq!(second["data"]["frames"][0]["frame_payload_complete"],false);
        assert_eq!(second["data"]["decoder_truncated"],true);
        assert_eq!(second["data"]["snapshot_id"],first["data"]["snapshot_id"]);
        let filtered=snapshot.frames(&serde_json::json!({"contains":"aa"}));
        assert_eq!(filtered["data"]["total_matches"],1);
        assert_eq!(filtered["data"]["partial"],true);
    }
    #[test]
    fn reviewed_protocol_ignores_unrelated_shared_changes_but_expires_on_cursor_change() {
        use super::*;
        let mut panel=WaveformAnalysisPanel::new(&AppConfig::default());
        panel.bus_settings.kind=BusKind::Uart;
        panel.bus_result=Some(BusDecodeResult::default());
        panel.bus_decode_dirty=false;
        let snapshot=panel.capture_review_protocol().unwrap();
        panel.source_lease.mutate_always(||());
        assert!(snapshot.is_current());
        panel.api_cursors(&serde_json::json!({"x1":1.0}));
        assert!(!snapshot.is_current());
    }
    #[test]
    fn reviewed_wave_snapshot_is_immutable_and_expires_when_channels_change() {
        use super::*;
        let mut panel=WaveformAnalysisPanel::new(&AppConfig::default());
        let trace=WaveformTrace{channel:"CH1".into(),x:WaveformTrace::wave_axis(vec![0.,1.,2.]),y:WaveformTrace::wave_axis(vec![0.,1.,0.]),x_unit:"s".into(),y_unit:"V".into()};
        let digest=wiparse_core::engineering_wave::trace_digest(&trace);
        let measures=WaveformMeasurements {count:3,dt:1.,min:0.,max:1.,pp:1.,mean:1./3.,rms:0.5,freq_hz:None,period:None};
        let draft=LoadedChannelDraft{trace_sha256:digest,trace,measures,overview:Arc::new(Vec::new()),x_min:0.,x_max:2.,y_min:0.,y_max:1.,label:"fixture".into(),x_monotonic:true};
        panel.apply_preview_channels(Path::new("private-file"),vec![draft],3,Lang::Zh);
        let captured=panel.capture_review_wave().unwrap();
        assert!(captured.is_current());
        assert!(!captured.value().manifest().to_string().contains("private-file"));
        let channel=&captured.value().channels[0];
        let receipt=serde_json::json!({"ok":true,"data":{"trace_id":format!("trace-{}",channel.instance),"source_window":{"trace_sha256":channel.digest,"first_sample":0,"last_sample":2},"sample_count":3,"snapshot_total_samples":3}});
        assert!(captured.value().matches_receipt(&serde_json::json!({"channel":0}),&receipt));
        let mut wrong=receipt.clone();wrong["data"]["source_window"]["trace_sha256"]=serde_json::json!("other");
        assert!(!captured.value().matches_receipt(&serde_json::json!({"channel":0}),&wrong));
        panel.remove_wave_mask(&[true]);
        assert!(!captured.is_current());
        assert_eq!(captured.value().channels[0].trace.y.len(),3);
    }
    #[test]
    fn waveform_browser_opens_deep_csv_by_clicking_each_row() {
        use super::*;
        use crate::sidebar_file_tree::view::Kind;
        type Hit = (egui::Rect, bool, bool, f32, String);
        let tmp = tempfile::tempdir().unwrap();
        let mut path = tmp.path().to_owned();
        let mut targets = Vec::new();
        for name in ["项目", "批次", "台架", "第四层", "第五层", "第六层", "CH1"] {
            path.push(name);
            targets.push(path.clone());
        }
        std::fs::create_dir_all(&path).unwrap();
        path.push("capture.csv");
        targets.push(path.clone());
        std::fs::write(&path, "Time(s),CH1(V)\n0,0\n0.001,1\n0.002,2\n").unwrap();
        let mut cfg = AppConfig::default();
        cfg.apps.instruments.waveform_browser_dir = tmp.path().to_string_lossy().into_owned();
        let mut panel = WaveformAnalysisPanel::new(&cfg);
        let ctx = egui::Context::default();
        let theme = crate::theme::apply_theme(&ctx, false);
        let frame = |panel: &mut WaveformAnalysisPanel, events| {
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(310.,540.))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| panel.browser_panel(ui, Lang::En, &theme));
            });
            panel.poll_pending_loads(Lang::En);
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        for target in targets {
            let rect = loop {
                frame(&mut panel, vec![]);
                if let Some(hit) = ctx.data(|d| d.get_temp::<Hit>(egui::Id::new(("tree-hit",Kind::Waveform,&target)))) {
                    break hit.0;
                }
                assert!(std::time::Instant::now() < deadline, "missing {target:?}");
                std::thread::sleep(std::time::Duration::from_millis(3));
            };
            let pos = egui::pos2(rect.right() - 7., rect.center().y);
            let button = |pressed| egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default()
            };
            frame(&mut panel, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(&mut panel, vec![button(false)]);
        }
        while panel.pending_load.is_some() {
            assert!(std::time::Instant::now() < deadline);
            frame(&mut panel, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        assert_eq!(panel.waves.len(), 1, "{}", panel.status);
        assert!(same_wave_path(&panel.waves[0].path, &path));
        assert_eq!(panel.waves[0].trace.y.len(), 3);
        println!("clicked 7 folders and loaded capture.csv with 3 samples");
    }

    #[test]
    fn disconnected_wave_loader_clears_pending_without_claiming_complete() {
        use super::*;
        let mut panel=WaveformAnalysisPanel::new(&AppConfig::default());
        let (tx,rx)=unbounded();drop(tx);
        panel.pending_load=Some(PendingWaveLoad{path:PathBuf::from("trace.isf"),rx,wave_range:None,wave_ids:Vec::new()});
        let (_,permit)=panel.source_lease.snapshot(||()).unwrap();
        panel.poll_pending_loads(Lang::Zh);
        assert!(panel.pending_load.is_none());
        assert!(panel.status.contains("未完成"));
        assert!(permit.commit_prepared(||()).is_none());
    }
    #[test]
    fn removed_channels_are_remapped_or_cleared() {
        use super::*;
        let mut channels=BusChannelMap::default();
        channels.uart_signal=Some(0); channels.i2c_scl=Some(1); channels.i2c_sda=Some(2); channels.spi_clk=Some(9);
        remap_bus_channels(&mut channels,&[None,Some(0),Some(1)]);
        assert_eq!(channels.uart_signal,None);
        assert_eq!(channels.i2c_scl,Some(0));
        assert_eq!(channels.i2c_sda,Some(1));
        assert_eq!(channels.spi_clk,None);
    }
    #[test]
    fn changed_decode_input_discards_inflight_results() {
        use super::*;
        let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
        panel.bus_result = Some(BusDecodeResult { info:"prior".into(), ..Default::default() });
        panel.bus_decode_gen = 7;
        panel.bus_decode_dirty = true;
        let (tx,rx) = unbounded();
        panel.pending_bus_decode = Some(PendingBusDecode { rx });
        tx.send((7, vec![(panel.bus_lanes[0].id,BusDecodeResult { info:"obsolete".into(), ..Default::default() })])).unwrap();
        panel.poll_pending_bus_decode();
        assert!(panel.pending_bus_decode.is_none());
        assert!(panel.bus_decode_dirty);
        assert_eq!(panel.bus_result.as_ref().unwrap().info,"prior");
        assert_eq!(panel.agent_frames(&serde_json::json!({}))["ok"],false);
    }
    #[test]
    fn clearing_time_cursor_requests_protocol_redecode() {
        use super::*;
        let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
        panel.bus_settings.kind = BusKind::Uart;
        panel.x1=Some(1.0); panel.x2=Some(2.0);
        panel.bus_decode_dirty=false;
        panel.clear_active_cursors();
        assert!(panel.bus_decode_dirty);
        panel.bus_decode_dirty=false;
        panel.api_cursors(&serde_json::json!({"x1":1.0}));
        assert!(panel.bus_decode_dirty);
    }
    #[test]
    fn stale_final_measurement_does_not_overwrite_replaced_channel() {
        use super::*;
        let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
        let measures = WaveformMeasurements { count:2, dt:1.0, min:0.0, max:1.0, pp:1.0, mean:0.5, rms:0.5, freq_hz:None, period:None };
        let trace = WaveformTrace { channel:"CH1".into(), x:WaveformTrace::wave_axis(vec![0.0, 1.0]), y:WaveformTrace::wave_axis(vec![0.0, 1.0]), x_unit:"s".into(), y_unit:"V".into() };
        let draft = LoadedChannelDraft { trace_sha256:"fixture".into(), trace, measures:measures.clone(), overview:Arc::new(Vec::new()), x_min:0.0, x_max:1.0, y_min:0.0, y_max:1.0, label:"fixture".into(), x_monotonic:true };
        panel.apply_preview_channels(Path::new("fixture"), vec![draft], 2, Lang::Zh);
        panel.bus_settings.kind=BusKind::Uart;panel.x1=Some(0.0);panel.x2=Some(1.0);panel.bus_decode_dirty=false;
        panel.activate_wave(0);assert!(panel.bus_decode_dirty);assert!(panel.x1.is_none());
        panel.bus_decode_dirty=false;
        let window=TraceWindow{trace_sha256:"fixture".into(),channel:"CH1".into(),first_sample:0,last_sample:1};
        assert!(panel.show_trace_window(&window));assert!(panel.bus_decode_dirty);
        assert!(!panel.apply_final_measures((0,1), vec![measures.clone()], vec![], None));
        assert!(panel.waves[0].measures_pending);
        let wrong_id = uuid::Uuid::new_v4();
        assert!(!panel.apply_final_measures((0,1), vec![measures], vec![(0.0,1.0,0.0,1.0)], Some(&[wrong_id])));
        assert!(panel.waves[0].measures_pending);
    }
    #[test]
    fn cursor_change_invalidates_guarded_source_snapshot() {
        use super::*;
        use wiparse_core::ai::{AiConfig, AiRequest, AiService};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
        let (request, permit) = panel.source_lease.snapshot(|| AiRequest { purpose:"fixture".into(), text:"fixture".into() }).unwrap();
        let service = AiService::new(AiConfig { enabled:true, base_url:format!("http://{}",listener.local_addr().unwrap()), model:"fixture".into(), ..Default::default() });
        let task = service.submit_conversation_reviewed_guarded(request, vec![], permit).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while task.outbound_preview().is_none() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.api_cursors(&serde_json::json!({"x1":0.5}));
        assert!(task.approve_outbound());
        assert!(matches!(task.result.recv_timeout(std::time::Duration::from_secs(3)).unwrap(), Err(wiparse_core::ai::AiError::Config(_))));
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }
    use super::*;

    #[test]
    fn tick_labels_retain_prefix_sign_and_small_signals() {
        assert_eq!(format_axis_tick(0.5, "V", 5.), "500 mV");
        assert_eq!(format_axis_tick(0.5, "mV", 5.), "500 µV");
        assert_eq!(format_axis_tick(1500., "mV", 5000.), "1.5 V");
        assert_eq!(format_eng(0.5, "ms"), "500.0000 µs");
        assert_eq!(format_axis_tick(-0.025, "V", 5.), "-25 mV");
        assert_eq!(format_axis_tick(1.2e-9, "A", 1e-7), "1.2 nA");
        assert_eq!(format_axis_tick(-2e-16, "V", 5.), "0 V");
        assert_ne!(format_axis_tick(-2e-16, "V", 1e-14), "0 V");
    }

    #[test]
    fn compact_waveform_layout_fills_bottom_and_reserves_only_rendered_toolbar_rows() {
        let dir=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/serial-local-log-ui");std::fs::create_dir_all(&dir).unwrap();let path=dir.join("layout-wave.csv");
        let mut csv=String::from("Time(s),CH1(V)\n");for i in 0..1000{csv.push_str(&format!("{},{}\n",i as f64*1e-6,if i%50<24{5.0}else{0.0}));}std::fs::write(&path,csv).unwrap();
        for (width,height) in [(640.,360.),(1100.,720.),(1600.,1000.)] {for lang in [Lang::Zh,Lang::En]{
            let ctx=egui::Context::default();crate::fonts::install_cjk_fonts(&ctx);let tokens=ui_theme::apply_theme(&ctx,false);let mut panel=WaveformAnalysisPanel::new(&AppConfig::default());panel.open_path(&path,lang).unwrap();let mut output=egui::FullOutput::default();
            for _ in 0..3{output=ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,height))),..Default::default()},|ctx|{egui::CentralPanel::default().frame(Frame::NONE.inner_margin(Margin::same(2))).show(ctx,|ui|panel.ui(ui,lang,&tokens));});}
            let rect=ctx.data(|data|data.get_temp::<egui::Rect>(egui::Id::new("wave-layout-plot-rect"))).unwrap();assert!(rect.width()>80.&&rect.height()>50.,"plot collapsed at {width}: {rect:?}");let region=ctx.data(|data|data.get_temp::<egui::Rect>(egui::Id::new("wave-layout-region"))).unwrap();assert!((region.bottom()-(height-2.)).abs()<1.1,"plot leaves bottom space: {region:?}");assert!(rect.bottom()>=region.bottom()-40.&&rect.bottom()<=region.bottom(),"excessive axis footer: {rect:?}");
            if width>=1100.{assert!(region.width()>width*0.58&&rect.width()>width*0.50,"waveform does not dominate width: {rect:?}");}
            let strip=ctx.data(|data|data.get_temp::<egui::Rect>(egui::Id::new("wave-channel-strip"))).unwrap();
            assert!(strip.bottom()<=rect.top() && rect.top()-strip.bottom()<12., "channel row gap/overlap at {width}: {strip:?} {rect:?}");
            assert!(output.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(text) if text.galley.text()==(if width<684. {t(lang,"更多","More")} else {t(lang,"适应","Fit")}) && text.pos.y < strip.top())));
            if width>=1100.&&lang==Lang::Zh{output.textures_delta.set.retain(|(id,_)|*id!=egui::TextureId::Managed(0));output.textures_delta.set.push((egui::TextureId::Managed(0),egui::epaint::ImageDelta::full(ctx.fonts(|fonts|fonts.image()),egui::TextureOptions::LINEAR)));crate::ui_audit::export_frame(&ctx,output,&dir,&format!("wave-compact-{}",width as u32),egui::vec2(width,height));}
        }}
    }

    #[test]
    fn default_voltage_fit_floor_is_unit_aware_and_keeps_large_signals(){
        let (lo,hi)=auto_y_bounds(12.0001,12.0003,default_voltage_span("V",1.));assert!((hi-lo-5.).abs()<1e-10);assert!(((hi+lo)*0.5-12.0002).abs()<1e-10);
        let (lo,hi)=auto_y_bounds(-10.,10.,default_voltage_span("V",1.));assert!(lo < -10. && hi > 10.);
        assert_eq!(default_voltage_span("mV",1.),5000.);assert_eq!(default_voltage_span("A",1.),0.);
        let (lo,hi)=auto_y_bounds(1.,1.,default_voltage_span("V",1.));assert!(lo.is_finite()&&hi.is_finite()&&hi-lo>=5.);
        // Viewport clamping keeps manual 1 mV/div possible after the default fit.
        let mut panel=WaveformAnalysisPanel::new(&AppConfig::default());panel.cached_extent=Some((0.,1.,-1.,1.));
        let manual=panel.clamp_view_bounds(PlotBounds::from_min_max([0.,-0.005],[1.,0.005]));assert!((manual.height()-0.01).abs()<1e-12);
    }

    #[test]
    fn ctrl_wheel_zoom_never_passes_collapsed_bounds_to_plot() {
        let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
        panel.cached_extent = Some((0.0, 1.0, -1.0, 1.0));
        let mut bounds = PlotBounds::from_min_max([0.0005, -1.0], [0.0007, 1.0]);
        for _ in 0..1000 {
            let anchor = 0.00059699;
            if let Some(next) = zoom_x_around(bounds, 1.2, anchor) {
                bounds = panel.clamp_view_bounds(next);
            }
            assert!(bounds.is_valid(), "{bounds:?}");
            assert!(bounds.max()[0] - bounds.min()[0] >= 1.0 / VIEW_MAX_ZOOM_X);
        }
        assert!(zoom_x_around(bounds, f64::NAN, 0.0).is_none());
        assert!(zoom_x_around(bounds, 0.0, 0.0).is_none());
    }

    #[test]
    fn decode_overlay_sampling_bounds_large_repaints_and_keeps_selection() {
        let marks: Vec<(f64, f64)> = (0..100_000)
            .map(|i| (i as f64, i as f64 + 0.5))
            .collect();
        let visible = sampled_visible_indices(&marks, Some((20_000.0, 80_000.0)), 512, Some(79_999), |m| *m);
        assert!(visible.len() <= 513);
        assert!(visible.contains(&79_999));
        assert!(visible.iter().all(|&i| i >= 20_000 && i <= 80_000));
        let narrow = sampled_visible_indices(&marks, Some((42.0, 45.0)), 512, None, |m| *m);
        assert_eq!(narrow, vec![42, 43, 44, 45]);
    }

    #[test]
    fn ddsss_bit_colors_are_unique() {
        let kinds = [
            "St", "b0", "b1", "b2", "b3", "b4", "b5", "b6", "b7", "P", "Sp",
        ];
        let cols: Vec<Color32> = kinds.iter().map(|k| ddsss_bit_color(k)).collect();
        for i in 0..cols.len() {
            for j in 0..i {
                assert_ne!(
                    cols[i], cols[j],
                    "{} vs {}",
                    kinds[i], kinds[j]
                );
            }
        }
        assert_eq!(
            ddsss_chip_color(Some("b0"), Some(true)),
            ddsss_bit_color("b0")
        );
        assert_ne!(
            ddsss_chip_color(Some("b0"), Some(false)),
            ddsss_chip_color(Some("b1"), Some(false))
        );
    }

    #[test]
    fn channel_ground_stays_at_offset_when_scale_changes() {
        let y_offset = 1.25;
        for scale in [0.25_f64, 1.0, 4.0, 16.0] {
            let gnd = 0.0 * scale + y_offset;
            assert!((gnd - y_offset).abs() < 1e-15);
        }
        // Amplitude midpoint is not ground and walks when scale changes.
        let y_min = 0.2;
        let y_max = 1.0;
        let mid_1 = 0.5 * (y_min + y_max) * 1.0 + y_offset;
        let mid_4 = 0.5 * (y_min + y_max) * 4.0 + y_offset;
        assert!((mid_1 - y_offset).abs() > 0.1);
        assert!((mid_4 - mid_1).abs() > 0.5);
    }

    #[test]
    fn gnd_screen_y_matches_plot_zero_inside_view() {
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(28.0, 100.0));
        let y_lo = -2.0;
        let y_span = 4.0;
        let (hy, on) = channel_gnd_screen_y(0.0, y_lo, y_span, rect);
        assert!(on);
        assert!((hy - 50.0).abs() < 0.01);
        let (hy_pos, on_pos) = channel_gnd_screen_y(1.0, y_lo, y_span, rect);
        assert!(on_pos);
        assert!((hy_pos - 25.0).abs() < 0.01);
    }

    #[test]
    fn gnd_screen_y_pins_to_edge_when_off_view() {
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(28.0, 100.0));
        let (hy, on) = channel_gnd_screen_y(10.0, -1.0, 2.0, rect);
        assert!(!on);
        assert!((hy - 7.0).abs() < 0.01);
        let (hy2, on2) = channel_gnd_screen_y(-10.0, -1.0, 2.0, rect);
        assert!(!on2);
        assert!((hy2 - 93.0).abs() < 0.01);
    }

    #[test]
    fn y_cursor_zero_matches_channel_ground() {
        let y_offset = 3.5;
        let y_scale = 2.0;
        assert!((plot_y_to_native(y_offset, y_scale, y_offset)).abs() < 1e-12);
        assert!((plot_y_to_native(y_offset + 4.0, y_scale, y_offset) - 2.0).abs() < 1e-12);
        assert!((plot_y_to_native(y_offset - 1.0, y_scale, y_offset) + 0.5).abs() < 1e-12);
    }

    #[test]
    fn cursor_measure_does_not_gate_ddsss() {
        assert_eq!(
            cursor_measure_time_gate(BusKind::Ddsss, Some(1e-3), Some(2e-3)),
            None
        );
        assert_eq!(
            cursor_measure_time_gate(BusKind::Uart, Some(1e-3), Some(2e-3)),
            Some((1e-3, 2e-3))
        );
        assert_eq!(
            cursor_measure_time_gate(BusKind::Uart, Some(1e-3), None),
            None
        );
    }

    #[test]
    fn y_readout_uses_hovered_channel_map_not_plot_axis() {
        let maps = vec![
            ("CH1".into(), 1.0, 0.0, "V".into()),
            ("CH2".into(), 1.0, 5.0, "V".into()),
        ];
        let (y_ch2, unit) = native_y_for_series(5.0, "CH2", &maps, Some(0));
        assert_eq!(unit, "V");
        assert!(
            y_ch2.abs() < 1e-12,
            "CH2 GND at plot Y=5 must read 0, got {y_ch2}"
        );
        let (y_ch1, _) = native_y_for_series(5.0, "CH1", &maps, Some(0));
        assert!((y_ch1 - 5.0).abs() < 1e-12);
        let (y_pref, _) = native_y_for_series(5.0, "", &maps, Some(1));
        assert!(y_pref.abs() < 1e-12, "preferred CH2 GND must read 0");
    }

    #[test]
    fn settings_for_decode_prefers_typed_baud() {
        let mut settings = BusDecodeSettings::default();
        settings.kind = BusKind::Uart;
        settings.uart.baud = Some(9600.0);
        let typed = settings_for_decode(&settings, "115200", "", None, None);
        assert_eq!(typed.uart.baud, Some(115200.0));
        let kept = settings_for_decode(&settings, "nope", "", None, None);
        assert_eq!(kept.uart.baud, Some(9600.0));
    }

    #[test]
    fn report_includes_each_configured_lane() {
        let mut panel = WaveformAnalysisPanel::new(&AppConfig::default());
        panel.bus_settings.kind = BusKind::Uart;
        panel.bus_settings.channels.uart_signal = Some(0);
        panel.commit_active_lane();
        panel.add_protocol_lane();
        panel.bus_settings.kind = BusKind::Scp;
        panel.bus_settings.channels.charging_signal = Some(1);
        panel.commit_active_lane();
        let lanes = panel.protocol_report_lanes(true);
        assert_eq!(lanes.len(), 2);
        assert!(lanes[0].title.starts_with("UART"));
        assert!(lanes[1].title.starts_with("SCP"));
        assert!(lanes[1].on_plot);
        assert!(!lanes[0].on_plot);
        assert!(channels_ready(&panel.bus_lanes[0].settings));
        assert!(channels_ready(&panel.bus_lanes[1].settings));
    }

    #[test]
    fn decimate_series_keeps_the_peak() {
        let x: Vec<f64> = (0..100).map(|index| index as f64 * 1e-6).collect();
        let y: Vec<f64> = (0..100).map(|index| if index == 40 { 5.0 } else { 0.0 }).collect();
        let columns = decimate_series(&x, &y, 10);
        assert!(columns.len() <= 10);
        assert!(columns.iter().any(|column| column[3] >= 5.0));
    }

    #[test]
    fn detail_columns_keep_a_narrow_pulse() {
        let n = 20_000;
        let x: Vec<f64> = (0..n).map(|index| index as f64 * 1e-6).collect();
        let y: Vec<f64> = (0..n).map(|index| if (8_000..8_040).contains(&index) { 3.3 } else { 0.0 }).collect();
        let detail = detail_columns(&x, &y, &[(0.0079, 0.0081)], 4_000);
        assert!(detail.len() < n / 2, "{}", detail.len());
        assert!(detail.iter().any(|column| column[3] >= 3.3));
        assert!(detail.iter().all(|column| column[1] < 0.009 && column[0] > 0.007));
    }

    #[test]
    fn detail_columns_keep_frame_edges_when_frames_span_the_record() {
        let n = 50_000;
        let x: Vec<f64> = (0..n).map(|index| index as f64 * 1e-8).collect();
        let y = vec![0.0; n];
        let detail = detail_columns(&x, &y, &[(0.0, 0.0004)], 4_000);
        assert!(detail.len() >= 1_000, "{}", detail.len());
        assert!(detail.iter().all(|column| column[0] >= 0.0 && column[1] <= 0.00041), "{detail:?}");
        let width = detail[0][1] - detail[0][0];
        assert!(width < 2e-7, "{width}");
    }

    #[test]
    fn protocol_notes_explain_the_frame() {
        assert!(protocol_brief(BusKind::Uart, true).contains("字符"));
        assert!(protocol_brief(BusKind::UsbPd, true).contains("CRC-32"));
        assert!(field_note("CRC-8", true).contains("校验"));
        assert!(field_note("请求电压", true).contains("伏特"));
        assert!(field_note("原始字节", true).contains("起始位"));
    }
}

impl WaveformAnalysisPanel {
 pub(crate) fn capture_review_protocol(&self)->Option<wiparse_core::ai::ReviewedSource<Arc<ReviewedProtocolSnapshot>>> {
    if self.pending_load.is_some() || self.pending_bus_decode.is_some() || self.bus_decode_dirty || self.bus_settings.kind==BusKind::Off {return None;}
    let result=self.bus_result.as_ref()?;
    wiparse_core::ai::ReviewedSource::capture(&self.protocol_review_lease,||Arc::new(ReviewedProtocolSnapshot {
        id:uuid::Uuid::new_v4(),kind:self.bus_settings.kind,result:result.clone(),
        configuration:format!("{:?}",settings_for_decode(&self.bus_settings,&self.uart_baud_text,&self.ddsss_fop_text,self.x1,self.x2)),
        source_binding:self.agent_identity(),generation:self.bus_decode_gen,lane:self.active_bus_lane}))
 }
 pub(crate) fn capture_review_wave(&self)->Option<wiparse_core::ai::ReviewedSource<Arc<ReviewedWaveSnapshot>>> {
    if self.pending_load.is_some() || self.waves.is_empty() || self.waves.len()>16 {return None;}
    wiparse_core::ai::ReviewedSource::capture(&self.sample_review_lease,|| {
        let channels=self.waves.iter().map(|wave|ReviewedWaveChannel {instance:wave.load_instance,digest:wave.trace_sha256.clone(),trace:wave.trace.clone()}).collect();
        Arc::new(ReviewedWaveSnapshot{channels})
    }).filter(|snapshot|snapshot.value().channels.iter().all(|channel|
        !channel.trace.x.is_empty() && channel.trace.x.len()==channel.trace.y.len()
            && channel.digest.len()==64 && channel.digest.bytes().all(|byte|byte.is_ascii_hexdigit())))
 }
 fn show_trace_window(&mut self, window:&TraceWindow)->bool {
    let Some((index,wave))=self.waves.iter().enumerate().find(|(_,w)|w.trace_sha256==window.trace_sha256 && w.trace.channel==window.channel) else {return false};
    if window.first_sample>window.last_sample {return false;}
    let (Some(&a),Some(&b))=(wave.trace.x.get(window.first_sample),wave.trace.x.get(window.last_sample)) else {return false};
    if !a.is_finite() || !b.is_finite() || b<a {return false;}
    let pad=((b-a)*0.05).max(a.abs().max(b.abs())*f64::EPSILON*4.).max(1e-12);
    let redecode=self.x_cursors_should_redecode();
    wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(&self.source_lease.clone(),&self.protocol_review_lease.clone(),|| { self.selected=Some(index);self.waves[index].hidden=false;self.x1=Some(a);self.x2=Some(b);if redecode {self.bus_decode_dirty=true;} });
    self.gated_measure_cache=None;
    let Some(ext)=self.document_extent().or_else(||self.data_extent()) else {return false};
    self.fit_request=false;
    self.pending_bounds=Some(PlotBounds::from_min_max([a-pad,ext.min()[1]],[b+pad,ext.max()[1]]));
    self.last_x_range=Some((a-pad,b+pad));
    self.status=format!("{} · #{} – #{} · SHA-256 ✓",window.channel,window.first_sample,window.last_sample);
    true
 }
 pub(crate) fn open_report_window(&mut self,path:&Path,lang:Lang) {
    use std::io::Read;
    let parsed=(||{
        let file=std::fs::File::open(path).ok()?;
        if file.metadata().ok()?.len()>8192{return None;}
        let window:TraceWindow=serde_json::from_reader(file.take(8193)).ok()?;
        (window.trace_sha256.len()==64 && window.trace_sha256.bytes().all(|c|c.is_ascii_hexdigit()) && window.first_sample<=window.last_sample).then_some(window)
    })();
    let Some(window)=parsed else {self.status="无效的波形定位记录".into();return};
    if self.show_trace_window(&window){return;}
    if self.pending_load.is_some(){self.status="请在波形载入完成后重新打开定位链接".into();return;}
    if let Some(source)=rfd::FileDialog::new().set_title("选择原始波形以核对采样摘要").pick_file(){
        self.report_window=Some(window);self.start_load_path(source,lang);
    }
 }
 pub(crate) fn agent_identity(&self)->String{format!("{:?}:{}:{}:{:?}",self.waves.iter().map(|w|(w.load_instance,&w.trace_sha256,w.trace.y.len())).collect::<Vec<_>>(),self.active_bus_lane,self.bus_decode_gen,settings_for_decode(&self.bus_settings,&self.uart_baud_text,&self.ddsss_fop_text,self.x1,self.x2))}
 pub(crate) fn agent_has_waveform(&self)->bool{!self.waves.is_empty()}
 pub(crate) fn agent_provenance(&self)->serde_json::Value{serde_json::json!({"clock_domain":"capture_local","external_alignment_verified":false,"generation":self.bus_decode_gen,"lane":self.active_bus_lane,"configuration":format!("{:?}",settings_for_decode(&self.bus_settings,&self.uart_baud_text,&self.ddsss_fop_text,self.x1,self.x2)),"source_binding":self.agent_identity(),"pending":self.pending_bus_decode.is_some()||self.bus_decode_dirty})}
 pub(crate) fn agent_tick(&mut self,lang:Lang){self.poll_pending_loads(lang);self.poll_pending_viewport();self.poll_pending_bus_decode();if self.bus_decode_dirty&&self.schedule_bus_decode(){self.bus_decode_dirty=false;}}
 pub(crate) fn agent_measure(&self,params:&serde_json::Value,ctx:&egui::Context,cancel:Arc<std::sync::atomic::AtomicBool>)->crate::ai::agent::HostReply{
  let Some(wave)=params["channel"].as_u64().and_then(|i|self.waves.get(i as usize))else{return crate::ai::agent::HostReply::value(crate::ai::agent::failure("波形通道不存在"))};let digest=wave.trace_sha256.clone();let trace_id=format!("trace-{}",wave.load_instance);let trace=wave.trace.clone();let index=params["channel"].clone();
  let params=params.clone();let other=params["other_channel"].as_u64().and_then(|i|self.waves.get(i as usize)).map(|w|(w.trace.clone(),w.trace_sha256.clone(),format!("trace-{}",w.load_instance)));let provenance=self.agent_provenance();
  crate::ai::agent::spawn_work(ctx,move||{match wiparse_core::engineering_wave::analyze(&trace,other.as_ref().map(|value|&value.0),&params,&cancel){Ok(mut data)=>{data["source_window"]=serde_json::json!({"trace_sha256":digest,"channel":trace.channel,"first_sample":data["first_sample_index"],"last_sample":data["last_sample_index"]});data["channel_index"]=index;data["channel"]=serde_json::json!(trace.channel);data["trace_id"]=serde_json::json!(trace_id);if let Some((other,digest,id))=other{data["other_source_window"]=serde_json::json!({"trace_sha256":digest,"trace_id":id,"channel":other.channel,"first_sample":data["first_sample_index"],"last_sample":data["last_sample_index"],"total_samples":other.y.len()});data["alignment_scope"]=serde_json::json!("sample coordinates checked in requested window; external clock synchronization and probe deskew are not verified");}data["provenance"]=provenance;serde_json::json!({"ok":true,"data":data})},Err(e)=>crate::ai::agent::failure(e)}
  })
 }
 pub(crate) fn agent_frames(&self,params:&serde_json::Value)->serde_json::Value{
  if self.pending_bus_decode.is_some()||self.bus_decode_dirty{return serde_json::json!({"ok":false,"error":"协议解析正在更新，请等待完成"});}
  let Some(result)=&self.bus_result else{return serde_json::json!({"ok":false,"error":"当前没有协议解析结果，请先配置协议或调用wave.decode"})};
  let query=params["contains"].as_str().unwrap_or("").to_lowercase();let errors=params["errors_only"].as_bool().unwrap_or(false);let offset=params["offset"].as_u64().unwrap_or(0) as usize;let limit=params["limit"].as_u64().unwrap_or(10).clamp(1,20) as usize;
  let signal=self.bus_overlay_channel().and_then(|i|self.waves.get(i)).filter(|w|w.x_monotonic);
  let window=|start:f64,end:f64|signal.and_then(|w|{
      let axis=&w.trace.x;
      let first=axis.partition_point(|t|*t<start);
      let after=axis.partition_point(|t|*t<=end);
      (first<after).then(||serde_json::json!({"trace_sha256":w.trace_sha256,"channel":w.trace.channel,"first_sample":first,"last_sample":after-1}))
  });
  let rows:Vec<_>=result.frames.iter().enumerate().filter(|(_,f)|protocol_view::is_data_frame(self.bus_settings.kind,f)&&(!errors||f.has_error())&&protocol_view::matches_query(f,&query)).collect();
  serde_json::json!({"ok":true,"data":{"protocol":self.bus_settings.kind.label(),"provenance":self.agent_provenance(),"protocol_statistics":{"all_data_frames":result.frames.iter().filter(|f|protocol_view::is_data_frame(self.bus_settings.kind,f)).count(),"integrity_error_frames":result.frames.iter().filter(|f|protocol_view::is_data_frame(self.bus_settings.kind,f)&&f.has_error()).count(),"ping_frames_excluded":self.bus_settings.kind==BusKind::Scp},"total_matches":rows.len(),"partial":offset>0 || offset.saturating_add(limit)<rows.len() || result.truncated || result.error.is_some() || errors || !query.is_empty(),"page_offset":offset,"page_filter":{"contains":query,"errors_only":errors},"decoder_truncated":result.truncated,"decoder_error":result.error,"next_offset":if offset.saturating_add(limit)<rows.len(){Some(offset.saturating_add(limit))}else{None},"frames":rows.iter().skip(offset).take(limit).map(|(i,f)|serde_json::json!({"index":i,"source_window":window(f.t_start,f.t_end),"start_s":f.t_start,"end_s":f.t_end,"summary":f.summary,"integrity":integrity_text(f.error,true),"bytes":f.bytes.iter().take(128).collect::<Vec<_>>(),"bytes_total":f.bytes.len(),"frame_payload_complete":f.bytes.len()<=128,"fields":if f.bytes.len()<=256{explain_frame(self.bus_settings.kind,&result.frames,*i,true)}else{vec!["超长帧：未对截断内容重新解释字段".into()]}})).collect::<Vec<_>>()}})
 }
 pub(crate) fn agent_decode_status(&self,generation:u64)->serde_json::Value{if self.bus_decode_gen!=generation{return serde_json::json!({"ok":false,"error":"协议任务已被后续解析替换"});}if self.pending_bus_decode.is_some(){serde_json::json!({"_agent_wait":{"method":"wave.decode.result","params":{"generation":generation}}})}else{self.agent_frames(&serde_json::json!({"limit":6}))}}
 pub(crate) fn agent_decode(&mut self,params:&serde_json::Value,lang:Lang)->serde_json::Value{
  if self.pending_bus_decode.is_some(){return serde_json::json!({"ok":false,"error":"已有协议解析正在进行，请稍后重试"});}
  for key in ["signal","scl","sda","clk","mosi","miso","cs","ws","sd"]{if params[key].as_u64().is_some_and(|i|i as usize>=self.waves.len()){return serde_json::json!({"ok":false,"error":"协议通道超出已加载范围"});}}
  let mut params=params.clone();if params["kind"]=="i2s"{params["bclk"]=params["clk"].clone();params["data"]=params["sd"].clone();}if params["kind"]=="uart"{params["uart"]=params["signal"].clone();}let result=self.api_bus(&params);if !result.ok{return serde_json::json!({"ok":false,"error":result.error});}self.agent_tick(lang);
  serde_json::json!({"_agent_wait":{"method":"wave.decode.result","params":{"generation":self.bus_decode_gen}}})
 }
}

#[test]
fn global_viewport_disconnect(){
    let mut p=WaveformAnalysisPanel::new(&AppConfig::default());
    for key in [1,2]{
        let(tx,rx)=unbounded();drop(tx);
        p.pending_viewport=Some(PendingViewportBuild{view_key:key,width:100.,x0:0.,x1:1.,rx});
        p.queued_viewport=Some((2,2.,3.,200.));
        p.poll_pending_viewport();assert!(p.pending_viewport.is_none());assert!(p.queued_viewport.is_none());
    }
    assert_eq!(p.viewport_failed,Some(2));p.clear_viewport_lod_state();assert_eq!(p.viewport_failed,None);
}
