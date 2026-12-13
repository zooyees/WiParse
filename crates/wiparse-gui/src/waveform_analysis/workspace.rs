//! Waveform workbench chrome. Visibility is presentation state, independent of decoding.
use super::*;
use egui::{pos2, vec2, Align, Align2, FontId, Rect, Sense, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inspector {
    Measure,
    Protocol,
}

pub(super) struct Workspace {
    files: bool,
    inspector: Option<Inspector>,
    focus: bool,
    prefer_files: bool,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            files: true,
            inspector: None,
            focus: false,
            prefer_files: true,
        }
    }
}

impl Workspace {
    fn panes(&self, width: f32, loaded: bool) -> (bool, Option<Inspector>) {
        if !loaded {
            return (self.files, None);
        }
        if self.focus {
            return (false, None);
        }
        if width < 1040. && self.files && self.inspector.is_some() {
            return if self.prefer_files {
                (true, None)
            } else {
                (false, self.inspector)
            };
        }
        (self.files, self.inspector)
    }
    fn inspect(&mut self, tab: Inspector, visible: Option<Inspector>) {
        self.focus = false;
        self.prefer_files = false;
        self.inspector = (visible != Some(tab)).then_some(tab);
    }
}

impl WaveformAnalysisPanel {
    pub(super) fn close_selected_document(&mut self, lang: Lang) {
        if let Some(i) = self.selected {
            let path = self.waves.get(i).map(|w| w.path.clone());
            // Canonicalization can touch the filesystem; compute the
            // removal set before taking the source commit lock.
            let remove_mask: Vec<bool> = self
                .waves
                .iter()
                .enumerate()
                .map(|(idx, wave)| {
                    path.as_ref()
                        .map_or(idx == i, |path| same_wave_path(&wave.path, path))
                })
                .collect();
            self.remove_wave_mask(&remove_mask);
            if self.waves.is_empty() {
                self.last_x_range = None;
                self.last_y_range = None;
                self.pending_bounds = None;
                self.fit_request = false;
            } else {
                self.activate_wave(0);
            }
            self.status = t(lang, "已关闭波形", "Waveform closed").into();
            self.mark_extent_dirty();
        }
    }
    pub(super) fn fit_document(&mut self) {
        self.fit_request = true;
        self.pending_bounds = self.document_extent().or_else(|| self.selected_extent());
        if let Some(ext) = self.pending_bounds.as_ref() {
            self.last_x_range = Some((ext.min()[0], ext.max()[0]));
            self.last_y_range = Some((ext.min()[1], ext.max()[1]));
        }
    }

    pub(super) fn has_decoded_rows(&self) -> bool {
        self.bus_settings.kind != BusKind::Off
            && self.bus_result.as_ref().is_some_and(|r| {
                r.frames
                    .iter()
                    .any(|f| protocol_view::is_data_frame(self.bus_settings.kind, f))
            })
    }

