import { type ApiEnvelope } from "./http.js";
export declare const readOnly: boolean;
export declare function registerLegacyUI(methods: string[]): void;
export type Args = Record<string, unknown>;
export declare function check(method: string, p: Args, mode: "read" | "action" | "batch" | "legacy"): ApiEnvelope | undefined;
export declare function run(method: string, p: Args, mode: "read" | "action" | "batch" | "legacy", signal: AbortSignal): Promise<ApiEnvelope>;
export declare function catalog(filter: string, offset: number, limit: number, refresh: boolean, signal: AbortSignal): Promise<ApiEnvelope>;
