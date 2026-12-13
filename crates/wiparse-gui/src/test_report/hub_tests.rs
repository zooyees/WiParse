use super::*;
use crate::test_tool::ReportLink;
use serde_json::json;
use wiparse_core::project::{artifact_path, read_run, test_dir, OutputSpec};

pub(super) const HOST: &str = "cd284865-7eba-44dd-85c6-b17303fb643c";
pub(super) const STAMP: &str = "20261213_143758_125_cd284865";
pub(super) fn request(root: &Path) -> ReportLink {
    ReportLink {
        root: root.into(),
        project: "default".into(),
        test: "ScopeSerial".into(),
        plugin: "scope-serial-monitor".into(),
        host: Some(HOST.into()),
        stamp: STAMP.into(),
        reference: None,
        matrix_run: String::new(),
        historical: false,
        result_guard: None,
    }
}
pub(super) fn fixture(root: &Path, body: bool) -> PathBuf {
    let run = test_dir(root, "default", "ScopeSerial")
        .join("runs")
        .join(STAMP);
    let dir = run.join("artifacts/reports");
    fs::create_dir_all(&dir).unwrap();
    let mut items = vec![];
    let mut file = |name: &str, data: &str| {
        fs::write(dir.join(name), data).unwrap();
        items.push(json!({"relative_path":format!("artifacts/reports/{name}"),"path":"Z:/original/moved","output":"reports","view":"report"}));
    };
    if body {
        file("ScopeSerial_20261213_143758_125_cd284865_summary.md", "# 串口同步采集 · 离线样例\n\n本地模拟输入，仅验证报告展示与文件关联。\n\n## 检查结果\n\n| 序号 | 检查项 | 观测值 | 备注 |\n|---|---|---|---|\n| 01 | 有效数据帧 | 128 | 合成记录 |\n| 02 | 采样窗口 | 200 ms | 固定时间轴 |\n| 03 | 电压范围 | 4.9 – 5.1 V | 模拟数据 |\n\n## 原始记录\n\n[查看采集记录](result.json) · [日志](trace.jsonl)\n\n## 数据范围\n\n所有读数均来自隔离样例，未连接硬件。");
        file(
            "第二份报告-包含很长名称的批次复查记录与示波器采集结果对照-离线模拟附录.md",
            "# 附录\n\n仅作展示",
        );
    }
    file(
        "result.json",
        r#"{"item_id":"case01","run_id":"matrix-1","scope":{"project_id":"default","test_id":"ScopeSerial"},"attempt":2,"execution_status":"completed","sample_count":128,"simulation_only":true,"product_verdict":"unknown"}"#,
    );
    file("trace.jsonl", "{}\n{}");
    file("raw.bin", "raw");
    items.push(json!({"relative_path":"artifacts/reports/lost.png","output":"reports"}));
    fs::write(dir.join("stale.md"), "# previous").unwrap();
    let receipt = json!({"schema":"wiparse.run/v1","project":"default","plugin":"scope-serial-monitor","stamp":STAMP,"test_id":"ScopeSerial","session":"custom","host_run_id":HOST,"lifecycle":"run","run_id":"matrix-1","ok":body,"simulation_only":true,"execution_status":if body{"completed"}else{"failed"},"validation_verdict":"unknown","artifacts":{"items":items}});
    fs::write(run.join("run.json"), receipt.to_string()).unwrap();
    run
}
pub(super) fn matrix(root: &Path) -> ReportLink {
    let mut q = request(root);
    q.host = None;
    q.matrix_run = "matrix-1".into();
    let a = format!("tests/ScopeSerial/runs/{STAMP}/artifacts/reports/result.json");
    q.result_guard = Some((
        a.clone(),
        wiparse_core::update::hex_sha256(
            &fs::read(root.join("projects/default").join(&a)).unwrap(),
        ),
    ));
    q.reference = Some(a);
    q
}
#[test]
fn hub_exact_receipt_context_and_return() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("本机 测试");
    let run = fixture(&root, true);
    let mut p = TestReportPanel::new(&AppConfig::default());
    p.rebuild_index(&root, &[]);
    let q = request(&root);
    p.follow(q.clone(), &root, "default", Lang::Zh);
    assert!(p.preview_title.ends_with("summary.md"), "{}", p.status);
    let r = p.active_result().unwrap();
    assert_eq!(r.markdown_reports().len(), 2);
    assert_eq!(r.info.missing.len(), 1);
    assert!(!r.info.product.eq_ignore_ascii_case("pass"));
    assert!(details::verdict(r, true).contains("模拟"));
    let md = p.selected.clone().unwrap();
    assert_eq!(
        ai_read::report_run_provenance(&root, "default", &md)["host_run_id"],
        HOST
    );
    let d = run.join("artifacts/reports");
    for (name, view) in [
        ("raw.bin", ArtifactView::External),
        ("trace.jsonl", ArtifactView::Log),
        ("result.json", ArtifactView::Log),
    ] {
        assert_eq!(
            p.prepare_open(&root, &d.join(name), Some("report"))
                .unwrap()
                .1,
            view
        );
    }
    let m = matrix(&root);
    p.follow(m.clone(), &root, "default", Lang::Zh);
    assert_eq!(p.selected, Some(d.join("result.json")));
    assert_eq!(p.nav.item.as_ref().unwrap().attempt, 2);
    assert_eq!(p.return_report, Some(md.clone()));
    assert!(!p.nav.historic);
    let mut stale = m.clone();
    stale.result_guard = None;
    assert!(
        navigation::verify(&stale, &root, "default")
            .unwrap()
            .historical
    );
    fs::write(d.join("result.json"), "{}").unwrap();
    assert!(matches!(navigation::verify(&m,&root,"default"),Err(e) if e=="REPORT.RESULT_REPLACED"));
    let mut receipt = read_run(&run).unwrap();
    receipt["host_run_id"] = json!(uuid::Uuid::new_v4().to_string());
    fs::write(run.join("run.json"), receipt.to_string()).unwrap();
    p.follow(q.clone(), &root, "default", Lang::Zh);
    assert!(p.selected.is_none() && p.nav.retry.is_some() && p.status.contains("REPLACED"));
    let other = temp.path().join("B");
    fixture(&other, false);
    p.sync_context(&other, "default");
    assert!(
        p.index.tests.is_empty()
            && p.nav.active.is_none()
            && p.return_report.is_none()
            && p.preview.is_none()
            && p.nav.retry.is_none()
    );
    assert!(navigation::verify(&q, &other, "default").is_err());
    p.rebuild_index(&other, &[]);
    p.follow(request(&other), &other, "default", Lang::Zh);
    assert!(
        p.selected.is_none()
            && p.nav.drawer
            && p.active_result().unwrap().latest_report().is_none()
    );
    assert!(!artifact_path(&run, &json!({"relative_path":"../bad","path":md})).is_some());
    assert!(artifact_path(&run, &json!({"path":md})).is_some());
    assert!(artifact_path(&run, &json!({"path":other.join("projects/default")})).is_none());
    assert!(navigation::verify(&q, &root, "different").is_err());
    let mut escaped = m;
    escaped.reference = Some(format!("tests/ScopeSerial/runs/{STAMP}/../run.json"));
    assert!(navigation::verify(&escaped, &root, "default").is_err());
    assert_eq!(format_result_stamp(STAMP), "12-13  14:37");
}
#[test]
fn outputs_compatibility_and_offline_history() {
    let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-tools/plugins");
    let mut count = 0;
    for dir in fs::read_dir(plugins).unwrap().flatten() {
        let path = dir.path().join("plugin.json");
        if !path.is_file() {
            continue;
        }
        let doc: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let specs = OutputSpec::from_plugin_json(&doc);
        println!("plugin {} groups {}", doc["id"], specs.len());
        assert_eq!(specs.len(), doc["outputs"].as_array().map_or(0, Vec::len));
        if doc["id"] == "hub-workspace-demo" {
            assert_eq!(specs[0].label, "Reports");
            assert_eq!(specs[0].include, vec!["*.md"]);
        }
        count += 1;
    }
    assert!(count >= 9);
    let temp = tempfile::tempdir().unwrap();
    let run = fixture(temp.path(), true);
    fs::write(run.join("run.json"), "{").unwrap();
    let idx = index_project(temp.path(), &ProjectDoc::new("default", None), &[]);
    let r = &idx.tests[0].results[0];
    assert!(r.ok.is_none() && !r.info.problem.is_empty() && r.latest_report().is_some());
    assert!(navigation::verify(&request(temp.path()), temp.path(), "default").is_err());
}
#[test]
fn delayed_snapshot_and_large_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let base = test_dir(root, "default", "Bench").join("runs");
    for i in 0..800 {
        let dir = base
            .join(format!("20261213_143758_{i:03}"))
            .join("artifacts/reports");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("case-{i:03}.md")), "# demo").unwrap();
    }
    let start = Instant::now();
    let idx = index_project(root, &ProjectDoc::new("default", None), &[]);
    let scan = start.elapsed();
    assert_eq!(idx.tests[0].results.len(), 800);
    let ctx = egui::Context::default();
    let mut p = TestReportPanel::new(&AppConfig::default());
    p.sync_context(root, "default");
    p.index = idx;
    let start = Instant::now();
    p.nav.tree.query = "case-723".into();
    p.nav
        .tree
        .prepare(p.index_version, &p.index, &[], Lang::Zh, None);
    let filter = start.elapsed();
    assert_eq!(p.nav.tree.matches, 1);
    p.nav.tree.query.clear();
    let ui_start = Instant::now();
    for n in 0..41 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(270., 720.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    p.browser_panel(
                        ui,
                        Lang::Zh,
                        &ui_theme::tokens_for_preference(false),
                        root,
                        &[],
                        None,
                    );
                });
            },
        );
        if n == 0 {
            println!("history first paint {:?}", ui_start.elapsed());
        }
    }
    let paint = ui_start.elapsed();
    let now = Instant::now();
    p.refresh_background(&ctx, root, &[], false, 0);
    println!(
        "history 800 scan {scan:?} filter {filter:?} 41 UI frames {paint:?} enqueue {:?}",
        now.elapsed()
    );
    let next = root.join("new");
    fs::create_dir(&next).unwrap();
    p.sync_context(&next, "default");
    loop {
        p.refresh_background(&ctx, &next, &[], false, 1);
        assert!(p.index.tests.is_empty());
        if !p.nav.scanning() {
            break;
        }
        assert!(now.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(p.project_root.as_deref(), Some(next.as_path()));
    assert!(p.nav.error.is_empty());
}

#[test]
fn nine_columns_fit_and_last_link_clicks() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("result.json");
    fs::write(&file, "{}").unwrap();
    let rows: Vec<Vec<String>> = vec![
        "规则|测量|下限|上限|单位|结论|限值来源|原因|证据引用",
        "functional_success|1||||PASS||satisfied|[详细结果](result.json)",
        "output_frequency|100000000|99000000|101000000|Hz|PASS|inline|satisfied|ip_output",
    ]
    .into_iter()
    .map(|r| r.split('|').map(str::to_owned).collect())
    .collect();
    for width in [500., 780., 1050.] {
        let widths = report_column_widths(&rows, width);
        assert!(widths.iter().sum::<f32>() + 64. <= width);
        assert!(widths.iter().all(|&x| x >= 43.));
    }
    assert!(report_column_widths(&rows, 330.).iter().sum::<f32>() + 64. > 330.);
    let ctx = egui::Context::default();
    crate::fonts::install_cjk_fonts(&ctx);
    let mut open = None;
    for width in [330., 800.] {
        let mut pos = egui::Pos2::ZERO;
        for n in 0..4 {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 540.),
                )),
                ..Default::default()
            };
            if n >= 2 && width > 500. {
                input.events = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: n == 2,
                        modifiers: egui::Modifiers::default(),
                    },
                ];
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    paint_md_table(
                        ui,
                        &Tokens::dark(),
                        23,
                        &rows,
                        Some(tmp.path()),
                        &mut open,
                        "",
                    );
                });
            });
            if n == 1 {
                let (content, visible) = ctx
                    .data(|d| d.get_temp::<(f32, f32)>(egui::Id::new(("table.bounds", 23u32))))
                    .unwrap();
                println!("9 columns {width} content {content} visible {visible}");
                if width > 500. {
                    assert!(content <= visible + 1.);
                    pos = ctx
                        .data(|d| {
                            d.get_temp::<(egui::Rect, PathBuf)>(egui::Id::new("report.link.rect"))
                        })
                        .unwrap()
                        .0
                        .center();
                    assert!(pos.x > width * 0.66 && pos.x < width);
                } else {
                    assert!(content > visible);
                }
            }
        }
    }
    assert_eq!(open.unwrap().0, file.canonicalize().unwrap());
}