    pub(super) fn workspace_ui(&mut self, ui: &mut Ui, full: Rect, lang: Lang, base: &Tokens) {
        let mut theme = *base;
        theme.plot_bg = if base.scope_dark {
            Color32::from_rgb(17, 19, 23)
        } else {
            Color32::WHITE
        };
        theme.accent_soft = if base.scope_dark {
            Color32::from_rgb(40, 61, 85)
        } else {
            Color32::from_rgb(228, 239, 253)
        };
        let t = &theme;
        ui.painter().rect_filled(full, 0, t.canvas_bg);
        let mut toolbar = full;
        toolbar.set_height(40.);
        panel_in_rect(ui, toolbar, |ui| self.workspace_toolbar(ui, lang, t));
        let mut body = full;
        body.min.y = toolbar.bottom() + PANEL_GAP;
        if !body.is_positive() {
            return;
        }
        let loaded = !self.waves.is_empty();
        if !loaded {
            self.workspace.focus = false;
        }
        let (files, inspector) = self.workspace.panes(full.width(), loaded);
        if let Some(page) = inspector {
            let mut side = body;
            side.min.x = side.right()
                - protocol_column_width(full.width())
                    .max(274.)
                    .min(body.width() * 0.45);
            body.max.x = side.left() - PANEL_GAP;
            ui.painter().rect_filled(side, 8, t.surface_bg);
            panel_in_rect(ui, side.shrink(8.), |ui| {
                let w = ui.available_width();
                let mut page = page;
                if let Some(first) = ui_theme::segmented_two(
                    ui,
                    t,
                    &super::t(lang, "测量", "Measure"),
                    &super::t(lang, "协议", "Protocol"),
                    page == Inspector::Measure,
                    vec2(w, 28.),
                ) {
                    page = if first {
                        Inspector::Measure
                    } else {
                        Inspector::Protocol
                    };
                    self.workspace.inspector = Some(page);
                }
                ui.add_space(4.);
                if page == Inspector::Measure {
                    self.measures_panel(ui, lang, t);
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("waveform-bus-settings")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_max_width(ui.available_width());
                            self.bus_decode_panel(ui, lang, t);
                        });
                }
            });
        }
        if files {
            let w = ui_theme::resizable_sidebar_width(
                ui,
                "waveform_analysis",
                body,
                SIDE_W,
                ui_theme::SIDEBAR_MIN_W,
                340.,
                PANEL_GAP,
                t,
            );
            let mut browser = body;
            browser.set_width(w);
            panel_in_rect(ui, browser, |ui| self.browser_panel(ui, lang, base));
            body.min.x += w + PANEL_GAP;
        }
        if self.protocol_results_open && !self.workspace.focus && self.has_decoded_rows() {
            let h = (body.height() * 0.26)
                .clamp(122., 230.)
                .min((body.height() - 170.).max(0.));
            if h > 60. {
                let mut results = body;
                results.min.y = body.bottom() - h;
                body.max.y = results.top() - PANEL_GAP;
                panel_in_rect(ui, results, |ui| self.protocol_results_panel(ui, lang, t));
            }
        }
        ui.painter().rect_filled(body, 8, t.surface_bg);
        if loaded {
            let mut channels = body;
            channels.set_height(36.);
            #[cfg(test)]
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::new("wave-channel-strip"), channels));
            panel_in_rect(ui, channels.shrink2(vec2(8., 3.)), |ui| {
                self.channel_strip(ui, lang, t)
            });
            ui.painter().hline(
                body.x_range(),
                channels.bottom(),
                Stroke::new(1.0_f32, t.divider),
            );
            body.min.y = channels.bottom() + 4.;
        }
        if loaded && self.waves.iter().all(|w| w.hidden) {
            ui.painter().text(
                body.center(),
                Align2::CENTER_CENTER,
                super::t(
                    lang,
                    "全部通道已隐藏，点击上方色点显示",
                    "All channels hidden · click a channel dot to show",
                ),
                FontId::proportional(14.),
                t.text_muted,
            );
        } else {
            panel_in_rect(ui, body, |ui| self.plot_area(ui, lang, t, false));
        }
    }

    fn workspace_toolbar(&mut self, ui: &mut Ui, lang: Lang, tokens: &Tokens) {
        let full = ui.max_rect();
        let loaded = !self.waves.is_empty();
        let width = full.width();
        let slim = width < 840.;
        let tiny = width < 680.;
        let (files, inspector) = self.workspace.panes(width, loaded);
        let (zh, en) = if self.workspace.focus {
            ("恢复", "Restore")
        } else {
            ("专注", "Focus")
        };
        ui.painter().rect_filled(full, 7, tokens.surface_bg);
        let inner = full.shrink2(vec2(8., 6.));
        let right_w = if !loaded {
            0.
        } else if tiny {
            84.
        } else {
            246.
        };
        let mut left = inner;
        left.max.x = (inner.right() - right_w).max(left.left());
        panel_in_rect(ui, left, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                ui.spacing_mut().interact_size.y = 28.;
                if chip(ui, tokens, &t(lang, "目录", "Files"), files, 60.).clicked() {
                    self.workspace.files = !files;
                    self.workspace.prefer_files = true;
                    self.workspace.focus = false;
                }
                if chip(ui, tokens, &t(lang, "打开…", "Open…"), false, 66.).clicked() {
                    self.open_files(lang);
                }
                if !loaded {
                    return;
                }
                if !tiny {
                    ui.separator();
                    if let Some(pan) = ui_theme::segmented_two(
                        ui,
                        tokens,
                        &t(lang, "平移", "Pan"),
                        &t(lang, "光标", "Cursor"),
                        self.mode == InteractMode::Pan,
                        vec2(128., 28.),
                    ) {
                        self.mode = if pan {
                            InteractMode::Pan
                        } else {
                            InteractMode::Cursor
                        };
                        self.dragging_cursor = None;
                    }
                    if chip(ui, tokens, &t(lang, "适应", "Fit"), false, 48.).clicked() {
                        self.fit_document();
                    }
                    if !slim {
                        for (i, label) in ["X+", "X−", "Y+", "Y−"].iter().enumerate() {
                            if chip(ui, tokens, label, false, 36.)
                                .on_hover_text(t(
                                    lang,
                                    "Ctrl+滚轮缩放 X，Ctrl+Shift+滚轮缩放 Y",
                                    "Ctrl+wheel X · Ctrl+Shift+wheel Y",
                                ))
                                .clicked()
                            {
                                self.zoom_command(i);
                            }
                        }
                    }
                }
                ui.menu_button(t(lang, "更多", "More"), |ui| {
                    ui.set_min_width(156.);
                    if tiny {
                        if ui
                            .selectable_value(
                                &mut self.mode,
                                InteractMode::Pan,
                                t(lang, "平移", "Pan"),
                            )
                            .clicked()
                        {
                            self.dragging_cursor = None;
                            ui.close_menu();
                        }
                        ui.selectable_value(
                            &mut self.mode,
                            InteractMode::Cursor,
                            t(lang, "光标", "Cursor"),
                        );
                        if ui.button(t(lang, "适应", "Fit")).clicked() {
                            self.fit_document();
                            ui.close_menu();
                        }
                    }
                    if slim {
                        ui.horizontal(|ui| {
                            for (i, label) in ["X+", "X−", "Y+", "Y−"].iter().enumerate() {
                                if ui.button(*label).clicked() {
                                    self.zoom_command(i);
                                }
                            }
                        });
                        ui.separator();
                    }
                    let x = self.cursor_axis == CursorAxis::X;
                    if ui
                        .button(if x {
                            t(lang, "切换到 Y 光标", "Use Y cursors")
                        } else {
                            t(lang, "切换到 X 光标", "Use X cursors")
                        })
                        .clicked()
                    {
                        self.toggle_cursor_axis();
                        ui.close_menu();
                    }
                    let pair = if x {
                        self.x1.zip(self.x2)
                    } else {
                        self.y1.zip(self.y2)
                    };
                    if ui
                        .add_enabled(
                            pair.is_some(),
                            egui::Button::new(t(lang, "缩放到光标", "Zoom to cursors")),
                        )
                        .clicked()
                    {
                        self.request_zoom_to_cursors();
                        ui.close_menu();
                    }
                    if ui.button(t(lang, "清除光标", "Clear cursors")).clicked() {
                        self.clear_active_cursors();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.selected.is_some(),
                            egui::Button::new(t(lang, "复位当前通道", "Reset channel")),
                        )
                        .clicked()
                    {
                        if let Some(i) = self.selected {
                            self.reset_channel_display(i);
                        }
                        ui.close_menu();
                    }
                    if ui
                        .button(t(lang, "复位全部通道", "Reset all channels"))
                        .clicked()
                    {
                        self.reset_all_channel_display();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.selected.is_some() && self.export_job.is_none(),
                            egui::Button::new(t(lang, "导出波形…", "Export waveform…")),
                        )
                        .clicked()
                    {
                        self.export_selected(ui.ctx(), lang);
                        ui.close_menu();
                    }
                    if ui
                        .add_enabled(
                            self.selected.is_some(),
                            egui::Button::new(t(lang, "关闭当前文件", "Close current file")),
                        )
                        .clicked()
                    {
                        self.close_selected_document(lang);
                        ui.close_menu();
                    }
                    if tiny {
                        for (tab, label) in [
                            (Inspector::Measure, t(lang, "测量", "Measure")),
                            (Inspector::Protocol, t(lang, "协议", "Protocol")),
                        ] {
                            if ui.selectable_label(inspector == Some(tab), label).clicked() {
                                self.workspace.inspect(tab, inspector);
                                ui.close_menu();
                            }
                        }
                    }
                });
            });
        });
        if loaded {
            let mut right = inner;
            right.min.x = left.right();
            panel_in_rect(ui, right, |ui| {
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    if chip(ui, tokens, &t(lang, zh, en), self.workspace.focus, 74.).clicked() {
                        self.workspace.focus = !self.workspace.focus;
                    }
                    if !tiny {
                        ui.separator();
                        for (tab, label) in [
                            (Inspector::Protocol, t(lang, "协议", "Protocol")),
                            (Inspector::Measure, t(lang, "测量", "Measure")),
                        ] {
                            if chip(ui, tokens, &label, inspector == Some(tab), 74.).clicked() {
                                self.workspace.inspect(tab, inspector);
                            }
                        }
                    }
                });
            });
        }
    }

    fn zoom_command(&mut self, index: usize) {
        match index {
            0 => self.request_zoom_axis(true, 0.5),
            1 => self.request_zoom_axis(true, 2.),
            2 => self.apply_y_zoom_factor(2.),
            _ => self.apply_y_zoom_factor(0.5),
        }
    }

    fn channel_strip(&mut self, ui: &mut Ui, lang: Lang, tokens: &Tokens) {
        let mut selected = None;
        let mut toggled = None;
        let span = self.last_y_range.map(|(a, b)| (b - a).abs());
        let space = ui.available_width();
        let size = (space / self.waves.len().max(1) as f32 - 6.).clamp(172., 334.);
        egui::ScrollArea::horizontal()
            .id_salt("scope-channel-strip")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.;
                    for (i, w) in self.waves.iter_mut().enumerate() {
                        let current = self.selected == Some(i);
                        let color = ui_theme::readable_on(w.color, tokens.surface_bg);
                        let (_, rect) = ui.allocate_space(vec2(size, 26.));
                        let mut swatch = rect;
                        swatch.set_width(26.);
                        let toggle = ui.interact(
                            swatch,
                            ui.make_persistent_id(("wave-visible", i)),
                            Sense::click(),
                        );
                        let mut label = rect;
                        label.min.x = swatch.right();
                        let response = ui.interact(
                            label,
                            ui.make_persistent_id(("wave-channel", i)),
                            Sense::click(),
                        );
                        if current || toggle.hovered() || response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                6,
                                if current {
                                    tokens.accent_soft
                                } else {
                                    tokens.button_bg
                                },
                            );
                        }
                        if toggle.clicked() {
                            toggled = Some(i);
                        }
                        let tip = if w.hidden {
                            t(lang, "显示通道", "Show channel")
                        } else {
                            t(lang, "隐藏通道", "Hide channel")
                        };
                        toggle.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                true,
                                !w.hidden,
                                &tip,
                            )
                        });
                        toggle.on_hover_text(tip);
                        if w.hidden {
                            ui.painter().circle_stroke(
                                swatch.center(),
                                5.,
                                Stroke::new(1.4_f32, color),
                            );
                        } else {
                            ui.painter().circle_filled(swatch.center(), 5., color);
                        }
                        let p = ui.painter().with_clip_rect(label.intersect(ui.clip_rect()));
                        let mut end = label.right() - 8.;
                        if let Some(span) = span.filter(|_| size > 215.) {
                            let div = compact_div(w, span);
                            let r = p.text(
                                pos2(end, rect.center().y),
                                Align2::RIGHT_CENTER,
                                div,
                                FontId::monospace(12.),
                                tokens.text_muted,
                            );
                            end = r.left() - 10.;
                        }
                        let ch = short_channel_label(&w.trace.channel);
                        let name = w.path.file_name().unwrap_or_default().to_string_lossy();
                        let text = format!("{ch}   {name}");
                        let fg = if w.hidden {
                            tokens.text_muted
                        } else {
                            tokens.text_primary
                        };
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            text.clone(),
                            FontId::proportional(13.),
                            fg,
                        );
                        job.wrap = egui::text::TextWrapping::truncate_at_width(
                            (end - label.left()).max(1.),
                        );
                        let galley = ui.fonts(|f| f.layout_job(job));
                        p.galley(
                            pos2(label.left(), label.center().y - galley.size().y * 0.5),
                            galley,
                            fg,
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                true,
                                current,
                                &text,
                            )
                        });
                        if response.clicked() {
                            selected = Some(i);
                        }
                        response.on_hover_text(format!(
                            "{}\n{}\n{} {}",
                            w.label,
                            w.path.display(),
                            w.trace.y.len(),
                            t(lang, "采样点", "samples")
                        ));
                    }
                });
            });
        if let Some(i) = toggled {
            self.toggle_wave(i);
        }
        if let Some(i) = selected {
            self.waves[i].hidden = false;
            self.select_visible_channel(i);
        }
    }

    pub(super) fn select_visible_channel(&mut self, i: usize) {
        if Some(i) != self.selected && self.waves.get(i).is_some_and(|w| !w.hidden) {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(
                &self.source_lease.clone(),
                &self.protocol_review_lease.clone(),
                || self.selected = Some(i),
            );
        }
    }

    fn toggle_wave(&mut self, i: usize) {
        let w = &mut self.waves[i];
        w.hidden = !w.hidden;
        if w.hidden {
            self.dragging_channel_offset = self.dragging_channel_offset.filter(|&ch| ch != i);
            self.dragging_channel_scale = self.dragging_channel_scale.filter(|&ch| ch != i);
        }
        let next = if !w.hidden && self.selected.is_none() {
            Some(i)
        } else if w.hidden && self.selected == Some(i) {
            self.waves.iter().position(|w| !w.hidden)
        } else {
            self.selected
        };
        if next != self.selected {
            wiparse_core::ai::source_lease::SourceLease::mutate_pair_always(
                &self.source_lease.clone(),
                &self.protocol_review_lease.clone(),
                || self.selected = next,
            );
            self.dragging_cursor = None;
        }
    }

    pub(super) fn empty_workspace(&mut self, ui: &mut Ui, lang: Lang, tokens: &Tokens) {
        let rect = ui.max_rect();
        let c = rect.center();
        let loading = self.pending_load.is_some();
        let failure = self.status.starts_with("加载失败") || self.status.starts_with("Load failed");
        if rect.height() > 190. {
            let anchor = c - vec2(0., 55.);
            ui.painter().rect_filled(
                Rect::from_center_size(anchor, vec2(64., 48.)),
                12,
                tokens.accent_soft,
            );
            ui.painter().add(egui::Shape::line(
                [
                    (-21., 0.),
                    (-13., 0.),
                    (-8., -10.),
                    (-2., 12.),
                    (4., -13.),
                    (11., 0.),
                    (21., 0.),
                ]
                .map(|(x, y)| anchor + vec2(x, y))
                .to_vec(),
                Stroke::new(2.2_f32, tokens.accent),
            ));
        }
        let title = if loading {
            t(lang, "正在读取波形…", "Reading waveform…")
        } else if failure {
            t(lang, "无法打开波形", "Unable to open waveform")
        } else {
            t(lang, "打开示波器源文件", "Open a scope recording")
        };
        ui.painter().text(
            c - vec2(0., 8.),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(19.),
            tokens.text_primary,
        );
        ui.painter().text(
            c + vec2(0., 18.),
            Align2::CENTER_CENTER,
            "CSV   ·   TXT   ·   ISF   ·   WFM",
            FontId::proportional(13.),
            tokens.text_muted,
        );
        if !loading {
            let button = Rect::from_center_size(c + vec2(0., 58.), vec2(150., 32.));
            if ui
                .put(
                    button,
                    egui::Button::new(
                        RichText::new(t(lang, "打开波形…", "Open waveform…"))
                            .color(tokens.accent_text),
                    )
                    .fill(tokens.accent_fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(8),
                )
                .clicked()
            {
                self.open_files(lang);
            }
        }
    }
}

