// Proves the coherence gate rejects the incoherent combos a detector would flag.
// Run: node --test
import { test } from "node:test";
import assert from "node:assert/strict";
import { validate, makeOne } from "./generate.mjs";

const good = () => ({
  _gen: { os: "windows" },
  navigator: { platform: "Win32", hardware_concurrency: 12, device_memory: 8 },
  gpu: { vendor: "Google Inc. (NVIDIA)", renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)" },
  screen: { width: 1920, height: 1080 },
  user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.7778.215 Safari/537.36",
});

test("a coherent Windows config passes", () => {
  assert.equal(validate(good()).passed, true);
});

test("Apple GPU on a Windows platform is rejected", () => {
  const c = good();
  c.gpu = { vendor: "Google Inc. (Apple)", renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M3 Pro, Unspecified Version)" };
  assert.equal(validate(c).passed, false);
});

test("deviceMemory above Chrome's 8 GB cap is rejected", () => {
  const c = good();
  c.navigator.device_memory = 16;
  assert.equal(validate(c).passed, false);
});

test("a UA that names the wrong OS is rejected", () => {
  const c = good();
  c.user_agent = c.user_agent.replace("Windows NT 10.0; Win64; x64", "Macintosh; Intel Mac OS X 10_15_7");
  assert.equal(validate(c).passed, false);
});

test("a mobile token on a desktop UA is rejected", () => {
  const c = good();
  c.user_agent = c.user_agent.replace("Safari/537.36", "Mobile Safari/537.36");
  assert.equal(validate(c).passed, false);
});

test("a stale (non-engine) Chrome version is rejected", () => {
  const c = good();
  c.user_agent = c.user_agent.replace("Chrome/148.0.7778.215", "Chrome/140.0.0.0");
  assert.equal(validate(c).passed, false);
});

test("1000 generated configs are all coherent", () => {
  for (let i = 0; i < 1000; i++) {
    const c = makeOne();
    const v = validate(c);
    assert.ok(v.passed, `generated config failed: ${JSON.stringify(c)} -> ${v.checks.filter((x) => !x.ok).map((x) => x.msg).join("; ")}`);
  }
});
