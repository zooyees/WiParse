use super::*;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Tree {
    pub(super) query: String,
    pub(super) filter: usize,
    version: Option<(uuid::Uuid, Lang, String, usize)>,
    expanded: HashSet<(String, String)>,
    collapsed: HashSet<(String, String)>,
    rows: Vec<Row>,
    pub(super) matches: usize,
}
enum Row {
    Case(usize, String, bool),
    Run(usize, usize, String, bool),
    File(usize, usize, usize, usize, String),
    Hint(&'static str),
}
impl Tree {
    fn toggle(&mut self, k: (String, String), was_open: bool) {
        self.version = None;
        if was_open {
            self.expanded.remove(&k);
            self.collapsed.insert(k);
        } else {
            self.collapsed.remove(&k);
            self.expanded.insert(k);
        }
    }
    fn open(&self, k: &(String, String), default: bool) -> bool {
        self.expanded.contains(k) || (default && !self.collapsed.contains(k))
    }
    pub(super) fn prepare(
        &mut self,
        version: uuid::Uuid,
        index: &IndexedProject,
        plugins: &[PluginMeta],
        lang: Lang,
        locate: Option<&(String, String)>,
    ) -> Option<usize> {
        let q = self.query.trim().to_lowercase();
        let key = (version, lang, q.clone(), self.filter);
        if self.version.as_ref() == Some(&key) && locate.is_none() {
            return None;
        }
        let zh = lang == Lang::Zh;
        let mut scroll = None;
        if let Some(k) = locate {
            self.toggle((k.0.clone(), String::new()), false);
            self.toggle(k.clone(), false);
        }
        self.rows.clear();
        self.matches = 0;
        for (ti, t) in index.tests.iter().enumerate() {
            let title = test_display_name(t, plugins, lang);
            let all = q.is_empty()
                || [&title, &t.id, &t.plugin_id, &t.name, &t.name_zh]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&q))
                || plugins.iter().any(|p| {
                    p.id == t.plugin_id
                        && (p.name.to_lowercase().contains(&q)
                            || p.name_zh.to_lowercase().contains(&q))
                });
            let results: Vec<_> = t
                .results
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    let matched = match self.filter {
                        1 => r.ok == Some(true),
                        2 => r.ok == Some(false),
                        3 => r.ok.is_none(),
                        4 => r.latest_report().is_none(),
                        _ => true,
                    };
                    matched
                        && (all
                            || r.info.plugin.to_lowercase().contains(&q)
                            || r.stamp.to_lowercase().contains(&q)
                            || r.markdown_reports()
                                .iter()
                                .any(|f| f.name.to_lowercase().contains(&q)))
                })
                .collect();
            if results.is_empty() && !(all && t.results.is_empty() && self.filter == 0) {
                continue;
            }
            self.matches += results.len();
            let expand = self.open(
                &(t.id.clone(), String::new()),
                ti == 0 || !q.is_empty() || self.filter != 0,
            );
            self.rows.push(Row::Case(ti, title, expand));
            if !expand {
                continue;
            }
            if results.is_empty() {
                self.rows.push(Row::Hint(if zh {
                    "尚无运行记录"
                } else {
                    "No runs yet"
                }));
                continue;
            }
            let stamps: Vec<_> = results.iter().map(|(_, r)| r.stamp.as_str()).collect();
            let names = run_row_titles(&stamps);
            for (n, ((ri, r), name)) in results.into_iter().zip(names).enumerate() {
                let k = (t.id.clone(), r.stamp.clone());
                if locate == Some(&k) {
                    scroll = Some(self.rows.len());
                }
                let open = self.open(&k, n == 0 || !q.is_empty());
                self.rows.push(Row::Run(ti, ri, name, open));
                if !open {
                    continue;
                }
                let mut files = vec![];
                for (gi, g) in r.groups.iter().enumerate() {
                    for (fi, f) in g
                        .files
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| is_markdown(&f.path))
                    {
                        let mut label = short_artifact_label(&f.name, &t.id, &r.stamp);
                        if let Some(s) = label.strip_prefix("summary") {
                            label = format!(
                                "{}{}",
                                if zh { "总报告" } else { "Summary" },
                                s.strip_suffix(".md").unwrap_or(s)
                            );
                        }
                        files.push((gi, fi, label));
                    }
                }
                if files.is_empty() {
                    self.rows.push(Row::Hint(if zh {
                        "尚无 MD 报告"
                    } else {
                        "No Markdown report"
                    }));
                }
                let titles =
                    numbered_labels(&files.iter().map(|f| f.2.clone()).collect::<Vec<_>>());
                for ((gi, fi, _), label) in files.into_iter().zip(titles) {
                    self.rows.push(Row::File(ti, ri, gi, fi, label));
                }
            }
        }
        self.version = Some(key);
        scroll
    }
}

