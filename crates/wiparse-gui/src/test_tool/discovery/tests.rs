use super::*;
use super::super::{AppConfig, Lang, TestToolPanel};
use serde_json::json;
use std::path::PathBuf;

fn manifest(id: &str) -> Value {
    json!({"id": id, "name": "Offline example", "type": "custom", "report_name": "Offline"})
}

fn install(dir: &Path, raw: &Value) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("plugin.json"), raw.to_string()).unwrap();
}

fn fixture() -> (tempfile::TempDir, TestToolPanel) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugins");
    install(&root.join("first"), &manifest("first"));
    install(&root.join("second"), &manifest("second"));
    let mut config = AppConfig::default();
    let tool = &mut config.apps.test_tool;
    tool.plugins_dir = root.display().to_string();
    tool.marketplace.install_dir = tmp.path().join("market").display().to_string();
    tool.marketplace.enabled = false;
    tool.data_root = tmp.path().join("data").display().to_string();
    let mut panel = TestToolPanel::new(&config);
    // No external process even if an early gate regresses.
    panel.node_path.clear();
    (tmp, panel)
}

#[test]
fn required_fields_and_capabilities_match_runner_defaults() {
    for key in ["id", "name", "type", "report_name"] {
        for bad in [Value::Null, json!(true), json!("  ")] {
            let mut raw = manifest("smoke");
            raw[key] = bad;
            assert!(manifest_fields(&raw).unwrap_err().contains(key));
        }
        let mut raw = manifest("smoke");
        raw.as_object_mut().unwrap().remove(key);
        assert!(manifest_fields(&raw).unwrap_err().contains(key));
    }
    for (key, bad) in [
        ("id", json!("../other")), ("type", json!("unknown")),
        ("capabilities", json!("run")), ("capabilities", json!(["run", "restart"])),
        ("capabilities", json!([42])),
    ] {
        let mut raw = manifest("smoke");
        raw[key] = bad;
        assert!(manifest_fields(&raw).unwrap_err().contains(key));
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut raw = manifest("smoke");
    for caps in [None, Some(json!([]))] {
        if let Some(caps) = caps {
            raw["capabilities"] = caps;
        }
        install(tmp.path(), &raw);
        let p = read_plugin_info(tmp.path()).unwrap();
        assert!(p.supports("run"));
        assert!(!p.supports("preflight") && !p.supports("stop") && !p.configure);
    }
    raw["capabilities"] = json!(["preflight", "stop"]);
    install(tmp.path(), &raw);
    let p = read_plugin_info(tmp.path()).unwrap();
    assert!(!p.supports("run") && p.supports("preflight") && p.supports("stop"));
}

#[test]
fn bad_manifests_and_registry_do_not_hide_valid_neighbors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugins");
    let market = tmp.path().join("market");
    assert_eq!(scan_plugins(&root, &market).1.len(), 1);
    install(&root.join("keep"), &manifest("keep"));
    install(&root.join("no-report"), &json!({"id":"missing","name":"x","type":"smoke"}));
    fs::create_dir_all(root.join("broken")).unwrap();
    fs::write(root.join("broken/plugin.json"), "{").unwrap();
    fs::create_dir_all(&market).unwrap();
    fs::write(market.join("registry.json"), "{").unwrap();
    let (plugins, issues) = scan_plugins(&root, &market);
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].id, "keep");
    assert_eq!(issues.len(), 3);
    assert!(issues.iter().any(|s| s.contains("broken") && s.contains("JSON")));
    assert!(issues.iter().any(|s| s.contains("no-report") && s.contains("report_name")));
    assert!(issues.iter().any(|s| s.contains("registry.json") && s.contains("JSON")));
}

#[test]
fn duplicate_bundled_is_ambiguous_but_valid_marketplace_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugins");
    let market = tmp.path().join("market");
    let active = market.join("active");
    let raw = manifest("same");
    install(&root.join("dup-a"), &raw);
    install(&root.join("dup-b"), &raw);
    let (plugins, issues) = scan_plugins(&root, &market);
    assert!(plugins.is_empty());
    assert!(issues[0].contains("dup-a") && issues[0].contains("dup-b"));
    install(&active, &raw);
    let reg = json!({"plugins":{"same":{"active":"1","versions":{"1":{"dir":active}}}}});
    fs::write(market.join("registry.json"), reg.to_string()).unwrap();
    let (plugins, issues) = scan_plugins(&root, &market);
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].source, "marketplace");
    assert_eq!(plugins[0].dir, active);
    assert!(issues[0].contains("overrides") && issues[0].contains("dup-b"));
    install(&active, &manifest("other"));
    let (plugins, issues) = scan_plugins(&root, &market);
    assert!(plugins.is_empty());
    assert!(issues.iter().any(|s| s.contains("other") && s.contains("same")));
}

