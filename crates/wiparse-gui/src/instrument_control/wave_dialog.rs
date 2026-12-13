use super::{scope_waveform_save_dialog, PendingWaveformSave};
use std::path::{Path, PathBuf};

// Run the Windows shell UI without loading instrument DLLs, creating the main
// window or sharing the process heap with the capture. Only the path crosses IPC.
#[cfg(windows)]
const FLAG: &str = "--wiparse-internal-scope-save-dialog";

#[cfg(windows)]
pub(crate) fn handle_helper_invocation() {
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(FLAG)) { return; }
    let (Some(vendor), Some(dir), Some(name), Some(ext), None) =
        (args.next(), args.next(), args.next(), args.next(), args.next()) else { std::process::exit(2) };
    let path = scope_waveform_save_dialog(&vendor.to_string_lossy(), Path::new(&dir),
        &name.to_string_lossy(), &ext.to_string_lossy()).save_file();
    // Exit code zero is only valid with a complete response, including cancellation.
    let words = path.map(|p| p.as_os_str().encode_wide().collect::<Vec<u16>>());
    let mut out = std::io::stdout().lock();
    let ok = serde_json::to_writer(&mut out, &words).is_ok() && out.flush().is_ok();
    std::process::exit(if ok { 0 } else { 3 });
}

#[cfg(windows)]
fn reply(success: bool, code: Option<i32>, data: &[u8]) -> Result<Option<PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    if !success { return Err(format!("系统保存窗口异常退出 / Save dialog exited ({code:?})")); }
    let words: Option<Vec<u16>> = serde_json::from_slice(data).map_err(|e| format!("Invalid save dialog response: {e}"))?;
    match words {
        None => Ok(None),
        Some(v) if !v.is_empty() && !v.contains(&0) => {
            let p = PathBuf::from(std::ffi::OsString::from_wide(&v));
            if p.is_absolute() && p.file_name().is_some() { Ok(Some(p)) } else { Err("Invalid save dialog path".into()) }
        }
        _ => Err("Invalid save dialog path".into()),
    }
}

pub(crate) fn choose(vendor: &str, dir: &Path, name: &str, ext: &str) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        use std::process::{Command, Stdio};
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let child = Command::new(exe).arg(FLAG).arg(vendor).arg(dir).arg(name).arg(ext)
            .stdin(Stdio::null()).stderr(Stdio::null()).output().map_err(|e| e.to_string())?;
        reply(child.status.success(), child.status.code(), &child.stdout)
    }
    #[cfg(not(windows))]
    { Ok(scope_waveform_save_dialog(vendor, dir, name, ext).save_file()) }
}

pub(super) struct Recovery {
    pub(super) pending: PendingWaveformSave,
    path: String,
    error: String,
    replace: bool,
}

impl Recovery {
    pub(super) fn new(pending: PendingWaveformSave, dir: &Path, error: String) -> Self {
        let name = format!("{}_{}.{}", pending.file_stem, chrono::Local::now().format("%Y%m%d_%H%M%S"), pending.effective_ext);
        Self { path: dir.join(name).to_string_lossy().into_owned(), pending, error, replace: false }
    }

    // This fallback deliberately uses no shell integration. Preserve all channels
    // and use the original representation if a native extension or conversion failed.
    pub(super) fn show(&mut self, ctx: &egui::Context) -> Option<Option<(PathBuf, bool)>> {
        egui::Modal::new(egui::Id::new("scope-source-recovery")).show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.heading("恢复波形保存 / Recover waveform");
            ui.label(&self.error);
            ui.label(format!("采集数据已保留。输入 .{} 文件路径保存原始数据。\nCapture retained. Enter a destination for the source file.", self.pending.effective_ext));
            if ui.text_edit_singleline(&mut self.path).changed() { self.replace = false; }
            let path = PathBuf::from(self.path.trim());
            let valid = path.is_absolute() && path.extension().and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(&self.pending.effective_ext));
            let exists = valid && path.exists();
            if exists { ui.checkbox(&mut self.replace, "替换已有文件 / Replace existing file"); }
            ui.horizontal(|ui| {
                if ui.add_enabled(valid && (!exists || self.replace), egui::Button::new("保存 / Save")).clicked() {
                    return Some(Some((path, exists && self.replace)));
                }
                if ui.button("放弃本次采集 / Discard capture").clicked() { return Some(None); }
                None
            }).inner
        }).inner
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn helper_reply_distinguishes_cancel_failure_and_unicode_path() {
        let path = r"D:\波形\四通道.isf";
        let data = serde_json::to_vec(&path.encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(reply(true, Some(0), &data).unwrap(), Some(path.into()));
        assert_eq!(reply(true, Some(0), b"null").unwrap(), None);
        assert!(reply(false, Some(0xc0000374u32 as i32), &data).is_err());
        assert!(reply(true, Some(0), b"").is_err());
    }
}
