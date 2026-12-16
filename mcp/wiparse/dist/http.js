export function defaultApiUrl() {
    return (process.env.WIPARSE_URL ?? "http://127.0.0.1:7878").replace(/\/$/, "");
}
const MiB = 1024 * 1024;
export function failure(cmd, code, message, unknown = false) {
    return { ok: false, cmd, error: { code, message, outcome: unknown ? "unknown" : "not_dispatched",
            ...(unknown ? { hint: "Do not replay actions. Check status, run or job receipt first." } : {}) } };
}
async function readJson(res, max) {
    const reader = res.body?.getReader();
    if (!reader)
        throw new Error("Missing HTTP response body");
    const decoder = new TextDecoder("utf-8", { fatal: true });
    let size = 0, text = "";
    try {
        for (;;) {
            const { value, done } = await reader.read();
            if (done)
                break;
            size += value.length;
            if (size > max)
                throw new Error("Response too large; reduce limit or use a narrower time range.");
            text += decoder.decode(value, { stream: true });
        }
        text += decoder.decode();
    }
    catch (e) {
        await reader.cancel().catch(() => { });
        throw e;
    }
    finally {
        reader.releaseLock();
    }
    let v;
    try {
        v = JSON.parse(text);
    }
    catch {
        throw new Error("Invalid API JSON");
    }
    if (typeof v?.ok !== "boolean" || (v.ok && (!res.ok || !("data" in v))) ||
        (!v.ok && typeof v.error?.message !== "string"))
        throw new Error("Invalid API envelope");
    return v;
}
let active = 0;
async function request(base, path, cmd, timeout, signal, body, max = 16 * MiB) {
    if (signal?.aborted)
        return failure(cmd, "MCP.CANCELLED", "Cancelled before dispatch.");
    if (active >= 8)
        return failure(cmd, "MCP.BUSY", "Eight requests in flight; wait for a free slot.");
    let url;
    try {
        const origin = new URL(base);
        if (!["http:", "https:"].includes(origin.protocol) || origin.username || origin.password || origin.search || origin.hash)
            throw new Error();
        url = new URL(base.replace(/\/$/, "") + path);
    }
    catch {
        return failure(cmd, "MCP.URL", "Invalid WIPARSE_URL. Use a trusted HTTP(S) base URL without credentials.");
    }
    const ctrl = new AbortController();
    const abort = () => ctrl.abort();
    const timer = setTimeout(abort, timeout);
    signal?.addEventListener("abort", abort, { once: true });
    active++;
    let status = 0;
    try {
        const response = await fetch(url, { redirect: "error", signal: ctrl.signal, ...(body ? {
                method: "POST", headers: { "Content-Type": "application/json" }, body
            } : {}) });
        status = response.status;
        const v = await readJson(response, max);
        if (v.ok && v.cmd && v.cmd !== cmd && !(cmd === "serial.status" && v.cmd === "serial.monitor.status")
            && !(cmd === "ui.state" && v.cmd === "system.ui.state") && !(cmd === "system.ui.state" && v.cmd === "ui.state")
            && !(cmd === "serial.read" && v.cmd === "log.lines.get")) {
            throw new Error("Unexpected reply method");
        }
        if (!v.ok && /timeout|timed out|outcome unknown/i.test(v.error.message)) {
            v.error.outcome = "unknown";
            v.error.hint = "Inspect actual state before retrying. No automatic replay.";
        }
        return v;
    }
    catch (e) {
        const code = signal?.aborted ? "MCP.CANCELLED" : ctrl.signal.aborted ? "MCP.TIMEOUT" : status ? "MCP.RESPONSE" : "MCP.TRANSPORT";
        return failure(cmd, code, ctrl.signal.aborted ? "Stopped waiting." : status ?
            "HTTP " + status + " " + (e instanceof Error ? e.message : "invalid response") :
            "Unable to reach GUI. Check WiParse and WIPARSE_URL; redirects are disabled.", !!body);
    }
    finally {
        active--;
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
    }
}
export function apiHealth(base = defaultApiUrl(), signal) {
    return request(base, "/v1/health", "health", 5000, signal);
}
export function apiCapabilities(base = defaultApiUrl(), signal) {
    return request(base, "/v1/capabilities", "capabilities", 5000, signal, undefined, 2 * MiB);
}
export async function apiInvoke(method, params = {}, base = defaultApiUrl(), timeoutMs = 90000, signal, max = 16 * MiB) {
    if (params && typeof params === "object" && Object.hasOwn(params, "result_file"))
        return failure(method, "RESULT.LOCAL_ONLY", "MCP cannot save result files. Page with limit and offset, or use local CLI --result-file.");
    const body = JSON.stringify({ method, params });
    if (Buffer.byteLength(body) > 4 * MiB)
        return failure(method, "MCP.REQUEST_LIMIT", "Request exceeds 4 MiB.");
    return request(base, "/v1/invoke", method, timeoutMs, signal, body, max);
}
