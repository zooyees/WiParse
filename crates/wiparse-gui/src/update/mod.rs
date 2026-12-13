//! GUI-side update check, download, and staged install (Windows portable).

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use wiparse_core::config::UpdateConfig;
use wiparse_core::update::{
    evaluate_manifest, fetch_manifest, manifest_url, verify_file_sha256, UpdateAvailability,
    UpdateManifest, UpdatePackage, UpdateTarget,
};
use wiparse_core::VERSION;

#[derive(Debug, Clone)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available {
        manifest: UpdateManifest,
        package: UpdatePackage,
    },
    Downloading {
        received: u64,
        total: u64,
    },
    Ready(PathBuf),
    Installing,
    Error(String),
}

pub struct UpdateController {
    cfg: UpdateConfig,
    phase: UpdatePhase,
    last_check: Option<std::time::Instant>,
    rx: Option<Receiver<UpdateMsg>>,
}

enum UpdateMsg {
    Checked(Result<UpdateAvailability, String>),
    Progress { received: u64, total: u64 },
    Downloaded(Result<PathBuf, String>),
}

impl UpdateController {
    pub fn new(cfg: UpdateConfig) -> Self {
        Self {
            cfg,
            phase: UpdatePhase::Idle,
            last_check: None,
            rx: None,
        }
    }

    pub fn phase(&self) -> &UpdatePhase {
        &self.phase
    }

    pub fn set_config(&mut self, cfg: UpdateConfig) {
        self.cfg = cfg;
    }

    /// Poll background worker; call each frame from About dialog or app update.
    pub fn poll(&mut self) {
        let Some(rx) = self.rx.as_ref() else {
            return;
        };
        while let Ok(msg) = rx.try_recv() {
            match msg {
                UpdateMsg::Checked(Ok(avail)) => match avail {
                    UpdateAvailability::Disabled | UpdateAvailability::UpToDate => {
                        self.phase = UpdatePhase::UpToDate;
                    }
                    UpdateAvailability::BelowMinimum { current, min_version } => {
                        self.phase = UpdatePhase::Error(format!(
                            "Current {current} is below minimum supported {min_version}"
                        ));
                    }
                    UpdateAvailability::UpdateAvailable { manifest, package } => {
                        self.phase = UpdatePhase::Available { manifest, package };
                    }
                },
                UpdateMsg::Checked(Err(e)) => self.phase = UpdatePhase::Error(e),
                UpdateMsg::Progress { received, total } => {
                    self.phase = UpdatePhase::Downloading { received, total };
                }
                UpdateMsg::Downloaded(Ok(path)) => self.phase = UpdatePhase::Ready(path),
                UpdateMsg::Downloaded(Err(e)) => self.phase = UpdatePhase::Error(e),
            }
        }
    }

    pub fn check_now(&mut self) {
        if matches!(self.phase, UpdatePhase::Checking | UpdatePhase::Downloading { .. } | UpdatePhase::Installing) { return; }
        let Some(url) = manifest_url(&self.cfg) else {
            self.phase = UpdatePhase::Error("Update URL not configured".into());
            return;
        };
        self.phase = UpdatePhase::Checking;
        self.last_check = Some(std::time::Instant::now());
        let (tx, rx) = unbounded();
        self.rx = Some(rx);
        thread::spawn(move || {
            let result = fetch_manifest(&url)
                .map(|m| evaluate_manifest(VERSION, &m, UpdateTarget::current()))
                .map_err(|e| e.to_string());
            let _ = tx.send(UpdateMsg::Checked(result));
        });
    }

    pub fn maybe_check_on_startup(&mut self) {
        if !self.cfg.enabled || manifest_url(&self.cfg).is_none() {
            return;
        }
        let interval = Duration::from_secs(self.cfg.check_interval_hours as u64 * 3600);
        if let Some(last) = self.last_check {
            if last.elapsed() < interval {
                return;
            }
        }
        self.check_now();
    }