impl TestReportPanel {
    pub(super) fn record_tree(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        t: &Tokens,
        root: &Path,
        plugins: &[PluginMeta],
        running: Option<&str>,
        action: &mut ReportAction,
    ) {
        let zh = lang == Lang::Zh;
        let tx = |cn, en| if zh { cn } else { en };
        ui.horizontal(|ui| {
            ui.strong(tx("测试记录", "Test records"));
            if self.nav.scanning() {
                ui.add_space(6.);
                ui.spinner();
            }
        });
        if !self.nav.error.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(tx("索引更新失败 · 请刷新", "Scan failed · retry"))
                        .color(t.warning),
                )
                .truncate(),
            )
            .on_hover_text(&self.nav.error);
        }
        if self.index.tests.is_empty() {
            ui.label(
                RichText::new(if self.nav.scanning() {
                    tx("正在读取项目…", "Reading project…")
                } else {
                    tx(
                        "暂无用例。请添加测试或前往集成测试。",
                        "Add a test or open Testing Hub.",
                    )
                })
                .color(t.text_muted),
            );
            if ui_theme::secondary_btn_sized(
                ui,
                t,
                tr(lang, "report.go_hub"),
                egui::vec2(ui.available_width(), ui_theme::CTRL_H),
            )
            .clicked()
            {
                *action = ReportAction::GoHub;
            }
            return;
        }
        let scanning = self.nav.scanning();
        let tree = &mut self.nav.tree;
        let width = ui.available_width();
        ui.add_sized(
            [width, ui_theme::CTRL_H],
            ui_theme::singleline_sized(&mut tree.query, width)
                .hint_text(tx("用例、插件、批次或报告", "Case, plugin, run, report")),
        );
        let labels = if zh {
            ["全部批次", "执行成功", "执行失败", "状态未知", "无正文"]
        } else {
            ["All runs", "Run OK", "Run failed", "Unknown", "No report"]
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            egui::ComboBox::from_id_salt("run_filter")
                .width((width - 62.).max(60.))
                .truncate()
                .selected_text(labels[tree.filter])
                .show_ui(ui, |ui| {
                    for (i, label) in labels.iter().enumerate() {
                        ui.selectable_value(&mut tree.filter, i, *label);
                    }
                });
            if ui
                .add_enabled(
                    tree.filter != 0 || !tree.query.is_empty(),
                    egui::Button::new(tx("清除", "Clear")),
                )
                .clicked()
            {
                tree.filter = 0;
                tree.query.clear();
                tree.collapsed.clear();
            }
        });
        let locate = self.nav.active.as_ref().filter(|_| self.nav.locating);
        let pos = tree.prepare(self.index_version, &self.index, plugins, lang, locate);
        if pos.is_some() || !scanning {
            self.nav.locating = false;
        }
        if tree.rows.is_empty() {
            ui.weak(tx("无匹配，请清除筛选。", "No matches. Clear filters."));
            return;
        }
        ui.label(
            RichText::new(format!(
                "{} {} · {} {}",
                self.index.tests.len(),
                tr(lang, "report.test_count"),
                tree.matches,
                tr(lang, "report.result_count")
            ))
            .small()
            .color(t.text_muted),
        );
        let mut selected = None;
        let mut remove = None;
        let mut toggle = None;
        ui.spacing_mut().item_spacing.y = 0.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("report_runs", &self.project_id, &tree.query, tree.filter))
            .auto_shrink([false, false]);
        if let Some(row) = pos {
            scroll = scroll.vertical_scroll_offset(row.saturating_sub(1) as f32 * TREE_ROW_H);
        }
        scroll.show_rows(ui, TREE_ROW_H, tree.rows.len(), |ui, visible| {
            for i in visible {
                match &tree.rows[i] {
                    Row::Case(ti, title, expanded) => {
                        let test = &self.index.tests[*ti];
                        let busy = running == Some(&test.id) || running == Some(&test.plugin_id);
                        let trail = if busy {
                            Some(TreeTrail::Status {
                                text: tr(lang, "report.running"),
                                color: t.accent,
                            })
                        } else if !test.installed {
                            Some(TreeTrail::Status {
                                text: tx("未安装", "Offline").into(),
                                color: t.text_muted,
                            })
                        } else {
                            None
                        };
                        let (_, r) = tree_branch_row(
                            ui,
                            t,
                            ("report-test", &test.id),
                            0,
                            title,
                            t.text_primary,
                            true,
                            true,
                            *expanded,
                            false,
                            trail.as_ref(),
                        );
                        if r.clicked() {
                            toggle = Some(((test.id.clone(), String::new()), *expanded));
                        }
                        r.context_menu(|ui| {
                            if ui.button(tr(lang, "report.remove_test")).clicked() {
                                remove = Some(test.id.clone());
                                ui.close_menu();
                            }
                        });
                        r.on_hover_text(format!("{title}\n{} · {}", test.id, test.plugin_id));
                    }
                    Row::Run(ti, ri, title, expanded) => {
                        let test = &self.index.tests[*ti];
                        let run = &test.results[*ri];
                        let k = (test.id.clone(), run.stamp.clone());
                        let (text,color)=match (run.product_label(),run.ok,run.info.mode.as_str()){
                            ("fail",_,_)=>(tx("产品失败","Prod fail"),t.stop_bg),
                            (_,Some(false),_)=>(tx("执行失败","Exec fail"),t.stop_bg),
                            ("pass",_,_)=>(tx("产品通过","Prod pass"),t.success),
                            (_,_, "simulation"|"simulate")=>(tx("模拟 · 待判","Sim · ?"),t.text_muted),
                            (_,Some(true),_)=>(tx("完成 · 待判","Done · ?"),t.text_muted),
                            _=>(tx("未知","?"),t.text_muted)
                        };
                        let (_, r) = tree_branch_row(
                            ui,
                            t,
                            ("report-result", &test.id, &run.stamp),
                            1,
                            title,
                            t.text_primary,
                            false,
                            true,
                            *expanded,
                            self.nav.active.as_ref() == Some(&k),
                            Some(&TreeTrail::Status {
                                text: text.into(),
                                color,
                            }),
                        );
                        let r=r.on_hover_text(details::verdict(run,lang==Lang::Zh));
                        if r.clicked() {
                            if tree_chevron_clicked(&r, 1) {
                                toggle = Some((k, *expanded));
                            } else {
                                toggle = Some((k.clone(), false));
                                selected = Some((k, run.latest_report().map(|f| f.path.clone())));
                            }
                        }
                        r.on_hover_text(format!(
                            "{} · {}\n{}",
                            tx("执行状态", "Execution"),
                            text,
                            run.stamp
                        ));
                    }
                    Row::File(ti, ri, gi, fi, title) => {
                        let test = &self.index.tests[*ti];
                        let run = &test.results[*ri];
                        let file = &run.groups[*gi].files[*fi];
                        let r = tree_file_row(
                            ui,
                            t,
                            2,
                            title,
                            self.selected
                                .as_ref()
                                .filter(|p| is_markdown(p))
                                .or(self.return_report.as_ref())
                                == Some(&file.path),
                        );
                        if r.clicked() {
                            selected = Some((
                                (test.id.clone(), run.stamp.clone()),
                                Some(file.path.clone()),
                            ));
                        }
                        r.context_menu(|ui| {
                            if ui.button(tr(lang, "report.open_external")).clicked() {
                                if path_in_project_jail(root, &self.project_id, &file.path)
                                    && file.path.is_file()
                                {
                                    open_path_external(&file.path);
                                }
                                ui.close_menu();
                            }
                            if ui.button(tr(lang, "report.reveal")).clicked() {
                                if path_in_project_jail(root, &self.project_id, &file.path) {
                                    reveal_in_folder(&file.path);
                                }
                                ui.close_menu();
                            }
                        });
                        r.on_hover_text(format!(
                            "{}\n{}  {}",
                            file.path.display(),
                            format_size(file.size),
                            format_mtime(file.mtime)
                        ));
                    }
                    Row::Hint(text) => tree_hint_row(ui, t, 2, text),
                }
            }
        });
        if let Some((k, b)) = toggle {
            tree.toggle(k, b);
        }
        if let Some(id) = remove {
            if let Err(e) = remove_test(root, &self.project_id, &id) {
                self.commit_status(e.to_string());
            } else {
                self.index_dirty = true;
                self.commit_status(format!("{} · {id}", tr(lang, "report.remove_test")));
            }
        }
        if let Some(((test, stamp), file)) = selected {
            self.select_run(test, stamp, file, lang);
        }
    }
}
