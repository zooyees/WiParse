//! Fast local checks for the Hub. The Node runner owns full manifest validation.
use super::{read_plugin_info, PluginInfo};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) fn valid_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

pub(super) fn manifest_fields(v: &Value) -> Result<(&str, &str, &str, &str, Vec<String>), String> {
    let required = |key: &str| {
        v.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("{key}: required non-empty string"))
    };
    let id = required("id")?;
    if !valid_id(id) {
        return Err("id: expected [a-zA-Z0-9][a-zA-Z0-9._-]*".into());
    }
    let name = required("name")?;
    let kind = required("type")?;
    if !matches!(kind, "smoke" | "serial" | "instrument" | "capture_loop" | "custom") {
        return Err("type: expected smoke, serial, instrument, capture_loop or custom".into());
    }
    let report = required("report_name")?;
    let mut caps = Vec::new();
    if let Some(raw) = v.get("capabilities").filter(|raw| !raw.is_null()) {
        for (idx, item) in raw.as_array().ok_or("capabilities: expected an array")?.iter().enumerate() {
            match item.as_str() {
                Some(cap @ ("preflight" | "configure" | "run" | "stop")) => caps.push(cap.to_owned()),
                _ => return Err(format!("capabilities[{idx}]: expected configure, preflight, run or stop")),
            }
        }
    }
    // runner.mjs uses the same effective capability for [] as for an omitted field.
    if caps.is_empty() {
        caps.push("run".into());
    }
    Ok((id, name, kind, report, caps))
}

/// An explicitly malformed flag must never silently become a normal run.
pub(super) fn requested_lifecycle(params: &Value) -> Result<&'static str, String> {
    let mut preflight = match params.get("lifecycle") {
        None => None,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("preflight") => Some(true),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("run") => Some(false),
        Some(_) => return Err("TEST.INVALID_LIFECYCLE: expected preflight or run".into()),
    };
    for key in ["preflight", "preflight_only"] {
        if let Some(raw) = params.get(key) {
            let flag = raw.as_bool().ok_or_else(|| format!("TEST.INVALID_LIFECYCLE: {key} must be boolean"))?;
            if preflight.is_some_and(|previous| previous != flag) {
                return Err("TEST.INVALID_LIFECYCLE: conflicting preflight flags".into());
            }
            preflight = Some(flag);
        }
    }
    Ok(if preflight.unwrap_or(false) { "preflight" } else { "run" })
}

#[derive(Default)]
struct Discovery {
    candidates: BTreeMap<String, Vec<PluginInfo>>,
    issues: Vec<String>,
}

impl Discovery {
    fn add(&mut self, dir: &Path, registry_id: Option<&str>) {
        let mut plugin = match read_plugin_info(dir) {
            Ok(p) => p,
            Err(err) => {
                self.issues.push(format!("{}: {err}", dir.join("plugin.json").display()));
                return;
            }
        };
        if let Some(id) = registry_id {
            if plugin.id != id {
                self.issues.push(format!(
                    "registry.json: id '{id}' differs from '{}' in {}",
                    plugin.id, dir.join("plugin.json").display()
                ));
                return;
            }
            plugin.source = "marketplace".into();
        }
        self.candidates.entry(plugin.id.clone()).or_default().push(plugin);
    }

    fn bundled(&mut self, root: &Path) {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(err) => {
                self.issues.push(format!("{}: {err}", root.display()));
                return;
            }
        };
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(err) => {
                    self.issues.push(format!("{}: {err}", root.display()));
                    continue;
                }
            };
            match path.metadata() {
                Ok(meta) if meta.is_dir() => self.add(&path, None),
                Ok(_) => {}
                Err(err) => self.issues.push(format!("{}: {err}", path.display())),
            }
        }
    }

    fn marketplace(&mut self, root: &Path) -> Result<(), String> {
        let path = root.join("registry.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.to_string()),
        };
        let registry: Value = serde_json::from_str(&text).map_err(|err| format!("JSON: {err}"))?;
        let plugins = registry["plugins"].as_object().ok_or("plugins: expected an object")?;
        for (id, entry) in plugins {
            if entry.is_object() && entry["active"].is_null() {
                continue;
            }
            let dir = entry["active"].as_str().filter(|s| !s.is_empty())
                .and_then(|active| entry["versions"][active]["dir"].as_str())
                .filter(|dir| !dir.trim().is_empty());
            let Some(dir) = dir else {
                self.issues.push(format!("{}: {id}: invalid active version or dir", path.display()));
                continue;
            };
            // The runner resolves relative registry paths under its working directory.
            self.add(&wiparse_core::paths::project_path("test-tools").join(dir), Some(id));
        }
        Ok(())
    }

    fn finish(mut self) -> (Vec<PluginInfo>, Vec<String>) {
        let mut plugins = Vec::new();
        for (id, mut group) in self.candidates {
            if group.len() > 1 {
                // Runner uses last-insertion wins. Only the order between sources is
                // specified; reject ties instead of relying on directory enumeration.
                group.sort_by(|a, b| {
                    (a.source == "marketplace", &a.dir).cmp(&(b.source == "marketplace", &b.dir))
                });
                let paths = group.iter().map(|p| p.dir.display().to_string()).collect::<Vec<_>>();
                let winner = group.last().unwrap();
                if winner.source == group[group.len() - 2].source {
                    self.issues.push(format!("Duplicate id '{id}' disabled: {}", paths.join(", ")));
                    continue;
                }
                self.issues.push(format!(
                    "id '{id}': marketplace {} overrides bundled {}",
                    winner.dir.display(), paths[..paths.len() - 1].join(", ")
                ));
            }
            plugins.push(group.pop().unwrap());
        }
        plugins.sort_by_cached_key(|p| p.id.to_ascii_lowercase());
        self.issues.sort();
        (plugins, self.issues)
    }
}

pub(super) fn scan_plugins(root: &Path, marketplace: &Path) -> (Vec<PluginInfo>, Vec<String>) {
    let mut scan = Discovery::default();
    scan.bundled(root);
    if let Err(err) = scan.marketplace(marketplace) {
        scan.issues.push(format!("{}: {err}", marketplace.join("registry.json").display()));
    }
    scan.finish()
}

#[cfg(test)]
mod tests;
