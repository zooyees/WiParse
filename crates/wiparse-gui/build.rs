// Embed WiParse.ico into the Windows PE resource table (Explorer icon).
use std::{env, fs, path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

// A diagnostic identifier for the compiled source tree. Distribution integrity
// is checked separately against the SHA-256 of the actual EXE and PDB.
fn fingerprint(path: &Path, hash: &mut u64) {
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        for entry in entries { fingerprint(&entry, hash); }
    } else {
        let name = path.to_string_lossy().replace('\\', "/");
        for byte in name.bytes().chain([0]).chain(fs::read(path).unwrap()) {
            *hash = (*hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
}

fn main() {
    let mut hash = 0xcbf29ce484222325;
    for path in ["../../Cargo.toml", "../../Cargo.lock", "../wiparse-core/src",
                 "../wiparse-core/Cargo.toml", "Cargo.toml", "build.rs", "src"] {
        fingerprint(Path::new(path), &mut hash);
    }
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git(&["rev-parse", "--git-path", &reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "source-archive".into());
    println!("cargo:rustc-env=WIPARSE_BUILD_ID={commit}/{}/{hash:016x}", env::var("PROFILE").unwrap());

    let icon = std::path::Path::new("../../packaging/WiParse.ico");
    let icon_alt = std::path::Path::new("../../Icon/WiParse.ico");
    let path = if icon.is_file() {
        icon
    } else if icon_alt.is_file() {
        icon_alt
    } else {
        println!("cargo:warning=WiParse.ico not found; PE icon not embedded");
        return;
    };
    let mut res = winresource::WindowsResource::new();
    res.set_icon(path.to_str().unwrap_or(""));
    if let Err(e) = res.compile() {
        println!("cargo:warning=Failed to embed icon: {e}");
    }
    println!("cargo:rerun-if-changed={}", path.display());
}
