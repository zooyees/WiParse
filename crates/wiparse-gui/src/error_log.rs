//! Persistent diagnostics for release GUI (no console window).
//!
//! - `logs/wiparse.log` — tracing (info+)
//! - `logs/crash.log` — panics and fatal eframe errors

use chrono::Local;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::writer::MakeWriterExt;
use tracing_subscriber::EnvFilter;
use wiparse_core::paths::project_path;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

pub fn log_dir() -> PathBuf {
    project_path("logs")
}

pub fn app_log_path() -> PathBuf {
    log_dir().join("wiparse.log")
}

pub fn crash_log_path() -> PathBuf {
    log_dir().join("crash.log")
}

/// Create `logs/`, install panic hook, and route tracing to file (+ stderr when present).
pub fn init() {
    let dir = log_dir();
    let _ = fs::create_dir_all(&dir);

    let app_log = app_log_path();
    // Sample once, before any rotation, initialization or messages from this launch.
    let _ = PREVIOUS.set(previous_start(&app_log));
    rotate_if_huge(&app_log);
    let crash_log = crash_log_path();
    rotate_if_huge(&crash_log);

    install_panic_hook(crash_log.clone());

    let file = match OpenOptions::new()
        .create(true)
        .append(true)
        .open(&app_log)
    {
        Ok(f) => f,
        Err(err) => {
            // Fall back to stderr-only if the log file cannot be opened.
            let _ = writeln!(
                io::stderr(),
                "WiParse: failed to open {}: {err}",
                app_log.display()
            );
            tracing_subscriber::fmt()
                .with_env_filter(env_filter())
                .init();
            return;
        }
    };

    let file_writer = SharedWriter(Arc::new(Mutex::new(file)));
    let writer = std::io::stderr.and(file_writer);
    tracing_subscriber::fmt()
        .with_env_filter(env_filter())
        .with_writer(writer)
        .with_ansi(false)
        .init();

    tracing::info!(
        "logging initialized; app_log={} crash_log={}",
        app_log.display(),
        crash_log.display()
    );
}

pub fn append_crash(message: &str) {
    let path = crash_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z");
    let _ = writeln!(file, "----- {ts} -----");
    let _ = writeln!(file, "{message}");
    let _ = writeln!(file);
    let _ = file.flush();
}

fn env_filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
}

fn install_panic_hook(crash_log: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".into());
        let payload = panic_payload(info);
        let header = format!("PANIC at {location}\n{payload}");
        // Persist the small, useful part first. Capturing/formatting a backtrace
        // allocates memory and may itself fail when the panic is resource-related.
        append_crash_to(&crash_log, &header);
        let backtrace = std::backtrace::Backtrace::force_capture();
        let backtrace_text = format!("Backtrace:\n{backtrace}");
        append_crash_to(&crash_log, &backtrace_text);
        let _ = writeln!(io::stderr(), "WiParse panic written to {}", crash_log.display());
        let _ = writeln!(io::stderr(), "{header}\n{backtrace_text}");
        previous(info);
    }));
}

fn append_crash_to(path: &Path, message: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z");
    let _ = writeln!(file, "----- {ts} -----");
    let _ = writeln!(file, "{message}");
    let _ = writeln!(file);
    let _ = file.flush();
}

fn panic_payload(info: &std::panic::PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "Box<dyn Any>".into()
    }
}

fn rotate_if_huge(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    let bak = path.with_extension("log.1");
    let _ = fs::remove_file(&bak);
    let _ = fs::rename(path, bak);
}

#[derive(Clone)]
struct SharedWriter(Arc<Mutex<File>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?
            .write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?
            .flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedWriter {
    type Writer = SharedWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

static PREVIOUS: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

pub fn previous_summary() -> &'static str {
    PREVIOUS.get().copied().unwrap_or("No startup record / 无上次启动记录")
}

// Return only constant categories. Never forward messages, paths, exception
// payloads, backtraces or user-supplied log content to the clipboard.
fn previous_start(path: &Path) -> &'static str {
    use std::io::{Read, Seek, SeekFrom};
    const BUDGET: u64 = 64 * 1024;
    const NONE: &str = "No startup record / 无上次启动记录";
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return NONE,
        Err(_) => return "Startup log unavailable / 启动日志不可用",
    };
    let Ok(meta) = file.metadata() else {return "Startup log unavailable / 启动日志不可用"};
    if !meta.is_file() { return NONE; }
    let start = meta.len().saturating_sub(BUDGET);
    let mut tail = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.take(BUDGET).read_to_end(&mut tail).is_err(){
        return "Startup log unreadable / 启动日志读取失败";
    }
    let raw=String::from_utf8_lossy(&tail);
    let Some((_,session))=raw.rsplit_once("logging initialized; app_log=") else{
        return if start==0 {NONE} else {"No startup marker in last 64 KiB / 尾部无启动记录"};
    };
    let mut config=false;
    let mut api=false;
    let mut other=false;
    for line in session.lines().skip(1).take(128){
        if line.contains("WiParse startup ready"){break;}
        if !line.contains("ERROR") {continue;}
        if line.contains("Configuration load failed"){config=true;}
        else if line.contains("Failed to start WiParse API"){api=true;}
        else if line.contains("eframe fatal error"){return "Window initialization failed / 窗口初始化失败";}
        else {other=true;}
    }
    match (config,api,other){
        (true,true,_)=>"Configuration and API startup failed / 配置读取及接口启动失败",
        (true,_,_)=>"Configuration load failed / 配置读取失败",
        (_,true,_)=>"API startup failed / 接口启动失败",
        (_,_,true)=>"Error during launch window (redacted) / 启动时段有错误（已脱敏）",
        _=>"No startup error recorded / 无启动错误记录",
    }
}

#[test]
fn followup_startup(){
    let d=tempfile::tempdir().unwrap();
    let p=d.path().join("log");
    assert!(previous_start(&p).contains("No startup record"));
    let log="logging initialized; app_log=C:/private\nERROR Configuration load failed; token=secret\n";
    fs::write(&p,format!("{log}logging initialized; app_log=secret\nERROR Failed to start WiParse API: key=password\nINFO WiParse startup ready\nERROR eframe fatal error")).unwrap();
    let msg=previous_start(&p);
    assert!(msg.starts_with("API startup") && !msg.contains("secret") && !msg.contains("password"));
    fs::write(&p,format!("{log}{}","x".repeat(65537))).unwrap();
    assert!(previous_start(&p).contains("64 KiB"));
    fs::write(&p,format!("{log}ERROR Failed to start WiParse API: user\n")).unwrap();
    assert!(previous_start(&p).starts_with("Configuration and API"));
    fs::write(&p,format!("{log}logging initialized; app_log=secret\nINFO WiParse startup ready\nERROR unrelated")).unwrap();
    assert!(previous_start(&p).starts_with("No startup error"));
}
