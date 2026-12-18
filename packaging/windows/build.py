"""Build with Python 3.10+ and NSIS 3.08. Run from the repository root."""

import os, shutil
import hashlib, json, subprocess, zipfile
from pathlib import Path

r = Path(__file__).resolve().parents[2]
import argparse

if not __debug__:
    raise RuntimeError("Release checks must remain enabled")
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "archive", type=Path, help="Validated portable ZIP with .zip.sha256 sidecar"
)
parser.add_argument("output", type=Path, help="Fresh setup EXE under dist")
args = parser.parse_args()
src = Path(__file__).resolve().parent
work = r / "target/setup-128-scope"
work.mkdir(parents=True, exist_ok=True)
archive = args.archive.resolve()
output = args.output.resolve()
assert output.is_relative_to(r / "dist") and output.suffix.lower() == ".exe"
sidecar = output.with_suffix(".exe.sha256")
assert not output.exists() and not sidecar.exists()


def sha(b):
    return hashlib.sha256(b).hexdigest()


digest = sha(archive.read_bytes())
assert (
    digest == archive.with_suffix(".zip.sha256").read_text(encoding="ascii").split()[0]
)
with zipfile.ZipFile(archive) as z:
    base = archive.stem + "/"
    data = z.read(base + "release-manifest.json")
    m = json.loads(data)
    assert (
        len(m["plugins"]) == 9
        and m["mcp_tools"] == 10
        and m["version"] == m["mcp_version"] == "1.2.8"
    )
    ref = json.loads(z.read(base + "docs/developer/agent.json"))
    assert ref["version"] == m["version"] and ref["gui_methods"] == m["gui_methods"]
    assert (
        len(ref["tools"]) == m["mcp_tools"]
        and ref["service_methods"] == m["service_methods"]
    )
    assert m["build_id"].encode() in z.read(base + "bin/WiParse.exe")
    files = {x["path"]: x["sha256"] for x in m["files"]}
    files["release-manifest.json"] = hashlib.sha256(data).hexdigest()
    assert len(z.namelist()) == len(files) == len({k.casefold() for k in files})
    for n, h in files.items():
        assert (
            not set(n.split("/")) & {"", ".", ".."} and ":" not in n and "\\" not in n
        )
        assert hashlib.sha256(z.read(base + n)).hexdigest() == h, n
    (work / "WiParse.ico").write_bytes(z.read(base + "Icon/WiParse.ico"))

payload = work / "payload.zip"
with (
    zipfile.ZipFile(archive) as z,
    zipfile.ZipFile(payload, "w", zipfile.ZIP_DEFLATED, compresslevel=3) as w,
):
    for name, expected in sorted(files.items()):
        content = z.read(base + name)
        assert sha(content) == expected, name
        w.writestr("WiParse/" + name, content)
(work / "payload.sha256").write_text(sha(payload.read_bytes()), encoding="ascii")


def run(args):
    subprocess.run(args, check=True, cwd=r)


run(
    [
        "cargo",
        "build",
        "--locked",
        "--offline",
        "--release",
        "--manifest-path",
        src / "config/Cargo.toml",
        "--target-dir",
        work / "helper",
    ]
)
shutil.copyfile(work / "helper/release/check-codex.exe", work / "check-codex.exe")
run(
    [
        Path(os.environ["WINDIR"]) / "Microsoft.NET/Framework64/v4.0.30319/csc.exe",
        "/nologo",
        "/target:winexe",
        "/platform:x64",
        "/optimize+",
        "/win32icon:" + str(work / "WiParse.ico"),
        "/out:" + str(work / "WiParse.exe"),
        src / "Launcher.cs",
    ]
)
files["WiParse.exe"] = sha((work / "WiParse.exe").read_bytes())
for name in ["WiParse-Launch.ps1", "安装与维护.txt", "mcp-host.cjs", "mcp-agent.cjs"]:
    files["scripts/" + name] = hashlib.sha256(
        Path(__file__).with_name(name).read_bytes()
    ).hexdigest()
(work / "files.json").write_text(
    json.dumps([{"path": k, "hash": v} for k, v in files.items()], ensure_ascii=False),
    encoding="utf8",
)
print(
    "SHA-256",
    digest,
    "validated",
    len(files),
    "including installer additions",
    flush=True,
)
subprocess.run(
    ["makensis.exe", "/V3", str(Path(__file__).with_name("WiParse.nsi"))], check=True
)


with output.open("xb") as dest, (work / "WiParse-Setup.exe").open("rb") as built:
    shutil.copyfileobj(built, dest)
with sidecar.open("x", encoding="ascii") as dest:
    dest.write(sha(output.read_bytes()) + "  " + output.name + "\n")
print(sidecar.read_text().strip())
