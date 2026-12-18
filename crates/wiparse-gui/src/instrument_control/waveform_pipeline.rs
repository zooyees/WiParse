//! Bounded CPU/file stage. VISA ownership remains on the instrument worker.
use super::*;

pub(super) struct SourceRequest {
    pub id: u64,
    pub job_id: Option<u64>,
    pub auto_dir: Option<PathBuf>,
    pub auto_filename: Option<String>,
    pub overwrite: bool,
    pub cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub secure_destination: Option<secure_output::Destination>,
}

pub(super) enum PipelineJob {
    Source {
        request: SourceRequest,
        parts: Vec<(u8, Vec<u8>, String)>,
    },
    Preview {
        id: u64,
        trace: WaveformTrace,
        original_points: usize,
    },
    Save {
        pending: PendingWaveformSave,
        selection: SaveSelection,
    },
}

pub(super) enum SaveSelection {
    Manual(Option<(PathBuf, bool)>),
    Dialog {
        dir: PathBuf,
    },
    Auto {
        dir: PathBuf,
        filename: Option<String>,
        overwrite: bool,
    },
    Secure { destination: secure_output::Destination },
}

#[derive(serde::Serialize)]
struct PreviewPayload<'a> {
    device_id: u64,
    original_points: usize,
    returned_points: usize,
    downsampled: bool,
    #[serde(flatten)]
    trace: &'a WaveformTrace,
}

// Serialize once on the pipeline worker. Never expand raw axes into a
// serde_json::Value per sample or re-encode every number on the UI thread.
fn preview_event(id: u64, trace: WaveformTrace, original_points: usize) -> Result<Event, String> {
    let mut plot = build_cached_wave_plot(&trace);
    plot.original_points = original_points;
    let preview = trace.event_preview();
    let returned_points = preview.x.len();
    let payload = serde_json::value::to_raw_value(&PreviewPayload {
        device_id: id, original_points, returned_points,
        downsampled: returned_points < original_points, trace: &preview,
    }).map_err(|e| e.to_string())?;
    Ok(Event::Waveform { id, trace, plot, original_points, payload })
}

pub(super) fn worker(jobs: Receiver<PipelineJob>, events: Sender<Event>) {
    while let Ok(job) = jobs.recv() {
        match job {
            PipelineJob::Source { request, parts } => process_source(request, parts, &events),
            PipelineJob::Preview { id, trace, original_points } => {
                match preview_event(id, trace, original_points) {
                    Ok(event) => { let _ = events.send(event); }
                    Err(err) => operation_error(&events, Op::Preview, Some(id), None, err),
                }
            }
            PipelineJob::Save { pending, selection } => save_source(pending, selection, &events),
        }
    }
}

