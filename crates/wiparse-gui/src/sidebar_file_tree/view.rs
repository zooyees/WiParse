//! Common directory chrome and virtual rows. Each tool owns its file actions.
use crate::theme::{self as ui_theme, Tokens};
use egui::{pos2, vec2, Color32, FontId, Rect, Stroke, Ui};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wiparse_core::i18n::{tr, Lang};

pub(crate) const INDENT: f32 = 14.;
pub(crate) const HEIGHT: f32 = 24.;
#[derive(Clone, Copy, Debug, Hash)]
pub(crate) enum Kind {
    Serial,
    Waveform,
    Data,Extract,
}

pub(crate) fn panel(ui: &mut Ui, rect: Rect, t: &Tokens, body: impl FnOnce(&mut Ui)) {
    let content = rect.shrink2(vec2(8., 6.));
    if !content.is_positive() {
        return;
    }
    ui.painter().rect_filled(rect, 0, t.panel_bg);
    ui_theme::scope_in_allocated_rect(
        ui,
        egui::UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_width(content.width());
            ui.set_max_width(content.width());
            ui.set_min_height(content.height());
            ui.set_clip_rect(content.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing = vec2(0., 4.);
            body(ui);
        },
    );
}

pub(crate) struct Actions {
    pub commit: bool,
    pub browse: bool,
    pub refresh: bool,
}

pub(crate) fn header(
    ui: &mut Ui,
    t: &Tokens,
    lang: Lang,
    kind: Kind,
    path: &mut String,
) -> Actions {
    let zh = lang == Lang::Zh;
    let w = ui.available_width().max(1.);
    let (title, hint) = match kind {
        Kind::Data|Kind::Extract => (tr(lang,"data.browser_dir"),if zh{"数据文件夹路径"}else{"Data folder path"}),
        Kind::Serial => (
            tr(lang, "log.browser_dir"),
            if zh {
                "日志文件夹路径"
            } else {
                "Log folder path"
            },
        ),
        Kind::Waveform => (
            (if zh {
                "波形目录"
            } else {
                "Waveform Directory"
            })
            .into(),
            if zh {
                "波形文件夹路径"
            } else {
                "Waveform folder path"
            },
        ),
    };
    ui.spacing_mut().interact_size.y = 26.;
    let _title = ui.label(
        egui::RichText::new(title)
            .size(ui_theme::FONT_TITLE)
            .strong()
            .color(t.text_primary),
    );
    let edit = ui.add_sized(
        [w, ui_theme::CTRL_H],
        ui_theme::singleline_sized(path, w).hint_text(hint),
    );
    if !path.is_empty() {
        edit.clone().on_hover_text(path.as_str());
    }
    let (browse, refresh) = action_pair(
        ui,
        t,
        w,
        if zh { "选择目录" } else { "Browse" },
        &tr(lang, "btn.refresh_browser"),
        true,
    );
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("tree-header", kind)),
            [
                ui.max_rect().expand2(vec2(8., 6.)),
                _title.rect,
                edit.rect,
                browse.rect,
                refresh.rect,
            ],
        )
    });
    Actions {
        commit: edit.lost_focus(),
        browse: browse.clicked(),
        refresh: refresh.clicked(),
    }
}

pub(crate) fn action_pair(
    ui: &mut egui::Ui,
    t: &Tokens,
    width: f32,
    first: &str,
    second: &str,
    second_enabled: bool,
) -> (egui::Response, egui::Response) {
    let gap = 4.0;
    let column = ((width - gap) / 2.0).max(1.0);
    let needed = |text: &str| {
        ui.painter()
            .layout_no_wrap(
                text.into(),
                egui::FontId::proportional(ui_theme::FONT_TITLE),
                t.text_primary,
            )
            .size()
            .x
            + ui.spacing().button_padding.x * 2.0
            + 2.0
    };
    let first_min = needed(first);
    let second_min = needed(second);
    let stacked = first_min + gap + second_min > width;
    let first_width = if stacked {
        width
    } else {
        column.clamp(first_min, (width - gap - second_min).max(first_min))
    };
    let second_width = width - gap - first_width;
    ui.scope(|ui| {
        // add_sized alone is a minimum; truncation keeps extreme widths bounded.
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let button = |ui: &mut egui::Ui, label: &str, enabled: bool, w: f32| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.add_sized(
                    [w, ui_theme::CTRL_H],
                    egui::Button::new(egui::RichText::new(label).size(13.0).color(t.text_primary))
                        .stroke(Stroke::NONE)
                        .truncate(),
                )
            })
            .inner
            .on_hover_text(label)
        };
        if stacked {
            (
                button(ui, first, true, width),
                button(ui, second, second_enabled, width),
            )
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                (
                    button(ui, first, true, first_width),
                    button(ui, second, second_enabled, second_width),
                )
            })
            .inner
        }
    })
    .inner
}

