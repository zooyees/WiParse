import { apiCapabilities, apiInvoke, failure } from "./http.js";
// Fail closed for unrecognised, non-empty deployment settings.
export const readOnly = !/^(0|false|no|)$/i.test((process.env.WIPARSE_MCP_READ_ONLY ?? "").trim());
const queries = new Set([
    "system.version", "system.ui.state", "ui.state", "events.page", "agent.tasks",
    "serial.monitor.status", "serial.status", "serial.read", "serial.view", "serial.inspect", "serial.plot.status",
    "log.brief", "log.lines.get", "log.tabs.list", "log.files", "log.analyze",
    "parse.line", "parse.metrics", "session.list", "session.show", "wave.session",
    "wave.channels", "wave.frames", "wave.measure", "wave.timing", "wave.decode.status",
    "data.open.status", "data.inspect", "data.statistics", "data.statistics.next", "data.extract",
    "report.inspect", "report.read", "report.search",
    "instrument.list", "instrument.overview", "instrument.job.get", "test.status",
    "testing.cases", "testing.status", "ui.calc.get", "calc.inspect", "calc.evaluate", "convert.expr", "convert.radix",
    "ui.test_tool.config.list", "ui.test_tool.config.get", "ui.test_tool.config.archives",
    "ui.test_tool.project.get", "ui.test_tool.result.get", "ui.test_tool.matrix.get", "ui.test_tool.preflight.state",
    "automation.capabilities", "device.capabilities", "job.get", "check.evaluate", "time.mapping.fit", "time.mapping.convert",
]);
// Only context-independent, non-consuming reads. No cursor advancement or I/O heavy jobs.
const batch = new Set(["system.version", "ui.state", "log.tabs.list", "log.lines.get", "log.brief",
    "events.page", "serial.monitor.status", "instrument.list", "instrument.overview", "instrument.job.get",
    "parse.line", "parse.metrics", "convert.radix", "data.inspect", "testing.status", "test.status", "ui.calc.get", "calc.inspect"]);
