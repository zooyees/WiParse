"""Release-only source allowlist, production dependencies and symbol checks."""

import hashlib, json, shutil, struct, subprocess, uuid, tempfile
from pathlib import Path

r = Path(__file__).resolve().parents[1]


def load(p):
    return json.loads(p.read_bytes())


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def check_inputs(node, vc):
    pins = {
        node
        / "node.exe": "3331e1ffe19874215472217c5e94f5a0c6d8e18c4ac7111d3937aa0ad5e9b4a5",
        node
        / "LICENSE": "8efdacdc1cfa3460aeb7fe98e3c54337b971d5da70e6eee292b73b981acb220c",
        vc: "cc0ff0eb1dc3f5188ae6300faef32bf5beeba4bdd6e8e445a9184072096b713b",
        r
        / "vendor/ftdi/ftd2xx64.dll": "52260f7751fbc545573ca29e4c27bfe005a97a98e9a7e5c28b77735568d6c5d5",
    }
    for path, expected in pins.items():
        assert digest(path) == expected, path
    p = r / "mcp/wiparse"
    with tempfile.TemporaryDirectory(dir=r / "target") as temp:
        subprocess.run(
            [
                node / "node.exe",
                p / "node_modules/typescript/bin/tsc",
                "-p",
                p / "tsconfig.json",
                "--outDir",
                temp,
            ],
            check=True,
        )

        def snapshot(folder):
            return {
                f.relative_to(folder): digest(f)
                for f in folder.rglob("*")
                if f.is_file()
            }

        built = snapshot(Path(temp))
        assert "index.js" in [str(f) for f in built] and built == snapshot(
            p / "dist"
        ), "Rebuild MCP dist before packaging"


tracked = set(
    subprocess.check_output(["git", "ls-files", "-z"], cwd=r).decode().split("\0")
)


def tree(src, dst):
    if dst.name == "node":
        dst.mkdir(parents=True)
        for name in ["node.exe", "LICENSE"]:
            shutil.copy2(src / name, dst / name)
        return
    rel = src.relative_to(r).as_posix()
    if rel.startswith("docs/") or rel == "test-tools/examples":
        for n in sorted(tracked):
            if n.startswith(rel + "/"):
                f = r / n
                assert f.is_file() and not f.is_symlink(), n
                g = dst / f.relative_to(src)
                g.parent.mkdir(exist_ok=True, parents=True)
                shutil.copy2(f, g)
        return
    assert rel in ("mcp/wiparse", "test-tools", "recipes", "Icon"), rel
    lock = (
        load(src / "package-lock.json")
        if (src / "package-lock.json").exists()
        else None
    )
    if lock:
        for n, meta in lock["packages"].items():
            if not n or meta.get("dev"):
                continue
            mod = src / n
            assert load(mod / "package.json")["version"] == meta["version"], n

            def ignore(folder, names):
                return {
                    name
                    for name in names
                    if name
                    in (
                        "node_modules",
                        "__tests__",
                        "tests",
                        "test",
                        "benchmarks",
                        "examples",
                        ".github",
                        ".vscode",
                        ".npmrc",
                        ".git",
                        "fixtures",
                        ".env",
                    )
                    or name.endswith(
                        (".test.js", ".map", ".ts.map", ".node", ".exe", ".pdb")
                    )
                }

            shutil.copytree(mod, dst / n, ignore=ignore, dirs_exist_ok=True)
    for name in sorted(tracked):
        if not name.startswith(rel + "/"):
            continue
        f = r / name
        path = f.relative_to(src)
        assert f.is_file() and not f.is_symlink(), name
        if set(path.parts) & {
            "test",
            "evidence",
            "planning",
            "examples",
            "node_modules",
            ".git",
        } or f.name.endswith((".test.mjs", ".generated.json")):
            continue
        if rel == "mcp/wiparse" and (
            path.parts[0] in ("dist",) or f.name in (".gitignore",)
        ):
            continue
        if rel == "recipes" and (f.name.startswith(".") or f.suffix == ".txt"):
            continue
        if f.name in (
            "PLUGIN_FREEZE.json",
            "HOST_HANDOFF.json",
            "INTEGRATION_HANDOFF.md",
            "REMEDIATION_EVIDENCE.md",
            "freeze.mjs",
            "generate-schemas.mjs",
            "generate-reference.py",
        ):
            continue
        if "tests" in path.parts:
            if "wireless-charge-validation" not in path.parts or f.suffix != ".json":
                continue
            assert load(f)["simulation_only"] is True
            path = Path("plugins/wireless-charge-validation/replay") / f.name
        g = dst / path
        g.parent.mkdir(parents=True, exist_ok=True)

        if f.name == "orchestrator.mjs" and "wireless-charge-validation" in f.parts:
            g.write_text(
                f.read_text(encoding="utf8").replace("tests/fixtures/", "replay/"),
                encoding="utf8",
            )
            continue
        if f.name in ("start.ps1", "stop.ps1") and "scope-serial-monitor" in f.parts:
            import re

            s = f.read_text(encoding="utf-8-sig")
            s = re.sub(
                r'foreach \(\$p in @\("[^"]+node\.exe", "[^"]+node\.exe"\)\)',
                lambda m: "foreach ($p in @((Join-Path $repoRoot 'runtime\\node\\node.exe'), (Join-Path $env:ProgramFiles 'nodejs\\node.exe')))",
                s,
            )
            g.write_text(s, encoding="utf-8-sig")
            continue
        shutil.copy2(f, g)
    if rel == "mcp/wiparse":
        shutil.copytree(src / "dist", dst / "dist")


