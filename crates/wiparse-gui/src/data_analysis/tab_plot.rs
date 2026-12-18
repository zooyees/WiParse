//! Plot the visible serial tab without changing Data Analysis rules or its published AI state.
use super::*;
mod api;
use crate::log_tab::{
    plot::{Input, Rows, Scope},
    LogTabPage,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wiparse_core::extract::FieldCatalog;

const POINT_LIMIT: usize = 8_000_000;
const SAMPLE_BYTES: usize = 512 * 1024;

// A field name alone is ambiguous in mixed wireless charging logs. Keep the
// chosen source on each auto field across live batches. Explicit selectors
// continue to match every record unless the user chooses a source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Origin {
    #[default]
    All,
    Ask,
    Fsk,
    Power,
}
impl Origin {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Ask => "ASK",
            Self::Fsk => "FSK",
            Self::Power => "Ptx/Prx",
        }
    }
    fn of(line: &str) -> Self {
        use std::sync::LazyLock;
        static FRAME: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"(?i)(?:^|[^a-z0-9_])(?:(ASK|FSK)(?:[ \t]+(?:0x)?[0-9a-f]{1,2}){2}(?:[ \t,]|$)|(?:Ptx|Prx)[ \t]*[:=][ \t]*[+\-]?[0-9])").unwrap()
        });
        match FRAME.captures(line) {
            None => Self::All,
            Some(c) => match c.get(1) {
                Some(m) if m.as_str().eq_ignore_ascii_case("ASK") => Self::Ask,
                Some(_) => Self::Fsk,
                None => Self::Power,
            },
        }
    }
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    rule: String,
    kind: DataKind,
    origin: Origin,
}
impl Field {
    fn detected(name: &str, rule: &str) -> Self {
        let id = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
        let kind = match id.as_str() {
            "vin" | "vout" | "vpa" | "vbus" | "vbat" | "vbrg" | "vcoil" | "v" | "mv"
            | "voltage" | "电压" => DataKind::Voltage,
            "iin" | "iout" | "ipa" | "ibus" | "ibat" | "ibrg" | "icoil" | "i" | "ma"
            | "current" | "电流" => DataKind::Current,
            "ptx" | "prx" | "ploss" | "power" | "pwr" | "pout" | "pin" | "ppa" | "mw" | "p" | "功率" => DataKind::Power,
            "temp" | "temperature" | "tcoil" | "tempe" | "温度" => DataKind::Temperature,
            "freq" | "frequency" | "hz" | "频率" => DataKind::Frequency,
            _ => DataKind::Scalar,
        };
        Self {
            name: name.into(),
            rule: rule.into(),
            kind,
            origin: Origin::All,
        }
    }
    fn display(&self) -> String {
        if self.origin == Origin::All {
            self.name.clone()
        } else {
            format!("{} · {}", self.name, self.origin.label())
        }
    }
}
#[derive(Default)]
struct Channel {
    points: HistoryPoints,
    min: f64,
    max: f64,
}
struct Output {
    catalog: Option<FieldCatalog>,
    fields: Vec<Field>,
    channels: Vec<Channel>,
    rows: Rows,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Catalog,
    Replace,
    Append,
}
struct Job {
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Output, String>>,
    mode: Mode,
    scope: Scope,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn automatic_fields(text: &str, catalog: &FieldCatalog) -> Vec<Field> {
    // Inspect only the bounded discovery sample. Do not use numeric magnitude
    // to identify the record: an actual transient must remain in the trace.
    let mut sources = std::collections::HashMap::<&str, [usize; 3]>::new();
    let mut packet = false;
    for line in text.lines() {
        let source = Origin::of(line);
        let slot = match source {
            Origin::Ask => 0,
            Origin::Fsk => 1,
            Origin::Power => 2,
            Origin::All => continue,
        };
        packet |= slot < 2;
        static NAMED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?:^|[^\p{L}\p{N}_])([\p{L}_][\p{L}\p{N}_.-]*)(?:[ \t]*[:=][ \t]*|[ \t]+)[+-]?(?:[0-9]|\.[0-9])").unwrap()
        });
        for m in NAMED.captures_iter(line) {
            sources.entry(m.get(1).unwrap().as_str()).or_default()[slot] += 1;
        }
    }
    let mut fields = Vec::new();
    for (name, rule) in &catalog.fields {
        let mut f = Field::detected(name, rule);
        if packet && matches!(rule.to_ascii_uppercase().as_str(), "KEY:ASK" | "KEY:FSK" | "KEY:CE" | "KEY:CH") {
            // Leave the selector in the picker, just skip it for auto plotting.
            continue;
        }
        if let Some(counts) = rule.strip_prefix("key:").and_then(|key| sources.get(key)) {
            if f.kind != DataKind::Scalar {
                f.origin = if counts[0] >= counts[1] && counts[0] > 0 {
                    Origin::Ask
                } else if counts[1] > 0 {
                    Origin::Fsk
                } else if matches!(name.to_ascii_lowercase().as_str(), "vcoil" | "icoil") {
                    Origin::Power
                } else {
                    Origin::All
                };
            }
        }
        fields.push(f);
    }
    if packet && fields.iter().any(|f| f.kind != DataKind::Scalar) {
        // A packet payload may contain tokens such as "ebcf 12". Keep raw
        // fields selectable, but don't use them to fill spare plot lanes.
        fields.retain(|f| f.kind != DataKind::Scalar);
        fields.sort_by_key(|f| match f.origin {
            Origin::Ask | Origin::Fsk => 0,
            _ if f.kind == DataKind::Power => 1,
            _ => 2,
        });
    }
    fields.truncate(MAX_SERIES);
    fields
}