fn chip(ui: &mut Ui, tokens: &Tokens, label: &str, selected: bool, width: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(width, 28.), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    if selected || resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(
            r,
            6,
            if selected {
                tokens.accent_soft
            } else {
                tokens.button_bg
            },
        );
    }
    ui.painter().text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.),
        if selected {
            tokens.accent
        } else {
            tokens.text_primary
        },
    );
    resp
}

// Same tick generator for plot labels and lines. Bounded even for tiny spans
// where adding one interval to a large time origin can round back to itself.
pub(super) fn ticks((lo, hi): (f64, f64), target: f64) -> Vec<GridMark> {
    if !lo.is_finite() || !hi.is_finite() || hi <= lo || !target.is_finite() || target <= 0. {
        return vec![];
    }
    let decade = 10f64.powf(target.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .map(|n| n * decade)
        .find(|x| *x >= target * 0.88)
        .unwrap_or(target);
    if !step.is_finite() || step <= 0. {
        return vec![];
    }
    let first = (lo / step).ceil();
    let mut marks = vec![];
    for i in 0..512 {
        let value = (first + i as f64) * step;
        if !value.is_finite() || value > hi {
            break;
        }
        if value >= lo && marks.last().is_none_or(|m: &GridMark| m.value < value) {
            marks.push(GridMark {
                value,
                step_size: step,
            });
        }
    }
    marks
}

// Round only axis captions (one part in 100,000 of the visible span).
// Samples, thresholds, cursor text and measurements retain full precision.
pub(super) fn axis_label(value: f64, unit: &str, span: f64) -> String {
    let quantum = 10f64.powf(span.abs().log10().floor() - 5.);
    let display = if quantum > 0. && quantum.is_finite() && (value / quantum).is_finite() {
        (value / quantum).round() * quantum
    } else {
        value
    };
    format_axis_tick(display, unit, span)
}

// Layout is in screen points only. Ground and native data never move with the labels.
pub(super) struct GroundHandle {
    pub(super) index: usize,
    pub(super) y: f32,
    pub(super) hit: Rect,
    ground: f32,
    on_screen: bool,
}

impl GroundHandle {
    pub(super) fn paint(&self, painter: &egui::Painter, label: &str, color: Color32, active: bool) {
        let x = self.hit.left() + 14.;
        let center = pos2(x, self.y);
        let radius = AXIS_HANDLE_RADIUS - if active { 0. } else { 1.5 };
        let stroke = Stroke::new(if active { 1.5_f32 } else { 1. }, color);
        painter.line_segment(
            [pos2(self.hit.left(), self.ground), pos2(x - radius, self.y)],
            stroke,
        );
        if self.on_screen {
            if active {
                painter.circle_filled(center, radius, color);
            } else {
                painter.circle_stroke(center, radius, stroke);
            }
        } else {
            let direction = if self.ground <= self.y { -1. } else { 1. };
            painter.add(egui::Shape::convex_polygon(
                vec![
                    center + vec2(-5., -3. * direction),
                    center + vec2(5., -3. * direction),
                    center + vec2(0., 5. * direction),
                ],
                color,
                Stroke::NONE,
            ));
        }
        let font = FontId::proportional(AXIS_READOUT_PT);
        let name = painter.layout_no_wrap(label.to_string(), font.clone(), color);
        let name = if name.size().x + 22. <= self.hit.width() {
            name
        } else {
            painter.layout_no_wrap(format!("#{}", self.index + 1), font, color)
        };
        painter.galley(pos2(x + 8., self.y - name.size().y * 0.5), name, color);
    }
}

pub(super) fn ground_handles(
    waves: &[LoadedWave],
    selected: Option<usize>,
    lo: f64,
    span: f64,
    rect: Rect,
) -> Vec<GroundHandle> {
    let mut marks = waves
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.hidden)
        .map(|(index, w)| {
            let (ground, on_screen) = channel_gnd_screen_y(wave_display_y_zero(w), lo, span, rect);
            GroundHandle {
                index,
                ground,
                on_screen,
                y: ground,
                hit: Rect::NOTHING,
            }
        })
        .collect::<Vec<_>>();
    // When vertical space is exhausted, the channel strip gives access to every
    // channel. Keep the selected one on the rail and never stack hit targets.
    let capacity = ((rect.height() / 20.).floor() as usize).max(1);
    if marks.len() > capacity {
        if let Some(i) = marks.iter().position(|h| Some(h.index) == selected) {
            marks.swap(0, i);
        }
        marks.truncate(capacity);
    }
    marks.sort_by(|a, b| a.ground.total_cmp(&b.ground).then(a.index.cmp(&b.index)));
    let pitch = (rect.height() / marks.len().max(1) as f32).min(24.);
    let ymin = rect.top() + pitch * 0.5;
    let ymax = (rect.bottom() - pitch * (marks.len() as f32 - 0.5)).max(ymin);
    // Pool adjacent overlapping rows around their mean, keeping each group
    // as close as possible to its true zero, including at the two rail ends.
    let mut blocks: Vec<(f32, usize)> = Vec::new();
    for (i, h) in marks.iter().enumerate() {
        let mut avg = h.ground - i as f32 * pitch;
        let mut count = 1;
        while let Some(&(previous, n)) = blocks.last() {
            if previous <= avg {
                break;
            }
            blocks.pop();
            avg = (avg * count as f32 + previous * n as f32) / (count + n) as f32;
            count += n;
        }
        blocks.push((avg, count));
    }
    let mut i = 0;
    for (avg, n) in blocks {
        for _ in 0..n {
            let h = &mut marks[i];
            h.y = avg.clamp(ymin, ymax) + pitch * i as f32;
            h.hit = Rect::from_center_size(
                pos2(rect.center().x, h.y),
                vec2(rect.width(), (pitch - 1.).max(0.)),
            );
            i += 1;
        }
    }
    marks
}

