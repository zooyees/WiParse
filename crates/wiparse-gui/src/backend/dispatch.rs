//! Stateless invoke handlers (run on API thread) + helper to queue stateful ones.

use super::capabilities::is_stateful;
use super::{ApiBridge, InvokeReply, PendingRequest};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wiparse_core::config::load_config;
use wiparse_core::db::{
    get_session, list_sessions, open_db, session_log_count, session_metric_count,
};
use wiparse_core::metrics::parse_metric_frame;
use wiparse_core::protocol::parse_qi_line;
use wiparse_core::scope::{self, scope_capabilities};
use wiparse_core::serial::list_ports;
use wiparse_core::wave::{
    export_metrics_csv, export_metrics_json, fetch_session_metrics, metrics_to_wave,
    DEFAULT_CHANNELS,
};
use wiparse_core::VERSION;

fn canonical_method(method: &str) -> &str {
    match method {
        "serial.status" => "serial.monitor.status",
        _ => method,
    }
}

fn automation_service(method: &str, params: &Value) -> InvokeReply {
    let root = std::env::var_os("WIPARSE_SERVICE_ROOT")
        .map(PathBuf::from).unwrap_or_else(|| PathBuf::from("automation-data"));
    let token_path = root.join("service-token.json");
    let config = fs::read(&token_path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let Some(config) = config else {
        return err(method, "AUTOMATION.SERVICE_OFFLINE: start WiParse-Service with the same WIPARSE_SERVICE_ROOT");
    };
    let (Some(token), Some(port)) = (config["token"].as_str(), config["port"].as_u64()) else {
        return err(method, "AUTOMATION.INVALID_SERVICE_CONFIG");
    };
    if !(1..=65535).contains(&port) { return err(method, "AUTOMATION.INVALID_SERVICE_PORT"); }
    let service_method = if method == "automation.capabilities" { "system.capabilities" } else { method };
    let response = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
        .timeout(Duration::from_secs(5)).set("Authorization", &format!("Bearer {token}"))
        .set("Content-Type", "application/json")
        .send_string(&json!({"method": service_method, "params": params}).to_string());
    match response {
        Ok(r) => match r.into_string().ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            Some(v) if v["ok"] == true => ok(method, v["data"].clone()),
            Some(v) => err(method, v["error"].as_str().unwrap_or("AUTOMATION.SERVICE_ERROR")),
            None => err(method, "AUTOMATION.INVALID_RESPONSE"),
        },
        Err(_) => err(method, "AUTOMATION.SERVICE_UNAVAILABLE"),
    }
}

pub fn invoke(bridge: &ApiBridge, method: &str, params: Value) -> InvokeReply {
    let method = canonical_method(method);
    if method == "events.page" {
        return match bridge.events.page(&params){Ok(v)=>ok(method,v),Err(e)=>err(method,e)};
    }
    if is_stateful(method) {
        return invoke_stateful(bridge, method, params);
    }
    match method {
        "wave.analyze" | "protocol.decode" | "check.evaluate" | "job.get" | "job.cancel"
        | "device.lease.acquire" | "device.lease.release" | "uart.capture" | "stream.validate"
        | "device.capabilities" | "time.mapping.fit" | "time.mapping.convert"
        | "automation.capabilities" => automation_service(method, &params),
        "system.version" => ok(
            method,
            json!({
                "version": VERSION,
                "name": "wiparse",
                "edition": "rust",
                "api": env!("CARGO_PKG_VERSION"),
            }),
        ),
        "serial.ports" => match list_ports() {
            Ok(ports) => ok(method, serde_json::to_value(ports).unwrap_or(json!([]))),
            Err(e) => err(method, &e.to_string()),
        },
        "parse.line" => {
            let text = params_str(&params, "text").unwrap_or("");
            ok(
                method,
                serde_json::to_value(parse_qi_line(text)).unwrap_or(json!(null)),
            )
        }
        "parse.metrics" => {
            let text = params_str(&params, "text").unwrap_or("");
            match parse_metric_frame(text) {
                Some(m) => ok(method, serde_json::to_value(m).unwrap_or(json!(null))),
                None => err(method, "invalid AA55 frame"),
            }
        }
        "parse.file" => parse_file(method, &params),
        "session.list" => session_list(method, &params),
        "session.show" => session_show(method, &params),
        "wave.session" => wave_session(method, &params),
        "wave.export" => wave_export(method, &params),
        "scope.list" => scope_list(method),
        "scope.shot" => scope_shot(method, &params),
        "scope.wave" => scope_wave(method, &params),
        "convert.radix" => convert_radix(method, &params),
        "convert.expr" => {
            let value=crate::calculator::CalculatorPanel::new().agent_calculate(&json!({"card":"converter","fields":{"tab":"scientific","expression":params["expression"],"angle_mode":params["angle_mode"].as_str().unwrap_or("radians")}}));
            InvokeReply{ok:value["ok"]!=false,cmd:method.into(),data:value["data"].clone(),error:value["error"].as_str().map(str::to_owned)}
        },
        _ => err(method, &format!("unknown method: {method}")),
    }
}

