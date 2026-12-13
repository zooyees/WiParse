import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const runner = fileURLToPath(new URL("../runner.mjs", import.meta.url));
const hash = file => createHash("sha256").update(fs.readFileSync(file)).digest("hex");

test("the Hub's selected source survives runner rediscovery or fails closed", t => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "wiparse hub identity "));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const root = path.join(tmp, "local");
  const market = path.join(tmp, "market");
  const active = path.join(market, "active");
  const manifest = { id: "offline", name: "Offline", type: "custom", report_name: "example" };
  function install(dir, raw) {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, "index.mjs"), "throw new Error('must never import')");
    const file = path.join(dir, "plugin.json");
    fs.writeFileSync(file, JSON.stringify(raw));
    return file;
  }
  const localFile = install(path.join(root, "offline"), manifest);
  const marketFile = install(active, manifest);
  const data = path.join(tmp, "data");
  // A run-only manifest rejects preflight before the runner probes an endpoint.
  const invoke = (...extra) => {
    const child = spawnSync(process.execPath, [
      runner, "--plugins-root", root, "--marketplace-dir", market, "--data-root", data,
      "--plugin", "offline", "--lifecycle", "preflight", ...extra,
    ], { encoding: "utf8", windowsHide: true, timeout: 15000 });
    assert.ifError(child.error);
    assert.notEqual(child.status, 0);
    assert.equal(fs.existsSync(data), false);
    return child.stderr;
  };
  const pin = ["--expected-manifest", localFile, hash(localFile)];
  assert.match(invoke(), /does not declare capability 'preflight'/);
  assert.match(invoke(...pin), /does not declare capability 'preflight'/);
  assert.match(invoke("--expected-manifest", localFile, "bad"), /PLUGIN.INVALID_IDENTITY/);
  fs.writeFileSync(path.join(market, "registry.json"), JSON.stringify({
    plugins: { offline: { active: "1", versions: { "1": { dir: active } } } },
  }));
  assert.match(invoke(...pin), /PLUGIN.SOURCE_CHANGED/); // Identical bytes, different winner.
  const marketPin = ["--expected-manifest", marketFile, hash(marketFile)];
  assert.match(invoke(...marketPin), /does not declare capability 'preflight'/);
  install(active, { ...manifest, version: "2" });
  assert.match(invoke(...marketPin), /PLUGIN.SOURCE_CHANGED/);
  // This passes the GUI's fast checks, but runner rejects the extra output field.
  install(active, { ...manifest, outputs: [{ id: "x", view: "invalid" }] });
  assert.match(invoke("--expected-manifest", marketFile, hash(marketFile)), /PLUGIN.SOURCE_CHANGED/);
});
