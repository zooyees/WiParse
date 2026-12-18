"""Generate a deterministic, offline API reference. No calls to a running workstation."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DRAFT = "https://json-schema.org/draft/2020-12/schema"
TYPES = dict(s="string", i="integer", n="number", a="array", b="boolean", o="object")
BOUNDS = {
    "events.page": 128,
    "job.list": 200,
    "data.inspect": 64,
    "wave.frames": 20,
    "testing.cases": 20,
    "report.inspect": 20,
    "wave.session": 10000,
}
DETAIL = {
    "system.version": {"version": "s", "api": "s", "edition": "s", "name": "s"},
    "events.page": {"events": "a", "epoch": "s", "next_seq": "i", "gap": "b"},
    "serial.send": {"queued": "b", "written": "i"},
    "serial.read": {"monitoring": "b", "logs": "a", "count": "i"},
    "serial.view": {"view_id": "i"},
    "serial.plot": {"view_id": "i", "plot_id": "s", "pending": "b"},
    "serial.plot.status": {
        "view_id": "i",
        "plot_id": "s",
        "pending": "b",
        "appending": "b",
    },
    "convert.radix": {"value": "s", "source_base": "i", "target_base": "i"},
    "wave.session": {"points": "a", "offset": "i", "next_offset": "?", "complete": "b"},
    "parse.file": {"lines_read": "i", "next_offset": "?"},
    "instrument.waveform": {"accepted": "b", "device_id": "i", "channel": "i", "requested_points": "i", "points": "i", "preview": "b"},
    "instrument.job.get": {"state": "s", "job_id": "i", "ok": "b"},
    "job.list": {"jobs": "a", "next": "?"},
    "device.lease.acquire": {"resource": "s", "ttl_s": "i", "lease_token": "s"},
    "device.lease.release": {"released": "b"},
    "time.mapping.convert": {"reference_s": "n", "uncertainty_s": "n"},
    "data.open": {"pending": "b"},
    "data.statistics": {"pending": "b"},
    "data.statistics.next": {"pending": "b"},
}
for name in ("wave.analyze", "protocol.decode", "uart.capture", "stream.validate"):
    DETAIL[name] = {"job_id": "s", "state": "s"}


def text(p):
    return p.read_text(encoding="utf-8-sig")


def dump(o):
    return json.dumps(o, ensure_ascii=False, indent=2)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def table(name, cols):
    rows = {}
    for line in text(HERE / name).splitlines():
        if not line or line.startswith("#"):
            continue
        key, *fields = line.split("|") if cols else line.split()
        require(
            key not in rows and (not cols or len(fields) == cols and all(fields)), line
        )
        rows[key] = fields
    return rows


def same(expected, actual, group):
    want, got = set(expected), set(actual)
    require(
        want == got,
        f"{group}: undocumented {sorted(want-got)}; stale {sorted(got-want)}",
    )


def object_schema(properties, required=()):
    result = {"type": "object", "properties": properties}
    if required:
        result["required"] = list(required)
    return result


def schema(name, fields, examples):
    props = {}
    required = []
    for item in fields:
        key, kind = item.split(":")
        if not key.endswith("?"):
            required.append(key)
        key = key.rstrip("?")
        props[key] = {"type": TYPES[kind]} if kind != "*" else {}
        if key == "limit" and name in BOUNDS:
            props[key].update(minimum=1, maximum=BOUNDS[name])
        if key == "offset":
            props[key]["minimum"] = 0
    # Treat examples as hints only. Several catalog entries intentionally omit session IDs.
    for ex in examples:
        for k, v in ex.items():
            field = props.setdefault(k, {})
            if v not in field.get("examples", []):
                field.setdefault("examples", []).append(v)
    result = object_schema(props, required)
    if name == "serial.plot":
        props["scope"]["enum"] = ["all", "range", "search", "selection"]
        props["fields"].update(
            minItems=1,
            maxItems=8,
            items=object_schema(
                {k: {"type": "string"} for k in ("name", "rule", "unit")},
                ["name", "rule"],
            ),
        )
        result["if"] = {"properties": {"scope": {"const": "range"}}}
        result["then"] = {"required": ["first_line", "last_line"]}
    if name == "instrument.waveform":
        props["points"].update(minimum=1, default=1000, description="预览上限，超过 10000 按 10000 处理")
    if name == "device.lease.acquire":
        props["ttl_s"].update(minimum=1, maximum=3600)
    if name in (
        "data.open",
        "data.open.status",
        "wave.decode.status",
        "data.statistics.next",
    ):
        result["additionalProperties"] = False
    return result


def run(cmd, stdin=None):
    return json.loads(subprocess.check_output(cmd, cwd=ROOT, input=stdin, timeout=50))


def collect(gui, node):
    contract = run([gui, "--print-api-contract"])
    cap = contract["capabilities"]
    version = contract["version"]
    require(
        version
        == json.loads(text(ROOT / "mcp/wiparse/package.json"))["version"]
        == re.search(r'(?m)^version = "([^"]+)"', text(ROOT / "Cargo.toml"))[1],
        "Mixed GUI / MCP / workspace versions",
    )

    def discover(*flags):
        data = run([node, HERE / "discover.mjs", *flags], json.dumps(contract).encode())
        require(data["version"] == version, "SDK reports different version")
        return data

    normal = discover()
    restricted = discover("--readonly")
    raw = defaultdict(list)
    for entry in cap["methods"]:
        raw[entry["method"]].append(entry)

    def modes(data):
        routes = {row["method"]: row for row in data["methods"]}
        same(raw, routes, "MCP routing")
        return routes

    full, ro = modes(normal), modes(restricted)
    service = {
        n if n != "automation.capabilities" else "system.capabilities"
        for n, v in full.items()
        if v.get("service_required")
    }
    service.update(["capture.correlate_window", "job.list"])
    src = (
        text(ROOT / "crates/wiparse-service/src/jobs.rs")
        .split("match method {", 1)[1]
        .split('_ => return Err("CAPABILITY.UNSUPPORTED', 1)[0]
    )
    same(
        re.findall(r'"([a-z_]+\.[a-z_.]+)"\s*(?==>|\|)', src),
        service,
        "Service dispatch",
    )
    names = set(raw) | service
    spec = table("methods.txt", 3)
    same(names, spec, "API descriptions")
    fields = table("parameters.txt", 0)
    require(not fields.keys() - names, "unknown parameter entries")
    methods = []
    for name in sorted(names):
        title, params, returns = spec[name]
        f = full.get(name, {})
        r = ro.get(name, {})
        examples = f.get("examples", [])
        entry = {
            "method": name,
            "title": title,
            "input": params,
            "returns": returns,
            "gui": name in full,
            "service": name in service,
            "service_required": f.get("service_required", False),
            "tool": f.get("tool"),
            "readonly_tool": r.get("tool"),
            "batch": f.get("batch", False),
            "reason": f.get("reason"),
            "readonly_reason": r.get("reason"),
            "host_schema": f.get("schema"),
            "examples": examples,
            "params": schema(name, fields.get(name, []), examples),
            "result": {"description": returns},
        }
        if name in DETAIL:
            entry["result"].update(
                object_schema(
                    {
                        k: ({"type": TYPES[t]} if t != "?" else {})
                        for k, t in DETAIL[name].items()
                    }
                )
            )
        if name in full and not f.get("tool"):
            require(
                name in ["scope.shot", "scope.wave", "wave.export"],
                f"undocumented denied method {name}",
            )
        methods.append(entry)
    tools = normal["tools"]
    info = json.loads(text(HERE / "tools.json"))
    same([t["name"] for t in tools], info, "MCP documentation")
    same([t["name"] for t in restricted["tools"]], info, "MCP read-only tools")
    for t in tools:
        t["title"], t["input"], t["returns"], t["example"] = info[t["name"]]
    errors = {k: v[0] for k, v in table("errors.txt", 1).items()}
    codes = set(
        re.findall(
            r'"(MCP\.[A-Z_]+)"',
            "".join(text(p) for p in (ROOT / "mcp/wiparse/src").glob("*.ts")),
        )
    )
    same(codes, [k for k in errors if k.startswith("MCP.")], "MCP errors")
    return dict(
        version=version,
        desktop_contract=cap["desktop_contract"],
        transport=cap["transport"],
        events=cap["events"],
        gui_methods=len(full),
        service_methods=len(service),
        rules=[
            "Discover current permissions with wiparse_catalog. Static names and examples do not authorize actions.",
            "Never replay an action with unknown outcome. Check state and receipt first.",
            "Finish every page. Stop on changed identity, cursor reset, gap or incomplete evidence.",
            "Read-only mode forbids retaining data.extract datasets. instrument.job.get requires job_session and job_id.",
        ],
        methods=methods,
        tools=tools,
        errors=errors,
    )


def request_schema(rows):
    choices = []
    for m in rows:
        request = object_schema(
            {"method": {"const": m["method"], "type": "string"}, "params": m["params"]},
            ["method", "params"] if m["params"].get("required") else ["method"],
        )
        request.update(title=m["method"], description=m["title"] + "。" + m["input"])
        choices.append(request)
    return {"oneOf": choices}


def openapi(c, service=False):
    rows = [m for m in c["methods"] if m["service" if service else "gui"]]
    body = request_schema(rows)

    def response(description, schema, content="application/json"):
        return {"description": description, "content": {content: {"schema": schema}}}

    error = object_schema(
        {
            "ok": {"const": False},
            "error": {"type": "string"}
            if service
            else object_schema(
                {
                    "code": {"type": "string"},
                    "message": {"type": "string"},
                    "details": {},
                },
                ["message"],
            ),
        },
        ["ok", "error"],
    )
    success = object_schema({"ok": {"const": True}, "data": {}}, ["ok", "data"])
    if not service:
        for schema_obj in (success, error):
            schema_obj["properties"].update(
                cmd={"type": "string"}, ts={"type": "string", "format": "date-time"}
            )
    reply = {"oneOf": [success, error]}

    def operation(label, summary):
        responses = {
            "200": response("检查 ok 及业务状态", reply if service else success)
        }
        if service:
            responses["401"] = response(
                "缺少有效 Bearer 凭据", {"type": "string"}, "text/plain"
            )
        else:
            for code, msg in [
                ("400", "参数或执行失败"),
                ("403", "客户端来源受限"),
                ("413", "响应超限"),
                ("503", "在途请求已满"),
            ]:
                if label == "invoke" or code == "413":
                    responses[code] = response(msg, error)
        return {"operationId": label, "summary": summary, "responses": responses}

    call = operation(
        "invoke", "按 method 分派。先核对目标和权限，动作超时后禁止自动重放"
    )
    call["requestBody"] = {
        "required": True,
        "content": {"application/json": {"schema": body}},
    }
    call["x-wiparse-results"] = {r["method"]: r["result"] for r in rows}
    paths = {
        "/v1/invoke": {"post": call},
        "/v1/health": {"get": operation("health", "查询服务状态")},
    }
    doc = {
        "openapi": "3.1.1",
        "info": {
            "title": "WiParse " + ("Automation Service" if service else "Desktop API"),
            "version": c["version"],
            "description": "请求定义列出已确认字段及常用约束。example 仅用于说明。动态字段、设备条件及权限判定以宿主为准。",
        },
        "servers": [{"url": "http://127.0.0.1:" + ("7879" if service else "7878")}],
        "paths": paths,
    }
    if service:
        paths["/v1/stop"] = {"post": operation("stop", "仅在确认空闲后关闭服务")}
        doc["components"] = {
            "securitySchemes": {"localBearer": {"type": "http", "scheme": "bearer"}}
        }
        doc["security"] = [{"localBearer": []}]
    else:
        paths["/v1/capabilities"] = {
            "get": operation("capabilities", "发现当前方法、示例和事件")
        }
        paths["/v1/events"] = {
            "get": {
                "operationId": "events",
                "summary": "逐行读取事件，处理 ping 和断流",
                "parameters": [
                    {
                        "name": "since_seq",
                        "in": "query",
                        "schema": {"type": "integer", "minimum": 0},
                    }
                ],
                "responses": {
                    "200": response(
                        "每行一个 JSON 对象", {"type": "string"}, "application/x-ndjson"
                    )
                },
            }
        }
        same(
            c["transport"]["endpoints"],
            [
                op.upper()
                + " "
                + path
                + ("?since_seq=0" if op == "get" and path == "/v1/events" else "")
                for path, ops in paths.items()
                for op in ops
            ],
            "HTTP endpoints",
        )
    return doc, {"$schema": DRAFT, **body}, {"$schema": DRAFT, **reply}


def labels(m):
    return (
        ("桌面" if m["gui"] else "服务专用")
        + (" · 依赖服务" if m["service_required"] else "")
        + " · "
        + (m["tool"] or "MCP 不开放")
        + (" · 可批量" if m["batch"] else "")
    )


def render(c):
    lines = [
        "# WiParse " + c["version"] + " 接口参考",
        "",
        "由 Release GUI、实际 MCP 工具定义和审阅过的字段表生成。详见[接入说明](README.md)和[错误处理](errors.md)。",
        "",
        'GUI 使用 7878，Service 使用 7879 和独立 Bearer 认证。二者调用入口均为 POST /v1/invoke，正文为 {"method":"名称","params":{}}。只读限制按连接生效。示例是目录片段，可能省略运行时必需参数，不可直接执行。返回说明指成功信封中的 data。',
        "",
    ]
    for m in c["methods"]:
        lines.extend(
            [
                "## " + m["method"] + " · " + m["title"],
                "",
                labels(m),
                "",
                "**输入**　" + m["input"],
                "",
                "**结果**　" + m["returns"],
                "",
            ]
        )
        for key, title in [
            ("reason", "入口限制"),
            ("readonly_reason", "只读限制"),
            ("host_schema", "宿主说明"),
        ]:
            if m[key]:
                lines.extend([title, "", "~~~text", str(m[key]), "~~~", ""])
        lines.extend(["参数结构与示例值", "", "~~~json", dump(m["params"]), "~~~", ""])
    yield "api.md", "\n".join(lines)
    lines = [
        "# WiParse MCP · " + c["version"],
        "",
        "客户端先完成 initialize 和 tools/list。下方示例为 tools/call 的 params。结果取 content[0].text 的 JSON，检查 isError、ok 及各项状态。写操作需人工核对授权与来源，示例不会自动运行。",
        "",
    ]
    for t in c["tools"]:
        lines.extend(
            [
                "## " + t["name"] + " · " + t["title"],
                "",
                t["input"],
                "",
                t["returns"],
                "",
                "~~~json",
                dump({"name": t["name"], "arguments": t["example"]}),
                "~~~",
                "",
                "输入 Schema",
                "",
                "~~~json",
                dump(t["inputSchema"]),
                "~~~",
                "",
            ]
        )
    yield "mcp.md", "\n".join(lines)
    yield (
        "errors.md",
        "# 错误处理\n\n"
        + text(HERE / "recovery.md")
        + "\n\n| 标识 | 建议 |\n|---|---|\n"
        + "".join(
            "| " + code + " | " + message + " |\n"
            for code, message in c["errors"].items()
        ),
    )
    yield "agent.json", dump(c)
    for flag, prefix in [(False, ""), (True, "service-")]:
        doc, request, reply = openapi(c, flag)
        yield prefix + "openapi.json", dump(doc)
        yield prefix + "invoke.schema.json", dump(request)
        yield prefix + "response.schema.json", dump(reply)
    yield (
        "mcp-tools.schema.json",
        dump(
            {
                "$schema": DRAFT,
                "oneOf": [
                    object_schema(
                        {
                            "name": {"const": t["name"]},
                            "arguments": {
                                k: v
                                for k, v in t["inputSchema"].items()
                                if k != "$schema"
                            },
                        },
                        ["name", "arguments"]
                        if t["inputSchema"].get("required")
                        else ["name"],
                    )
                    for t in c["tools"]
                ],
            }
        ),
    )
    yield (
        "index.html",
        text(HERE / "template.html").replace(
            "/*CATALOG*/",
            json.dumps(c, ensure_ascii=False, separators=(",", ":")).replace(
                "<", r"\u003c"
            ),
        ),
    )


def generate(gui, node, dest, check=False):
    c = collect(gui, node)
    dest.mkdir(parents=True, exist_ok=True)
    changed = []
    for name, body in render(c):
        p = dest / name
        raw = (body.rstrip() + "\n").encode()
        if check:
            if not p.is_file() or raw != p.read_bytes():
                changed.append(name)
        else:
            p.write_bytes(raw)
    require(not changed, "Reference is out of date: " + str(changed))
    print(
        c["version"],
        c["gui_methods"],
        "GUI",
        c["service_methods"],
        "Service",
        len(c["tools"]),
        "MCP",
        len(c["errors"]),
        "errors",
    )
    return c


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--check", action="store_true")
    args.add_argument(
        "--gui", type=Path, default=ROOT / "target/release/wiparse-gui.exe"
    )
    args.add_argument("--node", default="node")
    args.add_argument("--output", type=Path, default=ROOT / "docs/developer")
    p = args.parse_args()
    generate(p.gui.resolve(), p.node, p.output, p.check)
