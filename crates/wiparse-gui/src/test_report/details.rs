use super::*;
use wiparse_core::project::project_dir;

fn compact(path: &Path, width: f32) -> String {
    let raw = path.display().to_string();
    let n = (width / 9.).max(12.) as usize;
    let len = raw.chars().count();
    if len <= n {
        return raw;
    }
    format!(
        "{}…{}",
        raw.chars().take(n / 4).collect::<String>(),
        raw.chars().skip(len - n + n / 4 + 1).collect::<String>()
    )
}

fn localized(s: &str, zh: bool) -> String {
    match s.to_ascii_lowercase().as_str() {
        "" | "unknown" => {
            if zh {
                "未知"
            } else {
                "Unknown"
            }
        }
        "completed" if zh => "已完成",
        "failed" if zh => "失败",
        "error" if zh => "错误",
        "inconclusive" if zh => "未定",
        "skipped" if zh => "已跳过",
        "aborted" if zh => "已中止",
        "pass" if zh => "通过",
        "fail" if zh => "不通过",
        "running" if zh => "执行中",
        "pending" if zh => "待执行",
        "not_applicable" if zh => "不适用",
        _ => s,
    }
    .into()
}
fn states(exec: &str, product: &str, validation: &str, zh: bool) -> String {
    let (a, b, c) = if zh {
        ("执行", "产品", "验证")
    } else {
        ("Execution", "Product", "Validation")
    };
    format!(
        "{a} {}   ·   {b} {}   ·   {c} {}",
        localized(exec, zh),
        localized(product, zh),
        localized(validation, zh)
    )
}
pub(super) fn verdict(r: &IndexedResult, zh: bool) -> String {
    let tx = |cn, en| if zh { cn } else { en };
    let exec = if !r.info.execution.is_empty() {
        r.info.execution.as_str()
    } else {
        match r.ok {
            Some(true) => tx("成功", "OK"),
            Some(false) => tx("失败", "Failed"),
            None => "unknown",
        }
    };
    let mode = match r.info.mode.as_str() {
        "simulation" | "simulate" => tx("模拟", "Simulation"),
        "replay" => tx("回放", "Replay"),
        "dry-run" | "dry_run" => tx("演练", "Dry run"),
        "hardware" | "live" => tx("记录为实测", "Hardware declared"),
        _ => tx("来源未知", "Unknown source"),
    };
    format!(
        "{}  ·  {}  ·  {}",
        tx("批次", "Run"),
        mode,
        states(exec, r.product_label(), &r.info.validation, zh)
    )
}
fn clipped_title(ui: &egui::Ui, raw: &str, width: f32) -> String {
    let font = FontId::proportional(ui_theme::FONT_TITLE);
    let fits = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), ui.visuals().text_color())
            .size()
            .x
            <= width - 6.
    };
    if fits(raw) {
        return raw.into();
    }
    let chars: Vec<_> = raw.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    let build = |n: usize| {
        format!(
            "{}…{}",
            chars[..n / 3].iter().collect::<String>(),
            chars[chars.len() - n + n / 3..].iter().collect::<String>()
        )
    };
    while lo < hi {
        let n = (lo + hi).div_ceil(2);
        if fits(&build(n)) {
            lo = n;
        } else {
            hi = n - 1;
        }
    }
    build(lo)
}
impl TestReportPanel {
    pub(super) fn header(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        t: &Tokens,
        action: &mut ReportAction,
    ) -> bool {
        let zh = lang == Lang::Zh;
        let tx = |cn, en| if zh { cn } else { en };
        let title = if self.preview_title.is_empty() {
            tr(lang, "report.viewer_title")
        } else {
            self.preview_title.clone()
        };
        let width = ui.available_width();
        let mut back = false;
        let mut external = false;
        let path = self
            .selected
            .clone()
            .or_else(|| self.run_path())
            .or_else(|| {
                self.project_root
                    .as_ref()
                    .map(|root| project_dir(root, &self.project_id))
            });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            let has_back = self.return_report.is_some() || self.nav.back_to_run;
            let buttons = if has_back { 148. } else { 65. };
            let w = (width - buttons).max(36.);
            if width > buttons + 64. {
                let short = clipped_title(ui, &title, w);
                ui.allocate_ui_with_layout(
                    egui::vec2(w, ui_theme::CTRL_H),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(short).strong().size(ui_theme::FONT_TITLE),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&title);
                    },
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let _menu = ui
                    .push_id(
                        egui::Id::new((
                            "report.paths",
                            &self.project_root,
                            &self.project_id,
                            &self.nav.active,
                            &self.selected,
                        )),
                        |ui| {
                            ui.menu_button(tx("路径", "Paths"), |ui| {
                                ui.set_width(322.);
                                ui.style_mut().override_text_style = Some(egui::TextStyle::Body);
                                ui.set_max_width(322.);
                                let draw_path = |ui: &mut egui::Ui, path: &Path| {
                                    let text = path.display().to_string();
                                    let mut job = LayoutJob::simple(
                                        text,
                                        FontId::proportional(ui_theme::FONT_BODY),
                                        t.text_primary,
                                        ui.available_width() - 12.,
                                    );
                                    job.justify = false;
                                    job.wrap.break_anywhere = true;
                                    let galley = ui.fonts(|f| f.layout_job(job));
                                    ui.add(egui::Label::new(galley).selectable(true));
                                };
                                if let Some(root) = &self.project_root {
                                    if !self.nav.error.is_empty(){
                                        ui.weak(tx("索引不可用，请刷新后再检查", "Index unavailable. Refresh before checking."));
                                    }
                                    if ui.add_enabled(!self.paths.busy() && !self.nav.scanning() && self.nav.error.is_empty(),
                                        egui::Button::new(tx("批量检查报告路径（只读）", "Check report paths (read only)"))).clicked() {
                                        self.paths.start(root,&self.index,self.index_version);
                                        ui.close_menu();
                                    }
                                    ui.weak(tx("数据根目录", "Data root"));
                                    draw_path(ui, root);
                                    let home = project_dir(root, &self.project_id);
                                    ui.weak(tx("当前项目", "Current project"));
                                    draw_path(ui, &home);
                                    if ui.button(tx("复制项目路径", "Copy project path")).clicked()
                                    {
                                        ui.ctx().copy_text(home.display().to_string());
                                        ui.close_menu();
                                    }
                                }
                                if let Some(p) = &path {
                                    ui.separator();
                                    draw_path(ui, p);
                                    if ui.button(tx("复制当前路径", "Copy current path")).clicked()
                                    {
                                        ui.ctx().copy_text(p.display().to_string());
                                        ui.close_menu();
                                    }
                                    if ui.button(tr(lang, "report.reveal")).clicked() {
                                        if self.project_root.as_ref().is_some_and(|r| {
                                            path_in_project_jail(r, &self.project_id, p)
                                        }) {
                                            reveal_in_folder(p);
                                        } else {
                                            self.commit_status(
                                                tx(
                                                    "目录不可用，请检查路径",
                                                    "Location unavailable",
                                                )
                                                .into(),
                                            );
                                        }
                                        ui.close_menu();
                                    }
                                    if self.selected.as_deref().is_some_and(external_document)
                                        && ui.button(tr(lang, "report.open_external")).clicked()
                                    {
                                        external = true;
                                        ui.close_menu();
                                    }
                                }
                                ui.separator();
                                if ui
                                    .button(tx("设置数据根目录…", "Data root settings…"))
                                    .clicked()
                                {
                                    *action = ReportAction::HubPaths;
                                    ui.close_menu();
                                }
                                if ui.button(tr(lang, "report.go_hub")).clicked() {
                                    *action = ReportAction::GoHub;
                                    ui.close_menu();
                                }
                            })
                        },
                    )
                    .inner;
                #[cfg(test)]
                ui.ctx().data_mut(|d| {
                    d.insert_temp(egui::Id::new("report.paths.rect"), _menu.response.rect)
                });
                if has_back {
                    let response = ui.button(if self.return_report.is_some() {
                        tx("返回报告", "Back")
                    } else {
                        tx("返回批次", "Run")
                    });
                    back = response.clicked();
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(egui::Id::new("report.back.rect"), response.rect)
                    });
                }
            });
        });
        if width
            <= (if self.return_report.is_some() || self.nav.back_to_run {
                212.
            } else {
                129.
            })
        {
            ui.add(egui::Label::new(clipped_title(ui, &title, width)).truncate())
                .on_hover_text(&title);
        }
        if external {
            self.open_external(lang);
        }
        if let Some(p) = path {
            let label = if let Some((test, stamp)) = &self.nav.active {
                format!("{}  /  {}  /  {}", self.project_id, test, stamp)
            } else {
                compact(&p, width)
            };
            ui.add(egui::Label::new(RichText::new(&label).small().color(t.text_muted)).truncate())
                .on_hover_text(format!("{label}\n{}", p.display()));
        }
        if self.nav.historic {
            ui.colored_label(
                t.warning,
                tx(
                    "历史引用 · 未核验为当前结果",
                    "Historical link · not verified as current",
                ),
            );
        }
        if let Some(r) = self.active_result() {
            let label = verdict(r, zh);
            let color = if r.ok == Some(false)
                || r.info.product.eq_ignore_ascii_case("fail")
                || r.info.validation.eq_ignore_ascii_case("fail")
            {
                t.stop_bg
            } else {
                t.text_primary
            };
            ui.add(egui::Label::new(RichText::new(&label).color(color)).wrap())
                .on_hover_text(&label);
            if !r.info.problem.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(tx(
                            "回执缺失或异常，结论未确认",
                            "Receipt unavailable or inconsistent",
                        ))
                        .color(t.warning),
                    )
                    .truncate(),
                )
                .on_hover_text(&r.info.problem);
            }
        }
        if let Some(item) = &self.nav.item {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!(
                    "{} {}   ·   {} #{}",
                    tx("本项", "Item"),
                    item.id,
                    tx("尝试", "Attempt"),
                    item.attempt
                ));
                ui.label(states(&item.execution, &item.product, &item.validation, zh));
            });
        }
        if let Some(q) = self.nav.retry.clone() {
            if ui.button(tx("重新读取回执", "Reload receipt")).clicked() {
                if let Some(root) = self.project_root.clone() {
                    *action = self.follow(q, &root, &self.project_id.clone(), lang);
                }
            }
        }
        back
    }

    pub(super) fn evidence(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        t: &Tokens,
        open: &mut Option<(PathBuf, ArtifactView, bool)>,
    ) {
        let zh = lang == Lang::Zh;
        let tx = |cn, en| if zh { cn } else { en };
        let Some(r) = self.active_result() else {
            return;
        };
        let mut expanded = self.nav.drawer;
        let count = r.file_count();
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(
                    expanded,
                    format!(
                        "{}  {}   ·   {}",
                        tx("批次证据", "Run evidence"),
                        count,
                        if expanded {
                            tx("收起", "Hide")
                        } else {
                            tx("展开", "Show")
                        }
                    ),
                )
                .clicked()
            {
                expanded = !expanded;
            }
            if !r.info.missing.is_empty() {
                ui.colored_label(
                    t.warning,
                    format!("{} {}", r.info.missing.len(), tx("项不可用", "unavailable")),
                );
            }
        });
        if expanded {
            let max = ui.available_height().max(30.);
            egui::ScrollArea::vertical()
                .max_height(max)
                .auto_shrink([false, false])
                .id_salt(("evidence", &self.nav.active))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6., 4.);
                    if count == 0 {
                        ui.weak(tx(
                            "未发现可用文件。可刷新索引。",
                            "No accessible files. Refresh the index.",
                        ));
                    }
                    for g in &r.groups {
                        let label = if zh && !g.label_zh.is_empty() {
                            &g.label_zh
                        } else {
                            &g.label
                        };
                        egui::CollapsingHeader::new(format!("{label}   ·   {}", g.files.len()))
                            .id_salt((&self.nav.active, &g.id))
                            .default_open(g.files.len() <= 8)
                            .show(ui, |ui| {
                                for f in &g.files {
                                    let view = open_view_for_file(f.view, g.view, &f.name);
                                    let kind = if is_image_file(&f.path) {
                                        tx("图片", "Image")
                                    } else {
                                        match view {
                                            ArtifactView::Log => tx("文本", "Text"),
                                            ArtifactView::Wave => tx("波形", "Wave"),
                                            ArtifactView::Report => tx("正文", "Report"),
                                            ArtifactView::External => tx("文件", "File"),
                                        }
                                    };
                                    let row = format!(
                                        "{}  ·  {}   {}",
                                        kind,
                                        format_size(f.size),
                                        f.name
                                    );
                                    if ui
                                        .add(
                                            egui::Label::new(RichText::new(&row).color(t.accent))
                                                .truncate()
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_text(f.path.display().to_string())
                                        .clicked()
                                    {
                                        *open = Some((f.path.clone(), view, false));
                                    }
                                }
                            });
                    }
                    for s in &r.info.missing {
                        ui.add(egui::Label::new(RichText::new(s).color(t.warning)).truncate())
                            .on_hover_text(s);
                    }
                });
        }
        if expanded != self.nav.drawer {
            ui.ctx().request_repaint();
        }
        self.nav.drawer = expanded;
    }
}