const extraActions = [
    "serial.ports", "serial.monitor.start", "serial.monitor.stop", "serial.select", "serial.send",
    "serial.search", "serial.jump", "serial.plot", "wave.decode", "data.open", "data.present", "calc.apply",
    "test.start", "test.abort", "test.pack", "parse.file", "scope.list", "ui.test_tool.run.control",
    "device.lease.acquire", "device.lease.release", "job.cancel", "wave.analyze", "protocol.decode", "stream.validate", "uart.capture",
];
const actions = new Set(extraActions);
export function registerLegacyUI(methods) {
    for (const m of methods)
        if (!queries.has(m))
            actions.add(m);
}
const restricted = {
    "wave.export": "Local CLI export only. Use wave.session with limit/offset.",
    "scope.wave": "Use session-bound instrument.waveform.",
    "scope.shot": "Use session-bound instrument.capture.",
};
function permission(method, mode) {
    const read = queries.has(method);
    if (!read && !actions.has(method))
        return failure(method, "MCP.NOT_ALLOWED", Object.hasOwn(restricted, method) ? restricted[method] : "Unknown method. Inspect wiparse_catalog.");
    if (readOnly && ["session.list", "session.show", "wave.session"].includes(method))
        return failure(method, "MCP.READ_ONLY", "The legacy database opener may initialize a schema. Use normal mode for stored sessions.");
    if (!read && readOnly)
        return failure(method, "MCP.READ_ONLY", "Action disabled by WIPARSE_MCP_READ_ONLY.");
    if (mode === "read" && !read || mode === "action" && read || mode === "batch" && !batch.has(method))
        return failure(method, "MCP.WRONG_TOOL", "Use " + (read ? "wiparse_query" : "wiparse_action") + " for this operation.");
    return undefined;
}
export function check(method, p, mode) {
    const denied = permission(method, mode);
    if (denied)
        return denied;
    if (Object.hasOwn(p, "result_file"))
        return failure(method, "RESULT.LOCAL_ONLY", "Use local CLI export or paginate.");
    if (readOnly && method === "data.extract" && p.retain_dataset === true)
        return failure(method, "MCP.READ_ONLY", "Omit retain_dataset for statistics only.");
    if (method === "instrument.job.get" && (!Number.isSafeInteger(p.job_id) || typeof p.job_session !== "string" || !p.job_session))
        return failure(method, "MCP.SESSION_REQUIRED", "Use the job_id and job_session from the same command receipt.");
    if (method === "session.list" && p.limit !== undefined && (!Number.isSafeInteger(p.limit) || Number(p.limit) < 1 || Number(p.limit) > 1000))
        return failure(method, "MCP.INVALID_PAGE", "Use limit 1..1000.");
    if (method === "wave.session" && ["offset", "limit"].some(k => k in p && (!Number.isSafeInteger(p[k]) || Number(p[k]) < (k === "limit" ? 1 : 0) || (k === "limit" && Number(p[k]) > 10000))))
        return failure(method, "MCP.INVALID_PAGE", "limit 1..10000; offset >= 0");
    if (method === "log.lines.get" && (p.from_row !== undefined && (!Number.isSafeInteger(p.from_row) || Number(p.from_row) < 0) || p.limit !== undefined && (!Number.isSafeInteger(p.limit) || Number(p.limit) < 1)))
        return failure(method, "MCP.INVALID_PAGE", "Use a positive limit and zero-based from_row.");
    return undefined;
}
export async function run(method, p, mode, signal) {
    const refused = check(method, p, mode);
    if (refused)
        return refused;
    const params = method === "wave.session" ? { limit: 500, ...p } : method === "parse.file" ? { limit: 100, ...p } : p;
    const reply = await apiInvoke(method, params, undefined, mode === "batch" ? 15000 : 90000, signal, mode === "batch" ? 256 * 1024 : undefined);
    // Earlier 1.2.7 builds ignore offset. Never splice an unpaged reply into a series.
    if (method === "wave.session" && reply.ok) {
        const page = reply.data;
        const offset = Number(p.offset ?? 0);
        const next = page?.next_offset;
        if (!page || page.offset !== offset || (next !== null && (!Number.isSafeInteger(next) || next !== offset + Number(p.limit ?? 500))))
            return { ok: false, cmd: method, error: { code: "MCP.PAGING_UNSUPPORTED",
                    message: "Inconsistent wave.session page. Update WiParse GUI and restart from offset 0." } };
    }
    return reply;
}
let cached;
export async function catalog(filter, offset, limit, refresh, signal) {
    if (refresh || !cached || cached.expires <= Date.now()) {
        const result = await apiCapabilities(undefined, signal);
        if (!result.ok)
            return result;
        const data = result.data;
        if (!Array.isArray(data?.methods) || data.methods.some(m => typeof m?.method !== "string"))
            return failure("capabilities", "MCP.INVALID_CATALOG", "Invalid GUI method catalog.");
        cached = { methods: data.methods, expires: Date.now() + 30000, contract: data.desktop_contract ?? 0 };
    }
    const map = new Map();
    for (const item of cached.methods) {
        const list = map.get(item.method) ?? [];
        list.push(item);
        map.set(item.method, list);
    }
    const rows = [...map].filter(([name]) => name.includes(filter.toLowerCase())).map(([method, list]) => {
        const read = queries.has(method);
        const reason = permission(method, "legacy")?.error?.message;
        const { schema, service_required, page, verification } = list[0];
        return { method, tool: reason ? null : read ? "wiparse_query" : "wiparse_action", reason,
            batch: batch.has(method), page, service_required, verification, schema,
            examples: list.map(x => x.params).filter(x => x !== undefined) };
    });
    return { ok: true, data: { desktop_contract: cached.contract, read_only: readOnly, host_methods: map.size,
            total: rows.length, offset, next_offset: offset + limit < rows.length ? offset + limit : null,
            examples_are_not_defaults: true, methods: rows.slice(offset, offset + limit) } };
}