fn scan(
    input: Input,
    mut fields: Vec<Field>,
    mode: Mode,
    discover: bool,
    cancel: &AtomicBool,
    zh: bool,
) -> Result<Output, String> {
    let row = |x| -> Result<Arc<str>, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        input
            .rows
            .at(x)
            .and_then(|r| r.checked_sub(input.base))
            .and_then(|i| input.store.line_at(i))
            .ok_or_else(|| {
                if zh {
                    "读取日志行失败，请重新打开文件"
                } else {
                    "Log read failed. Reopen the file."
                }
                .into()
            })
    };
    let mut catalog = None;
    if discover {
        // Sample across the entire range, including the tail of files with a long boot banner.
        let mut text = String::new();
        let n = input.rows.len();
        let stride = n.div_ceil(4096);
        let mut seen = 0;
        for x in (0..n.min(128))
            .chain((n.min(128)..n).step_by(stride.max(1)))
            .chain(std::iter::once(n - 1))
        {
            if x < seen {
                continue;
            }
            seen = x + 1;
            let line = row(x)?;
            if line.len() > SAMPLE_BYTES / 4 {
                continue;
            }
            if text.len() + line.len() + 1 > SAMPLE_BYTES {
                break;
            }
            text.push_str(&line);
            text.push('\n');
        }
        let mut detected = wiparse_core::extract::discover_catalog(&text);
        detected
            .fields
            .sort_by_key(|(label, rule)| Field::detected(label, rule).kind == DataKind::Scalar);
        if fields.is_empty() && mode != Mode::Catalog {
            fields = automatic_fields(&text, &detected);
        }
        catalog = Some(detected);
    }
    let mut channels: Vec<_> = fields.iter().map(|_| Channel::default()).collect();
    if mode != Mode::Catalog && !fields.is_empty() {
        let rules = compile_filters(&fields.iter().map(|f| f.rule.as_str()).collect::<Vec<_>>())?;
        let scoped = fields.iter().any(|f| f.origin != Origin::All);
        let mut points = 0;
        for x in 0..input.rows.len() {
            let line = row(x)?;
            let record = Record::new(&line);
            let origin = if scoped { Origin::of(&line) } else { Origin::All };
            for ((s, field), selector) in channels.iter_mut().zip(&fields).zip(&rules) {
                if field.origin != Origin::All && field.origin != origin {
                    continue;
                }
                if let Some(y) = sample_value(selector.as_ref(), &record, &line, field.kind)
                    .filter(|v| v.is_finite())
                {
                    if s.points.is_empty() {
                        s.min = y;
                        s.max = y
                    }
                    s.min = s.min.min(y);
                    s.max = s.max.max(y);
                    points += 1;
                    if points > POINT_LIMIT {
                        return Err(if zh {
                            "超过 800 万个数据点，请减少字段或指定行范围"
                        } else {
                            "Over 8M points. Select fewer fields or a smaller line range."
                        }
                        .into());
                    }
                    s.points.push([x as f64, y]);
                    if s.points.len() % 4096 == 0 {
                        s.points.seal()
                    }
                }
            }
        }
        for s in &mut channels {
            s.points.seal()
        }
    }
    Ok(Output {
        catalog,
        fields,
        channels,
        rows: input.rows,
    })
}

