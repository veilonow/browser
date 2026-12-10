//! iPhone, iPad and Android phone profiles. The engine only knows desktop platforms, so a
//! mobile profile runs with the device's User-Agent and window size, and the profile
//! extension makes the page see the phone: screen, pixel ratio, touch, platform, GPU.

use serde_json::{json, Map, Value};

pub struct MobileDevice {
    pub id: &'static str,
    pub label: &'static str,
    /// "iOS" or "Android": the library platform.
    pub os: &'static str,
    pub width: u32,
    pub height: u32,
    pub dpr: f32,
    pub cores: u32,
    pub gpu_vendor: &'static str,
    pub gpu_renderer: &'static str,
    /// Android model for userAgentData; iPad presents itself as a Mac like real iPadOS.
    pub model: &'static str,
    pub ipad: bool,
}

// Safari 26 freezes the OS token (18_7 from iOS 26.2 on) and reports its own version.
const IOS_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.3 Mobile/15E148 Safari/604.1";
const IPADOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.3 Safari/605.1.15";

const fn ios(id: &'static str, label: &'static str, width: u32, height: u32, dpr: f32) -> MobileDevice {
    MobileDevice { id, label, os: "iOS", width, height, dpr, cores: 6, gpu_vendor: "Apple Inc.", gpu_renderer: "Apple GPU", model: "", ipad: false }
}
const fn ipad(id: &'static str, label: &'static str, width: u32, height: u32) -> MobileDevice {
    MobileDevice { id, label, os: "iOS", width, height, dpr: 2.0, cores: 8, gpu_vendor: "Apple Inc.", gpu_renderer: "Apple GPU", model: "", ipad: true }
}
const fn android(id: &'static str, label: &'static str, model: &'static str, width: u32, height: u32, dpr: f32,
                 gpu_vendor: &'static str, gpu_renderer: &'static str) -> MobileDevice {
    MobileDevice { id, label, os: "Android", width, height, dpr, cores: 8, gpu_vendor, gpu_renderer, model, ipad: false }
}

pub const DEVICES: &[MobileDevice] = &[
    ios("iphone-se-3", "iPhone SE (3rd gen)", 375, 667, 2.0),
    ios("iphone-13", "iPhone 13", 390, 844, 3.0),
    ios("iphone-14", "iPhone 14", 390, 844, 3.0),
    ios("iphone-15", "iPhone 15", 393, 852, 3.0),
    ios("iphone-15-pro-max", "iPhone 15 Pro Max", 430, 932, 3.0),
    ios("iphone-16", "iPhone 16", 393, 852, 3.0),
    ios("iphone-16-pro", "iPhone 16 Pro", 402, 874, 3.0),
    ios("iphone-16-pro-max", "iPhone 16 Pro Max", 440, 956, 3.0),
    ipad("ipad-air-11-m2", "iPad Air 11 (M2)", 820, 1180),
    ipad("ipad-pro-13-m4", "iPad Pro 13 (M4)", 1032, 1376),
    android("pixel-8", "Google Pixel 8", "Pixel 8", 412, 915, 2.625, "ARM", "Mali-G715"),
    android("pixel-9", "Google Pixel 9", "Pixel 9", 412, 924, 2.625, "ARM", "Mali-G715"),
    android("galaxy-s24", "Samsung Galaxy S24", "SM-S921B", 360, 780, 3.0, "Qualcomm", "Adreno (TM) 750"),
    android("galaxy-s23", "Samsung Galaxy S23", "SM-S911B", 360, 780, 3.0, "Qualcomm", "Adreno (TM) 740"),
    android("galaxy-a54", "Samsung Galaxy A54", "SM-A546B", 412, 892, 2.625, "ARM", "Mali-G68"),
    android("redmi-note-13", "Xiaomi Redmi Note 13", "23129RAA4G", 393, 873, 2.75, "Qualcomm", "Adreno (TM) 610"),
];

