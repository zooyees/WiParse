//! Disk cache for Data Analysis extracted series (`.wida`).
//!
//! Layout: magic + version + JSON header length + JSON + little-endian f64 pairs (x,y).

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use wiparse_core::paths::project_path;

const MAGIC: &[u8; 4] = b"WIDA";
const VERSION: u8 = 1;
const LIVE_FLUSH_EVERY: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
pub struct WidaSeriesMeta {
    pub label: String,
    pub kind: String,
    pub y_scale: f64,
    pub y_offset: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub n: u32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WidaHeader {
    pub source_key: String,
    pub content_fp: String,
    pub header: String,
    pub filters: Vec<String>,
    pub kinds: Vec<String>,
    pub frame_count: u32,
    pub series: Vec<WidaSeriesMeta>,
}

#[derive(Clone)]
pub struct WidaSeriesData {
    pub label: String,
    pub kind: String,
    pub y_scale: f64,
    pub y_offset: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub points: Vec<[f64; 2]>,
}

#[derive(Clone)]
pub struct WidaPayload {
    pub meta: WidaHeader,
    pub series: Vec<WidaSeriesData>,
}

pub fn cache_dir() -> PathBuf {
    project_path("cache/data_analysis")
}

pub fn ensure_cache_dir() -> std::io::Result<PathBuf> {
    let dir = cache_dir();
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn live_flush_interval() -> usize {
    LIVE_FLUSH_EVERY
}

/// Bind cached series to the same decoded snapshot that will be reparsed.
pub fn file_content_fp(path: &Path, text: &str) -> String {
    format!("{}|sha256:{}", path.display(), wiparse_core::update::hex_sha256(text.as_bytes()))
}

pub fn rules_hash(header: &str, filters: &[String], kinds: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "selectors-v2".hash(&mut h);
    if kinds.iter().any(|k| k.eq_ignore_ascii_case("power") || k.eq_ignore_ascii_case("mw")) {
        "power-native-mW-v1".hash(&mut h);
    }
    header.hash(&mut h);
    filters.hash(&mut h);
    kinds.hash(&mut h);
    h.finish()
}

pub fn cache_key(content_fp: &str, rules: u64) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    content_fp.hash(&mut h);
    rules.hash(&mut h);
    format!("{:016x}", h.finish())
}

pub fn cache_path_for(content_fp: &str, header: &str, filters: &[String], kinds: &[String]) -> PathBuf {
    let key = cache_key(content_fp, rules_hash(header, filters, kinds));
    cache_dir().join(format!("{key}.wida"))
}

pub fn live_cache_path(session_id: &str) -> PathBuf {
    cache_dir().join(format!("live_{session_id}.widalive"))
}

pub fn list_cached_extracts() -> Vec<(String, PathBuf)> {
    let Ok(dir) = fs::read_dir(cache_dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in dir.flatten() {
        let path = ent.path();
        if !matches!(path.extension().and_then(|e| e.to_str()),Some("wida"|"widalive")) {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        out.push((name, path));
    }
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out.truncate(40);
    out
}

pub fn save_wida(path: &Path, payload: &WidaPayload) -> Result<(), String> {
    save_wida_with_progress(path, payload, |_| {})
}

pub fn save_wida_with_progress<F>(
    path: &Path,
    payload: &WidaPayload,
    on_progress: F,
) -> Result<(), String>
where
    F: FnMut(f32),
{
    let parts: Vec<_> = payload.series.iter().map(|s| (
        s.label.clone(), s.kind.clone(), s.y_scale, s.y_offset, s.y_min, s.y_max, s.points.as_slice()
    )).collect();
    save_wida_from_parts(path, payload.meta.clone(), &parts, on_progress)
}

/// Write cache from borrowed point buffers (avoids cloning large series).
pub fn save_wida_from_parts(
    path: &Path,
    mut meta: WidaHeader,
    series: &[(String, String, f64, f64, f64, f64, &[ [f64; 2] ])],
    mut on_progress: impl FnMut(f32),
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    meta.series = series
        .iter()
        .map(|(label, kind, y_scale, y_offset, y_min, y_max, points)| WidaSeriesMeta {
            label: label.clone(),
            kind: kind.clone(),
            y_scale: *y_scale,
            y_offset: *y_offset,
            y_min: *y_min,
            y_max: *y_max,
            n: points.len() as u32,
        })
        .collect();
    let json = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut stage = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut file = std::io::BufWriter::with_capacity(64 * 1024, stage.as_file_mut());
    file.write_all(MAGIC).map_err(|e| e.to_string())?;
    file.write_all(&[VERSION]).map_err(|e| e.to_string())?;
    let len = json.len() as u32;
    file.write_all(&len.to_le_bytes()).map_err(|e| e.to_string())?;
    file.write_all(&json).map_err(|e| e.to_string())?;

    let total_pts: usize = series.iter().map(|s| s.6.len()).sum::<usize>().max(1);
    let mut written = 0usize;
    let report_every = (total_pts / 40).max(4096);
    for (_, _, _, _, _, _, points) in series {
        for p in *points {
            file.write_all(&p[0].to_le_bytes()).map_err(|e| e.to_string())?;
            file.write_all(&p[1].to_le_bytes()).map_err(|e| e.to_string())?;
            written += 1;
            if written % report_every == 0 || written == total_pts {
                on_progress(written as f32 / total_pts as f32);
            }
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    stage.as_file().sync_all().map_err(|e| e.to_string())?;
    stage.persist(path).map_err(|e| e.to_string())?;
    on_progress(1.0);
    Ok(())
}

pub fn load_wida(path: &Path) -> Result<WidaPayload, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if &magic == b"SQLi" {return load_live_checkpoint(path).map_err(|e|e.to_string());}
    if &magic != MAGIC {
        return Err("not a WIDA cache".into());
    }
    let mut ver = [0u8; 1];
    file.read_exact(&mut ver).map_err(|e| e.to_string())?;
    if ver[0] != VERSION {
        return Err(format!("unsupported WIDA version {}", ver[0]));
    }
    let mut len_buf = [0u8; 4];
    file.read_exact(&mut len_buf).map_err(|e| e.to_string())?;
    let json_len = u32::from_le_bytes(len_buf) as usize;
    const MAX_WIDA_JSON: usize = 16 * 1024 * 1024;
    if json_len > MAX_WIDA_JSON {
        return Err(format!("WIDA header too large ({json_len} bytes)"));
    }
    let mut json = vec![0u8; json_len];
    file.read_exact(&mut json).map_err(|e| e.to_string())?;
    let meta: WidaHeader = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    let required: u64 = meta.series.iter().map(|s| u64::from(s.n) * 16).sum();
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if required > size.saturating_sub(9 + json_len as u64) {
        return Err("Incomplete WIDA series payload".into());
    }
    let mut block = vec![0u8; 64 * 1024];
    let mut series = Vec::with_capacity(meta.series.len());
    for sm in &meta.series {
        let n = sm.n as usize;
        const MAX_SERIES_POINTS: usize = 50_000_000;
        if n > MAX_SERIES_POINTS {
            return Err(format!("WIDA series too large (n={n})"));
        }
        let mut points = Vec::new();
        points.try_reserve_exact(n).map_err(|_| "Insufficient memory for WIDA series")?;
        while points.len() < n {
            let bytes = ((n - points.len()) * 16).min(block.len());
            file.read_exact(&mut block[..bytes]).map_err(|e| e.to_string())?;
            for chunk in block[..bytes].chunks_exact(16) {
                points.push([f64::from_le_bytes(chunk[..8].try_into().unwrap()),
                             f64::from_le_bytes(chunk[8..].try_into().unwrap())]);
            }
        }
        series.push(WidaSeriesData {
            label: sm.label.clone(),
            kind: sm.kind.clone(),
            y_scale: sm.y_scale,
            y_offset: sm.y_offset,
            y_min: sm.y_min,
            y_max: sm.y_max,
            points,
        });
    }
    Ok(WidaPayload { meta, series })
}

/// Min/max envelope downsample for display-space points in [x0, x1].
pub fn downsample_minmax(points: &[[f64; 2]], x0: f64, x1: f64, cols: usize) -> Vec<[f64; 2]> {
    if points.is_empty() || cols == 0 {
        return Vec::new();
    }
    let span = (x1 - x0).abs().max(1e-12);
    let cols = cols.max(1);
    let start = points.partition_point(|p| p[0] < x0).saturating_sub(1);
    let end = (points.partition_point(|p| p[0] <= x1) + 1).min(points.len());
    let visible = &points[start..end];
    if visible.len() <= cols.saturating_mul(3) {
        return visible.to_vec();
    }
    let bucket = |x: f64| (((x - x0) / span).clamp(0., 1.) * cols as f64) as usize;
    let mut result = Vec::with_capacity(cols * 4 + 2);
    let mut i = 0;
    while i < visible.len() {
        let first = i;
        let mut min = i;
        let mut max = i;
        let column = bucket(visible[i][0]);
        i += 1;
        while i < visible.len() && bucket(visible[i][0]) == column {
            if visible[i][1] < visible[min][1] {
                min = i;
            }
            if visible[i][1] > visible[max][1] {
                max = i;
            }
            i += 1;
        }
        let mut indices = [first, min, max, i - 1];
        indices.sort_unstable();
        for (j, &index) in indices.iter().enumerate() {
            if j == 0 || indices[j - 1] != index {
                result.push(visible[index]);
            }
        }
    }
    result
}

fn load_live_checkpoint(path: &Path) -> Result<WidaPayload, Box<dyn std::error::Error>> {
    let mut db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = db.transaction()?;
    let text: String = tx.query_row("SELECT header FROM metadata WHERE id=1", [], |row| {
        row.get(0)
    })?;
    let meta: WidaHeader = serde_json::from_str(&text)?;
    let mut series = Vec::new();
    let mut query = tx.prepare("SELECT start,data FROM samples WHERE curve=? ORDER BY start")?;
    for (index, s) in meta.series.iter().enumerate() {
        let mut points = Vec::new();
        let mut rows = query.query([index])?;
        while let Some(row) = rows.next()? {
            let start: usize = row.get(0)?;
            let data: Vec<u8> = row.get(1)?;
            if start != points.len() || data.len() % 16 != 0 {
                return Err("inconsistent live history block".into());
            }
            for pair in data.chunks_exact(16) {
                points.push([
                    f64::from_le_bytes(pair[..8].try_into()?),
                    f64::from_le_bytes(pair[8..].try_into()?),
                ]);
            }
        }
        if points.len() != s.n as usize {
            return Err("incomplete live history".into());
        }
        series.push(WidaSeriesData {
            label: s.label.clone(),
            kind: s.kind.clone(),
            y_scale: s.y_scale,
            y_offset: s.y_offset,
            y_min: s.y_min,
            y_max: s.y_max,
            points,
        });
    }
    Ok(WidaPayload { meta, series })
}

#[cfg(test)]
#[test]
#[ignore = "large synthetic WIDA disk benchmark"]
fn million_frame_cache_io() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("frames.wida");
    let points: Vec<_> = (0..1_000_000).map(|i| [i as f64, (i % 1234) as f64]).collect();
    for count in [1, 8] {
        let parts: Vec<_> = (0..count).map(|i| (format!("ch{i}"), "scalar".to_string(), 1., 0., 0., 1233., points.as_slice())).collect();
        let header = WidaHeader { source_key: "s".into(), content_fp: "f".into(), header: String::new(), filters: vec![],
            kinds: vec![], frame_count: points.len() as u32, series: vec![] };
        let start = std::time::Instant::now();
        save_wida_from_parts(&path, header, &parts, |_| {}).unwrap();
        let write_ms = start.elapsed().as_millis();
        let start = std::time::Instant::now();
        let read = load_wida(&path).unwrap();
        let read_ms = start.elapsed().as_millis();
        assert_eq!(read.series.len(), count);
        for s in &read.series { assert_eq!(s.points, points); }
        println!("WIDA channels={count} frames={} bytes={} write_ms={write_ms} read_ms={read_ms}",
            points.len(), fs::metadata(&path).unwrap().len());
    }
}
