//! Embedded localhost API for Agent / CLI attach (C+E architecture).
//!
//! Endpoints:
//! - `GET  /v1/health`
//! - `GET  /v1/capabilities`
//! - `POST /v1/invoke`   `{ "method": "...", "params": { ... } }`
//! - `GET  /v1/events`   NDJSON event stream

#[cfg(windows)]
mod auto_mcp;
mod capabilities;
mod analysis;
#[cfg(test)] mod mcp_checks;
pub(crate) mod dispatch;
mod events;
pub(crate) mod stateful;
mod ui;

pub use capabilities::capabilities_json;
pub use dispatch::{err as invoke_err, ok as invoke_ok};
pub use events::EventBus;
pub use stateful::drain_api_requests;
pub use ui::UiHost;

use chrono::Local;
use crossbeam_channel::{bounded, Receiver, Sender};
use serde_json::{json, Value};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

pub const DEFAULT_BIND: &str = "127.0.0.1:7878";

#[derive(Debug, Clone)]
pub struct BackendStatus {
    pub listening: String,
    pub monitoring: bool,
    pub port: Option<String>,
    pub baud: Option<u32>,
    pub instrument_devices: usize,
}

impl Default for BackendStatus {
    fn default() -> Self {
        Self {
            listening: DEFAULT_BIND.into(),
            monitoring: false,
            port: None,
            baud: None,
            instrument_devices: 0,
        }
    }
}

#[derive(Debug)]
pub struct PendingRequest {
    pub method: String,
    pub params: Value,
    pub reply: Sender<InvokeReply>,
    pub deadline: Instant,
    pub ai_guard: Option<AiGuard>,
}

/// Internal AI calls are fenced again when the GUI consumes them.
#[derive(Debug, Clone)]
pub struct AiGuard {
    pub task_id: Option<String>,
    pub skill_ids: Vec<String>,
    pub binding: String,
    pub project: String,
    pub controls: bool,
    pub cancelled: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub struct InvokeReply {
    pub ok: bool,
    pub cmd: String,
    pub data: Value,
    pub error: Option<String>,
}

/// Shared handle between HTTP thread and GUI app.
#[derive(Clone)]
pub struct ApiBridge {
    pub status: Arc<Mutex<BackendStatus>>,
    pub events: EventBus,
    pub requests: Receiver<PendingRequest>,
    pub(crate) request_tx: Sender<PendingRequest>,
    pub serial_write: Arc<Mutex<Option<Sender<Vec<u8>>>>>,
    pub running: Arc<AtomicBool>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    active_invokes: Arc<AtomicUsize>,
    analysis: Arc<Mutex<analysis::State>>,
}

impl ApiBridge {
    pub fn new() -> Self {
        // Keep overload visible to callers instead of allowing an unbounded
        // queue to consume memory while the GUI is busy.
        let (request_tx, requests) = bounded(256);
        Self {
            status: Arc::new(Mutex::new(BackendStatus::default())),
            events: EventBus::new(),
            requests,
            request_tx,
            serial_write: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(true)),
            egui_ctx: Arc::new(Mutex::new(None)),
            active_invokes: Arc::new(AtomicUsize::new(0)),
            analysis: Default::default(),
        }
    }

    pub fn try_recv(&self) -> Option<PendingRequest> {
        self.requests.try_recv().ok()
    }

    /// Called from the UI thread so Agent/CLI can wake a sleeping event loop.
    pub fn attach_egui_ctx(&self, ctx: &egui::Context) {
        let mut slot = self.egui_ctx.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(ctx.clone());
        }
    }

    pub fn wake_ui(&self) {
        if let Ok(slot) = self.egui_ctx.lock() {
            if let Some(ctx) = slot.as_ref() {
                ctx.request_repaint();
            }
        }
    }

    pub fn set_monitoring(&self, monitoring: bool, port: Option<String>, baud: Option<u32>) {
        if let Ok(mut s) = self.status.lock() {
            s.monitoring = monitoring;
            // Keep last selected port/baud when stopping so health matches brief.
            if port.is_some() {
                s.port = port;
            }
            if baud.is_some() {
                s.baud = baud;
            }
        }
    }

    pub fn set_instrument_count(&self, n: usize) {
        if let Ok(mut s) = self.status.lock() {
            s.instrument_devices = n;
        }
    }

    pub fn publish_serial_line(&self, line: &str) {
        self.events.publish(
            "serial.line",
            json!({ "line": line }),
            Some("live".into()),
        );
    }

    pub fn publish_serial_status(&self, status: &str) {
        self.events
            .publish("serial.status", json!({ "status": status }), None);
    }
}

