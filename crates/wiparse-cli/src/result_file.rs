//! Only the command-line user chooses a destination. No request parameter is forwarded.
use super::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) fn validate(cmd: &Commands, path: &Path) -> Result<(), String> {
    if !matches!(
        cmd,
        Commands::Parse(_) | Commands::Session(_) | Commands::Wave(WaveCmd::Session { .. })
    ) {
        return Err("Result export is restricted to parse, session and wave session. No operation dispatched.".into());
    }
    if path.to_str().is_none() {
        return Err("Destination requires a UTF-8 path".into());
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Select a new .json file")?;
    if !name.to_ascii_lowercase().ends_with(".json")
        || name.contains([':', '\n', '\r'])
        || name.len() <= 5
    {
        return Err("Select a new .json file".into());
    }
    if path.symlink_metadata().is_ok() {
        return Err("Destination exists; select a new file".into());
    }
    Ok(())
}

struct Output<W> {
    file: W,
    hash: Sha256,
    bytes: u64,
}
impl<W: Write> Write for Output<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes + buf.len() as u64 > 256 * 1024 * 1024 {
            return Err(io::Error::other(
                "Result exceeds 256 MiB. Reduce limit or time range.",
            ));
        }
        self.file.write_all(buf)?;
        self.hash.update(buf);
        self.bytes += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub(super) fn save(path: &Path, method: &str, value: &Value) -> Result<Value, String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let (bytes, sha) = {
        let mut writer = Output {
            file: io::BufWriter::new(file.as_file_mut()),
            hash: Sha256::new(),
            bytes: 0,
        };
        serde_json::to_writer(&mut writer, value).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
        let bytes = writer.bytes;
        let sha = format!("{:x}", writer.hash.finalize());
        (bytes, sha)
    };
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist_noclobber(path)
        .map_err(|e| e.error.to_string())?;
    let mut reference = json!({"result_ref":{"path":path,"bytes":bytes,"sha256":sha,"media_type":"application/json",
        "scope":"local_cli","method":method}});
    for key in [
        "offset",
        "lines_read",
        "next_offset",
        "complete",
        "stop_reason",
    ] {
        if let Some(v) = value.get(key) {
            reference[key] = v.clone();
        }
    }
    Ok(reference)
}

#[test]
fn followup_reference() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("page.json");
    let data = json!({"data":"图","complete":false,"next_offset":13});
    let r = save(&path, "parse.file", &data).unwrap();
    let raw = fs::read(&path).unwrap();
    assert_eq!(r["complete"], false);
    assert_eq!(r["next_offset"], 13);
    assert_eq!(r["result_ref"]["bytes"], raw.len());
    assert_eq!(
        r["result_ref"]["sha256"],
        wiparse_core::update::hex_sha256(&raw)
    );
    assert!(save(&path, "parse.file", &Value::Null).is_err());
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert!(validate(&Commands::Ports, &path.with_file_name("b.json")).is_err());
}