pub(crate) struct Item<'a> {
    pub path: &'a Path,
    pub name: &'a str,
    pub folder: bool,
    pub open: bool,
    pub count: Option<usize>,
}
pub(crate) enum Row<'a> {
    Item(Item<'a>),
    Status {
        path: &'a Path,
        msg: &'a str,
        error: Option<&'a str>,
    },
}
pub(crate) struct Tree<'a> {
    pub kind: Kind,
    pub root: &'a Path,
    pub active: Option<&'a str>,
    pub len: usize,
    pub max_depth: usize,
}

pub(crate) fn rows<'a>(
    ui: &mut Ui,
    t: &Tokens,
    lang: Lang,
    tree: Tree<'_>,
    mut at: impl FnMut(usize) -> (usize, Row<'a>),
) -> Option<(PathBuf, bool)> {
    let Tree {
        kind,
        root,
        active,
        len,
        max_depth,
    } = tree;
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.;
    ui.spacing_mut().scroll.floating = false;
    let viewport_width = ui.available_width();
    egui::ScrollArea::both()
        .id_salt(("browser_tree", kind, root))
        .max_height(ui.available_height().max(72.))
        .auto_shrink([false, false])
        .show_rows(ui, HEIGHT, len, |ui, range| {
            // Only deep rows need horizontal overflow. Shallow labels and
            // their counts must still fit in the unscrolled viewport.
            let width = ui.available_width().min(viewport_width);
            ui.set_min_width(106. + max_depth as f32 * INDENT);
            for idx in range {
                let (depth, row) = at(idx);
                let row_width = width.max(106. + depth as f32 * INDENT);
                let (_, rect) = ui.allocate_space(vec2(row_width, HEIGHT));
                let left = rect.left() + depth as f32 * INDENT;
                let center = rect.center().y;
                for ancestor in 0..depth {
                    let x = rect.left() + ancestor as f32 * INDENT + 7.;
                    ui.painter()
                        .vline(x, rect.y_range(), Stroke::new(1.0_f32, t.divider));
                }
                if let Row::Status { path, msg, error } = row {
                    let response = ui.interact(
                        rect,
                        ui.make_persistent_id(("status", kind, path)),
                        egui::Sense::hover(),
                    );
                    if let Some(err) = error {
                        response.on_hover_text(err);
                    }
                    ui.painter()
                        .with_clip_rect(rect.intersect(ui.clip_rect()))
                        .text(
                            pos2(left + 14., center),
                            egui::Align2::LEFT_CENTER,
                            msg,
                            FontId::proportional(12.),
                            t.text_muted,
                        );
                    continue;
                }
                let Row::Item(entry) = row else { continue };
                let open = entry.open;
                let selected = !entry.folder && active.is_some_and(|s| matches_path(s, entry.path));
                let response = ui.interact(
                    rect,
                    ui.make_persistent_id(("item", kind, entry.path)),
                    egui::Sense::click(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        if entry.folder {
                            egui::WidgetType::CollapsingHeader
                        } else {
                            egui::WidgetType::SelectableLabel
                        },
                        ui.is_enabled(),
                        if entry.folder { open } else { selected },
                        entry.name,
                    )
                });
                let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                if selected || response.hovered() || response.has_focus() {
                    painter.rect_filled(
                        rect.shrink2(vec2(0., 0.5)),
                        5,
                        if selected { t.accent_soft } else { t.button_bg },
                    );
                }
                let mut right = rect.right() - 5.;
                let count = entry.count;
                if entry.folder {
                    folder_icon(&painter, pos2(left, center), t, open);
                    if let Some(n) = count {
                        let bounds = painter.text(
                            pos2(right, center),
                            egui::Align2::RIGHT_CENTER,
                            n.to_string(),
                            FontId::proportional(12.),
                            t.text_muted,
                        );
                        right = bounds.left() - 7.;
                    }
                } else {
                    file_icon(
                        &painter,
                        pos2(left + 21., center),
                        if selected { t.accent } else { t.text_muted },
                    );
                }
                let x = left + 33.;
                let fg = if selected { t.accent } else { t.text_primary };
                let text = fit_name(&painter, entry.name, (right - x).max(1.), fg);
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(
                        egui::Id::new(("tree-hit", kind, entry.path)),
                        (rect, selected, open, x, text.text().to_owned()),
                    )
                });
                painter.galley(pos2(x, center - text.size().y * 0.5), text, fg);
                if response.clicked() {
                    action = Some((entry.path.to_owned(), entry.folder));
                }
                response.on_hover_ui(|ui| {
                    ui.label(entry.path.to_string_lossy());
                    if let Some(n) = count {
                        ui.weak(match (kind, lang == Lang::Zh) {
                            (Kind::Data|Kind::Extract, _) => format!("{n}"),
                            (Kind::Serial, true) => format!("本层 TXT 文件 · {n}"),
                            (Kind::Serial, false) => format!("TXT files in this folder · {n}"),
                            (Kind::Waveform, true) => format!("本层波形文件 · {n}"),
                            (Kind::Waveform, false) => {
                                format!("Waveforms in this folder · {n}")
                            }
                        });
                    }
                });
            }
        });
    action
}

