//! Forward commands to WiParse GUI embedded API (C+E attach mode).

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::time::Duration;

pub fn default_url() -> String {
    std::env::var("WIPARSE_URL").unwrap_or_else(|_| "http://127.0.0.1:7878".into())
}

pub fn health(url: &str) -> Result<Value, String> {
    get_json(&format!("{}/v1/health", url.trim_end_matches('/')))
}

pub fn capabilities(url: &str) -> Result<Value, String> {
    get_json(&format!("{}/v1/capabilities", url.trim_end_matches('/')))
}

pub fn invoke(url: &str, method: &str, params: Value) -> Result<Value, String> {
    let body = json!({ "method": method, "params": params });
    post_json(&format!("{}/v1/invoke", url.trim_end_matches('/')), &body)
}

/// GUI already wraps `{ ok, cmd, ts, data|error }`. Return `data` or the error message.
pub fn data_or_error(envelope: Value) -> Result<Value, String> {
    if envelope.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(envelope.get("data").cloned().unwrap_or(json!({})))
    } else {
        Err(envelope
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("invoke failed")
            .to_string())
    }
}

pub fn invoke_data(url: &str, method: &str, params: Value) -> Result<Value, String> {
    data_or_error(invoke(url, method, params)?)
}

fn get_json(url: &str) -> Result<Value, String> {
    call_json(url, "GET", None)
}

fn post_json(url: &str, body: &Value) -> Result<Value, String> {
    call_json(url, "POST", Some(body))
}

fn call_json(url: &str, method: &str, body: Option<&Value>) -> Result<Value, String> {
    let result = if method == "POST" {
        let Some(body) = body else {
            return Err("POST missing JSON body".into());
        };
        ureq::post(url)
            .timeout(Duration::from_secs(90))
            .set("Content-Type", "application/json")
            .send_json(body)
    } else {
        ureq::get(url).timeout(Duration::from_secs(30)).call()
    };
    match result {
        Ok(resp) => read_json(resp),
        // Business errors are HTTP 400 with the same JSON envelope. Do not treat that as "GUI down".
        Err(ureq::Error::Status(_, resp)) => read_json(resp),
        Err(ureq::Error::Transport(t)) => Err(format!(
            "API connect failed ({url}): {t}. Is WiParse.exe running?"
        )),
    }
}

fn read_json(resp: ureq::Response) -> Result<Value, String> {
    let mut text = Vec::new();
    resp.into_reader().take(wiparse_core::platform_api::RESULT_MAX_BYTES as u64+1)
        .read_to_end(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len()>wiparse_core::platform_api::RESULT_MAX_BYTES{return Err(format!("API response >16 MiB. {}",wiparse_core::platform_api::RESULT_GUIDE))}
    serde_json::from_slice(&text).map_err(|e| format!("invalid API JSON: {e}"))
}

pub fn stream_events(url: &str, since_seq: u64) -> Result<(), String> {
    let url = format!(
        "{}/v1/events?since_seq={since_seq}",
        url.trim_end_matches('/')
    );
    let resp = ureq::get(&url)
        .timeout(Duration::from_secs(24 * 3600))
        .call()
        .map_err(|e| format!("events connect failed: {e}"))?;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 4096];
    let mut pending=Vec::new();
    loop {
        let n=reader.read(&mut buf).map_err(|e|e.to_string())?;
        if n==0{if !pending.is_empty(){return Err("incomplete event".into())} break}
        for part in buf[..n].split_inclusive(|&b|b==b'\n'){
            if pending.len()+part.len()>16*1024*1024{return Err("event exceeds 16 MiB".into())}
            pending.extend_from_slice(part);
            if pending.last()==Some(&b'\n'){
                let line=std::str::from_utf8(&pending).map_err(|e|e.to_string())?.trim_end_matches(['\r','\n']);
                if !line.is_empty(){println!("{line}");io_flush().map_err(|e|e.to_string())?;}
                pending.clear();
            }
        }
    }
    Ok(())
}

fn io_flush() -> std::io::Result<()> {
    std::io::stdout().flush()
}