type Work = Box<dyn FnOnce() + Send>;
/// A single consumer for scans and incremental live batches. Superseded work
/// releases its snapshot when cancelled; no GUI join on tab change or exit.
struct Worker {
    tx: Sender<Work>,
    discard: Receiver<Work>,
}
impl Worker {
    fn new() -> std::io::Result<Self> {
        let (tx, rx) = crossbeam_channel::bounded::<Work>(1);
        let discard = rx.clone();
        thread::Builder::new()
            .name("serial-tab-plot".into())
            .spawn(move || {
                while let Ok(task) = rx.recv() {
                    task();
                }
            })?;
        Ok(Self { tx, discard })
    }
}
#[derive(Default)]
pub(crate) struct TabPlot {
    plot_id: Option<uuid::Uuid>,
    worker: Option<Worker>,
    key: Option<(u64, usize, bool, u64)>,
    epoch: u64,
    local: Option<Box<DataAnalysisPanel>>,
    job: Option<Job>,
    catalog: FieldCatalog,
    fields: Vec<Field>,
    draft: Vec<Field>,
    scope: Scope,
    draft_scope: Scope,
    range: (usize, usize),
    custom: bool,
    user_choices: bool,
    picker: bool,
    filter: String,
    manual: String,
    error: String,
    attempted: Option<usize>,
    pending_click: Option<usize>,
    stopped: bool,
}
impl TabPlot {
    #[cfg(test)]
    pub(crate) fn chart(&self) -> Option<&DataAnalysisPanel> {
        self.local.as_deref()
    }
    pub(crate) fn link(
        &self,
        page: &LogTabPage,
        main: &DataAnalysisPanel,
    ) -> ((u64, u64), Option<usize>) {
        let d = self.local.as_deref().unwrap_or(main);
        let id = page.ai_view_id();
        let row =
            if self.key.is_some_and(|k| (k.0, k.1) == page.plot_key()) && (self.local.is_some() || self.using_main()) {
                let (base, end) = page.plot_bounds();
                d.split_row().filter(|r| (base..end).contains(r))
            } else {
                None
            };
        ((id, self.epoch.wrapping_add(d.split_epoch())), row)
    }
    fn using_main(&self) -> bool {
        self.key.is_some_and(|k| k.2) && !self.custom
    }
    fn start(&mut self, input: Input, fields: Vec<Field>, scope: Scope, mode: Mode, zh: bool) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let discover = mode == Mode::Catalog
            || (mode == Mode::Replace && (fields.is_empty() || self.catalog.fields.is_empty()));
        let end = input.rows.end;
        self.job = None;
        self.error.clear();
        if mode != Mode::Catalog {
            self.stopped = false;
        }
        if self.worker.is_none() {
            match Worker::new() {
                Ok(w) => self.worker = Some(w),
                Err(e) => {
                    self.error = e.to_string();
                    self.stopped = true;
                    return;
                }
            }
        }
        let worker = self.worker.as_ref().unwrap();
        let _ = worker.discard.try_recv();
        let work = Box::new(move || {
            let _ = tx.send(scan(input, fields, mode, discover, &stop, zh));
        });
        if worker.tx.try_send(work).is_err() {
            self.error = if zh {
                "提取队列不可用"
            } else {
                "Plot queue unavailable"
            }
            .into();
            self.stopped = true;
            return;
        }
        self.job = Some(Job {
            cancel,
            rx,
            mode,
            scope,
        });
        if mode == Mode::Replace {
            self.plot_id=Some(uuid::Uuid::new_v4());
            self.attempted = Some(end);
        }
    }
    fn request(
        &mut self,
        page: &LogTabPage,
        fields: Vec<Field>,
        scope: Scope,
        mode: Mode,
        zh: bool,
    ) -> bool {
        let rows = match page.plot_rows(scope, self.range, zh) {
            Ok(r) => r,
            Err(e) => {
                self.error = e.into();
                return false;
            }
        };
        let Some(input) = page.plot_input(rows) else {
            self.error = if zh {
                "日志不可读"
            } else {
                "Log unavailable"
            }
            .into();
            return false;
        };
        self.start(input, fields, scope, mode, zh);
        self.job.is_some()
    }
    fn receive(&mut self, lang: Lang) {
        let Some(job) = &self.job else { return };
        let (scope, mode) = (job.scope, job.mode);
        let result = match job.rx.try_recv() {
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(_) => {
                self.worker = None;
                Err(if lang == Lang::Zh {
                    "提取线程已退出，请重试"
                } else {
                    "Worker stopped. Retry extraction."
                }
                .into())
            }
            Ok(r) => r,
        };
        self.job = None;
        let mut output = match result {
            Ok(o) => o,
            Err(e) => {
                self.error = e;
                self.stopped = true;
                return;
            }
        };
        if let Some(catalog) = output.catalog.take() {
            self.catalog = catalog;
        }
        if mode == Mode::Catalog {
            return;
        }
        if output.fields.is_empty() {
            return;
        }
        if mode == Mode::Append {
            let Some(d) = self.local.as_deref_mut() else {
                return;
            };
            if d.live_cursor != output.rows.first {
                return;
            }
            let count: usize = d.series.iter().map(|s| s.points.len()).sum::<usize>()
                + output
                    .channels
                    .iter()
                    .map(|c| c.points.len())
                    .sum::<usize>();
            if count > POINT_LIMIT {
                self.stopped = true;
                self.error = if lang == Lang::Zh {
                    "已达 800 万点，追加暂停。重新选择当前日志继续。"
                } else {
                    "8M point limit. Re-select current log to resume."
                }
                .into();
                return;
            }
            for (s, c) in d.series.iter_mut().zip(output.channels) {
                if c.points.is_empty() {
                    continue;
                }
                if s.points.is_empty() {
                    s.y_min = c.min;
                    s.y_max = c.max
                }
                s.y_min = s.y_min.min(c.min);
                s.y_max = s.y_max.max(c.max);
                for &[x, y] in c.points.iter() {
                    s.points.push([x + d.frame_count as f64, y]);
                }
                s.points.seal();
            }
            d.invalidate_lod();
            d.live_cursor = output.rows.end;
            d.frame_count += output.rows.len();
            if let Some(r) = &mut d.split.rows {
                r.end = output.rows.end
            }
            d.refresh_cached_extent();
            return;
        }
        let mut cfg = AppConfig::default();
        cfg.apps.data_analysis.source = "file".into();
        let mut d = Box::new(DataAnalysisPanel::empty_panel(&cfg));
        d.series_count = output.fields.len();
        for (i, f) in output.fields.iter().enumerate() {
            d.filters[i] = f.rule.clone();
            d.kinds[i] = f.kind;
        }
        d.ensure_series_shells(lang);
        for ((s, c), f) in d.series.iter_mut().zip(output.channels).zip(&output.fields) {
            s.label = f.display();
            s.points = c.points;
            s.y_min = c.min;
            s.y_max = c.max;
        }
        d.split.reset();
        d.frame_count = output.rows.len();
        d.live_cursor = output.rows.end;
        d.split.rows = Some(output.rows);
        d.live_source_generation = Some(0);
        d.refresh_cached_extent();
        self.local = Some(d);
        self.fields = output.fields;
        self.scope = scope;
        self.custom = true;
        self.epoch = self.epoch.wrapping_add(1);
    }
    fn tick(&mut self, page: &LogTabPage, lang: Lang) {
        self.receive(lang);
        if self.job.is_some() || self.using_main() || self.stopped || self.scope != Scope::All {
            return;
        }
        let zh = lang == Lang::Zh;
        let (base, end) = page.plot_bounds();
        if end == base {
            return;
        }
        if let Some(d) = &self.local {
            if !page.live || page.plot_key().1 != 0 || d.live_cursor >= end {
                return;
            }
            if d.live_cursor < base {
                self.stopped = true;
                self.error = if zh {
                    "新数据已被淘汰，追加暂停。请重新绘制当前日志。"
                } else {
                    "Rows evicted. Append paused. Replot current log."
                }
                .into();
            } else if let Some(input) = page.plot_tail(d.live_cursor) {
                self.start(input, self.fields.clone(), Scope::All, Mode::Append, zh);
            }
        } else if self.attempted.is_none_or(|n| n != end) {
            self.request(page, self.fields.clone(), Scope::All, Mode::Replace, zh);
        }
    }
}

