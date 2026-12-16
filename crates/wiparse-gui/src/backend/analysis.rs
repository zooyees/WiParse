//! Desktop analysis bridge. Never route internal approval/session calls through this adapter.
use super::{invoke_err as err, ApiBridge, InvokeReply, PendingRequest, UiHost};
use crate::{
    ai::agent::{self, HostReply},
    app::MainTab,
    data_analysis::AgentDataStats,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;
use wiparse_core::engineering_agent;

#[derive(Default)]
pub(super) struct State {
    project: String,
    root: std::path::PathBuf,
    reports: agent::LogJobs,
    stats: Option<(String, Option<AgentDataStats>)>,
}

fn reply(method: &str, mut v: Value) -> InvokeReply {
    if let Some(wait) = v.get("_agent_wait") {
        return super::invoke_ok(
            method,
            json!({"pending":true,"poll":"wave.decode.status","generation":wait["params"]["generation"]}),
        );
    }
    let ok = v["ok"] == true;
    InvokeReply {
        ok,
        cmd: method.into(),
        data: v.get_mut("data").map(Value::take).unwrap_or_default(),
        error: (!ok).then(|| {
            v["error"]
                .as_str()
                .unwrap_or("ANALYSIS.NO_RESULT")
                .to_owned()
        }),
    }
}
pub(super) fn handle(bridge: &ApiBridge, host: &mut UiHost<'_>, req: PendingRequest) {
    let method = req.method;
    let p = req.params;
    let send = req.reply;
    if req.ai_guard.is_some() || !p.is_object() {
        let _ = send.try_send(err(&method, "ANALYSIS.INVALID_DESKTOP_REQUEST"));
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let result = dispatch(bridge, host, &method, &p, cancel.clone());
    match result {
        Err(e) => {
            let _ = send.try_send(err(&method, &e));
        }
        Ok(HostReply {
            receiver: None,
            value,
        }) => {
            let _ = send.try_send(reply(&method, value));
        }
        Ok(HostReply {
            receiver: Some(rx), ..
        }) => {
            let deadline = req.deadline;
            let failed = send.clone();
            let name = method.clone();
            let stop = cancel.clone();
            if std::thread::Builder::new()
                .name("desktop-analysis-result".into())
                .spawn(move || {
                    let result =
                        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                            Ok(value) => reply(&method, value),
                            Err(e) => {
                                cancel.store(true, Ordering::Release);
                                err(&method, &format!("ANALYSIS.INCOMPLETE: {e}"))
                            }
                        };
                    let _ = send.try_send(result);
                })
                .is_err()
            {
                stop.store(true, Ordering::Release);
                let _ = failed.try_send(err(&name, "ANALYSIS.RESULT_WORKER_UNAVAILABLE"));
            }
        }
    }
}

fn dispatch(
    bridge: &ApiBridge,
    host: &mut UiHost<'_>,
    method: &str,
    p: &Value,
    cancel: Arc<AtomicBool>,
) -> Result<HostReply, String> {
    let lang = *host.lang;
    if method == "data.extract" && host.data_analysis.is_loading() {
        return Err("DATA.BUSY".into());
    }
    if let Some(keys) = match method {
        "data.open" => Some(["path"]),
        "data.open.status" => Some(["load_id"]),
        "data.statistics.next" => Some(["cursor"]),
        "wave.decode.status" => Some(["generation"]),
        _ => None,
    } {
        if p.as_object()
            .is_none_or(|o| o.len() != 1 || !o.contains_key(keys[0]))
        {
            return Err("ANALYSIS.INVALID_ARGUMENTS".into());
        }
    }
    if engineering_agent::tool(method).is_some() {
        engineering_agent::validate(&engineering_agent::Call {
            method: method.into(),
            params: p.clone(),
        })?;
    }
    let ctx = bridge
        .egui_ctx
        .lock()
        .map_err(|_| "GUI.UNAVAILABLE")?
        .clone()
        .unwrap_or_default();
    let project = host.test_tool.current_project_id().to_owned();
    let mut state = bridge.analysis.try_lock().map_err(|_| "ANALYSIS.BUSY")?;
    let root = host.test_tool.data_root_path();
    if state.project != project || state.root != root {
        *state = State {
            project: project.clone(),
            root,
            ..Default::default()
        };
    }
    if method.starts_with("report.") {
        host.test_report
            .sync_context(&host.test_tool.data_root_path(), &project);
    }
    if method.starts_with("wave.") {
        host.waveform.agent_tick(lang);
    }
    let success = |data: Value| json!({"ok":true,"data":data});
    let value = match method {
        "serial.inspect" => success(host.serial.agent_inspect(&project)),
        "serial.view" | "serial.search" | "serial.jump" | "serial.plot" | "serial.plot.status" => {
            let data = host
                .serial
                .api_analysis(method, p, host.data_analysis, lang)?;
            if matches!(method, "serial.search" | "serial.jump" | "serial.plot") {
                *host.show_serial = true;
                *host.active = MainTab::Serial;
            }
            success(data)
        }
        "log.files" | "log.analyze" => {
            return Ok(host.serial.agent_library(method, p.clone(), &ctx, cancel))
        }
        "wave.channels" => success(host.waveform.ai_summary()),
        "wave.measure" | "wave.timing" => return Ok(host.waveform.agent_measure(p, &ctx, cancel)),
        "wave.frames" => host.waveform.agent_frames(p),
        "wave.decode" => host.waveform.agent_decode(p, lang),
        "wave.decode.status" => {
            let mut v = host
                .waveform
                .agent_decode_status(p["generation"].as_u64().ok_or("WAVE.GENERATION_REQUIRED")?);
            if v["ok"] == true {
                v["data"]["pending"] = json!(false);
            }
            v
        }
        "data.open" => {
            let v = host.data_analysis.desktop_open(p, lang)?;
            *host.show_data_analysis = true;
            *host.active = MainTab::DataAnalysis;
            success(v)
        }
        "data.open.status" => success(host.data_analysis.desktop_open_status(p, lang)?),
        "data.inspect" => {
            let page = host.data_analysis.ai_field_page(
                p["offset"].as_u64().unwrap_or(0) as usize,
                p["limit"].as_u64().unwrap_or(32) as usize,
            );
            if page["snapshot_available"] == false {
                return Err("DATA.SNAPSHOT_UNAVAILABLE".into());
            }
            if p.get("snapshot_id")
                .is_some_and(|id| *id != page["snapshot_id"])
            {
                return Err("DATA.SNAPSHOT_CHANGED".into());
            }
            success(page)
        }
        "data.extract" => return Ok(host.data_analysis.extract_for_host(p, &ctx, cancel, false)),
        "data.present" => {
            let id = p["query_id"].as_str().ok_or("DATA.INVALID_ID")?;
            let dataset = match host.data_analysis.file_dataset(id) {
                Some(d) => d,
                None => Arc::new(host.serial.agent_dataset(id)?),
            };
            let mut data = host.data_analysis.agent_present(&dataset, id, lang)?;
            wiparse_core::ai::workflow::include_expected_plot_fields(
                &mut data,
                p["expected_fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            *host.show_data_analysis = true;
            *host.active = MainTab::DataAnalysis;
            success(data)
        }
        "data.statistics" | "data.statistics.next" => {
            let begin = method == "data.statistics";
            if begin {
                state.stats = Some((uuid::Uuid::new_v4().to_string(), None));
            }
            let (id, job) = state.stats.as_mut().ok_or("DATA.CURSOR_EXPIRED")?;
            if !begin && p["cursor"].as_str() != Some(id.as_str()) {
                return Err("DATA.CURSOR_EXPIRED".into());
            }
            let mut result = host.data_analysis.agent_statistics(job, begin);
            if result.get("_agent_wait").is_some() {
                success(json!({"pending":true,"cursor":id,"poll":"data.statistics.next"}))
            } else {
                state.stats = None;
                if result["ok"] == true {
                    result["data"]["pending"] = json!(false);
                }
                result
            }
        }
        "report.inspect" => {
            return Ok(host.test_report.agent_index(
                p,
                &host.test_tool.data_root_path(),
                &ctx,
                cancel,
            ))
        }
        "report.read" => {
            return Ok(host.test_report.agent_read(
                p,
                &host.test_tool.data_root_path(),
                &ctx,
                cancel,
            ))
        }
        "report.search" => {
            let (spec, q) = host
                .test_report
                .agent_search_input(p, &host.test_tool.data_root_path())?;
            return Ok(state.reports.analyze(&ctx, q, spec, None, cancel));
        }
        "calc.inspect" => success(host.calculator.ai_summary()),
        "calc.evaluate" => crate::calculator::CalculatorPanel::new().agent_calculate(p),
        "calc.apply" => host.calculator.agent_calculate(p),
        "testing.status" => success(host.test_tool.agent_run_status()),
        "testing.cases" => host.test_tool.agent_cases(p),
        _ => return Err("ANALYSIS.UNKNOWN_METHOD".into()),
    };
    Ok(HostReply::value(value))
}
