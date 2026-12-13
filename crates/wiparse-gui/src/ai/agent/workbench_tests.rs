use super::*;
use crate::ai::workbench::{self as wb, Owner, Phase};
pub(super) fn context() -> ContextState {
    ContextState{page:"test_report".into(),project:"default".into(),testing:false,binding:json!({"serial":"a","waveform":"none","test_report":"b","route_sources":{"serial":true,"waveform":false,"test_report":true}}).to_string()}
}
#[test]
fn bilingual_preflight_and_compound_limits() {
    let methods = contract::TOOLS.iter().map(|t| t.method).collect::<Vec<_>>();
    let check = |q| {
        wb::preflight(
            q,
            "test_report",
            route_sources(&context()),
            Some(true),
            None,
            &methods,
        )
    };
    for (id, zh, en) in [
        ("serial_log", "日志", "serial log"),
        ("waveform", "波形", "waveform"),
        ("qi_protocol", "Qi协议", "Qi protocol"),
        ("test_result", "测试报告", "test report"),
        ("charging_protection", "断充", "charging protection"),
        ("scope_capture", "示波器采集", "scope capture"),
        ("test_execution", "执行测试", "run test"),
    ] {
        for q in [zh, en] {
            assert!(check(q).iter().any(|r| r.skill.id == id), "{id} {q}");
        }
    }
    for q in ["只解释波形", "only explain serial log"] {
        assert!(check(q).is_empty());
    }
    for q in [
        "不要日志，检查测试报告",
        "do not read serial log, check test report",
    ] {
        assert_eq!(wb::automatic(q, &check(q)), ["test_result"]);
    }
    assert!(wb::automatic(
        "serial log and test report",
        &check("serial log and test report")
    )
    .is_empty());
    let q = "Correlate sources\nserial log, test report and waveform";
    let ids = wb::automatic(q, &check(q));
    assert_eq!(ids.len(), 2);
    assert!(!ids.iter().any(|id| id == "waveform"));
    let mut s = Session::default();
    s.set_context(context());
    s.question = q.into();
    s.selected_skills = vec!["serial_log".into()];
    assert!(!s.plan_allows(&Call {
        method: "serial.stop".into(),
        params: json!({})
    }));
    assert_eq!(s.selected_skills, ["serial_log"]);
}
#[test]
fn diagnostics_are_numeric_and_stale_receipts_do_not_count() {
    let mut s = Session::default();
    s.set_context(context());
    s.uncertain.push("password".into());
    let mut card = s.card(Owner::Engineering);
    assert_eq!(card.phase, Phase::Unknown);
    card.page = Some("C:/secret".into());
    let mut t = wb::Totals::default();
    t.add(
        Lang::Zh,
        &json!({"ok":true,"data":{"complete":false,"mode":"mock","log":"KEY"}}),
        true,
    );
    t.add(Lang::Zh, &json!({"ok":false,"error":"sensitive"}), true);
    t.add(Lang::Zh, &json!({"ok":true}), false);
    let d = card.diagnostic(&t);
    for word in ["password", "secret", "KEY", "sensitive"] {
        assert!(!d.contains(word));
    }
    let v: Value = serde_json::from_str(&d).unwrap();
    for key in ["partial", "error", "historical", "simulated"] {
        assert_eq!(v["evidence"][key], 1);
    }
    assert!(v["usage"]["total_tokens"].is_null());
}
#[test]
fn mixed_sources_real_local_readers_mock_model_followup() {
    mixed_session();
}
pub(super) fn mixed_session() -> Session {
    let root = tempfile::tempdir().unwrap();
    let project = wiparse_core::project::project_dir(root.path(), "default");
    std::fs::create_dir_all(&project).unwrap();
    let path = project.join("mock-report.md");
    std::fs::write(
        &path,
        "# OFFLINE_EXAMPLE\nSimulated report. Incomplete clock alignment.\n",
    )
    .unwrap();
    let mut config = wiparse_core::config::AppConfig::default();
    config.log_monitor.save_live_to_disk = false;
    config.log_monitor.open_log_files.clear();
    let mut report = crate::test_report::TestReportPanel::new(&config);
    report.test_select_report_without_persisting(&path);
    let mut serial = crate::serial_tool::SerialToolPanel::new(&config, Lang::Zh);
    serial.test_select_log_file_without_persisting(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/agent-eval/charging-fixture.txt"),
    );
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let service = AiService::new(AiConfig {
        enabled: true,
        base_url: format!("http://{}/v1", server.server_addr()),
        model: "mock".into(),
        api_key_env: String::new(),
        tool_mode: AiToolMode::Json,
        ..Default::default()
    });
    let mut s = Session::default();
    s.set_context(context());
    s.auto_skill_route = true;
    s.read_data = true;
    s.cross_tools = true;
    let ctx = Context::default();
    let mut ids = vec![];
    let mut calls = vec![];
    let mut responses = 0;
    for q in [
        "联合取证\n分析串口日志、波形和测试报告",
        "继续解释刚才的结果",
    ] {
        s.prompt = q.into();
        s.start(&service);
        ids.push(s.task.clone());
        let deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < deadline {
            s.poll(&ctx, &service);
            if let Some(req) = s.take_request() {
                assert!(s.authorize(&req, s.context.as_ref().unwrap()));
                calls.push(req.call.method.clone());
                let reply = match req.call.method.as_str() {
                    "log.analyze" => serial.agent_library(
                        &req.call.method,
                        req.call.params.clone(),
                        &ctx,
                        req.cancelled.clone(),
                    ),
                    "report.read" => report.agent_read(
                        &req.call.params,
                        root.path(),
                        &ctx,
                        req.cancelled.clone(),
                    ),
                    _ => panic!("unexpected dispatch {}", req.call.method),
                };
                s.attach(&req.id, reply);
            }
            if let Some(mut r) = server.try_recv().unwrap() {
                let mut body = String::new();
                r.as_reader().read_to_string(&mut body).unwrap();
                assert!(
                    body.contains("E1") && body.contains("E2") && body.contains("preflight_gaps")
                );
                let answer = if responses == 0 {
                    json!({"reply":"","call":{"method":"agent.plan","params":{"steps":[{"id":"skill_serial_log","title":"串口日志分析","state":"done","deliverable":"analysis","evidence_ids":["E1"]},{"id":"skill_test_result","title":"测试结果分析","state":"done","deliverable":"analysis","evidence_ids":["E2"]}]}}})
                } else {
                    json!({"reply":"模拟报告和日志 [E1][E2]。缺波形，需加载同次采集以复核。","call":null})
                };
                responses += 1;
                r.respond(tiny_http::Response::from_string(json!({"model":"mock","choices":[{"message":{"content":answer.to_string()},"finish_reason":"stop"}]}).to_string()).with_header(tiny_http::Header::from_bytes("Content-Type","application/json").unwrap())).unwrap();
            }
            if s.started.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        println!(
            "turn={} host={calls:?} model={responses} gaps={:?} status={} steps={:?}",
            ids.len(),
            s.gaps,
            s.status,
            s.steps
                .iter()
                .map(|e| (&e.id, &e.call.method, &e.status))
                .collect::<Vec<_>>()
        );
        assert!(s.started.is_none() && !s.error, "{}", s.status);
        assert_eq!(s.card(Owner::Engineering).phase, Phase::Partial);
        assert!(s.messages.iter().any(|m| m.text.contains("需加载同次采集")));
    }
    assert_eq!(ids[0], ids[1]);
    assert_eq!(calls, ["log.analyze", "report.read"]);
    assert_eq!(responses, 3);
    assert_eq!(s.gaps, ["waveform"]);
    assert!(s.steps.iter().all(|e| e.data["ok"] == true));
    assert!(s
        .workflow
        .progress()
        .iter()
        .all(|(_, state)| matches!(state, wiparse_core::ai::workflow::State::Done)));
    s
}

#[test]
fn no_tools_is_enforced_without_routing_and_expires_next_turn() {
    for page in ["test_report", "serial"] {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let service = AiService::new(AiConfig {
            enabled: true,
            base_url: format!("http://{}/v1", server.server_addr()),
            model: "mock".into(),
            api_key_env: String::new(),
            ..Default::default()
        });
        let mut s = Session::default();
        let mut c = context();
        c.page = page.into();
        s.set_context(c);
        s.auto_skill_route = false;
        s.read_data = true;
        s.cross_tools = true;
        s.application = true;
        s.prompt = "no tools · 不要读取任何数据".into();
        s.start(&service);
        let mut req = server
            .recv_timeout(Duration::from_secs(4))
            .unwrap()
            .unwrap();
        let mut body = String::new();
        req.as_reader().read_to_string(&mut body).unwrap();
        assert!(!body.contains("verified_evidence"));
        let answer = json!({"reply":"","call":{"method":"report.read","params":{}}});
        assert!(contract::parse(&answer.to_string()).unwrap().call.is_some());
        req.respond(tiny_http::Response::from_string(json!({"model":"mock","choices":[{"message":{"content":answer.to_string()},"finish_reason":"stop"}]}).to_string()).with_header(tiny_http::Header::from_bytes("Content-Type","application/json").unwrap())).unwrap();
        let ctx = Context::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.busy() && Instant::now() < deadline {
            s.poll(&ctx, &service);
            assert!(s.take_request().is_none());
            std::thread::sleep(Duration::from_millis(4));
        }
        assert!(s.status.contains("TOOLS_DISABLED"), "{}", s.status);
        s.selected_skills = vec!["test_result".into()];
        s.prompt = "检查测试报告".into();
        s.start(&service);
        assert_eq!(s.take_request().unwrap().call.method, "report.read");
        s.cancel_task("test");
        s.question = "联合取证\n读取报告".into();
        s.selected_skills.clear();
        for m in [
            "serial.stop",
            "data.present",
            "testing.start",
            "report.create",
            "platform.invoke",
        ] {
            assert!(!s.plan_allows(&Call {
                method: m.into(),
                params: json!({})
            }));
        }
    }
}

#[test]
fn revised_plan_retires_undispatched_read_and_approval() {
    let mut s = Session::default();
    s.set_context(context());
    s.cross_tools = true;
    s.selected_skills = vec!["serial_log".into(), "test_result".into()];
    s.prompt = "分析串口日志和测试报告".into();
    s.start(&AiService::new(AiConfig::default()));
    assert!(s.waiting.is_some() && !s.initial_reads.is_empty());
    s.prompt = "不要读取任何数据".into();
    s.revise_plan();
    assert!(s.take_request().is_none() && s.initial_reads.is_empty() && s.approval.is_none());
}
