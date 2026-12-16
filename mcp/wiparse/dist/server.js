import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { z } from "zod";
import { createRequire } from "node:module";
import { failure } from "./http.js";
import { catalog, check, registerLegacyUI, run } from "./policy.js";
const packageVersion = createRequire(import.meta.url)("../package.json").version;
export function createServer() {
    const server = new McpServer({
        name: "wiparse",
        version: packageVersion,
    });
    function compact(body) {
        return {
            ...(!body.ok ? { isError: true } : {}),
            content: [{ type: "text", text: JSON.stringify(body) }],
        };
    }
    async function invoke(signal, method, params = {}) {
        return compact(await run(method, params, "legacy", signal));
    }
    server.tool("wiparse_brief", "WiParse compact live brief (phase, counts, alerts, notables). Poll this; do not read serial files.", {
        since_row: z.number().int().nonnegative().optional().default(0),
        detail: z.enum(["qi", "m", "alerts"]).optional(),
    }, async ({ since_row, detail }, { signal }) => invoke(signal, "log.brief", { since_row, detail }));
    server.tool("wiparse_test", "Closed-loop test on the GUI. start needs a JSON plan; status/abort/pack for the run.", {
        action: z.enum(["start", "status", "abort", "pack"]),
        plan: z.record(z.unknown()).optional().describe("TestPlan JSON for start"),
        port: z.string().optional(),
        baud: z.number().int().positive().optional(),
        reason: z.string().optional(),
    }, async ({ action, plan, port, baud, reason }, { signal }) => {
        if (action === "start") {
            if (!plan) {
                return compact({ ok: false, error: { message: "start requires plan" } });
            }
            return invoke(signal, "test.start", { plan, port, baud });
        }
        if (action === "abort") {
            return invoke(signal, "test.abort", { reason: reason ?? "user" });
        }
        if (action === "pack") {
            return invoke(signal, "test.pack", {});
        }
        return invoke(signal, "test.status", {});
    });
    server.tool("wiparse_select", "Set GUI serial port/baud without opening. Stop the monitor first if it is running.", {
        port: z.string().optional(),
        baud: z.number().int().positive().optional(),
    }, async ({ port, baud }, { signal }) => {
        if (!port && baud == null) {
            return compact({ ok: false, error: { message: "port or baud required" } });
        }
        return invoke(signal, "serial.select", { port, baud });
    });
    server.tool("wiparse_send", "Queue hex on the GUI serial monitor (prefer plan macros over ad-hoc hex).", { hex: z.string().describe("Hex bytes, e.g. AA55") }, async ({ hex }, { signal }) => invoke(signal, "serial.send", { hex }));
    server.tool("wiparse_report_pack", "Evidence-pack summary only (paths + brief + correlate). Write the report from this; do not open serial.txt.", {}, async (_, { signal }) => invoke(signal, "test.pack", {}));
    const UI_METHODS = {
        state: "ui.state",
        show: "ui.show",
        panels: "ui.panels",
        prefs: "ui.prefs",
        "serial.open": "ui.serial.open",
        "serial.close": "ui.serial.close",
        "serial.clear": "ui.serial.clear",
        "serial.filter": "ui.serial.filter",
        "serial.tab": "ui.serial.tab",
        "serial.name": "ui.serial.name",
        "serial.browser": "ui.serial.browser",
        "wave.open": "ui.wave.open",
        "wave.close": "ui.wave.close",
        "wave.select": "ui.wave.select",
        "wave.browser": "ui.wave.browser",
        "wave.bus": "ui.wave.bus",
        "wave.cursor": "ui.wave.cursor",
        "wave.fit": "ui.wave.fit",
        "calc.get": "ui.calc.get",
        "calc.set": "ui.calc.set",
        "instrument.select": "ui.instrument.select",
        "instrument.scan": "instrument.scan",
        "instrument.list": "instrument.list",
        "instrument.overview": "instrument.overview",
        "instrument.connect": "instrument.connect",
        "instrument.connect_all": "instrument.connect_all",
        "instrument.disconnect": "instrument.disconnect",
        "instrument.measure": "instrument.measure",
        "instrument.capture": "instrument.capture",
        "instrument.waveform": "instrument.waveform",
        "instrument.waveform_source": "instrument.waveform_source",
        "instrument.job.get": "instrument.job.get",
        "test_tool.run.control": "ui.test_tool.run.control",
        "instrument.command": "instrument.command",
        "agent.tasks": "agent.tasks",
        "report.open": "ui.report.open",
        "report.browser": "ui.report.browser",
        "project.list": "ui.project.list",
        "project.select": "ui.project.select",
        "project.create": "ui.project.create",
        "project.add_test": "ui.project.add_test",
        "project.remove_test": "ui.project.remove_test",
        "test_tool.run": "ui.test_tool.run",
        "test_tool.stop": "ui.test_tool.stop",
        "test_tool.config.validate": "ui.test_tool.config.validate",
        "test_tool.config.list": "ui.test_tool.config.list",
        "test_tool.config.get": "ui.test_tool.config.get",
        "test_tool.config.create": "ui.test_tool.config.create",
        "test_tool.config.save": "ui.test_tool.config.save",
        "test_tool.config.duplicate": "ui.test_tool.config.duplicate",
        "test_tool.config.archive": "ui.test_tool.config.archive",
        "test_tool.config.restore": "ui.test_tool.config.restore",
        "test_tool.config.import": "ui.test_tool.config.import",
        "test_tool.config.export": "ui.test_tool.config.export",
        "test_tool.config.batch": "ui.test_tool.config.batch",
        "test_tool.config.archives": "ui.test_tool.config.archives",
        "test_tool.project.get": "ui.test_tool.project.get",
        "test_tool.project.save": "ui.test_tool.project.save",
        "test_tool.project.validate": "ui.test_tool.project.validate",
        "test_tool.project.migration.preview": "ui.test_tool.project.migration.preview",
        "test_tool.project.migration.commit": "ui.test_tool.project.migration.commit",
        "test_tool.result.get": "ui.test_tool.result.get",
        "test_tool.matrix.get": "ui.test_tool.matrix.get",
        "test_tool.preflight.state": "ui.test_tool.preflight.state",
        "test_tool.browser": "ui.test_tool.browser",
    };
    registerLegacyUI(Object.values(UI_METHODS));
    server.tool("wiparse_ui", "Drive WiParse.exe: tabs, panels, serial/wave/calc, instruments, Testing Hub project, and Test Report. Poll instrument.overview for device inventory and latest readings. report.open previews Markdown, JSON/JSONL, images, or embedded waveforms (no file body). project.* shares apps.project.active_id with Hub. instrument.command accepts Probe*/Bridge*. Use GUI 1.1.31+ for the updated report viewer.", {
        op: z.enum(Object.keys(UI_METHODS)),
        tab: z
            .enum([
            "serial",
            "calculator",
            "instruments",
            "waveform",
            "data_analysis",
            "test_report",
            "test_tool",
        ])
            .optional()
            .describe("For op=show; also accepted inside params.tab"),
        params: z
            .record(z.unknown())
            .optional()
            .describe("Op params. instrument.overview: {}. instrument.command: {device_id, command}. project.list: {}. project.select/create: {id} (+ name). project.add_test/remove_test: {id}. report.open: {path, view?, overlay?}; omit view for automatic file type; JSON/JSONL opens in the report viewer. Path must be under the active project; never dumps file bodies. test_tool.run: {id, preflight?, params?} (params overlay Hub form, e.g. {port, triggers}). test_tool.stop: {}."),
    }, async ({ op, tab, params }, { signal }) => {
        const method = UI_METHODS[op];
        const payload = { ...(params ?? {}) };
        if (tab != null && payload.tab == null) {
            payload.tab = tab;
        }
        return invoke(signal, method, payload);
    });
    server.tool("wiparse_catalog", "Discover methods on the running GUI. Filter by serial, log, data, wave, report, instrument, testing, calc etc. Follow next_offset. Examples are not defaults. Refresh after upgrades.", { filter: z.string().max(96).default(""), offset: z.number().int().min(0).max(10000).default(0),
        limit: z.number().int().min(1).max(32).default(12), refresh: z.boolean().default(false) }, { readOnlyHint: true }, async ({ filter, offset, limit, refresh }, { signal }) => compact(await catalog(filter, offset, limit, refresh, signal)));
    const call = { method: z.string().min(1).max(96), params: z.record(z.unknown()).default({}) };
    server.tool("wiparse_query", "Inspect or compute using wiparse_catalog methods: serial.view, serial.plot.status, events.page, log.files/analyze, wave.channels/measure/timing/frames, report.inspect/read/search, data.inspect/extract/statistics, testing.status/cases, instrument.job.get, calc.evaluate. Use cursor or next_offset. Never treat partial or pending as complete.", call, { readOnlyHint: true }, async ({ method, params }, { signal }) => compact(await run(method, params, "read", signal)));
    server.tool("wiparse_action", "User-authorized changes from wiparse_catalog. serial.plot uses active serial.view view_id, scope all/selection/search/range and optional fields [{name,rule,unit}]. Also serial.search/jump, data.present, wave.decode, GUI and device actions. Never repeat unknown outcomes. Check receipts.", call, { readOnlyHint: false, destructiveHint: true, idempotentHint: false }, async ({ method, params }, { signal }) => compact(await run(method, params, "action", signal)));
    server.tool("wiparse_batch", "1-8 independent queries marked batch by wiparse_catalog, ordered results. Not an atomic snapshot. Check each ok. Actions and cursor jobs rejected before dispatch.", { calls: z.array(z.object(call).strict()).min(1).max(8) }, { readOnlyHint: true }, async ({ calls }, { signal }) => {
        for (const { method, params } of calls) {
            const rejected = check(method, params, "batch");
            if (rejected)
                return compact(rejected);
        }
        if (Buffer.byteLength(JSON.stringify(calls)) > 256 * 1024)
            return compact(failure("batch", "MCP.BATCH_LIMIT", "Use smaller requests."));
        const results = [];
        for (let i = 0; i < calls.length; i += 3) {
            results.push(...await Promise.all(calls.slice(i, i + 3).map(c => run(c.method, c.params, "batch", signal))));
            if (signal.aborted)
                break;
        }
        const ok = results.length === calls.length && results.every(v => v.ok);
        return compact({ ok, data: { results }, ...(!ok ? { error: { code: "MCP.PARTIAL", message: "Inspect individual results." } } : {}) });
    });
    return server;
}
