//! Installer only. Parse before and after editing. Never print user configuration.
use std::io::{self, Read};
fn main() {
    let mut s = String::new();
    if io::stdin().take(8388609).read_to_string(&mut s).is_err() || s.len() > 8388608 {
        std::process::exit(1);
    }
    match s.parse::<toml_edit::DocumentMut>() {
        Err(_) => std::process::exit(1),
        Ok(d) => {
            if d.get("mcp_servers")
                .and_then(|t| t.get("wiparse"))
                .is_some()
            {
                std::process::exit(3);
            }
        }
    }
}
