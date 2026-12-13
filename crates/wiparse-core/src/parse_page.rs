//! Strict physical-line paging for file, stdin and the GUI HTTP endpoint.
use serde_json::{json, Value};
use std::io::{BufRead, Read};
const MAX_LINE: usize = 1024 * 1024;
const MAX_PAGE: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 10000;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_lines_and_strict_errors() {
        for (input, line) in [(b"\xff\nASK 01\n".as_slice(), 1), (b"\r\n\xff\n", 2)] {
            assert!(page(input, None, 0)
                .unwrap_err()
                .contains(&format!("line {line}")));
        }
        let p = page(&b"\nASK 01 02 03\r\n\xff"[..], Some(2), 0).unwrap();
        assert_eq!(p["lines_read"], 2);
        assert_eq!(p["qi_count"], 1);
        assert_eq!(p["next_offset"], 2);
        assert_eq!(
            page(b"\xff".as_slice(), Some(0), 0).unwrap()["lines_read"],
            0
        );
        assert!(page(vec![b'x'; MAX_LINE + 1].as_slice(), None, 0)
            .unwrap_err()
            .contains("too long"));
        let p = page(b"\nASK 11 22\n".as_slice(), None, 1).unwrap();
        assert_eq!(p["qi_count"], 1);
        assert_eq!(p["next_offset"], Value::Null);
    }
    #[test]
    fn limit_does_not_probe_eof() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("broken"))
            }
        }
        let input = || std::io::BufReader::new(b"ASK 01\n".as_slice().chain(Broken));
        assert!(page(input(), Some(1), 0).is_ok());
        assert!(page(input(), None, 0).unwrap_err().contains("line 2"));
    }
}
pub fn page(input: impl BufRead, limit: Option<usize>, offset: usize) -> Result<Value, String> {
    read_page(input, limit, offset, false)
}
fn read_page(
    mut input: impl BufRead,
    limit: Option<usize>,
    offset: usize,
    stream: bool,
) -> Result<Value, String> {
    let mut raw = Vec::new();
    let (mut qi, mut metrics) = (Vec::new(), Vec::new());
    let (mut line, mut rows, mut bytes) = (0usize, 0usize, 0usize);
    let reason = loop {
        if limit == Some(rows) {
            break "limit";
        }
        if rows == MAX_ROWS {
            if stream
                && input
                    .fill_buf()
                    .map_err(|e| format!("line {}: read error: {e}", line + 1))?
                    .is_empty()
            {
                break "eof";
            }
            break "page";
        }
        raw.clear();
        let n = (&mut input)
            .take((MAX_LINE + 2) as u64)
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("line {}: read error: {e}", line + 1))?;
        if n == 0 {
            break "eof";
        }
        line += 1;
        if raw.last() == Some(&b'\n') {
            raw.pop();
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
        }
        if raw.len() > MAX_LINE {
            return Err(format!("line {line}: too long (max {MAX_LINE} bytes)"));
        }
        let text = std::str::from_utf8(&raw)
            .map_err(|e| format!("line {line}: invalid UTF-8 at byte {}", e.valid_up_to() + 1))?;
        if line <= offset {
            continue;
        }
        let item = if let Some(m) = crate::metrics::parse_metric_frame(text) {
            Some((&mut metrics, json!(m)))
        } else if text.contains("ASK ") || text.contains("FSK ") {
            Some((&mut qi, json!(crate::protocol::parse_qi_line(text))))
        } else {
            None
        };
        if let Some((target, value)) = item {
            let size = serde_json::to_vec(&value).map_err(|e| e.to_string())?.len() + 1;
            if bytes + size > MAX_PAGE {
                if rows == 0 {
                    return Err(format!("line {line}: result exceeds {MAX_PAGE} bytes"));
                }
                break "page";
            }
            bytes += size;
            target.push(value);
        }
        rows += 1;
    };
    let mut result = json!({"qi_count":qi.len(),"metrics_count":metrics.len(),"offset":offset,"lines_read":rows,
        "complete":reason=="eof","stop_reason":reason,"next_offset":(reason!="eof" && rows>0).then_some(offset.saturating_add(rows))});
    result["qi"] = Value::Array(qi);
    result["metrics"] = Value::Array(metrics);
    Ok(result)
}
pub fn file(
    path: impl AsRef<std::path::Path>,
    limit: Option<usize>,
    offset: usize,
) -> Result<Value, String> {
    page(
        std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?),
        limit,
        offset,
    )
}

pub fn pipe(input: impl BufRead, limit: Option<usize>, offset: usize) -> Result<Value, String> {
    let v = read_page(input, limit, offset, true)?;
    if v["stop_reason"] == "page" {
        return Err(format!("stdin capacity reached after {} lines; save input to a file and use parse file with --offset for paging",v["lines_read"]));
    }
    Ok(v)
}
#[test]
fn page_capacity() {
    let data = "\n".repeat(MAX_ROWS + 1);
    assert!(pipe(data.as_bytes(), None, 0).is_err());
    assert_eq!(
        pipe(&data.as_bytes()[..MAX_ROWS], None, 0).unwrap()["complete"],
        true
    );
    assert_eq!(
        page(data.as_bytes(), Some(0), 0).unwrap()["next_offset"],
        Value::Null
    );
    assert_eq!(
        page(data.as_bytes(), None, MAX_ROWS).unwrap()["lines_read"],
        1
    );
    let data = format!("ASK 01 {}\n", "01 ".repeat(300)).repeat(10001);
    let first = page(data.as_bytes(), None, 0).unwrap();
    let n = first["next_offset"].as_u64().unwrap() as usize;
    assert!(n > 0 && n < MAX_ROWS, "{n}");
    assert!(pipe(data.as_bytes(), None, 0).is_err());
    assert_eq!(page(data.as_bytes(), Some(1), n).unwrap()["qi_count"], 1);
}
