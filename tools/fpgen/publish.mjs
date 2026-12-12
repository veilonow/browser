// Posts the validated batch (sample_batch.json) to the shop catalog.
//   VEILO_PUBLISH_SECRET  the token from https://veilonow.io/fp.php?action=secret (admin)
//   VEILO_PUBLISH_URL     override the endpoint (default the live shop)
// Without the secret it exits 0 (the daily run still produces + uploads the artifact).
import { readFileSync } from "fs";

const URL = process.env.VEILO_PUBLISH_URL || "https://veilonow.io/fp.php?action=fp_publish";
const SECRET = process.env.VEILO_PUBLISH_SECRET || "";
if (!SECRET) {
  console.log("VEILO_PUBLISH_SECRET not set — skipping catalog publish.");
  process.exit(0);
}

const FRIENDLY = { windows: "Windows", mac: "macOS", linux: "Linux", android: "Android" };
// Generated premium devices (discrete-GPU Windows desktops) blend into the real catalog
// rather than sitting in a "Generated" bucket that reads as machine-made.
const CATEGORY = { windows: "Desktops", mac: "Desktops", linux: "Desktops", android: "Desktops" };
const HUE = { windows: "#6aa6ff", mac: "#b58bff", linux: "#ffcf6a", android: "#5fd0a0" };

const batch = JSON.parse(readFileSync("sample_batch.json", "utf8")).filter((o) => o._validation.passed);
const free = [];
const premium = [];
for (const o of batch) {
  const os = o._gen.os;
  const base = {
    code: o._gen.id,
    name: o.name,
    platform: FRIENDLY[os] || "Windows",
    platform_version: o.pin.platform_version,
    cores: o.navigator.hardware_concurrency,
    memory: o.navigator.device_memory,
    gpu_vendor: o.gpu.vendor,
    gpu_renderer: o.gpu.renderer,
  };
  if (o._gen.tier === "premium") {
    premium.push({ ...base, category: CATEGORY[os] || "Generated", brand: "Chrome" });
  } else {
    free.push({ ...base, chrome: "Chrome", gpu: o.gpu.label, tag_color: HUE[os] || "#6aa6ff" });
  }
}

const res = await fetch(URL, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ secret: SECRET, free, premium }),
});
const text = await res.text();
console.log("publish", res.status, text);
if (!res.ok) process.exit(1);