pub fn device(id: &str) -> Option<&'static MobileDevice> {
    DEVICES.iter().find(|d| d.id == id)
}

/// The mobile device a stored profile runs as, if any.
pub fn device_of(cfg: &Map<String, Value>) -> Option<&'static MobileDevice> {
    cfg.get("mobile").and_then(|m| m.get("device")).and_then(Value::as_str).and_then(device)
}

impl MobileDevice {
    pub fn user_agent(&self) -> String {
        match self.os {
            "iOS" if self.ipad => IPADOS_UA.to_string(),
            "iOS" => IOS_UA.to_string(),
            _ => format!(
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Mobile Safari/537.36",
                crate::engine::ENGINE_VERSION.split('.').next().unwrap_or("148")
            ),
        }
    }

    /// Library payload; `mobile.device` is what launch looks up.
    pub fn preset_payload(&self) -> Value {
        let platform = match self.os { "iOS" if self.ipad => "MacIntel", "iOS" => "iPhone", _ => "Android" };
        let mut p = json!({
            "name": self.label,
            "navigator": { "platform": platform, "hardware_concurrency": self.cores },
            "mobile": { "device": self.id },
            "pin": { "hardware_concurrency": self.cores, "device_memory": 8 },
            "gpu": { "vendor": self.gpu_vendor, "renderer": self.gpu_renderer },
        });
        if self.os == "Android" {
            p["client_hints"] = json!({ "brand": "Chrome" });
        }
        p
    }

    /// Switches added on top of the engine's: the device's UA and a phone-sized window.
    pub fn launch_args(&self) -> Vec<String> {
        vec![
            format!("--user-agent={}", self.user_agent()),
            // Height adds room for the tab strip and address bar.
            format!("--window-size={},{}", self.width, self.height + 88),
            "--touch-events=enabled".to_string(),
        ]
    }

