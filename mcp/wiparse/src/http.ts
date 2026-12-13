/** Direct HTTP client for WiParse GUI embedded API (C+E). */

export interface ApiEnvelope {
  ok: boolean;
  cmd?: string;
  data?: unknown;
  error?: { code?: string; message: string };
  ts?: string;
}

export function defaultApiUrl(): string {
  return (process.env.WIPARSE_URL ?? "http://127.0.0.1:7878").replace(/\/$/, "");
}

const resultGuide = "MCP cannot save result files. For parse.file page with limit, offset and next_offset. For wave.session narrow from/to. A local user may run WiParse CLI --local --result-file NEW.json with read-only parse, session or wave session. Inspect state before retrying actions.";

async function readJson(res: Response): Promise<unknown> {
  const reader = res.body?.getReader();
  if (!reader) throw new Error("Missing HTTP response body");
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let size = 0, text = "";
  try {
    for (;;) {
      const {value, done} = await reader.read();
      if (done) break;
      size += value.length;
      if (size > 16 * 1024 * 1024) {
        await reader.cancel();
        throw new Error("Response exceeds 16 MiB. " + resultGuide);
      }
      text += decoder.decode(value, {stream:true});
    }
    text += decoder.decode();
  } finally { reader.releaseLock(); }
  try {
    return JSON.parse(text);
  } catch {
    throw new Error(`invalid API JSON (HTTP ${res.status})`);
  }
}

export async function apiHealth(baseUrl = defaultApiUrl()): Promise<ApiEnvelope> {
  const res = await fetch(`${baseUrl}/v1/health`, { signal: AbortSignal.timeout(30_000) });
  const body = (await readJson(res)) as ApiEnvelope;
  return body;
}

export async function apiCapabilities(baseUrl = defaultApiUrl()): Promise<ApiEnvelope> {
  const res = await fetch(`${baseUrl}/v1/capabilities`, { signal: AbortSignal.timeout(30_000) });
  return (await readJson(res)) as ApiEnvelope;
}

export async function apiInvoke(
  method: string,
  params: unknown = {},
  baseUrl = defaultApiUrl(),
  timeoutMs = 90_000,
): Promise<ApiEnvelope> {
  if (params && typeof params === "object" && Object.prototype.hasOwnProperty.call(params, "result_file")) {
    return {ok:false, cmd:method, error:{code:"RESULT.LOCAL_ONLY", message:"Not dispatched. " + resultGuide}};
  }
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(`${baseUrl}/v1/invoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ method, params }),
      signal: ctrl.signal,
    });
    return (await readJson(res)) as ApiEnvelope;
  } catch (e) {
    if (ctrl.signal.aborted) throw new Error("Invoke timed out; outcome unknown. Inspect job before retrying.");
    throw e;
  } finally {
    clearTimeout(timer);
  }
}