    pub fn download_available(&mut self) {
        let UpdatePhase::Available { package, .. } = self.phase.clone() else {
            return;
        };
        self.phase = UpdatePhase::Downloading {
            received: 0,
            total: package.size,
        };
        let (tx, rx) = unbounded();
        self.rx = Some(rx);
        thread::spawn(move || {
            let result = download_package(&package);
            let _ = tx.send(UpdateMsg::Downloaded(result));
        });
    }

    /// Stage install: write helper script and exit so files can be replaced.
    pub fn apply_ready_and_exit(&mut self) -> Result<(), String> {
        let UpdatePhase::Ready(zip_path) = &self.phase else {
            return Err("no downloaded update".into());
        };
        stage_apply_script(zip_path)?;
        self.phase = UpdatePhase::Installing;
        Ok(())
    }
}

fn download_package(package: &UpdatePackage) -> Result<PathBuf, String> {
    let dir = update_cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = package
        .filename
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("wiparse-update.zip");
    if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name)) || name.contains([':', '/', '\\']) {
        return Err("Invalid update filename".into());
    }
    let dest = dir.join(name);
    let resp = ureq::get(&package.url)
        .call()
        .map_err(|e| e.to_string())?;
    let limit = package.size;
    commit_download(resp.into_reader(), &dest, limit, &package.sha256)
}

fn commit_download(input: impl std::io::Read, dest: &Path, limit: u64, sha256: &str) -> Result<PathBuf, String> {
    let mut reader = input.take(limit.saturating_add(1));
    let mut file = tempfile::NamedTempFile::new_in(dest.parent().ok_or("Invalid update destination")?).map_err(|e| e.to_string())?;
    let size = std::io::copy(&mut reader, file.as_file_mut()).map_err(|e| e.to_string())?;
    if size != limit { return Err("Unexpected update size".into()); }
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    verify_file_sha256(file.path(), sha256).map_err(|e| e.to_string())?;
    file.persist(dest).map_err(|e| e.to_string())?;
    Ok(dest.to_owned())
}

fn update_cache_dir() -> Result<PathBuf, String> {
    dirs::cache_dir()
        .map(|d| d.join("WiParse").join("updates"))
        .ok_or_else(|| "cannot resolve cache dir".into())
}

fn install_dir() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot resolve install dir".into())
}

fn stage_apply_script(zip_path: &Path) -> Result<(), String> {
    let install = install_dir()?;
    let script_src = include_str!("../../../../packaging/update/apply-update.ps1");
    let script_path = update_cache_dir()?.join("apply-update.ps1");
    std::fs::write(&script_path, script_src).map_err(|e| e.to_string())?;
    let pid = std::process::id();
    let status = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_path.to_string_lossy(),
            "-ZipPath",
            &zip_path.to_string_lossy(),
            "-InstallDir",
            &install.to_string_lossy(),
            "-WaitPid",
            &pid.to_string(),
        ])
        .spawn()
        .map_err(|e| e.to_string())?;
    drop(status);
    Ok(())
}

#[cfg(test)]
#[test]
fn update_keeps_active_worker_and_commits_only_verified_downloads() {
    let mut controller = UpdateController::new(UpdateConfig::default());
    let (tx, rx) = unbounded();
    controller.rx = Some(rx);
    controller.phase = UpdatePhase::Downloading { received: 0, total: 3 };
    controller.check_now();
    tx.send(UpdateMsg::Progress { received: 2, total: 3 }).unwrap();
    controller.poll();
    assert!(matches!(controller.phase(), UpdatePhase::Downloading { received: 2, .. }));
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("update.zip");
    std::fs::write(&dest, b"original").unwrap();
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    for bytes in [b"a".as_slice(), b"abcd", b"xyz"] {
        assert!(commit_download(bytes, &dest, 3, digest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }
    commit_download(b"abc".as_slice(), &dest, 3, digest).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
}
