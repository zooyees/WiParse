//! Session-only form state. Never write user edits into a plugin's station.
use super::*;
use std::sync::Arc;
use wiparse_core::project::ProjectDoc;

#[derive(Clone, Eq, PartialEq, Hash)]
struct Target {
    root: PathBuf,
    project: String,
    id: String,
    dir: PathBuf,
    version: String,
    manifest: String,
}

#[derive(Default)]
pub(super) struct Forms {
    target: Option<Target>,
    drafts: HashMap<Target, (HashMap<String, String>, String)>,
    output_target: Option<Target>,
    projects: Option<(PathBuf, String, Instant, Vec<ProjectDoc>)>,
    existing: Option<(PathBuf, Instant, bool)>,
    pub(super) log_cache: Option<(f32, f32, bool, Arc<egui::Galley>)>,
}

impl TestToolPanel {
    fn form_target(&self) -> Option<Target> {
        let plugin = self.selected_plugin()?;
        Some(Target {
            root: self.data_root_path(),
            project: self.effective_project_id(),
            id: plugin.id.clone(),
            dir: plugin.dir.clone(),
            version: plugin.version.clone(),
            manifest: plugin.manifest_sha256.clone(),
        })
    }

    pub(super) fn activate_form(&mut self) {
        let target = self.form_target();
        let previous = self.forms.target.take();
        if previous != target {
            self.agent_preflight_attestation = None;
            self.agent_preflight_pending = None;
            // Never keep a previously verified matrix when the same ID now
            // resolves to a different installation or application project.
            self.workspace.invalidate_form_target();
        }
        // Use the previous key even after refresh changed the plugin registry.
        // Only explicitly edited values may override the new station defaults.
        if let Some(key) = previous {
            let touched: HashMap<_, _> = self
                .param_touched
                .iter()
                .filter_map(|k| self.param_values.get(k).map(|v| (k.clone(), v.clone())))
                .collect();
            let args = std::mem::take(&mut self.extra_args);
            if !touched.is_empty() || !args.is_empty() {
                self.forms.drafts.insert(key, (touched, args));
            }
        }
        self.apply_param_defaults_fast();
        if let Some(key) = &target {
            if let Some((saved, args)) = self.forms.drafts.remove(key) {
                self.extra_args = args;
                for (name, value) in saved {
                    if name == "file_prefix" || self.param_values.contains_key(&name) {
                        self.param_touched.insert(name.clone());
                        self.param_values.insert(name, value);
                    }
                }
            }
        }
        self.forms.target = target;
        self.ai_summary_dirty = true;
    }

    pub(super) fn restore_after_refresh(&mut self) {
        self.forms.projects = None;
        self.forms.existing = None;
        self.station_cache.clear();
        self.activate_form();
        self.merge_station_into_params();
        self.pending_station_merge = false;
    }

    pub(super) fn reset_form_defaults(&mut self) {
        if self.job.is_some() || self.workspace.dirty() {
            return;
        }
        self.ai_summary_dirty = true;
        self.agent_preflight_attestation = None;
        self.workspace.api_binding = None;
        self.pending_station_merge = false;
        self.station_cache.clear();
        self.extra_args.clear();
        self.load_param_defaults_for_selection();
    }

