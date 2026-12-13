//! Recovery is a user-initiated snapshot. Never append to, replace or bless the live log.
use super::*;

#[derive(Default)]
pub(super) struct Recovery {
    rx: Option<Receiver<Result<Option<PathBuf>, String>>>,
    outcome: Option<Result<Option<PathBuf>, String>>,
}

struct Snapshot {
    rows: Vec<Arc<str>>,
    evicted: usize,
    gap: String,
}

impl Snapshot {
    fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path
            .parent()
            .ok_or_else(|| std::io::Error::other("missing destination folder"))?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        {
            let mut writer = BufWriter::new(file.as_file_mut());
            writeln!(writer, "# WiParse PARTIAL / 非全量 · 主口显示缓存快照 · retained={} · evicted_since_clear={}",
                self.rows.len(), self.evicted)?;
            writeln!(
                writer,
                "# 录制缺口 / recording gap: {}. Unconfirmed writes may also be missing.",
                self.gap
            )?;
            writeln!(writer, "# Display order only. May include previous sessions. Cleared lines are unavailable.")?;
            for line in &self.rows {
                writeln!(writer, "{line}")?;
            }
            writer.flush()?;
        }
        file.as_file().sync_all()?;
        file.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(())
    }
}

impl Recovery {
    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub(super) fn choose(&mut self, rows: Vec<Arc<str>>, evicted: usize, error: &str) {
        // Never export a raw driver message or path in the header.
        let gap = error
            .strip_prefix("recording gap in rows ")
            .and_then(|msg| msg.split_once(':'))
            .map(|(range, _)| range)
            .filter(|s| s.len() <= 48 && s.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
            .map_or_else(
                || "unknown range / 范围未知".into(),
                |range| format!("affected receive batch {range}"),
            );
        self.spawn(Snapshot { rows, evicted, gap }, || {
            rfd::FileDialog::new().pick_folder()
        });
    }

    fn spawn(
        &mut self,
        snapshot: Snapshot,
        choose: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) {
        if self.busy() || snapshot.rows.is_empty() {
            return;
        }
        self.outcome = None;
        let (tx, rx) = bounded(1);
        let task = thread::Builder::new()
            .name("partial-log-export".into())
            .spawn(move || {
                let outcome = choose()
                    .map(|dir| {
                        let file =
                            dir.join(format!("WiParse-partial-{}.txt", uuid::Uuid::new_v4()));
                        snapshot
                            .save(&file)
                            .map(|_| file)
                            .map_err(|e| e.to_string())
                    })
                    .transpose();
                let _ = tx.send(outcome);
            });
        match task {
            Ok(_) => self.rx = Some(rx),
            Err(e) => self.outcome = Some(Err(e.to_string())),
        }
    }

    pub(super) fn status_ui(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let zh = lang == Lang::Zh;
        if let Some(rx) = &self.rx {
            self.outcome = match rx.try_recv() {
                Ok(v) => Some(v),
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    Some(Err("Export interrupted".into()))
                }
                Err(_) => {
                    ui.weak(if zh {
                        "保留行导出中 · 非全量"
                    } else {
                        "Exporting partial log…"
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(150));
                    return;
                }
            };
            self.rx = None;
        }
        if let Some(result) = &self.outcome {
            let mut dismiss = false;
            ui.horizontal_wrapped(|ui| {
                dismiss = ui.small_button("×").clicked();
                match result {
                    Ok(Some(path)) => {
                        ui.label(if zh {
                            "已导出保留行 · 非全量"
                        } else {
                            "Partial log exported"
                        });
                        if ui
                            .small_button(if zh {
                                "复制导出路径"
                            } else {
                                "Copy export path"
                            })
                            .clicked()
                        {
                            ui.ctx().copy_text(path.display().to_string());
                        }
                        ui.add(egui::Label::new(path.display().to_string()).truncate())
                            .on_hover_text(path.display().to_string());
                    }
                    Ok(None) => {
                        ui.label(if zh {
                            "已取消导出"
                        } else {
                            "Export cancelled"
                        });
                    }
                    Err(e) => {
                        ui.label(format!(
                            "{} · {e}",
                            if zh { "导出失败" } else { "Export failed" }
                        ));
                    }
                }
            });
            if dismiss {
                self.outcome = None;
            }
        }
    }
}

#[test]
fn followup_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.txt");
    std::fs::write(&original, "untouched").unwrap();
    let make = || Snapshot {
        rows: vec!["甲".into(), "乙".into()],
        evicted: 3,
        gap: "affected receive batch 6..7".into(),
    };
    assert!(make().save(&original).is_err());
    assert_eq!(std::fs::read_to_string(&original).unwrap(), "untouched");
    let mut work = Recovery::default();
    let (tx, rx) = bounded(1);
    work.spawn(make(), move || {
        rx.recv_timeout(Duration::from_secs(3)).unwrap()
    });
    assert!(work.busy());
    work.spawn(make(), || panic!("second job must not start"));
    tx.send(None).unwrap();
    assert!(work
        .rx
        .take()
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
        .is_none());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    let folder = dir.path().to_owned();
    work.spawn(make(), move || Some(folder));
    let saved = work
        .rx
        .take()
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
        .unwrap();
    let content = std::fs::read_to_string(saved).unwrap();
    assert!(
        content.contains("PARTIAL")
            && content.contains("evicted_since_clear=3")
            && content.contains("6..7")
    );
    assert!(content.ends_with("甲\n乙\n"));
}