#[test]
fn api_rejections_preserve_selection_params_matrix_log_and_sources() {
    let (tmp, mut panel) = fixture();
    panel.param_values.insert("memo".into(), "mine".into());
    panel.param_touched.insert("memo".into());
    panel.extra_args = "--original".into();
    panel.workspace.api_binding = Some(json!({"selected_item_ids":["old"]}));
    panel.log = "original log".into();
    let original = panel.api_snapshot();
    let (_, permit) = panel.workspace_review_lease.snapshot(|| ()).unwrap();
    for (id, action, prefix) in [
        ("second", json!("stop"), "TEST.INVALID_LIFECYCLE"),
        ("second", json!("configure"), "TEST.INVALID_LIFECYCLE"),
        ("second", json!("rn"), "TEST.INVALID_LIFECYCLE"),
        ("second", json!(false), "TEST.INVALID_LIFECYCLE"),
        ("second", json!(null), "TEST.INVALID_LIFECYCLE"),
        ("absent", json!("run"), "PLUGIN.NOT_FOUND"),
        ("second", json!("preflight"), "PLUGIN.UNSUPPORTED_LIFECYCLE"),
        ("second", json!("run"), "TEST.BUSY"),
    ] {
        panel.market_mutating = prefix == "TEST.BUSY";
        let result = panel.api_run(&json!({
            "id":id, "lifecycle":action, "params":{"changed":1}, "args":"--changed",
            "test_matrix":{"selected_item_ids":["changed"]}
        }));
        assert!(!result.ok && result.error.as_deref().unwrap().starts_with(prefix));
        assert_eq!(panel.api_snapshot(), original);
        assert_eq!(panel.extra_args, "--original");
        assert_eq!(panel.log, "original log");
        assert_eq!(panel.workspace.api_binding, Some(json!({"selected_item_ids":["old"]})));
        assert!(!panel.preflight_only && !panel.pending_station_merge);
    }
    panel.market_mutating = false;
    panel.catalog_busy = true;
    assert!(panel.api_run_target(&json!({"plugin":"second"})).is_ok());
    panel.workspace.rx = Some(std::sync::mpsc::channel().1);
    let result = panel.api_run(&json!({"id":"second"}));
    assert_eq!(result.error.as_deref(), Some("CONFIG.WORKSPACE_UPDATE_IN_PROGRESS"));
    assert_eq!(panel.api_snapshot(), original);
    assert!(permit.recapture(|| ()).is_some());
    assert!(!tmp.path().join("data").exists());
}

#[test]
fn lifecycle_compatibility_rejects_invalid_or_conflicting_flags() {
    assert_eq!(requested_lifecycle(&json!({})).unwrap(), "run");
    assert_eq!(requested_lifecycle(&json!({"preflight_only":true})).unwrap(), "preflight");
    assert_eq!(requested_lifecycle(&json!({"preflight":true})).unwrap(), "preflight");
    assert_eq!(requested_lifecycle(&json!({"lifecycle":"RUN"})).unwrap(), "run");
    assert!(requested_lifecycle(&json!({"lifecycle":"run","preflight":true})).is_err());
    assert!(requested_lifecycle(&json!({"preflight":"true"})).is_err());
}

#[test]
fn final_gate_rejects_unsupported_or_changed_manifest_before_writes() {
    let (tmp, mut panel) = fixture();
    panel.preflight_only = true;
    let err = panel.start_selected(Lang::En).unwrap_err();
    assert!(err.contains("PLUGIN.UNSUPPORTED_LIFECYCLE"));
    panel.preflight_only = false;
    panel.node_path = tmp.path().join("missing-node").display().to_string();
    let mut changed = manifest("first");
    changed["name"] = json!("changed");
    install(&tmp.path().join("plugins/first"), &changed);
    let err = panel.start_selected(Lang::En).unwrap_err();
    assert!(err.contains("PLUGIN.SOURCE_CHANGED"), "{err}");
    assert_eq!(panel.artifact_epoch(), 0);
    assert!(!tmp.path().join("data").exists());
}

#[test]
fn shipped_manifests_still_load_with_run_and_preflight() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-tools/plugins");
    let tmp = tempfile::tempdir().unwrap();
    let (plugins, issues) = scan_plugins(&root, tmp.path());
    assert!(issues.is_empty(), "{issues:?}");
    for id in ["example-smoke", "fpga-firmware-test", "hub-workspace-demo",
        "scope-serial-monitor", "wiparse-dap", "wiparse-i2c-rpc", "wiparse-netcfg",
        "wiparse-uart-bridge", "wireless-charge-validation"] {
        let plugin = plugins.iter().find(|p| p.id == id).unwrap();
        assert!(plugin.supports("preflight") && plugin.supports("run") && plugin.supports("stop"));
        assert_eq!(plugin.configure, plugin.supports("configure"));
    }
}
