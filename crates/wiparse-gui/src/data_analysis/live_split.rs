//! Shared view of the primary stream and tab-local plots. Physical rows are zero-based
//! absolute offsets here. Only labels convert to one-based line numbers.
use super::*;
use egui::{pos2, vec2, Align2, FontId, Rect, Sense};
use std::collections::VecDeque;
use wiparse_core::log::MAX_LIVE_LINES;

const MAX_PARTIAL: usize = 256 * 1024;
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    first: usize,
    last: usize,
    x: usize,
    end_x: usize,
}

#[derive(Default)]
pub(super) struct Split {
    pub(super) rules: Option<(String, Vec<String>, Vec<DataKind>)>,
    // Repeated headers within one physical line form a single X range.
    frames: VecDeque<Span>,
    pub(super) rows: Option<crate::log_tab::plot::Rows>,
    tail: String,
    start: Option<usize>,
    pub(super) skipped: Option<usize>,
    floor: usize,
    selected: Option<(usize, usize)>, // absolute line, ordinal within that line
    window: Option<(f64, f64)>,
    reveal: bool,
    full: bool,
    strict: bool,
    by_unit: bool,
    pinned: Option<usize>,
    press: Option<usize>,
    vertical: [Option<(f64, f64)>; MAX_SERIES],
    // A skipped overlong frame is an actual acquisition boundary, not a sparse field.
    breaks: Vec<usize>,
    hidden: [bool; MAX_SERIES],
    track_page: usize,
    pub(super) epoch: u64,
    #[cfg(test)]
    pub(crate) probe: Option<(usize, egui::Pos2, Vec<Option<f64>>)>,
}

impl Split {
    pub(super) fn reset(&mut self) {
        *self = Self {
            epoch: self.epoch.wrapping_add(1),
            full: true,
            strict: self.strict,
            by_unit: self.by_unit,
            ..Default::default()
        };
    }
    pub(super) fn release(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.selected = None;
        self.window = None;
        self.full = false;
        self.pinned = None;
        self.press = None;
        self.vertical.fill(None);
        self.reveal = false;
    }
    pub(super) fn matches_rules(&self, panel: &DataAnalysisPanel) -> bool {
        self.rules.as_ref().is_none_or(|(header, filters, kinds)| {
            header == panel.frame_header.trim()
                && filters.len() == panel.series_count
                && kinds == &panel.kinds[..panel.series_count]
                && filters
                    .iter()
                    .zip(&panel.filters)
                    .all(|(a, b)| a == b.trim())
        })
    }
    pub(super) fn prune(&mut self, dropped: usize) {
        self.floor = dropped;
        while self.frames.front().is_some_and(|f| f.last < dropped) {
            self.frames.pop_front();
        }
    }
    fn record(&mut self, first: usize, last: usize, x: usize) {
        if let Some(f) = self
            .frames
            .back_mut()
            .filter(|f| f.first == first && f.last == last)
        {
            f.end_x = x;
        } else {
            self.frames.push_back(Span {
                first,
                last,
                x,
                end_x: x,
            });
        }
    }
    fn append(&mut self, s: &str, row: usize, x: usize) {
        if self.start.is_none() {
            return;
        }
        if self.tail.len() + s.len() > MAX_PARTIAL {
            self.skipped = Some(row + 1);
            if self.breaks.last() != Some(&x) {
                self.breaks.push(x);
            }
            self.start = None;
            self.tail.clear();
        } else {
            self.tail.push_str(s);
        }
    }
    pub(super) fn ingest(
        &mut self,
        lines: &[impl AsRef<str>],
        next: usize,
        header: &str,
        base: usize,
        mut emit: impl FnMut(usize, &str),
    ) -> usize {
        let mut x = base;
        for (i, line) in lines.iter().enumerate() {
            let line = line.as_ref();
            let row = next.saturating_sub(lines.len()) + i;
            self.prune(self.floor.max((row + 1).saturating_sub(MAX_LIVE_LINES)));
            if header.is_empty() {
                emit(x, line);
                self.record(row, row, x);
                x += 1;
                continue;
            }
            let mut from = 0;
            for (at, _) in line.match_indices(header) {
                let part = &line[from..at];
                self.append(part, row, x);
                if let Some(first) = self.start.take() {
                    let last = if first == row || !part.trim().is_empty() {
                        row
                    } else {
                        row.saturating_sub(1)
                    };
                    emit(x, &self.tail);
                    self.record(first, last, x);
                    x += 1;
                }
                self.tail.clear();
                self.start = Some(row);
                from = at;
            }
            self.append(&line[from..], row, x);
            self.append("\n", row, x);
        }
        x - base
    }
    fn hit(&self, row: usize, ordinal: usize) -> (Option<Span>, usize) {
        if row < self.floor {
            return (None, 0);
        }
        if let Some(rows) = &self.rows {
            let hit = rows.index(row).map(|x| Span { first:row,last:row,x,end_x:x });
            return (hit,usize::from(hit.is_some()));
        }
        let lo = self.frames.partition_point(|f| f.last < row);
        let mut count = 0;
        let mut hit = None;
        for f in self.frames.range(lo..).take_while(|f| f.first <= row) {
            let n = f.end_x - f.x + 1;
            if (count..count + n).contains(&ordinal) {
                let x = f.x + ordinal - count;
                hit = Some(Span { x, end_x: x, ..*f });
            }
            count += n;
        }
        if self.start.is_some_and(|s| s <= row) {
            count += 1;
        }
        (hit, count)
    }
    fn select(&mut self, row: usize, index: usize) {
        self.pinned = None;
        self.press = None;
        self.selected = Some((row, index));
        self.reveal = true;
    }
    fn pin(&mut self, x: usize) {
        self.selected = None;
        self.pinned = Some(x);
        self.reveal = true;
    }
    fn span_at(&self, x: usize) -> Option<Span> {
        if let Some(rows) = &self.rows {
            let row=rows.at(x)?;
            return Some(Span { first:row,last:row,x,end_x:x });
        }
        let i = self.frames.partition_point(|f| f.end_x < x);
        self.frames
            .get(i)
            .filter(|f| f.x <= x)
            .map(|f| Span { x, end_x: x, ..*f })
    }
    fn joins(&self, points: &HistoryPoints, a: f64, b: f64) -> bool {
        let idx = self.breaks.partition_point(|&v| v <= a as usize);
        !self.breaks.get(idx).is_some_and(|&v| v <= b as usize)
            && (!self.strict || continuous(points, a, b))
    }
    fn navigate(&mut self, n: usize, range: (f64, f64), anchor: f64, factor: f64, pan: f64) {
        let span = range.1 - range.0;
        let width = (span * factor).clamp(1., n.max(1) as f64);
        let left = (range.0 + (span - width) * anchor - pan * span)
            .clamp(-0.5, (n as f64 - 0.5 - width).max(-0.5));
        self.window = Some((left, left + width));
        self.reveal = false;
    }
    fn viewport(&mut self, n: usize, x: Option<usize>) -> (f64, f64) {
        let last = n.saturating_sub(1) as f64;
        let mut range = self.window.unwrap_or((
            if self.full {
                -0.5
            } else {
                (last - (LIVE_FIT_FRAMES - 1) as f64).max(0.) - 0.5
            },
            last + 0.5,
        ));
        if self.reveal {
            if let Some(x) = x {
                let x = x as f64;
                let width = range.1 - range.0;
                if x <= range.0 || x >= range.1 {
                    let start = (x - width / 2.).clamp(-0.5, (last + 0.5 - width).max(-0.5));
                    range = (start, start + width);
                }
                self.window = Some(range);
                self.reveal = false;
            }
        }
        range
    }
}

