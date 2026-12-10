//! Per-profile WebGL graphics card for Windows. The engine spoofs GPU strings only on
//! Linux, so on Windows every profile would report the machine's real card. A tiny
//! extension, written into the profile, reports a card picked from the profile seed.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// (unmasked vendor, unmasked renderer) as Chrome on that OS reports them through ANGLE.
const WINDOWS_GPUS: &[(&str, &str)] = &[
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 (0x00002504) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce RTX 3070 (0x00002484) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce RTX 4060 (0x00002882) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 (0x00002786) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce GTX 1650 (0x00001F82) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 SUPER (0x000021C4) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (NVIDIA)", "ANGLE (NVIDIA, NVIDIA GeForce RTX 3050 Laptop GPU (0x000025A2) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) UHD Graphics 620 (0x00005917) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) UHD Graphics 630 (0x00003E92) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) UHD Graphics (0x00009B41) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x0000A7A0) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (Intel)", "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x000046A6) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (AMD)", "ANGLE (AMD, AMD Radeon(TM) Graphics (0x00001638) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (AMD)", "ANGLE (AMD, AMD Radeon RX 580 2048SP (0x00006FDF) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
    ("Google Inc. (AMD)", "ANGLE (AMD, AMD Radeon RX 6600 (0x000073FF) Direct3D11 vs_5_0 ps_5_0, D3D11)"),
];

const MAC_GPUS: &[(&str, &str)] = &[
    ("Google Inc. (Apple)", "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)"),
    ("Google Inc. (Apple)", "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)"),
    ("Google Inc. (Apple)", "ANGLE (Apple, ANGLE Metal Renderer: Apple M3, Unspecified Version)"),
    ("Google Inc. (Apple)", "ANGLE (Apple, ANGLE Metal Renderer: Apple M2 Pro, Unspecified Version)"),
];

/// The card a profile reports, stable for its seed; Mac presets get Apple GPUs.
pub fn gpu_for(seed: u32, engine_platform: Option<&str>) -> (&'static str, &'static str) {
    let list = if engine_platform == Some("macos") { MAC_GPUS } else { WINDOWS_GPUS };
    // Mix the seed so neighbouring seeds don't land on neighbouring cards.
    let mixed = seed.wrapping_mul(0x9E37_79B1).rotate_left(13);
    list[mixed as usize % list.len()]
}

/// Page script: answers the two unmasked-GPU queries and hides the patch from toString.
pub fn page_script(vendor: &str, renderer: &str) -> String {
    let v = serde_json::to_string(vendor).unwrap_or_default();
    let r = serde_json::to_string(renderer).unwrap_or_default();
    format!(
        r#"(() => {{
  const VENDOR = {v}, RENDERER = {r};
  const patched = new WeakMap();
  const nativeToString = Function.prototype.toString;
  const toStringProxy = new Proxy(nativeToString, {{
    apply(target, self, args) {{
      return patched.has(self) ? patched.get(self) : Reflect.apply(target, self, args);
    }},
  }});
  patched.set(toStringProxy, nativeToString.call(nativeToString));
  Function.prototype.toString = toStringProxy;
  for (const proto of [self.WebGLRenderingContext?.prototype, self.WebGL2RenderingContext?.prototype]) {{
    if (!proto) continue;
    const original = proto.getParameter;
    const wrapped = new Proxy(original, {{
      apply(target, ctx, args) {{
        if (args[0] === 0x9245) return VENDOR;
        if (args[0] === 0x9246) return RENDERER;
        return Reflect.apply(target, ctx, args);
      }},
    }});
    patched.set(wrapped, nativeToString.call(original));
    Object.defineProperty(proto, "getParameter", {{ value: wrapped, writable: true, configurable: true, enumerable: true }});
  }}
}})();
"#
    )
}

const MANIFEST: &str = r#"{
  "manifest_version": 3,
  "name": "Veilo profile",
  "version": "1.0",
  "content_scripts": [{
    "matches": ["<all_urls>"],
    "js": ["gpu.js"],
    "run_at": "document_start",
    "all_frames": true,
    "match_about_blank": true,
    "match_origin_as_fallback": true,
    "world": "MAIN"
  }]
}
"#;

/// Writes (or refreshes) the profile's extension folder and returns it for --load-extension.
pub fn write_extension(user_data_dir: &Path, vendor: &str, renderer: &str) -> Result<PathBuf> {
    write_extension_with(user_data_dir, vendor, renderer, "")
}

/// Same, with more page script after the GPU patch (phone profiles add theirs).
pub fn write_extension_with(user_data_dir: &Path, vendor: &str, renderer: &str, extra: &str) -> Result<PathBuf> {
    let dir = user_data_dir.join("veilo-profile-ext");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("manifest.json"), MANIFEST)?;
    std::fs::write(dir.join("gpu.js"), page_script(vendor, renderer) + extra)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_card_and_seeds_spread_across_vendors() {
        assert_eq!(gpu_for(42, Some("windows")), gpu_for(42, Some("windows")));
        let vendors: std::collections::HashSet<_> =
            (0..200u32).map(|s| gpu_for(s.wrapping_mul(7919), Some("windows")).0).collect();
        assert_eq!(vendors.len(), 3, "NVIDIA, Intel and AMD should all appear");
        assert!(gpu_for(7, Some("macos")).1.contains("Apple"));
    }

    /// Writes a sample extension for a manual browser check: VEILO_GPU_EXT_OUT=/dir
    #[test]
    #[ignore]
    fn write_sample_extension() {
        let out = std::path::PathBuf::from(std::env::var("VEILO_GPU_EXT_OUT").unwrap());
        let (v, r) = gpu_for(1234, Some("windows"));
        println!("{}", write_extension(&out, v, r).unwrap().display());
    }

    #[test]
    fn script_embeds_strings_as_js_literals() {
        let js = page_script("Google Inc. (Intel)", r#"ANGLE ("quoted")"#);
        assert!(js.contains(r#"const VENDOR = "Google Inc. (Intel)", RENDERER = "ANGLE (\"quoted\")";"#));
    }
}