pub fn start(bridge: ApiBridge) -> Result<(), String> {
    let bind = std::env::var("WIPARSE_API_BIND").unwrap_or_else(|_| DEFAULT_BIND.into());
    if let Ok(mut s) = bridge.status.lock() {
        s.listening = bind.clone();
    }
    let server = Server::http(&bind).map_err(|e| format!("API bind {bind}: {e}"))?;
    tracing::info!("WiParse API listening on http://{bind}");
    let bridge_c = bridge.clone();
    thread::Builder::new()
        .name("wiparse-api".into())
        .spawn(move || serve_loop(server, bridge_c))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn serve_loop(server: Server, bridge: ApiBridge) {
    #[cfg(windows)]
    let _host = auto_mcp::start(&server);
    while bridge.running.load(Ordering::SeqCst) {
        let request = match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(_) => break,
        };
        if let Err(e) = handle_request(request, &bridge) {
            tracing::warn!("API request error: {e}");
        }
    }
}

fn handle_request(request: Request, bridge: &ApiBridge) -> Result<(), String> {
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or(&url);
    let method = request.method().clone();

    match (method, path) {
        (Method::Get, "/v1/health") => {
            let status = bridge.status.lock().map_err(|e| e.to_string())?.clone();
            respond_json(
                request,
                200,
                &envelope_ok(
                    "health",
                    json!({
                        "version": env!("CARGO_PKG_VERSION"),
                        "listening": status.listening,
                        "monitoring": status.monitoring,
                        "port": status.port,
                        "baud": status.baud,
                        "instrument_devices": status.instrument_devices,
                    }),
                ),
            )
        }
        (Method::Get, "/v1/capabilities") => {
            respond_json(request, 200, &envelope_ok("capabilities", capabilities_json()))
        }
        (Method::Post, "/v1/invoke") => {
            if bridge.active_invokes.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < 32).then_some(n + 1)).is_err() {
                return respond_json(request, 503, &envelope_err("invoke", "too many concurrent requests"));
            }
            let bridge = bridge.clone();
            let active = bridge.active_invokes.clone();
            let active_thread = active.clone();
            let spawn = thread::Builder::new()
                .name("wiparse-api-invoke".into())
                .spawn(move || {
                    if let Err(e) = handle_invoke(request, &bridge) {
                        tracing::warn!("API invoke error: {e}");
                    }
                    active_thread.fetch_sub(1, Ordering::SeqCst);
                });
            if let Err(e) = spawn {
                active.fetch_sub(1, Ordering::SeqCst);
                return Err(e.to_string());
            }
            Ok(())
        }
        (Method::Get, "/v1/events") => {
            let bridge = bridge.clone();
            thread::Builder::new()
                .name("wiparse-api-events".into())
                .spawn(move || {
                    if let Err(e) = serve_events(request, &bridge) {
                        tracing::warn!("API events error: {e}");
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        (Method::Options, _) => {
            let mut response = Response::empty(204);
            if let Ok(h) = Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]) {
                response = response.with_header(h);
            }
            if let Ok(h) = Header::from_bytes(
                &b"Access-Control-Allow-Methods"[..],
                &b"GET, POST, OPTIONS"[..],
            ) {
                response = response.with_header(h);
            }
            if let Ok(h) =
                Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"Content-Type"[..])
            {
                response = response.with_header(h);
            }
            request.respond(response).map_err(|e| e.to_string())
        }
        _ => {
            respond_json(
                request,
                404,
                &envelope_err("http", &format!("not found: {path}")),
            )
        }
    }
}