def check_artifacts(root):
    plugins = sorted(
        (load(f) for f in (root / "test-tools/plugins").glob("*/plugin.json")),
        key=lambda x: x["id"],
    )
    lines = [
        "# 集成测试插件清单",
        "",
        "| 插件 | 标识 | 版本 | 包内资料 |",
        "|---|---|---|---|",
    ]
    for plug in plugins:
        pid = plug["id"]
        folder = root / "test-tools/plugins" / pid
        link = "README.md" if (folder / "README.md").exists() else "plugin.json"
        lines.append(
            f"| {plug.get('name_zh') or plug['name']} | {pid} | {plug['version']} | [打开](../test-tools/plugins/{pid}/{link}) |"
        )
    lines += [
        "",
        "启用前在集成测试页检查参数、驱动和权限。硬件相关插件需要匹配的仪表、适配器或固件。无线充电插件只使用模拟或回放，实机运行保持禁用。",
        "",
        "## 运行环境检查",
        "",
        "在便携目录执行以下只读命令以检查插件发现。",
        "",
        "    .\\runtime\\node\\node.exe .\\test-tools\\runner.mjs --list",
        "",
    ]
    (root / "docs/plugins.md").write_text("\n".join(lines), encoding="utf8")
    manifest = {}
    for exe, pdb in [
        ("WiParse.exe", "wiparse_gui.pdb"),
        ("WiParse-CLI.exe", "wiparse.pdb"),
        ("WiParse-Service.exe", "wiparse_service.pdb"),
    ]:
        binary = (root / "bin" / exe).read_bytes()
        path = root / "symbols" / pdb
        symbols = path.read_bytes()
        assert symbols.startswith(b"Microsoft C/C++ MSF 7.00")
        block_size, _, _, directory_size, _, block_map = struct.unpack_from(
            "<6I", symbols, 32
        )
        count = (directory_size + block_size - 1) // block_size
        blocks = struct.unpack_from("<" + "I" * count, symbols, block_map * block_size)
        directory = b"".join(
            symbols[b * block_size : (b + 1) * block_size] for b in blocks
        )[:directory_size]
        streams = struct.unpack_from("<I", directory)[0]
        sizes = struct.unpack_from("<" + "I" * streams, directory, 4)
        pos = 4 + 4 * streams
        for index, size in enumerate(sizes):
            num = 0 if size == 0xFFFFFFFF else (size + block_size - 1) // block_size
            stream_blocks = struct.unpack_from("<" + "I" * num, directory, pos)
            pos += 4 * num
            if index == 1:
                info = b"".join(
                    symbols[b * block_size : (b + 1) * block_size]
                    for b in stream_blocks
                )[:size]
                break
        age = struct.unpack_from("<I", info, 8)[0]
        guid = info[12:28]
        assert b"RSDS" + guid + struct.pack("<I", age) in binary, exe
        manifest.setdefault("symbols", {})[exe] = dict(
            guid=str(uuid.UUID(bytes_le=guid)),
            age=age,
            path=path.relative_to(root).as_posix(),
            sha256=digest(path),
        )

        assert (
            binary[:2] == b"MZ"
            and binary[struct.unpack_from("<I", binary, 60)[0] :][:6]
            == b"PE\0\0\x64\x86"
        )
        source = {
            "WiParse.exe": "wiparse-gui.exe",
            "WiParse-CLI.exe": "wiparse.exe",
            "WiParse-Service.exe": "wiparse-service.exe",
        }[exe]
        assert digest(root / "bin" / exe) == digest(r / "target/release" / source)
        print(exe, manifest["symbols"][exe]["guid"], age)
    return manifest["symbols"]