fn invoke_stateful(bridge: &ApiBridge, method: &str, params: Value) -> InvokeReply {
    let budget=Duration::from_secs(if super::capabilities::analysis_method(method){45}else if method.starts_with("ui.test_tool.config.") || method.starts_with("ui.test_tool.project."){65}else{15});
    let (tx, rx) = crossbeam_channel::bounded(1);
    let pending = PendingRequest {
        method: method.to_string(),
        params,
        reply: tx,
        deadline: Instant::now() + budget,
        ai_guard: None,
    };
    if bridge.request_tx.try_send(pending).is_err() {
        return err(method, "GUI API bridge busy or closed");
    }
    bridge.wake_ui();
    match rx.recv_timeout(budget) {
        Ok(reply) => reply,
        Err(_) => err(method, "timeout waiting for GUI (is WiParse running?)"),
    }
}

fn parse_file(method: &str, params: &Value) -> InvokeReply {
    let path = match params_str(params, "path") {
        Some(p) if !p.is_empty() => p,
        _ => return err(method, "missing path"),
    };
    for name in ["limit","offset"] {
        if !params[name].is_null() && !params[name].is_u64(){return err(method,"limit and offset must be nonnegative integers");}
    }
    let limit=params["limit"].as_u64().map(|n|n as usize);
    match wiparse_core::parse_page::file(path,limit,params["offset"].as_u64().unwrap_or(0) as usize) {
        Ok(page)=>ok(method,page),Err(e)=>err(method,&e)
    }
}

#[cfg(test)]
#[test]
fn parse_api_physical_lines(){
    let dir=tempfile::tempdir().unwrap(); let p=dir.path().join("a.txt");
    std::fs::write(&p,b"\n\xff\nASK 01\n").unwrap();
    assert_eq!(parse_file("parse.file",&json!({"path":p,"limit":1})).data["lines_read"],1);
    assert!(parse_file("parse.file",&json!({"path":p,"limit":2})).error.unwrap().contains("line 2"));
}

fn db_conn() -> Result<rusqlite::Connection, String> {
    let cfg = load_config().map_err(|e| e.to_string())?;
    open_db(wiparse_core::db::default_db_path(&cfg.system.db_name)).map_err(|e| e.to_string())
}

fn session_list(method: &str, params: &Value) -> InvokeReply {
    let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
    if limit>10000{return err(method,"SESSION.LIMIT_EXCEEDED");}
    match db_conn().and_then(|c| list_sessions(&c, limit).map_err(|e| e.to_string())) {
        Ok(rows) => ok(method, serde_json::to_value(rows).unwrap_or(json!([]))),
        Err(e) => err(method, &e),
    }
}