fn save_source(pending: PendingWaveformSave, selection: SaveSelection, events: &Sender<Event>) {
    let started = Instant::now();
    let id = pending.id;
    let update_save_dir = matches!(&selection, SaveSelection::Dialog { .. } | SaveSelection::Manual(_));
    let replace = !matches!(&selection, SaveSelection::Auto { overwrite: false, .. } | SaveSelection::Manual(Some((_, false))));
    let native_dialog = matches!(&selection, SaveSelection::Dialog { .. });
    let secure_archive = matches!(&selection, SaveSelection::Secure { .. });
    let result = (|| -> Result<Option<Vec<PathBuf>>, String> {
        if pending.cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            return Err("AI.CANCELLED_BEFORE_SAVE".into());
        }
        let path = match selection {
            SaveSelection::Manual(Some((path, _))) => path,
            SaveSelection::Manual(None) => return Ok(None),
            SaveSelection::Secure { destination } => {
                if pending.conversion_incomplete {
                    return Err("AI.EVIDENCE_INCOMPLETE_CHANNELS: multi-channel conversion omitted unreadable channels".into());
                }
                if pending.source_representation == "derived_csv" && !pending.traces.is_empty() {
                    return destination.write_stream("csv", pending.cancel.as_deref(), |file| {
                        use std::io::Write;
                        let mut writer = std::io::BufWriter::with_capacity(128 * 1024, file);
                        wiparse_core::waveform_file::write_spreadsheet_csv(&mut writer, &pending.traces)?;
                        writer.flush()
                    }).map(|path| Some(vec![path]));
                }
                if pending.bytes.is_empty() { return Err("AI.EVIDENCE_NO_WAVEFORM_BYTES".into()); }
                if pending.cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                    return Err("AI.CANCELLED_BEFORE_SAVE".into());
                }
                tracing::info!(device_id = id, format = %pending.effective_ext, "waveform archive write started");
                return destination.write_new(&pending.bytes, &pending.effective_ext, pending.cancel.as_deref()).map(|path| Some(vec![path]));
            }
            SaveSelection::Dialog { dir } => {
                let name = format!(
                    "{}_{}.{}",
                    pending.file_stem,
                    Local::now().format("%Y%m%d_%H%M%S"),
                    pending.effective_ext
                );
                tracing::info!(device_id = id, "waveform save dialog opening");
                let Some(path) = wave_dialog::choose(
                    &pending.vendor,
                    &dir,
                    &name,
                    &pending.effective_ext,
                )? else {
                    return Ok(None);
                };
                tracing::info!(device_id = id, "waveform save dialog returned a selection");
                if pending.traces.len() > 1
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("wfm"))
                    && path.with_extension("isf").exists()
                {
                    return Err("Multi-channel WFM uses ISF; choose the .isf target explicitly to confirm replacing the existing file".into());
                }
                path
            }
            SaveSelection::Auto {
                dir,
                filename,
                overwrite,
            } => {
                std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
                let mut name = filename
                    .unwrap_or_else(|| format!("{}.{}", pending.file_stem, pending.effective_ext));
                if pending.traces.len() > 1
                    && std::path::Path::new(&name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("wfm"))
                {
                    name = std::path::Path::new(&name)
                        .with_extension("isf")
                        .to_string_lossy()
                        .into_owned();
                }
                wiparse_core::paths::unique_file_path(&dir, &name, overwrite)
            }
        };
        // The native dialog may have remained open after task cancellation.
        // Do not start a file write after it returns in that case.
        if pending.cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            return Err("AI.CANCELLED_BEFORE_SAVE".into());
        }
        tracing::info!(device_id = id, requested_format = path.extension().and_then(|e| e.to_str()).unwrap_or(&pending.effective_ext),
            "waveform export started");
        save_pending_waveform_source_with_policy(&path, &pending, replace).map(Some)
    })();
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match &result {
        Ok(Some(_)) => tracing::info!(device_id = id, elapsed_ms, "waveform save completed"),
        Ok(None) => tracing::info!(device_id = id, elapsed_ms, "waveform save dialog returned no selection"),
        Err(error) => tracing::warn!(device_id = id, elapsed_ms, %error, "waveform save failed"),
    }
    if update_save_dir && !pending.cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
        let recover = match &result {
            Err(error) => Some(error.clone()),
            Ok(None) if native_dialog => Some("未选择保存位置，采集仍可保存 / No destination selected; capture retained".into()),
            _ => None,
        };
        if let Some(error) = recover {
            let _ = events.send(Event::ManualSaveFailed { pending, error });
            return;
        }
    }
    let project_relative = if secure_archive {
        result.as_ref().ok().and_then(|saved| saved.as_ref()).and_then(|saved| saved.first())
            .and_then(|path| path.file_name()).map(|name| PathBuf::from("ai-evidence").join(name))
    } else { None };
    let bytes = result.as_ref().ok().and_then(|r| r.as_ref()).and_then(|paths| paths.first())
        .and_then(|path| path.metadata().ok()).map_or(pending.bytes.len(), |m| m.len() as usize);
    let _ = events.send(Event::WaveformSaved {
        id: pending.id,
        job_id: pending.job_id,
        result,
        bytes,
        metrics: pending.metrics,
        update_save_dir,
        project_relative,
        source_parse_error: pending.source_parse_error,
        source_representation: pending.source_representation,
        source_channels: pending.source_channels,
    });
}

