use std::{
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
};

// Only start from the installed layout, never from a project or the current directory.
// The pipe is owned by this API listener. Even a hard GUI exit closes the write end.
pub(super) fn start(server: &tiny_http::Server) -> Option<Child> {
    let addr = server.server_addr().to_ip()?;
    if addr.ip() != std::net::Ipv4Addr::LOCALHOST
        || std::env::var_os("WIPARSE_DISABLE_MCP").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let bin = exe.parent()?;
    let root = bin.parent()?;
    if bin.file_name()?.to_str()? != "bin" || !root.join(".wiparse-setup.json").is_file() {
        return None;
    }
    let child = Command::new(root.join("runtime/node/node.exe"))
        .arg(root.join("scripts/mcp-host.cjs"))
        .current_dir(root)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .env("WIPARSE_MCP_READ_ONLY", "1")
        .env("WIPARSE_URL", format!("http://{addr}"))
        .creation_flags(0x0800_0000)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        Ok(c) => {
            tracing::info!("Started local read-only MCP host pid={}", c.id());
            Some(c)
        }
        Err(e) => {
            tracing::warn!("Local MCP host unavailable: {e}");
            None
        }
    }
}