    /// Page script appended to the profile extension.
    pub fn page_script(&self) -> String {
        let is_ios = self.os == "iOS";
        let cfg = json!({
            "ua": self.user_agent(),
            "platform": match self.os { "iOS" if self.ipad => "MacIntel", "iOS" => "iPhone", _ => "Linux armv81" },
            "vendor": if is_ios { "Apple Computer, Inc." } else { "Google Inc." },
            "width": self.width, "height": self.height, "dpr": self.dpr,
            "cores": self.cores, "ios": is_ios, "model": self.model,
            "major": crate::engine::ENGINE_VERSION.split('.').next().unwrap_or("148"),
        });
        format!(r#"(() => {{
  const D = {cfg};
  // Getters must print like native ones; chain onto Function.prototype.toString.
  const fakes = new WeakMap();
  const nativeToString = Function.prototype.toString;
  const toStringProxy = new Proxy(nativeToString, {{
    apply: (t, self, args) => fakes.has(self) ? fakes.get(self) : Reflect.apply(t, self, args),
  }});
  fakes.set(toStringProxy, "function toString() {{ [native code] }}");
  Function.prototype.toString = toStringProxy;
  const def = (obj, key, value) => {{
    const get = {{ get [key]() {{ return value; }} }};
    const getter = Object.getOwnPropertyDescriptor(get, key).get;
    fakes.set(getter, `function get ${{key}}() {{ [native code] }}`);
    try {{ Object.defineProperty(obj, key, {{ get: getter, configurable: true, enumerable: true }}); }} catch (e) {{}}
  }};
  const N = Navigator.prototype;
  def(N, "userAgent", D.ua);
  def(N, "appVersion", D.ua.replace(/^Mozilla\//, ""));
  def(N, "platform", D.platform);
  def(N, "vendor", D.vendor);
  def(N, "maxTouchPoints", 5);
  def(N, "hardwareConcurrency", D.cores);
  if (D.ios) {{
    // Safari has neither property at all, so `in` must be false too.
    try {{ delete N.userAgentData; delete N.deviceMemory; }} catch (e) {{}}
  }} else {{
    const brands = [{{ brand: "Chromium", version: D.major }}, {{ brand: "Google Chrome", version: D.major }}, {{ brand: "Not.A/Brand", version: "99" }}];
    const uad = {{
      brands, mobile: true, platform: "Android",
      getHighEntropyValues: (hints) => Promise.resolve({{
        brands, mobile: true, platform: "Android", platformVersion: "15.0.0", model: D.model,
        architecture: "", bitness: "", wow64: false, formFactors: ["Mobile"],
        uaFullVersion: D.major + ".0.0.0",
        fullVersionList: brands.map((b) => ({{ brand: b.brand, version: b.version + ".0.0.0" }})),
      }}),
      toJSON: () => ({{ brands, mobile: true, platform: "Android" }}),
    }};
    def(N, "userAgentData", uad);
  }}
  const S = Screen.prototype;
  def(S, "width", D.width); def(S, "height", D.height);
  def(S, "availWidth", D.width); def(S, "availHeight", D.height);
  def(S, "colorDepth", 24); def(S, "pixelDepth", 24);
  def(window, "devicePixelRatio", D.dpr);
  if (!("ontouchstart" in window)) window.ontouchstart = null;
  const coarse = /\((any-)?pointer:\s*coarse\)|\((any-)?hover:\s*none\)/;
  const fine = /\((any-)?pointer:\s*fine\)|\((any-)?hover:\s*hover\)/;
  const mm = window.matchMedia;
  const matchMedia = function matchMedia(q) {{
    const r = mm.call(window, q);
    const forced = coarse.test(q) ? true : fine.test(q) ? false : null;
    if (forced === null) return r;
    return new Proxy(r, {{ get: (t, k) => k === "matches" ? forced : (typeof t[k] === "function" ? t[k].bind(t) : t[k]) }});
  }};
  fakes.set(matchMedia, "function matchMedia() {{ [native code] }}");
  window.matchMedia = matchMedia;
}})();
"#)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iphone_runs_with_safari_ua_and_phone_window() {
        let d = device("iphone-15").unwrap();
        let args = d.launch_args();
        assert_eq!(args[0], format!("--user-agent={IOS_UA}"));
        assert_eq!(args[1], "--window-size=393,940");
        let js = d.page_script();
        assert!(js.contains(r#""platform":"iPhone""#), "{js}");
        assert!(js.contains(r#""vendor":"Apple Computer, Inc.""#));
        assert!(js.contains(r#""ios":true"#));
    }

    #[test]
    fn android_ua_uses_the_engine_major_and_reduced_form() {
        let d = device("pixel-8").unwrap();
        let major = crate::engine::ENGINE_VERSION.split('.').next().unwrap();
        assert_eq!(d.user_agent(), format!(
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Mobile Safari/537.36"));
        assert!(d.page_script().contains(r#""model":"Pixel 8""#));
    }

    #[test]
    fn ipad_reports_a_mac_with_touch_like_real_ipados() {
        let d = device("ipad-pro-13-m4").unwrap();
        assert!(d.user_agent().contains("Macintosh"));
        assert_eq!(d.preset_payload()["navigator"]["platform"], "MacIntel");
    }

    #[test]
    fn stored_profile_finds_its_device() {
        let cfg = device("galaxy-s24").unwrap().preset_payload();
        assert_eq!(device_of(cfg.as_object().unwrap()).unwrap().label, "Samsung Galaxy S24");
    }
}

#[cfg(test)]
mod sample {
    /// Prints a device's page script for a manual browser check: VEILO_MOBILE_JS=pixel-8
    #[test]
    #[ignore]
    fn print_page_script() {
        let id = std::env::var("VEILO_MOBILE_JS").unwrap();
        print!("{}", super::device(&id).unwrap().page_script());
    }
}