fn session_show(method: &str, params: &Value) -> InvokeReply {
    let id = match params.get("id").and_then(|v| v.as_i64()) {
        Some(id) => id,
        None => return err(method, "missing id"),
    };
    match db_conn() {
        Ok(conn) => match get_session(&conn, id) {
            Ok(Some(s)) => {
                let logs = session_log_count(&conn, id).unwrap_or(0);
                let metrics = session_metric_count(&conn, id).unwrap_or(0);
                ok(
                    method,
                    json!({
                        "session": s,
                        "log_count": logs,
                        "metric_count": metrics,
                    }),
                )
            }
            Ok(None) => err(method, "session not found"),
            Err(e) => err(method, &e.to_string()),
        },
        Err(e) => err(method, &e),
    }
}

fn parse_channels(spec: &str) -> Vec<&str> {
    let parts: Vec<&str> = spec
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        DEFAULT_CHANNELS.to_vec()
    } else {
        parts
    }
}

fn require_session(conn: &rusqlite::Connection, session_id: i64) -> Result<(), String> {
    match get_session(conn, session_id) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(format!("session {session_id} not found")),
        Err(e) => Err(e.to_string()),
    }
}

fn wave_session(method: &str, params: &Value) -> InvokeReply {
    let session_id = match params.get("session_id").and_then(|v| v.as_i64()) {
        Some(id) => id,
        None => return err(method, "missing session_id"),
    };
    let channels_owned = params
        .get("channels")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let channels = parse_channels(&channels_owned);
    if channels.len()>32 || channels.iter().any(|c|c.len()>64){return err(method,"WAVE.INVALID_CHANNELS");}
    let paged=params.get("limit").is_some()||params.get("offset").is_some();
    let limit=params["limit"].as_u64().unwrap_or(500);
    let offset=params["offset"].as_u64().unwrap_or(0);
    if !(1..=10000).contains(&limit)||offset>i64::MAX as u64||["offset","limit"].iter().any(|k|params.get(*k).is_some_and(|v|!v.is_u64())){return err(method,"WAVE.INVALID_PAGE");}
    let from = params.get("from").and_then(|v| v.as_f64());
    let to = params.get("to").and_then(|v| v.as_f64());
    match db_conn().and_then(|c| {
        require_session(&c, session_id)?;
        wiparse_core::wave::fetch_metrics_page(&c, session_id, from, to, paged.then_some((limit+1,offset))).map_err(|e| e.to_string())
    }) {
        Ok(mut rows) => {
            let more=paged && rows.len()>limit as usize;
            if more {rows.pop();}
            let mut wave = metrics_to_wave(&rows, &channels);
            if paged {
                wave["offset"]=json!(offset);
                wave["next_offset"]=json!(more.then_some(offset+limit));
                wave["complete"]=json!(!more && offset==0);
            }
            ok(method, wave)
        }
        Err(e) => err(method, &e),
    }
}

fn wave_export(method: &str, params: &Value) -> InvokeReply {
    let session_id = match params.get("session_id").and_then(|v| v.as_i64()) {
        Some(id) => id,
        None => return err(method, "missing session_id"),
    };
    let out = match params_str(params, "out") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => return err(method, "missing out"),
    };
    let format = params
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("csv");
    let from = params.get("from").and_then(|v| v.as_f64());
    let to = params.get("to").and_then(|v| v.as_f64());
    match db_conn().and_then(|c| {
        require_session(&c, session_id)?;
        fetch_session_metrics(&c, session_id, from, to).map_err(|e| e.to_string())
    }) {
        Ok(rows) => {
            let result = if format.eq_ignore_ascii_case("json") {
                export_metrics_json(&out, &rows)
            } else {
                export_metrics_csv(&out, &rows)
            };
            match result {
                Ok(n) => ok(
                    method,
                    json!({ "path": out.display().to_string(), "count": n, "format": format }),
                ),
                Err(e) => err(method, &e.to_string()),
            }
        }
        Err(e) => err(method, &e),
    }
}