const DIVISIONS: usize = 10;
pub(super) fn vertical_step(span: f64) -> f64 {
    span.abs() / DIVISIONS as f64
}
pub(super) fn vertical_marks((lo, hi): (f64, f64)) -> Vec<GridMark> {
    let step = vertical_step(hi - lo);
    if !step.is_finite() || step <= 0. || hi <= lo {
        return vec![];
    }
    (0..=DIVISIONS)
        .map(|i| GridMark {
            value: if i == DIVISIONS {
                hi
            } else {
                lo + i as f64 * step
            },
            step_size: step,
        })
        .collect()
}
pub(super) fn paint_grid(
    ui: &Ui,
    layer: egui::layers::ShapeIdx,
    tr: &egui_plot::PlotTransform,
    tokens: &Tokens,
    zero: f64,
) {
    let r = *tr.frame();
    let b = tr.bounds();
    if !r.is_positive() {
        return;
    }
    let (major, minor, ground) = if tokens.scope_dark {
        (
            Color32::from_gray(54),
            Color32::from_gray(34),
            Color32::from_rgb(93, 105, 122),
        )
    } else {
        (
            Color32::from_rgb(222, 227, 234),
            Color32::from_rgb(242, 244, 248),
            Color32::from_rgb(155, 169, 187),
        )
    };
    let mut lines = vec![egui::Shape::rect_filled(r, 5, tokens.plot_bg)];
    for axis in 0..2 {
        let (lo, hi) = (b.min()[axis], b.max()[axis]);
        let pixels = if axis == 0 { r.width() } else { r.height() };
        let marks = if axis == 0 {
            ticks((lo, hi), (hi - lo) / pixels as f64 * 96.)
        } else {
            vertical_marks((lo, hi))
        };
        if let Some(first) = marks.first() {
            let step = first.step_size;
            for mark in std::iter::once(first.value - step).chain(marks.iter().map(|m| m.value)) {
                let parts = if axis == 0 { 4 } else { 2 };
                for i in 0..parts {
                    let value = mark + step * i as f64 / parts as f64;
                    if value < lo || value > hi {
                        continue;
                    }
                    let line = if axis == 0 {
                        let x = tr.position_from_point_x(value);
                        [pos2(x, r.top()), pos2(x, r.bottom())]
                    } else {
                        let y = tr.position_from_point_y(value);
                        [pos2(r.left(), y), pos2(r.right(), y)]
                    };
                    lines.push(egui::Shape::line_segment(
                        line,
                        Stroke::new(1.0_f32, if i == 0 { major } else { minor }),
                    ));
                }
            }
        }
    }
    let y = tr.position_from_point_y(zero);
    if r.y_range().contains(y) {
        lines.push(egui::Shape::line_segment(
            [pos2(r.left(), y), pos2(r.right(), y)],
            Stroke::new(1.0_f32, ground),
        ));
    }
    ui.painter().set(layer, egui::Shape::Vec(lines));
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl WaveformAnalysisPanel {
    pub(crate) fn capture_directory(&mut self, root: &std::path::Path) {
        self.browser_dir = root.to_string_lossy().into_owned();
        self.refresh_wave_browser();
    }
    pub(crate) fn capture_layout(&mut self, mode: &str) {
        if mode == "restore" {
            self.workspace.focus = false;
            return;
        }
        self.workspace = Workspace::default();
        self.workspace.focus = mode == "focus";
        if mode == "measure" {
            self.workspace.inspector = Some(Inspector::Measure);
        }
        if matches!(mode, "protocol" | "uart" | "flat" | "multi") {
            self.workspace.inspector = Some(Inspector::Protocol);
        }
        if mode == "uart" || mode == "measure" || mode == "protocol" {
            self.workspace.files = false;
        }
    }
    pub(crate) fn capture_ready(&self) -> bool {
        !self.bus_decode_dirty && self.pending_bus_decode.is_none()
    }
    pub(crate) fn capture_frames(&self) -> (usize, Option<String>) {
        self.bus_result
            .as_ref()
            .map(|r| (r.frames.len(), r.error.clone()))
            .unwrap_or_default()
    }
}