fn scope_label(s: Scope, zh: bool) -> &'static str {
    match (s, zh) {
        (Scope::All, true) => "当前日志",
        (Scope::All, false) => "All rows",
        (Scope::Selection, true) => "文本选区",
        (Scope::Selection, false) => "Selection",
        (Scope::Search, true) => "搜索结果",
        (Scope::Search, false) => "Matches",
        (Scope::Range, true) => "指定行",
        (Scope::Range, false) => "Line range",
    }
}
impl TabPlot {
    fn pick(&mut self, ctx: &egui::Context, page: &LogTabPage, zh: bool, t: &Tokens) {
        let tr = |a: &'static str, b: &'static str| if zh { a } else { b };
        let mut open = true;
        let mut apply = false;
        let mut reset = false;
        let h = (ctx.screen_rect().height() - 330.).clamp(112., 330.);
        let width = (ctx.screen_rect().width() - 48.).clamp(244., 460.);
        egui::Window::new(tr("选择绘图数据", "Select plot data"))
            .id(egui::Id::new("serial-select-data"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(width)
            .max_height((ctx.screen_rect().height() - 70.).max(150.))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .vscroll(ctx.screen_rect().height() < 600.)
            .show(ctx, |ui| {
                ui.set_min_width(width - 16.);
                ui.spacing_mut().item_spacing = egui::vec2(6., 6.);
                let (base, end) = page.plot_bounds();
                let caption = format!("{}  ·  {}–{}", page.display_title(), base + 1, end);
                ui.add(egui::Label::new(RichText::new(&caption).strong()).truncate())
                    .on_hover_text(&caption);
                ui.horizontal_wrapped(|ui| {
                    for scope in [Scope::All, Scope::Selection, Scope::Search, Scope::Range] {
                        let response = ui.selectable_value(
                            &mut self.draft_scope,
                            scope,
                            scope_label(scope, zh),
                        );
                        #[cfg(test)]
                        ctx.data_mut(|d| {
                            d.insert_temp(egui::Id::new(("scope", scope as u8)), response.rect)
                        });
                        let _ = response;
                    }
                });
                if self.draft_scope == Scope::Range {
                    ui.horizontal(|ui| {
                        ui.label(tr("起始行", "From"));
                        ui.add(egui::DragValue::new(&mut self.range.0).range(1..=usize::MAX));
                        ui.label(tr("结束行", "To"));
                        ui.add(egui::DragValue::new(&mut self.range.1).range(1..=usize::MAX));
                    });
                }
                ui.small(
                    if self.draft_scope == Scope::All && page.live && page.plot_key().1 == 0 {
                        tr(
                            "从当前保留行开始，自动追加新行",
                            "Starts at retained rows and follows new lines",
                        )
                    } else {
                        tr(
                            "按原始行号取整行，每行一个 X，范围为确定时的快照",
                            "Whole rows, one X per row. Snapshot taken on Apply.",
                        )
                    },
                );
                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong(format!(
                        "{}  {}/{}",
                        tr("字段", "Fields"),
                        self.draft.len(),
                        MAX_SERIES
                    ));
                    if ui.button(tr("清空", "Clear")).clicked() {
                        self.draft.clear()
                    }
                    if ui.button(tr("重新识别", "Rescan")).clicked() {
                        self.request(page, vec![], self.draft_scope, Mode::Catalog, zh);
                    }
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr("筛选字段名或规则", "Filter by field or selector")),
                );
                let needle = self.filter.trim().to_lowercase();
                let mut list: Vec<_> = self
                    .draft
                    .iter()
                    .map(|f| (f.name.as_str(), f.rule.as_str()))
                    .collect();
                list.extend(
                    self.catalog
                        .fields
                        .iter()
                        .filter(|(_, s)| !self.draft.iter().any(|f| f.rule == *s))
                        .map(|(a, b)| (a.as_str(), b.as_str())),
                );
                if !needle.is_empty() {
                    list.retain(|(a, b)| {
                        a.to_lowercase().contains(&needle) || b.to_lowercase().contains(&needle)
                    })
                }
                let mut change = None;
                let mut unit_change = None;
                let mut origin_change = None;
                egui::ScrollArea::vertical()
                    .id_salt("choices")
                    .auto_shrink([false, true])
                    .max_height(h)
                    .show_rows(ui, 26., list.len(), |ui, range| {
                        for i in range {
                            let (name, rule) = list[i];
                            let index = self.draft.iter().position(|f| f.rule == rule);
                            let mut checked = index.is_some();
                            ui.push_id(rule, |ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(ui.available_width(), 26.),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        let enabled = checked || self.draft.len() < MAX_SERIES;
                                        let check = ui.add_enabled(
                                            enabled,
                                            egui::Checkbox::without_text(&mut checked),
                                        );
                                        #[cfg(test)]
                                        ctx.data_mut(|d| {
                                            d.insert_temp(
                                                egui::Id::new(("choose", rule)),
                                                check.rect,
                                            )
                                        });
                                        let label = if let Some(n) = index {
                                            format!("CH{}   {name}", n + 1)
                                        } else {
                                            name.into()
                                        };
                                        let name_response = ui
                                            .allocate_ui_with_layout(
                                                egui::vec2(
                                                    (ui.available_width() - if checked { 184. } else { 8. }).max(44.),
                                                    25.,
                                                ),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(ui.available_width());
                                                    ui.add(
                                                        egui::Label::new(label)
                                                            .truncate()
                                                            .sense(egui::Sense::click()),
                                                    )
                                                },
                                            )
                                            .inner
                                            .on_hover_text(rule);
                                        if check.changed() || (enabled && name_response.clicked()) {
                                            change = Some((index, Field::detected(name, rule)));
                                        }
                                        if let Some(n) = index {
                                            let mut origin = self.draft[n].origin;
                                            let label = |o: Origin| if o == Origin::All { tr("全来源", "All") } else { o.label() };
                                            let source_button = egui::ComboBox::from_id_salt("origin")
                                                .width(76.)
                                                .selected_text(label(origin))
                                                .show_ui(ui, |ui| {
                                                    for o in [Origin::All, Origin::Ask, Origin::Fsk, Origin::Power] {
                                                        let option = ui.selectable_value(&mut origin, o, label(o));
                                                        #[cfg(test)]
                                                        ctx.data_mut(|d| d.insert_temp(egui::Id::new(("plot-origin", n, o.label())), option.rect));
                                                        let _ = option;
                                                    }
                                                });
                                            #[cfg(test)]
                                            ctx.data_mut(|d| d.insert_temp(egui::Id::new(("plot-origin-picker", n)), source_button.response.rect));
                                            let _ = source_button;
                                            if origin != self.draft[n].origin {
                                                origin_change = Some((n, origin));
                                            }
                                            let mut kind = self.draft[n].kind;
                                            egui::ComboBox::from_id_salt("unit")
                                                .width(77.)
                                                .selected_text(kind.unit())
                                                .show_ui(ui, |ui| {
                                                    for k in [
                                                        DataKind::Scalar,
                                                        DataKind::Voltage,
                                                        DataKind::Current,
                                                        DataKind::Temperature,
                                                        DataKind::Power,
                                                        DataKind::Frequency,
                                                    ] {
                                                        ui.selectable_value(&mut kind, k, k.unit());
                                                    }
                                                });
                                            if kind != self.draft[n].kind {
                                                unit_change = Some((n, kind))
                                            }
                                        }
                                    },
                                );
                            });
                        }
                    });
                if let Some((i, origin)) = origin_change {
                    self.draft[i].origin = origin;
                }
                if let Some((i, k)) = unit_change {
                    self.draft[i].kind = k;
                }
                if let Some((index, f)) = change {
                    if let Some(i) = index {
                        self.draft.remove(i);
                    } else {
                        self.draft.push(f);
                    }
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.manual)
                            .desired_width((ui.available_width() - 72.).max(100.))
                            .hint_text(tr(
                                "自定义 · key:Vin / csv:2 / re:…",
                                "Custom · key:Vin / csv:2 / re:…",
                            )),
                    );
                    let rule = self.manual.trim();
                    if ui
                        .add_enabled(
                            !rule.is_empty()
                                && self.draft.len() < MAX_SERIES
                                && !self.draft.iter().any(|f| f.rule == rule),
                            egui::Button::new(tr("添加", "Add")),
                        )
                        .clicked()
                    {
                        self.draft
                            .push(Field::detected(rule.trim_start_matches("key:"), rule));
                        self.manual.clear();
                        self.filter.clear();
                    }
                });
                ui.small(tr(
                    "同名字段可选报文来源。全来源保留全部匹配行。— 为原值。",
                    "Choose a source per field. All includes every matching row. — = raw.",
                ));
                if !self.error.is_empty() {
                    ui.colored_label(t.warning, &self.error);
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    let btn = ui.add_enabled(
                        !self.draft.is_empty(),
                        egui::Button::new(RichText::new(tr("绘制波形", "Plot")).strong())
                            .fill(t.accent_soft),
                    );
                    #[cfg(test)]
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new("plot-apply"), btn.rect));
                    apply = btn.clicked();
                    reset = ui.button(tr("恢复默认", "Restore defaults")).clicked();
                    if self.job.as_ref().is_some_and(|j| j.mode == Mode::Catalog) {
                        ui.spinner();
                    }
                });
            });
        if reset {
            *self = Self::default();
            ctx.request_repaint();
            return;
        }
        if apply {
            match compile_filters(
                &self
                    .draft
                    .iter()
                    .map(|f| f.rule.as_str())
                    .collect::<Vec<_>>(),
            ) {
                Err(e) => self.error = e,
                Ok(_) => {
                    if self.request(
                        page,
                        self.draft.clone(),
                        self.draft_scope,
                        Mode::Replace,
                        zh,
                    ) {
                        self.user_choices = true;
                        self.picker = false;
                        self.pending_click = None;
                        ctx.request_repaint();
                        return;
                    }
                }
            }
        }
        self.picker = open;
    }
    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        t: &Tokens,
        page: &mut LogTabPage,
        main: &mut DataAnalysisPanel,
        primary: bool,
        source: (u64, usize),
        click: Option<usize>,
    ) -> bool {
        let zh = lang == Lang::Zh;
        let tr = |a: &'static str, b: &'static str| if zh { a } else { b };
        let key = Self::source_key(page,main,primary,source.0);
        let history = key.1;
        if page.is_editing() || page.loading {
            *self = Self::default();
            return ui
                .horizontal(|ui| {
                    let close = ui.button("×").clicked();
                    ui.label(tr(
                        "加载完成或退出编辑后可绘图",
                        "Finish indexing or exit editing to plot",
                    ));
                    close
                })
                .inner;
        }
        // A range is an immutable snapshot. Pausing or resuming the log must
        // not silently widen a user-selected subset to the whole buffer.
        if self.key.is_some_and(|old| old.0 == key.0 && old.3 == key.3)
            && (self.scope != Scope::All
                || self
                    .job
                    .as_ref()
                    .is_some_and(|j| j.mode == Mode::Replace && j.scope != Scope::All))
        {
            self.key = Some(key);
        }
        if self.key != Some(key) {
            let epoch = self.epoch.wrapping_add(1);
            let mut next = Self {
                key: Some(key),
                epoch,
                worker: self.worker.take(),
                ..Default::default()
            };
            if self.key.is_some_and(|old| {
                old.0 == key.0 && old.3 == key.3 && (!key.2 || self.user_choices)
            }) && self.custom
            {
                next.fields = std::mem::take(&mut self.fields);
                next.custom = true;
                next.user_choices = self.user_choices;
            }
            *self = next;
        }
        if history != 0 && self.using_main() && self.job.is_none() {
            self.fields = main
                .filters
                .iter()
                .zip(&main.kinds)
                .take(main.series_count)
                .filter(|(s, _)| !s.trim().is_empty())
                .map(|(s, k)| Field {
                    name: s.trim().trim_start_matches("key:").into(),
                    rule: s.trim().to_owned(),
                    origin: Origin::All,
                    kind: *k,
                })
                .collect();
            self.custom = true;
        }
        self.tick(page, lang);
        if let Some(row) = click {
            self.pending_click = Some(row)
        }
        let mut close = false;
        let mut choose = false;
        let mut stop = false;
        let busy = self.job.as_ref().is_some_and(|j| j.mode != Mode::Append);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            let btn = ui.button(
                RichText::new(tr("选择数据", "Select data"))
                    .color(t.accent)
                    .strong(),
            );
            #[cfg(test)]
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::new("plot-select"), btn.rect));
            choose = btn.clicked();
            if busy {
                ui.spinner();
                stop = ui.small_button(tr("取消", "Cancel")).clicked()
            }
            if !self.using_main()
                && (self.local.is_none()
                    || self.job.as_ref().is_some_and(|j| j.mode == Mode::Replace))
            {
                close = ui.button("×").clicked()
            }
            let status = if self.using_main() {
                tr("主口实时", "Primary live")
            } else if self.stopped {
                tr("已暂停", "Paused")
            } else if self.scope == Scope::All && history != 0 {
                tr("暂停快照", "Paused log")
            } else if self.scope == Scope::All && page.live && !self.stopped {
                tr("实时", "Live")
            } else {
                scope_label(self.scope, zh)
            };
            let mut label = format!("{status} · {}", page.display_title());
            if let Some(rows) = self.local.as_ref().and_then(|d| d.split.rows.as_ref()) {
                label = format!(
                    "{status} · {}–{} · {}",
                    rows.first + 1,
                    rows.end,
                    page.display_title()
                )
            }
            ui.add(egui::Label::new(RichText::new(&label).color(t.text_muted)).truncate())
                .on_hover_text(&label);
        });
        if stop {
            self.job = None;
            self.stopped = self.local.is_none() && !self.using_main();
            self.error = tr("已取消提取", "Extraction cancelled").into();
        }
        if choose {
            self.picker = true;
            if !self.stopped {
                self.error.clear();
            }
            self.filter.clear();
            self.draft_scope = self.scope;
            let (base, end) = page.plot_bounds();
            self.range = if self.scope == Scope::Range {
                self.local
                    .as_ref()
                    .and_then(|d| d.split.rows.as_ref())
                    .map(|r| (r.first + 1, r.end))
                    .unwrap_or((base + 1, end))
            } else {
                (base + 1, end.max(base + 1))
            };
            self.draft = if self.using_main() {
                main.filters
                    .iter()
                    .zip(&main.kinds)
                    .take(main.series_count)
                    .filter(|(s, _)| !s.trim().is_empty())
                    .map(|(s, k)| Field {
                        name: s.trim().trim_start_matches("key:").into(),
                        rule: s.trim().to_owned(),
                        origin: Origin::All,
                        kind: *k,
                    })
                    .collect()
            } else {
                self.fields.clone()
            };
            if self.catalog.fields.is_empty() && self.job.is_none() {
                self.request(page, vec![], Scope::All, Mode::Catalog, zh);
            }
        }
        if self.picker {
            self.pick(ui.ctx(), page, zh, t);
        }
        if self.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(24));
        }
        if !self.error.is_empty() {
            ui.colored_label(t.warning, &self.error);
        }
        if self.job.as_ref().is_some_and(|j| j.mode == Mode::Replace) {
            ui.label(tr("正在提取所选日志…", "Extracting selected log…"));
        } else if self.using_main() {
            close |= main.paint_split(ui, lang, t, source, self.pending_click.take(), page);
        } else if let Some(d) = self.local.as_mut() {
            let first = d.split.rows.as_ref().map_or(0, |r| r.first);
            close |= d.paint_split(ui, lang, t, (0, first), self.pending_click.take(), page);
        } else {
            ui.label(if page.line_count() == 0 {
                tr("等待当前标签的数据", "Waiting for data in this tab")
            } else {
                tr(
                    "请选择字段，或添加自定义提取规则",
                    "Select fields or add a custom selector",
                )
            });
        }
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn extract_lines(lines: &[&str], fields: Vec<Field>, mode: Mode) -> Output {
        let mut tab = LogTabPage::live_tab(Lang::Zh);
        tab.append_lines(lines.iter().map(|s| s.to_string()), true);
        let rows = tab.plot_rows(Scope::All, (0, 0), true).unwrap();
        scan(tab.plot_input(rows).unwrap(), fields, mode, mode != Mode::Append, &AtomicBool::new(false), true).unwrap()
    }

    #[test]
    fn mixed_packet_fields_keep_source_and_physical_rows() {
        let lines = [
            "[18:29:33.072] ASK 03 0 3 CH ebcf 12 CE=0 Vin=19923 Iin=962 Vpa=11119 Ipa=1396 Vcoil=23859 Icoil=3130 Tcoil=78",
            "FOD vbrg 11122 ibrg 1400 vcoil_raw 24441 vcoil 24479 icoil 3277",
            "Ptx=15570 Prx=17697 Vcoil=24441 Icoil=3277 prx_cali=6151 Ploss=9419",
            "[18:29:34.427] ASK 31 0 2d 4e 52 Vin=19830 Iin=803 Vpa=11107 Ipa=1386 Vcoil=23804 Icoil=3130 Tcoil=78",
        ];
        let out = extract_lines(&lines, vec![], Mode::Replace);
        assert_eq!(out.fields.len(), 8);
        let data = |key: &str| &out.channels[out.fields.iter().position(|f| f.name == key).unwrap()].points;
        assert_eq!(*data("Vcoil"), vec![[0., 23859.], [3., 23804.]]);
        assert_eq!(*data("Icoil"), vec![[0., 3130.], [3., 3130.]]);
        assert_eq!(*data("Ptx"), vec![[2., 15570.]]);
        assert_eq!(out.rows.at(3), Some(3));
        assert!(out.catalog.unwrap().fields.iter().any(|(_,r)| r=="key:ASK"));
        let all = Field::detected("Vcoil", "key:Vcoil");
        let mut power = all.clone();
        power.origin = Origin::Power;
        let manual = extract_lines(&lines, vec![all, power], Mode::Replace);
        assert_eq!(manual.channels[0].points.len(), 3);
        assert_eq!(manual.channels[1].points, vec![[2., 24441.]]);
    }

    #[test]
    fn source_locked_before_first_power_batch_keeps_real_transient() {
        let first = extract_lines(&["ASK 03 ff Vcoil=23859 Icoil=3130"], vec![], Mode::Replace);
        assert_eq!(first.fields[0].origin, Origin::Ask);
        assert_eq!(first.fields.len(), 2);
        let next = extract_lines(&[
            "Ptx=15570 Vcoil=24441 Icoil=3277",
            "FSK 03 ff Vcoil=25600",
            "ASK 31 ff Vcoil=30000",
        ], first.fields, Mode::Append);
        assert_eq!(next.channels[0].points, vec![[2., 30000.]]);
        assert!(next.channels[1].points.is_empty());
        let ordinary = extract_lines(&["ASK=5 Vin=10", "Vin=11", "MASK 03 00 Vin=12"], vec![], Mode::Replace);
        assert!(ordinary.fields.iter().all(|f| f.origin == Origin::All));
        assert_eq!(ordinary.channels[0].points.len(), 3);
    }

    #[test]
    fn tab_plot_selects_range_and_normalizes_power() {
        let mut tab = LogTabPage::live_tab(Lang::Zh);
        tab.append_lines(
            [
                "RX Power=9.9W",
                "RX Vin=5100 Power=1.5W",
                "RX Vin=5200",
                "RX Vin=5300 Power=800mW",
            ]
            .map(String::from),
            true,
        );
        let rows = tab.plot_rows(Scope::Range, (2, 4), true).unwrap();
        let input = tab.plot_input(rows).unwrap();
        let out = scan(
            input,
            vec![Field::detected("Power", "key:Power")],
            Mode::Replace,
            true,
            &AtomicBool::new(false),
            true,
        )
        .unwrap();
        assert_eq!(out.fields[0].kind, DataKind::Power);
        assert_eq!(out.channels[0].points, vec![[0., 1500.], [2., 800.]]);
        assert_eq!(out.rows.at(2), Some(3));
        let rows = tab.plot_rows(Scope::All, (0, 0), true).unwrap();
        assert!(scan(
            tab.plot_input(rows).unwrap(),
            vec![],
            Mode::Replace,
            true,
            &AtomicBool::new(true),
            true
        )
        .is_err());
    }
    #[test]
    fn tab_plot_search_and_manual_rules() {
        let mut tab = LogTabPage::live_tab(Lang::Zh);
        tab.append_lines(
            ["sample 10", "skip 11", "sample 12"].map(String::from),
            true,
        );
        tab.split_search_fixture("sample", false);
        let rows = tab.plot_rows(Scope::Search, (0, 0), true).unwrap();
        let out = scan(
            tab.plot_input(rows).unwrap(),
            vec![Field::detected("value", "ws:2")],
            Mode::Replace,
            false,
            &AtomicBool::new(false),
            true,
        )
        .unwrap();
        assert_eq!(out.rows.at(1), Some(2));
        assert_eq!(out.channels[0].points, vec![[0., 10.], [1., 12.]]);
    }
}
