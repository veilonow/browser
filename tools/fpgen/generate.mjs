// Veilo Browser — daily fingerprint-config generator.
// Base layer (real, weighted, daily-updated) from intoli/user-agents; GPU layer from a
// curated pool of real UNMASKED_RENDERER strings; coherent by construction; Chrome pinned
// to the engine; coherence-validated; dated and tiered. Output mirrors the app config shape
// (navigator + gpu + pin) so it drops straight into the free library / premium catalog.
//
// Usage: node generate.mjs [count]        (default 30)
import UserAgent from "user-agents";
import { writeFileSync } from "fs";
import { pathToFileURL } from "url";

const ENGINE_CHROME = "148.0.7778.215";
const ENGINE_MAJOR = "148";
const TODAY = new Date().toISOString().slice(0, 10);
const COUNT = parseInt(process.argv[2] || "30", 10);
const PREMIUM_SHARE = 0.2; // ~20% premium, ~80% free

// Target OS mix (real-world-ish desktop/mobile share). Sampling is weighted to this.
const OS_WEIGHTS = { windows: 65, mac: 18, android: 7, linux: 5 };

// Curated real UNMASKED_RENDERER strings. tier: "premium" = a specific high-end named
// device; "free" = mainstream/integrated. tier drives coherent screen + core pairing.
const GPU_POOL = {
  windows: [
    { tier: "premium", vendor: "Google Inc. (NVIDIA)", renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 4090 (0x00002684) Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "premium", vendor: "Google Inc. (NVIDIA)", renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 (0x00002786) Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "premium", vendor: "Google Inc. (AMD)", renderer: "ANGLE (AMD, AMD Radeon RX 7800 XT (0x0000747E) Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "free", vendor: "Google Inc. (NVIDIA)", renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "free", vendor: "Google Inc. (NVIDIA)", renderer: "ANGLE (NVIDIA, NVIDIA GeForce GTX 1650 Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "free", vendor: "Google Inc. (Intel)", renderer: "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "free", vendor: "Google Inc. (Intel)", renderer: "ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11 vs_5_0 ps_5_0, D3D11)" },
    { tier: "free", vendor: "Google Inc. (AMD)", renderer: "ANGLE (AMD, AMD Radeon(TM) Graphics Direct3D11 vs_5_0 ps_5_0, D3D11)" },
  ],
  mac: [
    { tier: "premium", vendor: "Google Inc. (Apple)", renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M4 Max, Unspecified Version)" },
    { tier: "premium", vendor: "Google Inc. (Apple)", renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M3 Pro, Unspecified Version)" },
    { tier: "free", vendor: "Google Inc. (Apple)", renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)" },
    { tier: "free", vendor: "Google Inc. (Apple)", renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)" },
  ],
  linux: [
    { tier: "free", vendor: "Google Inc. (AMD)", renderer: "ANGLE (AMD, AMD Radeon Graphics (radeonsi, navi23, LLVM 18.1.8, DRM 3.57), OpenGL 4.6)" },
    { tier: "free", vendor: "Google Inc. (Intel)", renderer: "ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL 4.6)" },
  ],
  android: [
    { tier: "premium", vendor: "Qualcomm", renderer: "Adreno (TM) 740" },
    { tier: "free", vendor: "Qualcomm", renderer: "Adreno (TM) 640" },
    { tier: "free", vendor: "ARM", renderer: "Mali-G710" },
  ],
};

// Screens (CSS px) + dpr, split so premium devices get larger panels.
const SCREENS = {
  windows: { premium: [[2560, 1440, 1], [3840, 2160, 1], [1920, 1080, 1]], free: [[1920, 1080, 1], [1366, 768, 1], [1536, 864, 1]] },
  mac: { premium: [[1728, 1117, 2], [1512, 982, 2]], free: [[1440, 900, 2], [1280, 800, 2], [1512, 982, 2]] },
  linux: { premium: [[2560, 1440, 1]], free: [[1920, 1080, 1], [1366, 768, 1]] },
  android: { premium: [[412, 915, 2.625], [360, 800, 3]], free: [[360, 800, 3], [393, 852, 3]] },
};
const HC = { premium: [12, 16, 24], free: [4, 6, 8, 12] };
const MEM = { premium: [8], free: [4, 8, 8] };
const PLATFORM = { windows: "Win32", mac: "MacIntel", linux: "Linux x86_64", android: "Linux armv8l" };
const PLATFORM_VERSION = { windows: "10.0.0", mac: "14.6.0", linux: "", android: "14" };
const OS_LABEL = { windows: "Windows", mac: "macOS", linux: "Linux", android: "Android" };
const CANON_UA = {
  windows: `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${ENGINE_CHROME} Safari/537.36`,
  mac: `Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${ENGINE_CHROME} Safari/537.36`,
  linux: `Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${ENGINE_CHROME} Safari/537.36`,
  android: `Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${ENGINE_CHROME} Mobile Safari/537.36`,
};

const pick = (a) => a[Math.floor(Math.random() * a.length)];
const pinChrome = (ua) => ua.replace(/Chrome\/\d+(\.\d+)*/i, `Chrome/${ENGINE_CHROME}`);

function chooseOS() {
  const total = Object.values(OS_WEIGHTS).reduce((a, b) => a + b, 0);
  let r = Math.random() * total;
  for (const [os, w] of Object.entries(OS_WEIGHTS)) { if ((r -= w) < 0) return os; }
  return "windows";
}
function osFromUA(ua) {
  if (/Android/i.test(ua)) return "android";
  if (/Windows NT/i.test(ua)) return "windows";
  if (/Mac OS X|Macintosh/i.test(ua)) return "mac";
  if (/X11|Linux/i.test(ua)) return "linux";
  return null;
}
// A real UA for this OS from the daily dataset; falls back to a canonical Chrome-148 UA.
function realUA(os) {
  const cat = os === "android" ? "mobile" : "desktop";
  for (let i = 0; i < 40; i++) {
    const ua = new UserAgent({ deviceCategory: cat }).data.userAgent;
    if (!/Chrome\/\d/.test(ua) || /iPhone|iPad|iPod/.test(ua)) continue;
    if (osFromUA(ua) === os) return pinChrome(ua);
  }
  return CANON_UA[os];
}
function niceName(renderer) {
  return renderer
    .replace(/^ANGLE \([^,]+, /, "")
    .replace(/ \(0x[0-9A-Fa-f]+\)/, "")
    .replace(/ (Direct3D11|OpenGL).*$/, "")
    .replace(/ANGLE Metal Renderer: /, "")
    .replace(/, Unspecified Version\)$/, "");
}

function makeOne() {
  const wantPremium = Math.random() < PREMIUM_SHARE;
  // Premium copies a specific real Windows computer — matches the shop's premium catalog,
  // whose display assumes the D3D11 + PCI-id renderer format. Free spans the full OS mix.
  const os = wantPremium ? "windows" : chooseOS();
  const tierPool = GPU_POOL[os].filter((g) => g.tier === (wantPremium ? "premium" : "free"));
  const pool = tierPool.length ? tierPool : GPU_POOL[os].filter((g) => g.tier === "free");
  const gpu = pick(pool);
  const tier = gpu.tier;
  const mobile = os === "android";
  const [sw, sh, dpr] = pick(SCREENS[os][tier] || SCREENS[os].free);
  return {
    name: `${OS_LABEL[os]} · ${niceName(gpu.renderer)}`,
    navigator: {
      platform: PLATFORM[os],
      hardware_concurrency: mobile ? 8 : pick(HC[tier]),
      device_memory: pick(mobile ? [4, 8] : MEM[tier]),
    },
    gpu: { vendor: gpu.vendor, renderer: gpu.renderer, label: niceName(gpu.renderer) },
    pin: { platform_version: PLATFORM_VERSION[os] },
    screen: { width: sw, height: sh, device_pixel_ratio: dpr },
    user_agent: realUA(os),
    _gen: {
      id: `gen-${TODAY.replace(/-/g, "")}-${Math.random().toString(36).slice(2, 8)}`,
      os,
      listed_at: TODAY,
      tier,
      chrome: ENGINE_MAJOR,
      source: "intoli/user-agents + curated GPU pool",
    },
  };
}

// Coherence validation: reject anything a detector would flag as internally inconsistent.
export function validate(c) {
  const os = c._gen.os;
  const r = c.gpu.renderer;
  const checks = [];
  const add = (ok, msg) => checks.push({ ok, msg });
  add(/Chrome\/148\./.test(c.user_agent), "UA Chrome version matches engine (148)");
  add(c.navigator.platform === PLATFORM[os], `navigator.platform matches ${os}`);
  add(
    (os === "windows" && /Direct3D11/.test(r)) ||
      (os === "mac" && /Apple, ANGLE Metal/.test(r)) ||
      (os === "linux" && /OpenGL/.test(r)) ||
      (os === "android" && /Adreno|Mali|PowerVR/.test(r)),
    `GPU renderer coherent with ${os}`,
  );
  add(!(/Apple/.test(r) && os !== "mac"), "no Apple GPU off mac");
  add(!(/Direct3D/.test(r) && os !== "windows"), "no Direct3D GPU off Windows");
  add([0.25, 0.5, 1, 2, 4, 8].includes(c.navigator.device_memory), `deviceMemory ${c.navigator.device_memory} is a real Chrome value (<=8)`);
  add(c.navigator.hardware_concurrency >= 2 && c.navigator.hardware_concurrency <= 32, `cores ${c.navigator.hardware_concurrency} plausible`);
  add(c.screen.width >= 320 && c.screen.height >= 480, "screen plausible");
  // The UA string must name the same OS as navigator.platform/GPU — a common detector tell.
  const uaToken = { windows: /Windows NT/, mac: /Mac OS X/, linux: /X11|Linux/, android: /Android/ }[os];
  add(uaToken ? uaToken.test(c.user_agent) : false, `UA names ${os}`);
  add(!(os !== "android" && /Mobile|Android/.test(c.user_agent)), "no mobile token on a desktop UA");
  const aspect = c.screen.width / c.screen.height;
  add(aspect >= 0.4 && aspect <= 2.5, `screen aspect ${aspect.toFixed(2)} sane`);
  return { passed: checks.every((x) => x.ok), checks };
}

// Run the batch only when invoked directly; importing the module (e.g. the test) gets
// validate()/makeOne() without writing files.
const RUN = pathToFileURL(process.argv[1] || "x").href === import.meta.url;
if (RUN) {
const out = [];
for (let i = 0; i < COUNT; i++) {
  const c = makeOne();
  out.push({ ...c, _validation: validate(c) });
}

writeFileSync("sample_batch.json", JSON.stringify(out, null, 2));

const pass = out.filter((o) => o._validation.passed).length;
const byOs = {};
const byTier = { free: 0, premium: 0 };
for (const o of out) { byOs[o._gen.os] = (byOs[o._gen.os] || 0) + 1; byTier[o._gen.tier]++; }
let md = `# Veilo Browser — generated fingerprint batch\n\n`;
md += `Date ${TODAY} · engine Chrome ${ENGINE_CHROME} · source intoli/user-agents (real, daily, weighted) + curated real GPU pool\n\n`;
md += `Batch ${out.length} · valid ${pass}/${out.length} · tiers ${byTier.free} free / ${byTier.premium} premium · OS mix ${Object.entries(byOs).map(([k, v]) => `${k} ${v}`).join(", ")}\n\n`;
md += `| # | Tier | Name | platform | cores | mem | screen | WebGL renderer | valid |\n|---|---|---|---|---|---|---|---|---|\n`;
out.forEach((o, i) => {
  md += `| ${i + 1} | ${o._gen.tier} | ${o.name} | ${o.navigator.platform} | ${o.navigator.hardware_concurrency} | ${o.navigator.device_memory} | ${o.screen.width}x${o.screen.height}@${o.screen.device_pixel_ratio}x | ${o.gpu.renderer} | ${o._validation.passed ? "PASS" : "FAIL: " + o._validation.checks.filter((c) => !c.ok).map((c) => c.msg).join("; ")} |\n`;
});
writeFileSync("sample_batch.md", md);
console.log(`Generated ${out.length}: ${pass} valid · ${byTier.free} free / ${byTier.premium} premium · OS ${JSON.stringify(byOs)}`);
}

export { makeOne };
