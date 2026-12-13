//! Read-only index of a single run. A relative reference is relative to the
//! run directory, never the working directory. Do not follow directory aliases.
use super::*;
use std::io::Read;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunInfo {
    pub record: bool,
    pub problem: String,
    pub plugin: String,
    pub host: String,
    pub run_id: String,
    pub execution: String,
    pub product: String,
    pub validation: String,
    pub mode: String,
    pub missing: Vec<String>,
    pub digest: String,
}

pub fn checked_child(root: &Path, path: &Path) -> bool {
    let Ok(base) = root.canonicalize() else {
        return false;
    };
    let Ok(actual) = path.canonicalize() else {
        return false;
    };
    if !actual.starts_with(&base) {
        return false;
    }
    let Ok(tail) = path
        .strip_prefix(root)
        .or_else(|_| path.strip_prefix(&base))
    else {
        return false;
    };
    if !tail
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    // Every existing component must resolve to exactly the requested location.
    actual == base.join(tail)
}

pub(super) fn read_small(path: &Path) -> std::io::Result<String> {
    let mut text = String::new();
    let limit = 4 * 1024 * 1024;
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

pub fn read_run(run: &Path) -> Result<Value, String> {
    let file = run.join("run.json");
    if !checked_child(run, &file) || !file.is_file() {
        return Err("RUN.MISSING_OR_UNSAFE".into());
    }
    let text = read_small(&file).map_err(|_| "RUN.READ_OR_SIZE")?;
    let doc: Value = serde_json::from_str(&text).map_err(|_| "RUN.INCOMPLETE_JSON")?;
    if !doc.is_object() {
        return Err("RUN.INVALID".into());
    }
    Ok(doc)
}

pub fn artifact_path(run: &Path, item: &Value) -> Option<PathBuf> {
    let relative = item.get("relative_path").filter(|v| !v.is_null());
    let raw = relative.or_else(|| item.get("path"))?.as_str()?;
    if raw.trim().is_empty() || raw.contains(['\r', '\n', '\0']) {
        return None;
    }
    let p = Path::new(raw);
    let p = if p.is_absolute() && relative.is_none() {
        p.to_owned()
    } else {
        if raw.contains(':')
            || raw.contains('\\') && !cfg!(windows)
            || !p
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        run.join(p)
    };
    (checked_child(run, &p) && p.is_file()).then_some(p)
}

pub(super) fn index_run(
    run: &Path,
    default: &[OutputSpec],
    plugins: &[PluginMeta],
    project: &str,
    test: &str,
) -> IndexedResult {
    let stamp = run
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut info = RunInfo {
        record: run.join("run.json").symlink_metadata().is_ok(),
        ..Default::default()
    };
    let mut ok = None;
    let mut map = HashMap::new();
    let mut seen = HashSet::new();
    let doc = match read_run(run) {
        Ok(v)
            if [
                ("project", project),
                ("stamp", &stamp),
                ("test_id", test),
                ("lifecycle", "run"),
            ]
            .iter()
            .all(|(k, want)| v[*k].is_null() || v[*k] == *want) =>
        {
            v
        }
        Ok(_) => {
            info.problem = "RUN.IDENTITY_MISMATCH".into();
            Value::Null
        }
        Err(e) => {
            info.problem = e;
            Value::Null
        }
    };
    let field = |k: &str| {
        doc[k]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(256)
            .collect::<String>()
    };
    if doc.is_object() {
        info.digest = crate::update::hex_sha256(doc.to_string().as_bytes());
        info.plugin = field("plugin");
        info.host = field("host_run_id");
        info.run_id = field("run_id");
        info.execution = field("execution_status");
        info.product = field("product_verdict");
        info.validation = field("validation_verdict");
        info.mode = if doc["simulation_only"] == true {
            "simulation".into()
        } else {
            field("execution_mode")
        };
        ok = doc["ok"].as_bool();
    }
    let specs = if info.plugin.is_empty() {
        default
    } else {
        plugins
            .iter()
            .find(|p| p.id == info.plugin)
            .map_or(&[][..], |p| p.outputs.as_slice())
    };
    for item in doc["artifacts"]["items"].as_array().into_iter().flatten() {
        let Some(p) = artifact_path(run, item) else {
            if info.missing.len() < 100 {
                let raw = item["relative_path"]
                    .as_str()
                    .or_else(|| item["path"].as_str())
                    .unwrap_or("?");
                info.missing.push(raw.chars().take(256).collect());
            }
            continue;
        };
        let oid = item["output"]
            .as_str()
            .filter(|s| is_valid_id(s))
            .unwrap_or("_other");
        let view = item["view"]
            .as_str()
            .map(ArtifactView::parse)
            .or_else(|| specs.iter().find(|s| s.id == oid).map(|s| s.view))
            .unwrap_or_else(|| ArtifactView::from_filename(&p.to_string_lossy()));
        push_file(&mut map, &mut seen, oid, view, p);
    }
    // One-level fallback for historical output folders. Deeper evidence must
    // have an explicit manifest entry or an in-project Markdown link.
    let base = run.join("artifacts");
    // A host receipt is authoritative. Never rediscover stale, unlisted files
    // left behind in a reused directory as part of a new host run.
    if info.host.is_empty() && checked_child(run, &base) {
        if let Ok(dirs) = fs::read_dir(&base) {
            for dir in dirs.flatten() {
                let path = dir.path();
                let id = dir.file_name().to_string_lossy().into_owned();
                if !is_valid_id(&id) || !checked_child(&base, &path) || !path.is_dir() {
                    continue;
                }
                let spec = specs.iter().find(|s| s.id == id);
                let Ok(files) = fs::read_dir(&path) else {
                    continue;
                };
                for entry in files.flatten() {
                    let p = entry.path();
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if spec.is_some_and(|s| !s.include.iter().any(|g| match_simple_glob(&name, g)))
                        || !checked_child(&path, &p)
                    {
                        continue;
                    }
                    let view = spec.map_or_else(|| ArtifactView::from_filename(&name), |s| s.view);
                    push_file(&mut map, &mut seen, &id, view, p);
                }
            }
        }
    }
    IndexedResult {
        stamp,
        info,
        ok,
        groups: finish_groups(specs, map),
    }
}