fn lower(points: &HistoryPoints, x: f64) -> usize {
    let (mut lo, mut hi) = (0, points.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if points[mid][0] < x {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

pub(super) fn exact(points: &HistoryPoints, x: usize) -> Option<f64> {
    let x = x as f64;
    let lo = lower(points, x);
    points.get(lo).filter(|p| p[0] == x).map(|p| p[1])
}

// Decimation can skip valid samples. Confirm a gap against raw sample
// ranks, since live records have strictly increasing integer frame numbers.
fn continuous(points: &HistoryPoints, a: f64, b: f64) -> bool {
    b - a <= 1. || lower(points, b) - lower(points, a) == (b - a) as usize
}
fn ink(s: &DataSeries, t: &Tokens) -> Color32 {
    ui_theme::readable_on(s.color, t.plot_bg)
}
fn channel_name(s: &DataSeries) -> &str {
    s.label.strip_prefix("key:").unwrap_or(&s.label)
}
fn unit(s: &DataSeries) -> &str {
    s.unit_override.as_deref().unwrap_or(s.kind.unit())
}
fn track_bounds(low: f64, high: f64) -> (f64, f64) {
    let span = high - low;
    let pad = if span > 0. {
        span * 0.1
    } else {
        (low.abs() * 0.025).max(0.5)
    };
    // Round outward on a stable grid so small changes do not move every tick.
    let step = 10f64.powf(pad.log10().floor());
    let mut a = low - pad;
    let mut b = high + pad;
    if step.is_finite() && step > 0. {
        a = (a / step).floor() * step;
        b = (b / step).ceil() * step;
    }
    if low > 0. {
        a = a.max(0.);
    }
    if high < 0. {
        b = b.min(0.);
    }
    if a.is_finite() && b.is_finite() && a < b {
        (a, b)
    } else if low == high {
        if low > 0. {
            (low * 0.99, low)
        } else {
            (low, low * 0.99)
        }
    } else {
        (low, high)
    }
}
fn compact_axis(v: f64) -> String {
    let plain = if v.abs() < 1e-12 && v != 0. {
        format!("{v:.3e}")
    } else {
        format_plain(v)
    };
    if plain.len() > 9 {
        format!("{v:.3e}")
    } else if plain.contains('.') && !plain.contains('e') {
        plain.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        plain
    }
}
fn frame_at(pointer: f32, graph: Rect, range: (f64, f64), n: usize) -> usize {
    (range.0 + (pointer - graph.left()) as f64 / graph.width() as f64 * (range.1 - range.0))
        .round()
        .clamp(0., n.saturating_sub(1) as f64) as usize
}
impl DataAnalysisPanel {
    #[cfg(test)]
    pub(crate) fn split_window(&self) -> Option<(f64, f64)> {
        self.split.window
    }
    #[cfg(test)]
    pub(crate) fn probe(&self) -> Option<(usize, egui::Pos2, Vec<Option<f64>>)> {
        self.split.probe.clone()
    }
    #[cfg(test)]
    pub(crate) fn metrics(&self) -> (usize, usize, usize, usize) {
        (
            self.frame_count,
            self.split.frames.len(),
            self.split.frames.capacity() * std::mem::size_of::<Span>(),
            self.lod_lines.iter().map(Vec::len).sum(),
        )
    }
    #[cfg(test)]
    pub(crate) fn test_hit(&self, row: usize) -> Option<f64> {
        exact(&self.series[0].points, self.split.hit(row, 0).0?.x)
    }
    pub(crate) fn split_epoch(&self) -> u64 {
        self.split.epoch
    }
    pub(crate) fn split_row(&self) -> Option<usize> {
        self.split.selected.map(|s| s.0).or_else(|| {
            self.split
                .span_at(self.split.pinned?)
                .map(|f| f.first.max(self.split.floor))
        })
    }
    pub(crate) fn release_split(&mut self) {
        self.split.release();
        self.split.full = true;
    }
    pub(crate) fn paint_split(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        t: &Tokens,
        source: (u64, usize),
        click: Option<usize>,
    ) -> bool {
        let zh = lang == Lang::Zh;
        let tr = |a: &'static str, b: &'static str| if zh { a } else { b };
        let n = self.frame_count;
        let mut close = false;
        let mut zoom = 1.;
        let mut step = 0i8;
        let mut x_slot = None;
        let mut row_slot = None;
        let wide = ui.available_width() >= if zh { 520. } else { 630. };
        let compact = ui.available_width() < if zh { 392. } else { 470. };
        ui.spacing_mut().item_spacing = vec2(5., 4.);
        ui.horizontal(|ui|{
            let auto=self.split.window.is_none() && self.split.selected.is_none() && self.split.pinned.is_none();
            let full=ui.selectable_label(auto && self.split.full,tr("全程","Full")).on_hover_text(tr("显示全部历史，持续更新 · 双击图表恢复","Fit all samples · double-click to reset"));
            #[cfg(test)] ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("split-full"),full.rect));
            if full.clicked(){self.split.release();self.split.full=true;}
            let follow=ui.selectable_label(auto && !self.split.full,tr("跟随最新","Follow")).on_hover_text(tr("跟随最近 80 帧","Follow the last 80 frames"));
            #[cfg(test)] ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("split-follow"),follow.rect));
            if follow.clicked(){self.split.release();}
            if !compact {
                ui.separator();
                if ui.button("−").on_hover_text(tr("缩小横轴","Zoom out")).clicked(){zoom=2.;}
                if ui.button("+").on_hover_text(tr("放大横轴","Zoom in")).clicked(){zoom=0.5;}
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui|{
                let b=ui.button("×");
                #[cfg(test)]ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new("split-close"),b.rect));
                close=b.clicked();
                ui.menu_button(tr("视图","View"), |ui|{
                    if ui.checkbox(&mut self.split.by_unit,tr("同单位叠加","Group by unit")).changed(){
                        self.split.vertical.fill(None);self.split.track_page=0;
                    }
                    ui.checkbox(&mut self.split.strict,tr("缺值断线","Break at missing samples"));
                    if ui.button(tr("恢复纵轴自适应","Fit vertical axes")).clicked(){self.split.vertical.fill(None);}
                    if compact {ui.horizontal(|ui|{
                        if ui.button("X−").clicked(){zoom=2.;}
                        if ui.button("X+").clicked(){zoom=0.5;}
                    });}
                    for (i,s) in self.series.iter().enumerate(){
                        let mut show=!self.split.hidden[i];
                        if ui.checkbox(&mut show,format!("CH{}  {}",i+1,channel_name(s).chars().take(22).collect::<String>())).changed(){
                            self.split.hidden[i]=!show;
                        }
                    }
                    ui.separator();
                    ui.set_max_width(255.);
                    ui.small(tr("趋势线连接有效样本，未采样处不补值。单击锁定，双击全程。滚轮缩放，拖动平移，按住 Shift 调整单轨纵轴。","Lines join samples, never fill values. Click to pin, double-click to fit. Wheel to zoom, drag to pan. Hold Shift to adjust a track vertically."));
                });
                if wide {
                    let overlay=ui.selectable_label(self.split.by_unit,tr("同单位叠加","Overlay units"));
                    #[cfg(test)]ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new("split-overlay"),overlay.rect));
                    if overlay.clicked(){
                        self.split.by_unit=!self.split.by_unit;self.split.vertical.fill(None);self.split.track_page=0;
                    }
                }
            });
        });
        if self.live_source_generation != Some(source.0)
            || self.after_cache.is_some()
            || !self.split.matches_rules(self)
        {
            self.split.selected = None;
            self.split.pinned = None;
            ui.label(tr(
                "正在切换来源或规则，请检查数据分析页",
                "Check source and rules in Data Analysis",
            ));
            return close;
        }
        if let Some(warning) = self.history_error.as_ref().or(self
            .gap_notice
            .as_ref()
            .filter(|s| !s.starts_with("串口来源或日志已重置")))
        {
            ui.add(egui::Label::new(RichText::new(warning).color(t.warning)).truncate())
                .on_hover_text(warning);
        }
        if self.filters[..self.series_count]
            .iter()
            .all(|s| s.trim().is_empty())
            || matches!(self.live_rules, Some((_, Err(_))))
        {
            ui.label(tr(
                "请在数据分析页设置有效的提取字段",
                "Set valid fields in Data Analysis",
            ));
            ui.label(&self.status);
            return close;
        }
        if let Some(row) = click {
            self.split.select(row, 0);
        }
        let selected = self.split.selected;
        let (hit, choices) = selected
            .map(|(row, k)| self.split.hit(row, k))
            .unwrap_or_default();
        let locked = selected.is_some() || self.split.pinned.is_some();
        let mut x = if selected.is_some() {
            hit.map(|h| h.x)
        } else {
            self.split.pinned.or_else(|| n.checked_sub(1))
        };
        let mut range = self.split.viewport(n, x);
        if zoom != 1. && n > 0 {
            let anchor = x
                .map(|v| (v as f64 - range.0) / (range.1 - range.0))
                .filter(|v| locked && (0.0..=1.).contains(v))
                .unwrap_or(0.5);
            self.split.navigate(n, range, anchor, zoom, 0.);
            range = self.split.window.unwrap();
        }
        if !locked && self.split.window.is_some() && n > 0 {
            x = Some((range.1.floor().max(0.) as usize).min(n - 1));
        }
        ui.horizontal_wrapped(|ui| {
            if let Some((row, index)) = selected.filter(|_| hit.is_none()) {
                ui.label(format!("{} {}", tr("行", "Line"), row + 1));
                ui.colored_label(
                    t.warning,
                    if self.split.rows.is_some() && (row < source.1 || row >= self.live_cursor) {tr("超出绘制范围","Outside range")} else if row < self.split.floor || row < source.1 {
                        tr("行已过期", "Expired")
                    } else if row >= self.live_cursor {
                        tr("等待解析", "Queued")
                    } else if choices > index {
                        tr("末帧待闭合", "Pending next header")
                    } else {
                        tr("无对应帧", "No frame")
                    },
                );
            }
            if let Some(x) = x {
                if ui
                    .add_enabled(x > 0, egui::Button::new("‹"))
                    .on_hover_text(tr("上一帧", "Previous frame"))
                    .clicked()
                {
                    step = -1;
                }
                let digits = n.to_string().len().max(2) as f32;
                x_slot = Some(
                    ui.allocate_exact_size(vec2(19. + digits * 8.5, 22.), Sense::hover())
                        .0,
                );
                if ui
                    .add_enabled(x + 1 < n, egui::Button::new("›"))
                    .on_hover_text(tr("下一帧", "Next frame"))
                    .clicked()
                {
                    step = 1;
                }
                let line_digits = self.live_cursor.to_string().len().max(2) as f32;
                let wide_line = if self.frame_header.trim().is_empty() {
                    line_digits
                } else {
                    line_digits * 2. + 1.
                };
                row_slot = Some(
                    ui.allocate_exact_size(
                        vec2((if zh { 21. } else { 32. }) + wide_line * 7.5, 22.),
                        Sense::hover(),
                    )
                    .0,
                );
                if locked
                    && ((x as f64) < range.0 || (x as f64) > range.1)
                    && ui.small_button(tr("定位", "Reveal")).clicked()
                {
                    self.split.reveal = true;
                    range = self.split.viewport(n, Some(x));
                }
                if !compact || !locked {
                    ui.small(if zh {
                        format!("·  共 {n} 帧")
                    } else {
                        format!("·  {n} frames")
                    });
                }
                if locked && x + 1 < n {
                    ui.colored_label(t.accent, format!("{} {}", tr("最新", "Latest"), n - 1));
                }
            }
            if let Some((row, k)) = selected.filter(|_| choices > 1) {
                if ui.add_enabled(k > 0, egui::Button::new("‹")).clicked() {
                    self.split.select(row, k - 1);
                }
                ui.small(format!("{} / {choices}", k + 1));
                if ui
                    .add_enabled(k + 1 < choices, egui::Button::new("›"))
                    .clicked()
                {
                    self.split.select(row, k + 1);
                }
            }
            if n == 0 || self.split.start.is_some() && !locked && wide {
                ui.small(tr("等待完整帧", "Pending frame"));
            }
            if !compact {
                if ui
                    .selectable_label(
                        self.split.strict,
                        if self.split.strict {
                            tr("缺值断线", "Gaps")
                        } else {
                            tr("连续趋势", "Trend")
                        },
                    )
                    .on_hover_text(tr(
                        "切换缺值断线。趋势连接相邻有效样本，不补写数据。",
                        "Toggle breaks. Trend joins valid samples, never fills values.",
                    ))
                    .clicked()
                {
                    self.split.strict = !self.split.strict;
                }
            }
        });
        if let Some(x) = x.filter(|_| step != 0) {
            self.split.pin(x.saturating_add_signed(step as isize));
            ui.ctx().request_repaint();
        }

        // Use the entire row for the numeric readouts and leave the plot unobstructed.
        let cols = ((ui.available_width() / 180.).floor() as usize)
            .clamp(1, 4)
            .min(self.series.len().max(1));
        let row_h = (ui
            .text_style_height(&egui::TextStyle::Monospace)
            .max(ui.text_style_height(&egui::TextStyle::Body))
            + 12.)
            .ceil()
            .max(32.);
        let stride = row_h + 4.;
        let total = self.series.len().div_ceil(cols);
        let rows = (((ui.available_height() * 0.29).min(220.) + 4.) / stride)
            .floor()
            .max(1.) as usize;
        let height = rows.min(total).max(1) as f32 * stride - 4.;
        if total > rows {
            ui.small(if zh {
                format!("共 {} 路 · 滚动查看更多", self.series.len())
            } else {
                format!("{} channels · Scroll for more", self.series.len())
            });
        }
        let mut cards = Vec::new();
        egui::ScrollArea::vertical()
            .id_salt("split-values")
            .max_height(height)
            .auto_shrink([false, true])
            .show_viewport(ui, |ui, view| {
                let first =
                    ((view.top() / stride).round() as usize).min(total.saturating_sub(rows));
                let origin = ui.max_rect().min + vec2(0., view.top());
                ui.set_height((total as f32 * stride - 4.).max(0.));
                let width = (ui.available_width() + 4.) / cols as f32;
                let end = (first + rows).min(total);
                #[cfg(test)]
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        egui::Id::new("split-list"),
                        (first, end, height, row_h, stride),
                    )
                });
                for i in first * cols..(end * cols).min(self.series.len()) {
                    let cell = Rect::from_min_size(
                        origin
                            + vec2(
                                (i % cols) as f32 * width,
                                (i / cols - first) as f32 * stride,
                            ),
                        vec2(width - 4., row_h),
                    );
                    let r = ui.interact(cell, ui.id().with(("live-card", i)), Sense::click());
                    if r.clicked() {
                        self.split.hidden[i] = !self.split.hidden[i];
                    }
                    cards.push((i, cell, r));
                }
            });
        #[cfg(test)]
        {
            self.split.probe = None;
        }
        let mut read = x;
        let mut preview = locked || self.split.window.is_some();
        if n == 0 || self.cached_extent.is_none() {
            ui.centered_and_justified(|ui| {
                ui.label(if self.split.rows.is_some(){tr("未匹配到数值，请重新选择字段或范围","No numeric samples. Check fields and range.")}else{tr("等待匹配的串口数据", "Waiting for matching samples")})
            });
        } else {
            (read, preview) = self.split_plot(ui, t, x, range, zh);
        }
        if let Some(f) = read {
            if let Some(rect) = x_slot {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format!("X {f}"),
                    FontId::monospace(13.),
                    if locked || preview {
                        t.accent
                    } else {
                        t.text_primary
                    },
                );
            }
            if let Some(rect) = row_slot {
                let label = if let Some(hit) = self.split.span_at(f) {
                    let line = if hit.first == hit.last {
                        (hit.first + 1).to_string()
                    } else {
                        format!("{}–{}", hit.first + 1, hit.last + 1)
                    };
                    format!("{} {line}", tr("行", "Line"))
                } else {
                    tr("历史", "History").into()
                };
                ui.painter_at(rect).text(
                    rect.left_center(),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(12.),
                    t.text_muted,
                );
            }
        }
        for (i, cell, r) in cards {
            let s = &self.series[i];
            let show = !self.split.hidden[i];
            let color = if show { ink(s, t) } else { t.text_muted };
            let painter = ui.painter_at(cell);
            painter.rect_filled(
                cell,
                5,
                if r.hovered() {
                    t.button_hover
                } else if show {
                    t.surface_bg
                } else {
                    t.canvas_bg
                },
            );
            painter.rect_filled(
                Rect::from_min_size(
                    cell.left_top() + vec2(1., 5.),
                    vec2(3., cell.height() - 10.),
                ),
                2,
                color,
            );
            let y = cell.center().y;
            let ch = painter.text(
                pos2(cell.left() + 9., y),
                Align2::LEFT_CENTER,
                format!("CH{}", i + 1),
                FontId::proportional(12.),
                color,
            );
            let name = channel_name(s);
            let last = s.points.last();
            let sample = if preview {
                read.and_then(|f| exact(&s.points, f).map(|v| (f, v)))
            } else {
                last.map(|p| (p[0] as usize, p[1]))
            };
            let raw = sample.map_or_else(|| "—".into(), |(_, v)| format_plain(v));
            let suffix = unit(s);
            let age = sample.is_some_and(|(f, _)| Some(f) != read);
            let fg = if show { t.text_primary } else { t.text_muted };
            let u = painter.text(
                pos2(cell.right() - 7., y),
                Align2::RIGHT_CENTER,
                suffix,
                FontId::proportional(12.),
                t.text_muted,
            );
            let mut val = raw;
            if val.len() > 11 {
                if let Some((_, v)) = sample {
                    val = format!("{v:.3e}");
                }
            }
            if age {
                val.insert(0, '~');
            }
            let value = painter.text(
                pos2(u.left() - 5., y),
                Align2::RIGHT_CENTER,
                val,
                FontId::monospace(13.),
                fg,
            );
            let left = ch.right() + 6.;
            let w = value.left() - left - 4.;
            if w > 12. {
                let mut job = egui::text::LayoutJob::simple_singleline(
                    name.to_owned(),
                    FontId::proportional(13.),
                    fg,
                );
                job.wrap.max_width = w;
                job.wrap.max_rows = 1;
                let galley = painter.layout_job(job);
                painter.galley(pos2(left, y - galley.size().y * 0.5), galley, fg);
            }
            let detail = sample.map_or_else(
                || tr("本帧未采样", "Not sampled").into(),
                |(f, v)| format!("X {f}   {v} {suffix}"),
            );
            r.on_hover_text(format!(
                "CH{}   {}\n{}\n{}",
                i + 1,
                s.label,
                detail,
                tr(
                    "点击显示或隐藏 · ~ 表示上次采样",
                    "Click to toggle · ~ previous sample"
                )
            ));
        }
        close
    }
    fn split_plot(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        x: Option<usize>,
        range: (f64, f64),
        zh: bool,
    ) -> (Option<usize>, bool) {
        let mut tracks: Vec<Vec<usize>> = Vec::new();
        for (i, s) in self.series.iter().enumerate() {
            if self.split.hidden[i] || s.points.is_empty() {
                continue;
            }
            if let Some(group) = tracks.iter_mut().find(|group| {
                self.split.by_unit
                    && s.kind != DataKind::Scalar
                    && self.series[group[0]].kind == s.kind
            }) {
                group.push(i);
            } else {
                tracks.push(vec![i]);
            }
        }
        let count = tracks.len();
        let per_page = if ui.available_height() < 30. + count as f32 * 46. {
            ((ui.available_height() - 58.) / 46.).floor().max(1.) as usize
        } else {
            count.max(1)
        };
        let pages = count.div_ceil(per_page);
        self.split.track_page = self.split.track_page.min(pages.saturating_sub(1));
        if pages > 1 {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.split.track_page > 0, egui::Button::new("‹"))
                    .clicked()
                {
                    self.split.track_page -= 1;
                }
                ui.small(format!(
                    "{}  {} / {pages}",
                    if zh { "曲线" } else { "Tracks" },
                    self.split.track_page + 1
                ));
                if ui
                    .add_enabled(self.split.track_page + 1 < pages, egui::Button::new("›"))
                    .clicked()
                {
                    self.split.track_page += 1;
                }
            });
        }
        let first = self.split.track_page * per_page;
        let (rect, r) = ui.allocate_exact_size(
            ui.available_size().max(vec2(1., 1.)),
            Sense::click_and_drag(),
        );
        if rect.height() < 48. || rect.width() < 155. {
            return (x, true);
        }
        let graph = Rect::from_min_max(
            rect.min + vec2(if rect.width() < 430. { 68. } else { 79. }, 5.),
            rect.max - vec2(12., 24.),
        );
        #[cfg(test)]
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new("split-graph"), graph));
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 6, t.plot_bg);
        let font = FontId::monospace(11.);
        if count == 0 {
            paint.text(
                graph.center(),
                Align2::CENTER_CENTER,
                if zh {
                    "点击通道显示曲线"
                } else {
                    "Select a channel"
                },
                font,
                t.text_muted,
            );
            return (x, true);
        }
        let n = self.frame_count;
        let w = graph.width() as f64;
        let pointer = r.hover_pos().filter(|p| graph.contains(*p));
        let interaction = r.interact_pointer_pos().or(pointer);
        let (mut lo, mut hi) = range;
        let (scroll, shift, pressed, released, zoom) = ui.input(|i| {
            (
                i.smooth_scroll_delta,
                i.modifiers.shift,
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.zoom_delta(),
            )
        });
        let (wheel, pan) = if pointer.is_some() {
            if shift {
                (ctrl_shift_wheel_scroll(ui), 0.)
            } else {
                (scroll.y, scroll.x)
            }
        } else {
            (0., 0.)
        };
        let vertical = shift || interaction.is_some_and(|p| p.x < graph.left());
        let delta = r.drag_delta();
        let zoom = if pointer.is_some() && !shift {
            zoom as f64
        } else {
            1.
        };
        if !vertical && (r.dragged() || wheel != 0. || pan != 0. || zoom != 1.) {
            let anchor = pointer.map_or(0.5, |p| ((p.x - graph.left()) as f64 / w).clamp(0., 1.));
            self.split.navigate(
                n,
                range,
                anchor,
                (-wheel as f64 * 0.009).exp() / zoom,
                (delta.x + pan) as f64 / w,
            );
            (lo, hi) = self.split.window.unwrap();
            ui.ctx().request_repaint();
        }
        let px = |v: f64| graph.left() + ((v - lo) * w / (hi - lo)) as f32;
        if pressed {
            self.split.press = pointer.map(|p| frame_at(p.x, graph, (lo, hi), n));
        }
        if r.dragged() {
            self.split.press = None;
        }
        if r.double_clicked() || r.secondary_clicked() {
            self.split.release();
            self.split.full = true;
            ui.ctx().request_repaint();
        } else if r.clicked() && pointer.is_some() {
            if let Some(f) = self.split.press.take() {
                self.split.pin(f);
                self.split.viewport(n, Some(f));
                ui.ctx().request_repaint();
            }
        }
        if released {
            self.split.press = None;
        }
        let hover = pointer
            .filter(|_| !r.dragged())
            .map(|p| frame_at(p.x, graph, (lo, hi), n));
        let locked = self.split.selected.is_some() || self.split.pinned.is_some();
        let read = if locked {
            self.split.pinned.or(x)
        } else if self.split.window.is_some() {
            hover.or_else(|| Some((hi.floor().max(0.) as usize).min(n - 1)))
        } else {
            hover.or(x)
        };
        let cursor = read.filter(|&f| (lo..=hi).contains(&(f as f64)));
        let hover_ink = t.accent;
        let grid = t
            .plot_border
            .gamma_multiply(if t.scope_dark { 0.68 } else { 0.6 });
        let tick_w = ((n.to_string().len() as f64 * 7.) + 22.).max(60.);
        let target = (w / tick_w).floor().clamp(2., 14.) as usize;
        let mut prev_label = graph.left() - 4.;
        for v in nice_axis_ticks(lo.max(0.), hi.min(n as f64 - 1.), target) {
            if v.fract().abs() > 1e-6 && (v.round() - v).abs() > 1e-6 {
                continue;
            }
            let v = v.round().max(0.);
            let cx = px(v);
            if !graph.x_range().contains(cx) {
                continue;
            }
            let text = format!("{v:.0}");
            let width = text.len() as f32 * 7.;
            let left = (cx - width / 2.).clamp(
                graph.left() - 3.,
                (rect.right() - width - 3.).max(graph.left() - 3.),
            );
            if left < prev_label {
                continue;
            }
            paint.vline(cx, graph.y_range(), Stroke::new(1.0_f32, grid));
            paint.text(
                pos2(left, graph.bottom() + 5.),
                Align2::LEFT_TOP,
                text,
                font.clone(),
                t.plot_fg,
            );
            prev_label = left + width + 12.;
        }
        paint.text(
            pos2(rect.left() + 9., graph.bottom() + 5.),
            Align2::LEFT_TOP,
            if zh { "帧 X" } else { "Frame X" },
            font.clone(),
            t.plot_fg,
        );
        let key = Self::lod_key_of(lo, hi, -graph.width());
        if self.lod_key != Some(key) || self.lod_lines.len() != self.series.len() {
            self.lod_lines = self
                .series
                .iter()
                .map(|s| s.points.visible(lo, hi, w.ceil().max(64.) as usize))
                .collect();
            self.lod_key = Some(key);
        }
        let lane = graph.height() / (count - first).min(per_page) as f32;
        let axis_font = FontId::monospace(if rect.width() < 430. { 10.5 } else { 11.5 });
        for (k, group) in tracks.iter().skip(first).take(per_page).enumerate() {
            let top = graph.top() + lane * k as f32;
            let plot = Rect::from_min_max(
                pos2(graph.left(), top + 1.),
                pos2(graph.right(), top + lane - 1.),
            );
            let axis = Rect::from_min_max(
                pos2(rect.left() + 2., top),
                pos2(graph.left() - 3., top + lane),
            );
            let axis_p = paint.with_clip_rect(axis);
            let layer = paint.with_clip_rect(plot);
            let marks = paint.with_clip_rect(plot.expand2(vec2(4.8, 0.)));
            if k > 0 {
                paint.hline(rect.x_range(), top, Stroke::new(1.0_f32, t.plot_border));
            }
            paint.vline(
                graph.left(),
                plot.y_range(),
                Stroke::new(1.0_f32, t.plot_border),
            );
            let id = group[0];
            let mut low = f64::INFINITY;
            let mut high = f64::NEG_INFINITY;
            for &i in group {
                let line = &self.lod_lines[i];
                let mut found = false;
                for &[xx, y] in line {
                    if (lo..=hi).contains(&xx) {
                        low = low.min(y);
                        high = high.max(y);
                        found = true;
                    }
                }
                // A zoomed-in viewport may lie wholly between two samples.
                if !found
                    && line.len() == 2
                    && line[0][0] < lo
                    && line[1][0] > hi
                    && self
                        .split
                        .joins(&self.series[i].points, line[0][0], line[1][0])
                {
                    low = low.min(line[0][1]).min(line[1][1]);
                    high = high.max(line[0][1]).max(line[1][1]);
                }
            }
            let mut bounds = self.split.vertical[id].unwrap_or_else(|| {
                if low.is_finite() {
                    track_bounds(low, high)
                } else {
                    (0., 1.)
                }
            });
            let vwheel = if shift {
                if wheel != 0. {
                    wheel
                } else {
                    scroll.x + scroll.y
                }
            } else if vertical && r.hovered() {
                scroll.y
            } else {
                0.
            };
            if vertical
                && interaction.is_some_and(|p| plot.y_range().contains(p.y))
                && low.is_finite()
                && (vwheel != 0. || r.dragged())
            {
                let span = bounds.1 - bounds.0;
                let mid =
                    (bounds.0 + bounds.1) * 0.5 + delta.y as f64 / plot.height() as f64 * span;
                let half = span * 0.5 * (-vwheel as f64 * 0.009).exp();
                if half > 1e-12
                    && (mid + half).is_finite()
                    && (mid - half).is_finite()
                    && mid + half > mid - half
                {
                    bounds = (mid - half, mid + half);
                    self.split.vertical[id] = Some(bounds);
                }
            }
            let (a, b) = bounds;
            let py = |v: f64| {
                let y = if (b - a).is_finite() {
                    (b - v) / (b - a)
                } else {
                    (b * 0.5 - v * 0.5) / (b * 0.5 - a * 0.5)
                };
                plot.top() + y.clamp(-10., 11.) as f32 * plot.height()
            };
            let group_color = if group.len() == 1 {
                ink(&self.series[id], t)
            } else {
                t.plot_fg
            };
            let title = if group.len() == 1 {
                format!("CH{} {}", id + 1, unit(&self.series[id]))
            } else {
                unit(&self.series[id]).to_owned()
            };
            let title_y = plot.center().y;
            axis_p.text(
                pos2(graph.left() - 7., title_y),
                Align2::RIGHT_CENTER,
                &title,
                axis_font.clone(),
                group_color,
            );
            if !low.is_finite() {
                layer.text(
                    plot.center(),
                    Align2::CENTER_CENTER,
                    if zh {
                        "区间内无采样"
                    } else {
                        "No samples"
                    },
                    font.clone(),
                    t.text_muted,
                );
                continue;
            }
            let scale_steps = if lane < 100. {
                2
            } else {
                ((lane / 47.).floor() as usize).clamp(3, 7)
            };
            let ticks = nice_axis_ticks(a, b, scale_steps + 1);
            let mut labels = Vec::<f32>::new();
            let mut tick = |value: f64| {
                let y = py(value);
                if !y.is_finite() || !plot.y_range().contains(y) {
                    return;
                }
                layer.hline(plot.x_range(), y, Stroke::new(1.0_f32, grid));
                let y = y.clamp(top + 8., (top + lane - 8.).max(top + 8.));
                if (title_y - y).abs() < 14. || labels.iter().any(|v| (*v - y).abs() < 14.) {
                    return;
                }
                labels.push(y);
                axis_p.text(
                    pos2(graph.left() - 7., y),
                    Align2::RIGHT_CENTER,
                    compact_axis(value),
                    axis_font.clone(),
                    t.plot_fg,
                );
            };
            if lane >= 46. {
                tick(b);
                tick(a);
            }
            if lane > 90. {
                for v in ticks {
                    tick(v);
                }
            }
            if interaction.is_some_and(|p| axis.contains(p)) {
                r.clone().on_hover_text(format!(
                    "{}   {} … {}\n{}",
                    title,
                    a,
                    b,
                    if zh {
                        "纵轴滚轮缩放 · 拖动平移 · 双击复位"
                    } else {
                        "Wheel to zoom · drag to pan · double-click to reset"
                    }
                ));
            }
            for &i in group {
                let s = &self.series[i];
                let color = ink(s, t);
                let limit = match s.kind {
                    DataKind::Voltage => self.thr_voltage_on.then_some(self.thr_voltage),
                    DataKind::Current => self.thr_current_on.then_some(self.thr_current),
                    DataKind::Temperature => {
                        self.thr_temperature_on.then_some(self.thr_temperature)
                    }
                    _ => None,
                };
                if i == id {
                    if let Some(y) = limit.filter(|v| (a..=b).contains(v)).map(py) {
                        layer.extend(egui::Shape::dashed_line(
                            &[pos2(plot.left(), y), pos2(plot.right(), y)],
                            Stroke::new(1.2_f32, t.warning),
                            6.,
                            4.,
                        ));
                    }
                }
                let line = &self.lod_lines[i];
                let mut path = Vec::with_capacity(if self.split.strict { 32 } else { line.len() });
                let draw = |path: &mut Vec<egui::Pos2>| {
                    if path.len() == 1 {
                        layer.circle_filled(path[0], 2.4, color);
                    } else if !path.is_empty() {
                        layer.add(egui::Shape::line(
                            std::mem::take(path),
                            Stroke::new(1.65_f32, color),
                        ));
                    }
                    path.clear();
                };
                let mut prev = None;
                for &[xx, v] in line {
                    if prev.is_some_and(|p| !self.split.joins(&s.points, p, xx)) {
                        draw(&mut path);
                    }
                    let point = pos2(px(xx), py(v));
                    if point.is_finite() {
                        path.push(point);
                    }
                    prev = Some(xx);
                }
                draw(&mut path);
                if let Some(f) = cursor {
                    if let Some(v) = exact(&s.points, f) {
                        let point = pos2(px(f as f64), py(v));
                        if plot.contains(point) {
                            marks.circle_filled(point, 4.6, t.plot_bg);
                            marks.circle_filled(point, 3.1, color);
                            #[cfg(test)]
                            if self.split.probe.is_none() {
                                self.split.probe = Some((
                                    f,
                                    point,
                                    self.series.iter().map(|s| exact(&s.points, f)).collect(),
                                ));
                            }
                        }
                    }
                }
            }
        }
        if let Some(f) = cursor {
            paint.vline(
                px(f as f64),
                graph.y_range(),
                Stroke::new(1.0_f32, t.accent.gamma_multiply(0.7)),
            );
        }
        if let Some(hx) = hover {
            let cx = px(hx as f64);
            if graph.x_range().contains(cx) {
                paint.vline(cx, graph.y_range(), Stroke::new(1.0_f32, hover_ink));
                let label = format!("X {hx}");
                let width = (label.len() as f32 * 7. + 14.).min(graph.width());
                let pos = pos2(
                    cx.clamp(
                        graph.left() + width / 2.,
                        (graph.right() - width / 2.).max(graph.left() + width / 2.),
                    ),
                    graph.bottom() + 12.,
                );
                paint.rect_filled(
                    Rect::from_center_size(pos, vec2(width, 19.)),
                    4,
                    t.accent_fill,
                );
                paint.text(pos, Align2::CENTER_CENTER, label, font, t.accent_text);
            }
            if locked && Some(hx) != x {
                r.clone().on_hover_ui_at_pointer(|ui| {
                    ui.strong(format!("X {hx}"));
                    for (i, s) in self.series.iter().enumerate() {
                        if !self.split.hidden[i] {
                            ui.label(format!(
                                "CH{}  {} {}",
                                i + 1,
                                exact(&s.points, hx).map_or_else(|| "—".into(), |v| v.to_string()),
                                unit(s)
                            ));
                        }
                    }
                });
            }
        }
        (
            read,
            locked || hover.is_some() || self.split.window.is_some(),
        )
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    fn panel(header: &str) -> DataAnalysisPanel {
        let mut d = DataAnalysisPanel::new(&AppConfig::default());
        d.source = DataSource::SerialLive;
        d.frame_header = header.into();
        d.series_count = 2;
        d.filters[0] = "VIN".into();
        d.filters[1] = "I".into();
        d.prepare_live_poll(0, 0, (1, 0), Lang::Zh);
        d
    }
    #[test]
    fn sparse_trend_never_creates_a_sample_or_crosses_a_known_loss() {
        let mut d = panel("");
        d.kinds[0] = DataKind::Power;
        d.ingest_batch(
            &["VIN 1.25 W", "I 400", "debug", "VIN 1275mW", "I 3"],
            5,
            Lang::Zh,
        );
        let data = &d.series[0].points;
        assert_eq!(exact(data, 0), Some(1250.));
        assert_eq!(exact(data, 1), None);
        assert_eq!(exact(data, 3), Some(1275.));
        assert_eq!(unit(&d.series[0]), "mW");
        assert!(d.split.joins(data, 0., 3.));
        d.split.strict = true;
        assert!(!d.split.joins(data, 0., 3.));
        d.split.strict = false;
        d.split.breaks.push(2);
        assert!(!d.split.joins(data, 0., 3.));
        assert_eq!(data.len(), 2);
        let mut b = panel("HDR");
        b.ingest_batch(
            &[
                "HDR VIN 7",
                "HDR",
                &"q".repeat(MAX_PARTIAL),
                "HDR VIN 9",
                "HDR",
            ],
            5,
            Lang::Zh,
        );
        assert_eq!(b.series[0].points.len(), 2);
        assert!(!b.split.joins(&b.series[0].points, 0., 1.));
    }
    #[test]
    fn scale_preserves_sign_and_small_spans() {
        assert_eq!(track_bounds(300., 19300.).0, 0.);
        assert_eq!(track_bounds(-19300., -300.).1, 0.);
        for (l, h) in [
            (5., 5.),
            (4800., 5090.),
            (-10., 10.),
            (0., 0.),
            (0.0001, 0.0002),
        ] {
            let (a, b) = track_bounds(l, h);
            assert!(a <= l && b >= h && a < b);
        }
    }
    #[test]
    fn full_navigation_and_historical_pin() {
        let mut d = panel("");
        d.release_split();
        d.ingest_batch(&vec!["VIN 10"; 7000], 7000, Lang::Zh);
        assert_eq!(d.split.viewport(7000, None), (-0.5, 6999.5));
        d.split.pin(5);
        assert_eq!(d.split_row(), None);
        assert_eq!(exact(&d.series[0].points, 5), Some(10.));
        let range = d.split.viewport(7000, Some(5));
        d.split.navigate(7000, range, 0.5, 0.5, 0.);
        assert_eq!(d.split.viewport(7010, Some(5)), (1749.5, 5249.5));
        d.split.pin(4000);
        assert_eq!(d.split_row(), Some(4000));
        d.split.release();
        assert_eq!(d.split.viewport(7010, None), (6929.5, 7009.5));
    }
    #[test]
    fn downsampling_does_not_turn_dense_samples_into_gaps() {
        let points: HistoryPoints = (0..10000)
            .filter(|i| *i != 4000)
            .map(|i| [i as f64, 5.])
            .collect();
        let line = points.visible(0., 9999., 64);
        let breaks: Vec<_> = line
            .windows(2)
            .filter(|p| !continuous(&points, p[0][0], p[1][0]))
            .collect();
        assert_eq!(breaks.len(), 1);
        assert!(breaks[0][0][0] < 4000. && breaks[0][1][0] > 4000.);
    }
    #[test]
    fn consecutive_markers_and_pending_choice() {
        let mut d = panel("HDR");
        d.ingest_batch(&["junk", "HDR VIN 11", "I 22"], 3, Lang::Zh);
        assert_eq!(d.split.hit(0, 0), (None, 0));
        assert_eq!(d.split.hit(2, 0), (None, 1));
        d.split.select(2, 0);
        d.ingest_batch(&["HDR VIN 33 HDR VIN 44 HDR VIN 55"], 4, Lang::Zh);
        assert_eq!(d.split_row(), Some(2));
        assert_eq!(
            d.split.hit(2, 0).0.unwrap(),
            Span {
                first: 1,
                last: 2,
                x: 0,
                end_x: 0
            }
        );
        assert_eq!(exact(&d.series[1].points, 0), Some(22.));
        assert_eq!(d.split.hit(3, 0).1, 3);
        assert_eq!(d.split.hit(3, 1).0.unwrap().x, 2);
        assert_eq!(d.split.hit(3, 2).0, None);
        d.ingest_batch(&["I 777", "HDR"], 6, Lang::Zh);
        assert_eq!(d.split.hit(3, 2).0.unwrap().x, 3);
        assert_eq!(d.split.hit(4, 0).0.unwrap().x, 3);
        assert_eq!(exact(&d.series[0].points, 3), Some(55.));
        assert_eq!(exact(&d.series[1].points, 2), None);
        assert_eq!(exact(&d.series[1].points, 3), Some(777.));
    }
    #[test]
    fn no_header_sparse_duplicates_and_fifo() {
        let mut d = panel("");
        d.ingest_batch(&["VIN 1", "junk", "VIN 1", "I 3"], 4, Lang::Zh);
        assert_eq!(d.split.hit(2, 0).0.unwrap().x, 2);
        assert_eq!(exact(&d.series[0].points, 1), None);
        assert_eq!(exact(&d.series[1].points, 2), None);
        d.split.select(2, 0);
        d.ingest_batch(&vec!["VIN 9"; MAX_LIVE_LINES], 5004, Lang::Zh);
        assert_eq!(d.split.hit(2, 0), (None, 0));
        assert_eq!(d.split.hit(4, 0).0.unwrap().x, 4);
        assert_eq!(d.split.frames.len(), MAX_LIVE_LINES);
        assert_eq!(d.series[0].points[0], [0., 1.]);
        let (a, b) = d.split.viewport(5004, Some(4));
        assert!(a < 4. && b > 4.);
        assert_eq!(d.split.viewport(9999, Some(4)), (a, b));
        d.split.release();
        assert!(d.split.viewport(9999, None).0 > 9900.);
    }
    #[test]
    fn changed_source_and_draft_rule_invalidate() {
        let mut d = panel("HDR");
        d.ingest_batch(&["HDR VIN 1"], 1, Lang::Zh);
        d.split.select(0, 0);
        let old = d.split_epoch();
        assert!(d.prepare_live_poll(2, 0, (2, 1), Lang::Zh));
        assert_ne!(old, d.split_epoch());
        assert_eq!(d.split_row(), None);
        d.ingest_batch(&["HDR VIN 99"], 2, Lang::Zh);
        assert_eq!(d.frame_count, 0);
        d.filters[0] = "TEMP".into();
        assert!(!d.prepare_live_poll(3, 0, (2, 1), Lang::Zh));
        d.apply_rules(Lang::Zh);
        assert!(d.split.tail.is_empty());
        assert_eq!(d.split.hit(1, 0), (None, 0));
        d.source = DataSource::File;
        d.on_source_changed(Lang::Zh);
        assert!(!d.wants_live_serial());
    }
    #[test]
    fn oversized_and_invalid_are_bounded() {
        let mut d = panel("HDR");
        d.ingest_batch(
            &[
                "HDR VIN 5",
                &"a".repeat(MAX_PARTIAL),
                "VIN 99",
                "HDR VIN 33",
                "HDR",
            ],
            5,
            Lang::Zh,
        );
        assert_eq!(d.split.hit(1, 0), (None, 0));
        assert_eq!(d.frame_count, 1);
        assert_eq!(d.test_hit(3), Some(33.));
        assert!(d.gap_notice.is_some());
        for filter in ["", "re:("] {
            let mut d = panel("HDR");
            d.filters[0] = filter.into();
            d.filters[1].clear();
            d.ingest_batch(&["HDR", "HDR", "HDR"], 3, Lang::Zh);
            assert_eq!(d.frame_count, 0);
            assert!(d.split.tail.is_empty());
        }
    }
}
