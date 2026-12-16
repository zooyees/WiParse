//! Opt-in isolated SDK -> stdio -> real HTTP -> desktop panels, no device discovery.
use super::*;
#[test]
#[ignore = "requires isolated app root and local node+MCP SDK"]
fn mcp_desktop_flow() {
    use crate::{
        app::MainTab, calculator::CalculatorPanel, data_analysis::DataAnalysisPanel,
        instrument_control::InstrumentControlPanel, serial_tool::SerialToolPanel,
        test_report::TestReportPanel, test_tool::TestToolPanel,
        waveform_analysis::WaveformAnalysisPanel,
    };
    use wiparse_core::{config::AppConfig, i18n::Lang};
    let node = std::env::var("WIPARSE_TEST_NODE").unwrap();
    let isolated = std::path::PathBuf::from(std::env::var("WIPARSE_TREE_AUDIT").unwrap());
    assert!(isolated.is_absolute());
    let dir = tempfile::tempdir_in(&isolated).unwrap();
    let mut cfg = AppConfig::default();
    cfg.apps.test_tool.data_root = dir.path().display().to_string();
    cfg.apps.data_analysis.source = "file".into();
    let mut lang = Lang::Zh;
    let mut active = MainTab::Serial;
    let mut serial = SerialToolPanel::new(&cfg, lang);
    let mut test_tool = TestToolPanel::new(&cfg);
    let mut report = TestReportPanel::new(&cfg);
    let mut data = DataAnalysisPanel::new(&cfg);
    let mut wave = WaveformAnalysisPanel::new(&cfg);
    let mut calc = CalculatorPanel::new();
    let mut instruments = InstrumentControlPanel::new(&cfg);
    let root = test_tool.data_root_path();
    assert!(
        root.canonicalize()
            .unwrap()
            .starts_with(isolated.canonicalize().unwrap()),
        "unisolated {root:?}"
    );
    let project = wiparse_core::project::project_dir(&root, &test_tool.current_project_id());
    let report_dir = tempfile::Builder::new()
        .prefix("mock-mcp")
        .tempdir_in({
            std::fs::create_dir_all(&project).unwrap();
            &project
        })
        .unwrap();
    let md = report_dir.path().join("report.md");
    std::fs::write(&md, "# Offline\nVin 5000\nEnd\n").unwrap();
    report.test_select_report_without_persisting(&md);
    std::fs::write(
        dir.path().join("samples.csv"),
        (0..50000)
            .map(|i| format!("{i},{}\n", 5000 + i % 10))
            .collect::<String>(),
    )
    .unwrap();
    let mut csv = String::from("Time(s),CH1(V)\n");
    for i in 0..1000 {
        csv.push_str(&format!(
            "{},{}\n",
            i as f64 * 1e-6,
            if i % 50 < 24 { 5.0 } else { 0.0 }
        ));
    }
    std::fs::write(dir.path().join("wave.csv"), csv).unwrap();
    serial.mcp_fixture();
    let server = Server::http("127.0.0.1:0").unwrap();
    let addr = server.server_addr().to_ip().unwrap();
    let bridge = ApiBridge::new();
    let ctx = egui::Context::default();
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("wiparse-ai-project-root"), root.clone());
        d.insert_temp(
            egui::Id::new("wiparse-ai-project-id"),
            test_tool.current_project_id(),
        );
    });
    bridge.attach_egui_ctx(&ctx);
    let thread_bridge = bridge.clone();
    let worker = thread::spawn(move || serve_loop(server, thread_bridge));
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mcp/wiparse/test/desktop.mjs");
    let mut child = std::process::Command::new(node)
        .arg(file)
        .arg(dir.path())
        .env("WIPARSE_URL", format!("http://{addr}"))
        .env("WIPARSE_MCP_READ_ONLY", "0")
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(80);
    let mut flags = [true; 7];
    let [s, c, i, w, d, r, t] = &mut flags;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("desktop flow timeout");
        }
        drain_api_requests(
            &bridge,
            UiHost {
                cfg: &mut cfg,
                lang: &mut lang,
                active: &mut active,
                show_serial: s,
                show_calculator: c,
                show_instruments: i,
                show_waveform: w,
                show_data_analysis: d,
                show_test_report: r,
                show_test_tool: t,
                serial: &mut serial,
                instruments: &mut instruments,
                calculator: &mut calc,
                waveform: &mut wave,
                data_analysis: &mut data,
                test_report: &mut report,
                test_tool: &mut test_tool,
            },
        );
        thread::sleep(Duration::from_millis(2));
    };
    bridge.running.store(false, Ordering::SeqCst);
    worker.join().unwrap();
    assert!(status.success());
}