fn scope_list(method: &str) -> InvokeReply {
    match scope::list_scopes() {
        Ok(scopes) => ok(
            method,
            json!({
                "scopes": scopes,
                "capabilities": scope_capabilities(),
            }),
        ),
        Err(e) => err(method, &e.to_string()),
    }
}

fn scope_shot(method: &str, params: &Value) -> InvokeReply {
    let index = params.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let out = params_str(params, "out").map(PathBuf::from);
    match scope::capture_shot(index, out.as_deref()) {
        Ok(data) => ok(method, data),
        Err(e) => err(method, &e.to_string()),
    }
}

fn scope_wave(method: &str, params: &Value) -> InvokeReply {
    let index = params.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let channel = params
        .get("channel")
        .and_then(|v| v.as_str())
        .unwrap_or("CH1");
    let points = params
        .get("points")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    match scope::read_waveform_json(index, channel, points) {
        Ok(data) => ok(method, data),
        Err(e) => err(method, &e.to_string()),
    }
}

fn convert_radix(method: &str, params: &Value) -> InvokeReply {
    let input = params_str(params, "input").unwrap_or("");
    let source = params
        .get("source_base")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as u32;
    let target = params
        .get("target_base")
        .and_then(|v| v.as_u64())
        .unwrap_or(16) as u32;
    match parse_i128_radix(input, source).and_then(|v| format_i128_radix(v, target)) {
        Ok(s) => ok(
            method,
            json!({ "value": s, "source_base": source, "target_base": target }),
        ),
        Err(e) => err(method, &e),
    }
}

fn parse_i128_radix(input: &str, base: u32) -> Result<i128, String> {
    if !(2..=36).contains(&base) {
        return Err("base must be 2..36".into());
    }
    let compact: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect();
    let (neg, rest) = if let Some(r) = compact.strip_prefix('-') {
        (true, r)
    } else {
        (false, compact.as_str())
    };
    let digits = match base {
        16 => rest
            .strip_prefix("0x")
            .or_else(|| rest.strip_prefix("0X"))
            .unwrap_or(rest),
        2 => rest
            .strip_prefix("0b")
            .or_else(|| rest.strip_prefix("0B"))
            .unwrap_or(rest),
        8 => rest
            .strip_prefix("0o")
            .or_else(|| rest.strip_prefix("0O"))
            .unwrap_or(rest),
        _ => rest,
    };
    let mag = u128::from_str_radix(digits, base).map_err(|e| e.to_string())?;
    if neg {
        if mag == 1_u128 << 127 {
            Ok(i128::MIN)
        } else if mag <= i128::MAX as u128 {
            Ok(-(mag as i128))
        } else {
            Err("i128 overflow".into())
        }
    } else if mag <= i128::MAX as u128 {
        Ok(mag as i128)
    } else {
        Err("i128 overflow".into())
    }
}

fn format_i128_radix(value: i128, base: u32) -> Result<String, String> {
    if !(2..=36).contains(&base) {
        return Err("base must be 2..36".into());
    }
    if value == 0 {
        return Ok("0".into());
    }
    const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let neg = value < 0;
    let mut mag = value.unsigned_abs();
    let mut out = Vec::new();
    while mag > 0 {
        out.push(DIGITS[(mag % base as u128) as usize] as char);
        mag /= base as u128;
    }
    if neg {
        out.push('-');
    }
    out.reverse();
    Ok(out.into_iter().collect())
}

fn params_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(|v| v.as_str())
}

pub fn ok(cmd: &str, data: Value) -> InvokeReply {
    InvokeReply {
        ok: true,
        cmd: cmd.into(),
        data,
        error: None,
    }
}

pub fn err(cmd: &str, message: &str) -> InvokeReply {
    InvokeReply {
        ok: false,
        cmd: cmd.into(),
        data: json!({}),
        error: Some(message.into()),
    }
}