fn handle_invoke(mut request: Request, bridge: &ApiBridge) -> Result<(), String> {
    let body = match read_body(&mut request) {
        Ok(b) => b,
        Err(e) => {
            return respond_json(request, 400, &envelope_err("invoke", &e));
        }
    };
    let parsed: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond_json(
                request,
                400,
                &envelope_err("invoke", &format!("invalid JSON: {e}")),
            );
        }
    };
    let method_name = match parsed.get("method").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => {
            return respond_json(request, 400, &envelope_err("invoke", "missing method"));
        }
    };
    let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));
    if let Some(error)=result_option_error(&method_name,&parsed,&params){
        return respond_json(request,400,&error);
    }
    // Desktop engineering access is for trusted, direct API clients. Do not
    // enable browser pages to use the legacy wildcard CORS path for it.
    if (capabilities::analysis_method(&method_name)||method_name=="events.page")
        && request.headers().iter().any(|h|h.field.equiv("Origin")||h.field.equiv("Sec-Fetch-Site")){
        return respond_json(request,403,&envelope_err(&method_name,"DESKTOP.DIRECT_CLIENT_REQUIRED"));
    }
    let reply = dispatch::invoke(bridge, &method_name, params);
    let code = if reply.ok { 200 } else { 400 };
    let payload = if reply.ok {
        envelope_ok(&reply.cmd, reply.data)
    } else {
        let mut error=envelope_err(&reply.cmd, reply.error.as_deref().unwrap_or("error"));
        if reply.cmd.starts_with("ui.test_tool.config.")||matches!(reply.cmd.as_str(),"ui.test_tool.matrix.get"|"ui.test_tool.preflight.state"){
            error["error"]["code"]=json!(reply.error.as_deref().unwrap_or("CONFIG.OPERATION_FAILED"));
            if reply.data.is_object(){error["error"]["details"]=reply.data;}
        } else if capabilities::analysis_method(&reply.cmd) && !reply.data.is_null() {
            error["error"]["details"]=reply.data;
        }
        error
    };
    respond_json(request, code, &payload)
}

fn serve_events(request: Request, bridge: &ApiBridge) -> Result<(), String> {
    let since = request
        .url()
        .split('?')
        .nth(1)
        .unwrap_or("")
        .split('&')
        .find_map(|pair| {
            let mut it = pair.splitn(2, '=');
            match (it.next(), it.next()) {
                (Some("since_seq"), Some(v)) => v.parse::<u64>().ok(),
                _ => None,
            }
        })
        .unwrap_or(0);

    let rx = bridge.events.subscribe(since).map_err(str::to_string)?;
    let mut writer = request.into_writer();
    write!(
        writer,
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-cache\r\nConnection: close\r\nAccess-Control-Allow-Origin: *\r\n\r\n"
    )
    .map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;

    while bridge.running.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(line) => {
                if writeln!(writer, "{line}").is_err() {
                    break;
                }
                if writer.flush().is_err() {
                    break;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                // keepalive comment line (invalid JSON ignored by clients that skip non-objects)
                if writeln!(writer, "{}", json!({"type":"ping","ts": now_iso()})).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            Err(_) => break,
        }
    }
    Ok(())
}

fn read_body(request: &mut Request) -> Result<String, String> {
    let len = request.body_length().unwrap_or(0);
    if len > 4 * 1024 * 1024 { return Err("REQUEST.TOO_LARGE: limit 4 MiB".into()); }
    let mut buf = vec![0u8; len];
    let mut read = 0;
    while read < buf.len() {
        match request.as_reader().read(&mut buf[read..]) {
            Ok(0) => return Err("REQUEST.INCOMPLETE".into()),
            Ok(n) => read += n,
            Err(e) => return Err(e.to_string()),
        }
    }
    buf.truncate(read);
    String::from_utf8(buf).map_err(|e| e.to_string())
}

fn respond_json(request: Request, code: u16, value: &Value) -> Result<(), String> {
    let (code,body)=bounded_response(code,value)?;
    let mut response = Response::from_data(body).with_status_code(StatusCode(code));
    if let Ok(h) =
        Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..])
    {
        response = response.with_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]) {
        response = response.with_header(h);
    }
    if let Ok(h) =
        Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"GET, POST, OPTIONS"[..])
    {
        response = response.with_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"Content-Type"[..])
    {
        response = response.with_header(h);
    }
    request.respond(response).map_err(|e| e.to_string())
}

pub fn envelope_ok(cmd: &str, data: Value) -> Value {
    json!({
        "ok": true,
        "cmd": cmd,
        "ts": now_iso(),
        "data": data,
    })
}