    pub(super) fn form_issue(&self, lang: Lang) -> Option<String> {
        let plugin = self.selected_plugin()?;
        let zh = lang == Lang::Zh;
        for p in &plugin.params {
            let Some(raw) = self.param_values.get(&p.name) else {
                continue;
            };
            if raw.trim().is_empty() || p.name == "preflight_only" {
                continue;
            }
            let issue = match p.type_name.as_str() {
                _ if p.widget == "line_triggers" => {
                    match line_trigger_editor::validate(raw, lang) {
                        Err(message) => message,
                        Ok(()) => continue,
                    }
                }
                "number" if !raw.trim().parse::<f64>().is_ok_and(f64::is_finite) => {
                    if zh {
                        "请输入有限数值".to_owned()
                    } else {
                        "Enter a finite number".to_owned()
                    }
                }
                "enum" if !p.options.is_empty() && !p.options.iter().any(|v| v.0 == *raw) => {
                    if zh {
                        "请从列表中选择有效选项".to_owned()
                    } else {
                        "Select a value from the list".to_owned()
                    }
                }
                "json" => {
                    if let Err(err) = serde_json::from_str::<serde_json::Value>(raw) {
                        if zh {
                            format!("JSON 格式错误，第 {} 行第 {} 列", err.line(), err.column())
                        } else {
                            format!(
                                "Invalid JSON at line {}, column {}",
                                err.line(),
                                err.column()
                            )
                        }
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            let label = if zh && !p.label_zh.is_empty() {
                &p.label_zh
            } else if !p.label.is_empty() {
                &p.label
            } else {
                &p.name
            };
            let section = match (p.advanced, zh) {
                (true, true) => "高级参数 · ",
                (true, false) => "Advanced · ",
                _ => "",
            };
            return Some(format!("{section}{label} ({}) · {issue}", p.name));
        }
        None
    }

    pub(super) fn project_choices(&mut self) -> &[ProjectDoc] {
        let root = self.data_root_path();
        let current = self.effective_project_id();
        if self.forms.projects.as_ref().is_none_or(|(r, p, at, _)| {
            *r != root || *p != current || at.elapsed() >= Duration::from_secs(3)
        }) {
            let mut choices = wiparse_core::project::list_projects(&root);
            if !choices.iter().any(|p| p.id == current) {
                choices.insert(0, ProjectDoc::new(&current, None));
            }
            self.forms.projects = Some((root, current, Instant::now(), choices));
        }
        &self.forms.projects.as_ref().unwrap().3
    }

    pub(super) fn case_exists(&mut self, slug: &str) -> bool {
        let path = wiparse_core::project::test_dir(
            &self.data_root_path(),
            &self.effective_project_id(),
            slug,
        );
        if let Some((previous, at, exists)) = &self.forms.existing {
            if previous == &path && at.elapsed() < Duration::from_secs(2) {
                return *exists;
            }
        }
        let found = path.is_dir();
        self.forms.existing = Some((path, Instant::now(), found));
        found
    }

    pub(super) fn bind_output(&mut self, plugin: &PluginInfo, case: &str) {
        let owner = format!(
            "{} / {} v{} / {}",
            self.effective_project_id(),
            plugin.id,
            plugin.version,
            case
        );
        let target = self.form_target();
        if owner != self.output_owner || target != self.forms.output_target {
            self.forms.output_target = target;
            self.output_owner = owner;
            self.log.clear();
            self.forms.log_cache = None;
        }
        self.forms.existing = None;
    }

    pub(super) fn append_market_log(&mut self, text: &str) {
        self.market_log.push_str(text);
        if !text.ends_with('\n') {
            self.market_log.push('\n');
        }
        if self.market_log.len() > MAX_LOG_CHARS {
            let mut cut = self.market_log.len() - MAX_LOG_CHARS / 2;
            while !self.market_log.is_char_boundary(cut) {
                cut += 1;
            }
            self.market_log.replace_range(..cut, "…\n");
        }
    }

    pub(super) fn output_galley(
        &mut self,
        ui: &egui::Ui,
        tokens: &Tokens,
        width: f32,
    ) -> Arc<egui::Galley> {
        let dpi = ui.ctx().pixels_per_point();
        if let Some((w, scale, dark, cached)) = &self.forms.log_cache {
            if *w == width && *scale == dpi && *dark == tokens.scope_dark {
                return cached.clone();
            }
        }
        let galley = ui.fonts(|f| f.layout_job(hub_log_layout_job(&self.log, tokens, width)));
        self.forms.log_cache = Some((width, dpi, tokens.scope_dark, galley.clone()));
        galley
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> TestToolPanel {
        let mut cfg = AppConfig::default();
        cfg.apps.test_tool.plugins_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-tools/plugins")
            .display()
            .to_string();
        cfg.apps.test_tool.marketplace.enabled = false;
        let mut p = TestToolPanel::new(&cfg);
        p.prepare_layout_audit();
        p
    }

    #[test]
    fn real_manifests_default_values_and_typed_validation() {
        let mut p = fixture();
        let ids: Vec<_> = p.plugins.iter().map(|x| x.id.clone()).collect();
        for id in ids {
            p.select_plugin(id.clone());
            p.merge_station_into_params();
            assert_eq!(p.form_issue(Lang::Zh), None, "defaults: {id}");
        }
        p.select_plugin("wiparse-uart-bridge".into());
        for (key, value) in [
            ("baud", "NaN"),
            ("baud", "1e999"),
            ("baud", "1a"),
            ("parity", "unknown"),
            ("recipe", "[secret"),
        ] {
            let old = p.param_values.insert(key.into(), value.into()).unwrap();
            for lang in [Lang::Zh, Lang::En] {
                let message = p.form_issue(lang).unwrap();
                assert!(message.contains(key) && !message.contains("secret"));
            }
            p.param_values.insert(key.into(), old);
        }
        p.param_values.insert("baud".into(), "".into());
        p.param_values.insert("recipe".into(), "[]".into());
        assert!(p.form_issue(Lang::En).is_none());
    }

    #[test]
    fn drafts_survive_refresh_and_never_cross_target_boundaries() {
        let mut p = fixture();
        let id = "wiparse-uart-bridge";
        p.select_plugin(id.into());
        p.param_values.insert("baud".into(), "250001".into());
        p.param_touched.insert("baud".into());
        p.extra_args = "--note isolated".into();
        p.merge_station_into_params();
        assert_eq!(p.param_values["baud"], "250001");
        p.refresh_plugins();
        assert_eq!(p.param_values["baud"], "250001");
        p.select_plugin("example-smoke".into());
        assert!(p.extra_args.is_empty() && !p.param_values.contains_key("baud"));
        p.select_plugin(id.into());
        assert_eq!(p.param_values["baud"], "250001");
        assert_eq!(p.extra_args, "--note isolated");
        let index = p.plugins.iter().position(|x| x.id == id).unwrap();
        let saved = p.plugins[index].manifest_sha256.clone();
        p.plugins[index].manifest_sha256 = "new".into();
        p.restore_after_refresh();
        assert_ne!(p.param_values["baud"], "250001");
        p.plugins[index].manifest_sha256 = saved;
        p.restore_after_refresh();
        assert_eq!(p.param_values["baud"], "250001");
        let project = p.project_id.clone();
        p.project_id = "other-local-project".into();
        p.restore_after_refresh();
        assert_ne!(p.param_values["baud"], "250001");
        p.project_id = project;
        p.restore_after_refresh();
        assert_eq!(p.param_values["baud"], "250001");
        p.reset_form_defaults();
        assert!(p.param_touched.is_empty() && p.extra_args.is_empty());
        assert_ne!(p.param_values["baud"], "250001");
    }

    #[test]
    fn output_sources_and_market_disconnect_are_isolated() {
        let mut p = fixture();
        let plugin = p.selected_plugin().unwrap().clone();
        p.bind_output(&plugin, "A");
        p.append_log(LogKind::System, "result A\n");
        let previous = p.log.clone();
        p.refresh_catalog(Lang::Zh);
        assert!(!p.marketplace_enabled && p.market_job.is_none());
        let (tx, rx) = mpsc::channel();
        tx.send(MarketJobEvent::Log("market activity".into()))
            .unwrap();
        drop(tx);
        p.market_job = Some(MarketJob { rx });
        p.catalog_busy = true;
        p.market_mutating = true;
        p.poll_market_job(Lang::Zh);
        assert!(!p.catalog_busy && !p.market_mutating && p.market_job.is_none());
        assert!(p.catalog_status.contains("未知"));
        assert_eq!(p.log, previous);
        assert!(p.market_log.contains("market activity"));
        p.bind_output(&plugin, "B");
        assert!(p.log.is_empty());
        let (tx, rx) = mpsc::channel();
        tx.send(MarketJobEvent::CatalogOk(Vec::new())).unwrap();
        drop(tx);
        p.market_job = Some(MarketJob { rx });
        p.poll_market_job(Lang::Zh);
        assert!(!p.catalog_status.contains("未知"));
    }

    #[test]
    fn log_reflows_on_change_only() {
        let mut panel = fixture();
        let ctx = egui::Context::default();
        let tokens = ui_theme::apply_theme(&ctx, false);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel.append_log(LogKind::System, &"example output\n".repeat(1200));
                let start = Instant::now();
                let first = panel.output_galley(ui, &tokens, 360.);
                let cold = start.elapsed();
                let start = Instant::now();
                for _ in 0..100 {
                    assert!(Arc::ptr_eq(&first, &panel.output_galley(ui, &tokens, 360.)));
                }
                println!(
                    "log cache bytes={} cold={cold:?} warm100={:?}",
                    panel.log.len(),
                    start.elapsed()
                );
                assert!(!Arc::ptr_eq(
                    &first,
                    &panel.output_galley(ui, &tokens, 260.)
                ));
                panel.append_log(LogKind::System, "new entry\n");
                assert!(panel
                    .output_galley(ui, &tokens, 260.)
                    .text()
                    .contains("new entry"));
            });
        });
    }
}
