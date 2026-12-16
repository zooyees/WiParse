/** Bounded transport. No redirects or application-level retries, even on timeout. */
export interface ApiEnvelope {
    ok: boolean;
    cmd?: string;
    data?: unknown;
    error?: {
        code?: string;
        message: string;
        [key: string]: unknown;
    };
    ts?: string;
}
export declare function defaultApiUrl(): string;
export declare function failure(cmd: string, code: string, message: string, unknown?: boolean): ApiEnvelope;
export declare function apiHealth(base?: string, signal?: AbortSignal): Promise<ApiEnvelope>;
export declare function apiCapabilities(base?: string, signal?: AbortSignal): Promise<ApiEnvelope>;
export declare function apiInvoke(method: string, params?: unknown, base?: string, timeoutMs?: number, signal?: AbortSignal, max?: number): Promise<ApiEnvelope>;