fn process_source(
    request: SourceRequest,
    parts: Vec<(u8, Vec<u8>, String)>,
    events: &Sender<Event>,
) {
    let started = Instant::now();
    let SourceRequest {
        id,
        job_id,
        auto_dir,
        auto_filename,
        overwrite,
        cancel,
        secure_destination,
    } = request;
    if cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
        send_error_job(events, Some(id), job_id, "AI.CANCELLED_BEFORE_PROCESSING");
        return;
    }
    let mut channel_files = Vec::new();
    let mut errors = Vec::new();
    let mut total_bytes = 0usize;
    for (ch, bytes, suggested_name) in parts {
        if cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            send_error_job(events, Some(id), job_id, "AI.CANCELLED_DURING_PROCESSING");
            return;
        }
        total_bytes += bytes.len();
        let _ = events.send(Event::Progress {
            id: Some(id),
            message: format!(
                "正在处理 CH{ch}（{} KB）/ Processing CH{ch} ({} KB)",
                bytes.len() / 1024,
                bytes.len() / 1024
            ),
        });
        let stem = std::path::PathBuf::from(&suggested_name);
        let ext = stem
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("isf")
            .to_ascii_lowercase();
        channel_files.push((ch, bytes, ext));
    }
    if channel_files.is_empty() {
        send_error_job(
            &events,
            Some(id),
            job_id,
            "no displayed channel waveform data",
        );
    } else {
        let ch_tag = channel_files
            .iter()
            .map(|(ch, _, _)| format!("CH{ch}"))
            .collect::<Vec<_>>()
            .join("_");
        let all_isf = channel_files.len() > 1 && channel_files.iter().all(|(_, _, e)| e == "isf");
        let single = channel_files.len() == 1;
        let channels = channel_files.iter().map(|(ch, _, _)| *ch).collect();
        let (ch0, _, ext0) = &channel_files[0];
        let (bytes, suggested_name) = if channel_files.len() == 1 {
            (Vec::new(), format!("waveform_CH{ch0}.{ext0}"))
        } else if all_isf {
            let parts: Vec<(u8, &[u8])> = channel_files
                .iter()
                .map(|(ch, b, _)| (*ch, b.as_slice()))
                .collect();
            (
                join_tek_isf_channels(&parts),
                format!("waveform_{ch_tag}.isf"),
            )
        } else {
            (Vec::new(), format!("waveform_{ch_tag}.csv"))
        };

        if all_isf { channel_files.clear(); }
        let traces = if single {
            let (ch0, raw0, ext0) = &channel_files[0];
            match load_bytes_with_budget(raw0, ext0, &format!("CH{ch0}"), DEFAULT_AXIS_BYTES).or_else(|first| {
                match sniff_waveform_ext(raw0) {
                    Some(sniffed) if sniffed != *ext0 => {
                        load_bytes_with_budget(raw0, sniffed, &format!("CH{ch0}"), DEFAULT_AXIS_BYTES)
                    }
                    _ => Err(first),
                }
            }) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("CH{ch0}: {e}"));
                    Vec::new()
                }
            }
        } else if all_isf {
            match load_bytes_with_budget(&bytes, "isf", "CH1", DEFAULT_AXIS_BYTES) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(e.to_string());
                    Vec::new()
                }
            }
        } else {
            let mut t = Vec::new();
            let mut remaining = DEFAULT_AXIS_BYTES;
            for (ch, b, e) in channel_files.drain(..) {
                let load = |ext: &str| load_bytes_with_budget(&b, ext, &format!("CH{ch}"), remaining);
                match load(&e).or_else(|first| {
                    match sniff_waveform_ext(&b) {
                        Some(sniffed) if sniffed != e => {
                            load(sniffed)
                        }
                        _ => Err(first),
                    }
                }) {
                    Ok(mut parsed) => {
                        let tr = parsed.remove(0);
                        remaining = remaining.saturating_sub(tr.x.len().saturating_mul(16));
                        t.push(tr);
                    }
                    Err(e) => errors.push(format!("CH{ch}: {e}")),
                }
            }
            t
        };

        // Derived spreadsheets can dwarf the raw input. Stream at save time.
        let (bytes, suggested_name) = if single {
            (std::mem::take(&mut channel_files[0].1), suggested_name)
        } else {
            (bytes, suggested_name)
        };
        let parse_error = if traces.is_empty() {
            Some(errors.join("; "))
        } else if !errors.is_empty() {
            Some(format!("partial: {}", errors.join("; ")))
        } else {
            None
        };
        // Save owns the complete channel set; display shares CH1's Arc sample axes.
        // Once joined, keep no duplicate native channel blobs.
        let plot = traces.first().map(build_cached_wave_plot);
        let metrics = host_waveform_metrics(&traces);
        tracing::info!(device_id = id, source_bytes = total_bytes, output_bytes = bytes.len(),
            channels = traces.len(), points = traces.iter().map(|t| t.y.len()).sum::<usize>(),
            elapsed_ms = started.elapsed().as_millis() as u64, "waveform source ready for preview and save");
        let keep_parts = single;
        let _ = events.send(Event::WaveformSource {
            id,
            job_id,
            auto_dir,
            auto_filename,
            overwrite,
            cancel,
            secure_destination,
            bytes,
            suggested_name,
            plot,
            metrics,
            channels,
            traces: Arc::new(traces),
            channel_files: if keep_parts {
                channel_files
            } else {
                Vec::new()
            },
            parse_error,
        });
    }
    tracing::info!(
        device_id = id,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "waveform source processing complete (background)"
    );
}

#[cfg(test)]
mod tests;