pub fn envelope_err(cmd: &str, message: &str) -> Value {
    json!({
        "ok": false,
        "cmd": cmd,
        "ts": now_iso(),
        "error": { "code": "ERROR", "message": message },
    })
}

fn now_iso() -> String {
    Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}


fn result_option_error(method:&str,request:&Value,params:&Value)->Option<Value>{
    if [request,params].into_iter().any(|v|v.get("result_file").is_some()){
        let mut error=envelope_err(method,wiparse_core::platform_api::RESULT_GUIDE);
        error["error"]["code"]=json!("RESULT.LOCAL_ONLY");
        error["error"]["executed"]=json!(false);
        return Some(error)
    }
    None
}

fn bounded_response(code:u16,value:&Value)->Result<(u16,Vec<u8>),String>{
    use wiparse_core::platform_api::{RESULT_MAX_BYTES,RESULT_GUIDE};
    struct Body(Vec<u8>,bool);
    impl Write for Body{
        fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{
            if bytes.len()>RESULT_MAX_BYTES-self.0.len(){
                self.1=true;
                return Err(std::io::Error::other("response capacity"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self)->std::io::Result<()>{Ok(())}
    }
    let mut body=Body(Vec::new(),false);
    match serde_json::to_writer(&mut body,value){
        Ok(())=>Ok((code,body.0)),
        Err(_) if body.1=>{
            let mut err=envelope_err("response",&format!("Response exceeds 16 MiB. {RESULT_GUIDE}"));
            err["error"]["code"]=json!("RESULT.TOO_LARGE");
            err["error"]["operation_ok"]=json!(value["ok"].as_bool());
            Ok((413,err.to_string().into_bytes()))
        }
        Err(e)=>Err(e.to_string()),
    }
}
#[test]
fn followup_http(){
    let req=json!({"result_file":"no.json"});
    for (a,b) in [(&req,&Value::Null),(&Value::Null,&req)] {
        let e=result_option_error("probe",a,b).unwrap();
        assert_eq!(e["error"]["executed"],false);
    }
    assert!(result_option_error("parse.file",&Value::Null,&json!({"offset":2})).is_none());
    let v=json!({"ok":true,"data":{"next_offset":34}});
    assert_eq!(bounded_response(200,&v).unwrap(),(200,v.to_string().into_bytes()));
    let big=json!({"ok":true,"data":"x".repeat(16*1024*1024)});
    let (code,out)=bounded_response(200,&big).unwrap();
    assert_eq!(code,413);
    let err:Value=serde_json::from_slice(&out).unwrap();
    assert_eq!(err["error"]["operation_ok"],true);
    assert!(err["error"]["message"].as_str().unwrap().contains("next_offset"));
}

#[test]
fn followup_http_loopback(){
    use std::net::TcpStream;
    use std::io::Read;
    let server=Server::http("127.0.0.1:0").unwrap();
    let addr=server.server_addr().to_ip().unwrap();
    let worker=std::thread::spawn(move||{
        let bridge=ApiBridge::new();
        for _ in 0..2{
            let req=server.recv_timeout(Duration::from_secs(4)).unwrap().unwrap();
            handle_invoke(req,&bridge).unwrap();
        }
        assert!(bridge.try_recv().is_none());
    });
    let dir=tempfile::tempdir().unwrap();
    let target=dir.path().join("absent.json");
    let input=dir.path().join("log.txt");
    std::fs::write(&input,"ASK 01 02 03\nASK 04 05 06\n").unwrap();
    for reject in [true,false]{
        let mut body=json!({"method":"parse.file","params":{"path":input,"limit":1}});
        if reject {body["params"]["result_file"]=json!(target);}
        let text=body.to_string();
        let mut conn=TcpStream::connect(addr).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        write!(conn,"POST /v1/invoke HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",text.len(),text).unwrap();
        let mut response=String::new();
        conn.read_to_string(&mut response).unwrap();
        let data:Value=serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        if reject{assert_eq!(data["error"]["code"],"RESULT.LOCAL_ONLY");assert_eq!(data["error"]["executed"],false);}
        else{assert_eq!(data["data"]["next_offset"],1);}
        assert!(!target.exists());
    }
    worker.join().unwrap();
}
