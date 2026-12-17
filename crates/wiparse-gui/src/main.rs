//! WiParse GUI - Python MonitorWindow layout parity.

// Hide the console window when launching dist\WiParse.exe on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod ai;
mod backend;
mod calculator;
mod converter;
mod error_log;
mod fonts;
mod instrument_control;
mod log_tab;
mod log_view;
mod serial_tool;
mod sidebar_file_tree;
mod plot;
mod theme;
mod update;
mod data_analysis;
mod data_extract_cache;
mod market_jobs;
mod test_report;
mod test_tool;
mod waveform_analysis;
#[cfg(test)]
mod waveform_protocol_html;
mod windows_icon;
#[cfg(test)]
mod ui_audit;

use app::WiParseApp;
use std::sync::Arc;
use wiparse_core::config::load_config;
use wiparse_core::paths::project_path;

/// Embedded at compile time so window/taskbar icons work from dist without sidecar files.
const EMBEDDED_ICO: &[u8] = include_bytes!("../../../Icon/WiParse.ico");

fn icon_from_bytes(bytes: &[u8]) -> Option<egui::IconData> {
    let img = image::load_from_memory(bytes).ok()?;
    Some(to_icon_data(pick_icon_size(img)))
}

fn pick_icon_size(img: image::DynamicImage) -> image::DynamicImage {
    // 32x32 is crisp for title bar + taskbar.
    const TARGET: u32 = 32;
    if img.width() == TARGET && img.height() == TARGET {
        return img;
    }
    img.resize_exact(TARGET, TARGET, image::imageops::FilterType::Lanczos3)
}

fn to_icon_data(img: image::DynamicImage) -> egui::IconData {
    let rgba = img.to_rgba8();
    let (width, height) = (img.width(), img.height());
    egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    }
}

fn load_window_icon() -> Option<egui::IconData> {
    if let Some(icon) = icon_from_bytes(EMBEDDED_ICO) {
        return Some(icon);
    }

    let mut candidates = vec![
        project_path("packaging/WiParse.ico"),
        project_path("Icon/WiParse.ico"),
        std::path::PathBuf::from("packaging/WiParse.ico"),
        std::path::PathBuf::from("Icon/WiParse.ico"),
        std::path::PathBuf::from("WiParse.ico"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("WiParse.ico"));
            candidates.push(dir.join("Icon").join("WiParse.ico"));
            candidates.push(dir.join("packaging").join("WiParse.ico"));
        }
    }

    for path in candidates {
        if !path.is_file() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some(icon) = icon_from_bytes(&bytes) {
                tracing::info!("Loaded window icon from {}", path.display());
                return Some(icon);
            }
        }
    }
    tracing::warn!("Failed to load WiParse.ico for window/taskbar icon");
    None
}

fn build_summary() -> String {
    format!("WiParse {} · {} · {}-{} · directory-depth=lazy · reviewed-monitor={}",
        env!("CARGO_PKG_VERSION"), env!("WIPARSE_BUILD_ID"), std::env::consts::OS,
        std::env::consts::ARCH, option_env!("WIPARSE_REVIEWED_MONITOR_VERIFIED") == Some("1"))
}

fn main() -> eframe::Result<()> {
    // Release tooling uses redirected stdout. Do not initialise user state, devices or HTTP.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--print-api-contract")) {
        let output = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "build_id": env!("WIPARSE_BUILD_ID"),
            "capabilities": backend::capabilities_json(),
        });
        if serde_json::to_writer(std::io::stdout().lock(), &output).is_err() {
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(windows)]
    instrument_control::wave_dialog::handle_helper_invocation();
    error_log::init();
    tracing::info!("{}", build_summary());
    windows_icon::set_process_app_id();

    let (cfg, config_warning) = match load_config() {
        Ok(cfg) => (cfg, None),
        Err(e) => {
            tracing::error!("Configuration load failed; original file preserved: {e}");
            (Default::default(), Some(format!("配置加载失败，原文件已保留；本次临时使用默认值 / Configuration load failed; the original file was preserved: {e}")))
        }
    };
    let icon = load_window_icon();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([1100.0, 720.0])
        .with_title("WiParse");
    if let Some(ref icon) = icon {
        viewport = viewport.with_icon(Arc::new(icon.clone()));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    match eframe::run_native(
        "WiParse",
        options,
        Box::new(move |cc| {
            fonts::install_cjk_fonts(&cc.egui_ctx);
            // Re-apply after context creation - some backends ignore builder icon alone.
            if let Some(icon) = load_window_icon() {
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon))));
            }
            let app = WiParseApp::new_with_warning(cfg, config_warning);
            tracing::info!("WiParse startup ready");
            Ok(Box::new(app))
        }),
    ) {
        Ok(()) => Ok(()),
        Err(err) => {
            let msg = format!("eframe fatal error: {err:#}");
            tracing::error!("{msg}");
            error_log::append_crash(&msg);
            Err(err)
        }
    }
}