// Open tabs use canonical Windows paths. Never canonicalize visible rows on the UI thread.
pub(crate) fn matches_path(active: &str, path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if active == raw {
        return true;
    }
    if cfg!(windows) {
        let clean = |s: &str| {
            let s = s.replace('/', "\\");
            if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{unc}")
            } else {
                s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
            }
        };
        clean(active).eq_ignore_ascii_case(&clean(&raw))
    } else {
        false
    }
}

fn fit_name(painter: &egui::Painter, name: &str, width: f32, color: Color32) -> Arc<egui::Galley> {
    let layout = |s: &str| painter.layout_no_wrap(s.to_owned(), FontId::proportional(13.), color);
    let full = layout(name);
    if full.size().x <= width {
        return full;
    }
    let ellipsis = layout("…");
    let budget = width - ellipsis.size().x - 1.;
    let glyphs = &full.rows[0].glyphs;
    // Reserve the tail for the timestamp and extension of similarly named captures.
    // Keep a six-digit timestamp with its extension even in a level-three
    // folder, as long as there is space for at least the first glyph.
    let suffix = glyphs
        .iter()
        .rposition(|g| g.chr == '.')
        .filter(|&i| i >= 6 && glyphs[i - 6..i].iter().all(|g| g.chr.is_ascii_digit()))
        .map(|i| full.size().x - glyphs[i - 6].pos.x)
        .unwrap_or(0.);
    let head_budget = (budget * 0.4)
        .min(budget - suffix)
        .max(glyphs.first().map_or(0., |g| g.max_x()));
    let mut head = glyphs
        .iter()
        .take_while(|g| g.max_x() <= head_budget)
        .count();
    let mut tail = glyphs.len();
    let left = if head > 0 {
        glyphs[head - 1].max_x()
    } else {
        0.
    };
    while tail > head && full.size().x - glyphs[tail - 1].pos.x <= budget - left {
        tail -= 1;
    }
    loop {
        let result: String = glyphs[..head]
            .iter()
            .map(|g| g.chr)
            .chain(['…'])
            .chain(glyphs[tail..].iter().map(|g| g.chr))
            .collect();
        let text = layout(&result);
        if text.size().x <= width {
            return text;
        }
        if head > 0 {
            head -= 1;
        } else {
            break;
        }
    }
    ellipsis
}

fn folder_icon(p: &egui::Painter, origin: egui::Pos2, t: &Tokens, open: bool) {
    let points = if open {
        [(4., -2.), (7., 1.), (10., -2.)]
    } else {
        [(5., -3.), (8., 0.), (5., 3.)]
    };
    p.add(egui::Shape::line(
        points.map(|(x, y)| origin + vec2(x, y)).to_vec(),
        Stroke::new(1.4_f32, t.text_muted),
    ));
    let gold = if t.scope_dark {
        Color32::from_rgb(235, 187, 91)
    } else {
        Color32::from_rgb(203, 139, 25)
    };
    p.rect_filled(
        Rect::from_min_size(origin + vec2(14., -6.), vec2(7., 5.)),
        1,
        gold,
    );
    p.rect_filled(
        Rect::from_min_size(origin + vec2(14., -4.), vec2(14., 10.)),
        2,
        gold,
    );
    p.rect_filled(
        Rect::from_min_size(origin + vec2(14., -2.), vec2(14., 8.)),
        2,
        Color32::from_rgb(255, 208, 103),
    );
}

fn file_icon(p: &egui::Painter, center: egui::Pos2, color: Color32) {
    let points = [
        (-5., -6.),
        (1., -6.),
        (5., -2.),
        (5., 6.),
        (-5., 6.),
        (-5., -6.),
    ];
    p.add(egui::Shape::line(
        points.map(|(x, y)| center + vec2(x, y)).to_vec(),
        Stroke::new(1.0_f32, color),
    ));
    for y in [0., 3.] {
        p.line_segment(
            [center + vec2(-2., y), center + vec2(2., y)],
            Stroke::new(1.0_f32, color),
        );
    }
}
