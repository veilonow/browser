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

const fn ios(
    id: &'static str,
    label: &'static str,
    width: u32,
    height: u32,
    dpr: f32,
) -> MobileDevice {
    MobileDevice {
        id,
        label,
        os: "iOS",
        width,
        height,
        dpr,
        cores: 6,
        gpu_vendor: "Apple Inc.",
        gpu_renderer: "Apple GPU",
        model: "",
        ipad: false,
    }
}
const fn ipad(id: &'static str, label: &'static str, width: u32, height: u32) -> MobileDevice {
    MobileDevice {
        id,
        label,
        os: "iOS",
        width,
        height,
        dpr: 2.0,
        cores: 8,
        gpu_vendor: "Apple Inc.",
        gpu_renderer: "Apple GPU",
        model: "",
        ipad: true,
    }
}
const fn android(
    id: &'static str,
    label: &'static str,
    model: &'static str,
    width: u32,
    height: u32,
    dpr: f32,
    gpu_vendor: &'static str,
    gpu_renderer: &'static str,
) -> MobileDevice {
    MobileDevice {
        id,
        label,
        os: "Android",
        width,
        height,
        dpr,
        cores: 8,
        gpu_vendor,
        gpu_renderer,
        model,
        ipad: false,
    }
}

pub const DEVICES: &[MobileDevice] = &[
    // iPhones that run iOS 26, so the frozen Safari 26 User-Agent fits every one.
    ios("iphone-17-pro-max", "iPhone 17 Pro Max", 440, 956, 3.0),
    ios("iphone-17-pro", "iPhone 17 Pro", 402, 874, 3.0),
    ios("iphone-17", "iPhone 17", 402, 874, 3.0),
    ios("iphone-air", "iPhone Air", 420, 912, 3.0),
    ios("iphone-16e", "iPhone 16e", 390, 844, 3.0),
    ios("iphone-16-pro-max", "iPhone 16 Pro Max", 440, 956, 3.0),
    ios("iphone-16-pro", "iPhone 16 Pro", 402, 874, 3.0),
    ios("iphone-16-plus", "iPhone 16 Plus", 430, 932, 3.0),
    ios("iphone-16", "iPhone 16", 393, 852, 3.0),
    ios("iphone-15-pro-max", "iPhone 15 Pro Max", 430, 932, 3.0),
    ios("iphone-15-pro", "iPhone 15 Pro", 393, 852, 3.0),
    ios("iphone-15-plus", "iPhone 15 Plus", 430, 932, 3.0),
    ios("iphone-15", "iPhone 15", 393, 852, 3.0),
    ios("iphone-14-pro-max", "iPhone 14 Pro Max", 430, 932, 3.0),
    ios("iphone-14-pro", "iPhone 14 Pro", 393, 852, 3.0),
    ios("iphone-14-plus", "iPhone 14 Plus", 428, 926, 3.0),
    ios("iphone-14", "iPhone 14", 390, 844, 3.0),
    ios("iphone-13-pro-max", "iPhone 13 Pro Max", 428, 926, 3.0),
    ios("iphone-13-pro", "iPhone 13 Pro", 390, 844, 3.0),
    ios("iphone-13", "iPhone 13", 390, 844, 3.0),
    ios("iphone-13-mini", "iPhone 13 mini", 375, 812, 3.0),
    ios("iphone-12-pro-max", "iPhone 12 Pro Max", 428, 926, 3.0),
    ios("iphone-12-pro", "iPhone 12 Pro", 390, 844, 3.0),
    ios("iphone-12", "iPhone 12", 390, 844, 3.0),
    ios("iphone-12-mini", "iPhone 12 mini", 375, 812, 3.0),
    ios("iphone-11-pro-max", "iPhone 11 Pro Max", 414, 896, 3.0),
    ios("iphone-11-pro", "iPhone 11 Pro", 375, 812, 3.0),
    ios("iphone-11", "iPhone 11", 414, 896, 2.0),
    ios("iphone-se-3", "iPhone SE (3rd gen)", 375, 667, 2.0),
    ios("iphone-se-2", "iPhone SE (2nd gen)", 375, 667, 2.0),
    ipad("ipad-pro-13-m4", "iPad Pro 13 (M4)", 1032, 1376),
    ipad("ipad-pro-11-m4", "iPad Pro 11 (M4)", 834, 1210),
    ipad("ipad-pro-12-9-6", "iPad Pro 12.9 (6th gen)", 1024, 1366),
    ipad("ipad-pro-11-4", "iPad Pro 11 (4th gen)", 834, 1194),
    ipad("ipad-air-13-m2", "iPad Air 13 (M2)", 1024, 1366),
    ipad("ipad-air-11-m2", "iPad Air 11 (M2)", 820, 1180),
    ipad("ipad-11", "iPad (A16)", 820, 1180),
    ipad("ipad-10", "iPad (10th gen)", 820, 1180),
    ipad("ipad-mini-7", "iPad mini (A17 Pro)", 744, 1133),
    ipad("ipad-mini-6", "iPad mini (6th gen)", 744, 1133),
    // Samsung models are the Snapdragon variants, so the Adreno GPU matches the model.
    android(
        "pixel-9",
        "Google Pixel 9",
        "Pixel 9",
        412,
        924,
        2.625,
        "ARM",
        "Mali-G715",
    ),
    android(
        "pixel-8a",
        "Google Pixel 8a",
        "Pixel 8a",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G715",
    ),
    android(
        "pixel-8",
        "Google Pixel 8",
        "Pixel 8",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G715",
    ),
    android(
        "pixel-7-pro",
        "Google Pixel 7 Pro",
        "Pixel 7 Pro",
        412,
        892,
        3.5,
        "ARM",
        "Mali-G710",
    ),
    android(
        "pixel-7a",
        "Google Pixel 7a",
        "Pixel 7a",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G710",
    ),
    android(
        "pixel-7",
        "Google Pixel 7",
        "Pixel 7",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G710",
    ),
    android(
        "pixel-6a",
        "Google Pixel 6a",
        "Pixel 6a",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G78",
    ),
    android(
        "pixel-6",
        "Google Pixel 6",
        "Pixel 6",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G78",
    ),
    android(
        "galaxy-s25-ultra",
        "Samsung Galaxy S25 Ultra",
        "SM-S938B",
        412,
        891,
        3.5,
        "Qualcomm",
        "Adreno (TM) 830",
    ),
    android(
        "galaxy-s25",
        "Samsung Galaxy S25",
        "SM-S931B",
        360,
        780,
        3.0,
        "Qualcomm",
        "Adreno (TM) 830",
    ),
    android(
        "galaxy-s24-ultra",
        "Samsung Galaxy S24 Ultra",
        "SM-S928B",
        384,
        832,
        3.75,
        "Qualcomm",
        "Adreno (TM) 750",
    ),
    android(
        "galaxy-s24",
        "Samsung Galaxy S24",
        "SM-S921U",
        360,
        780,
        3.0,
        "Qualcomm",
        "Adreno (TM) 750",
    ),
    android(
        "galaxy-s23-ultra",
        "Samsung Galaxy S23 Ultra",
        "SM-S918B",
        384,
        824,
        3.75,
        "Qualcomm",
        "Adreno (TM) 740",
    ),
    android(
        "galaxy-s23",
        "Samsung Galaxy S23",
        "SM-S911B",
        360,
        780,
        3.0,
        "Qualcomm",
        "Adreno (TM) 740",
    ),
    android(
        "galaxy-s22-ultra",
        "Samsung Galaxy S22 Ultra",
        "SM-S908U",
        384,
        854,
        3.75,
        "Qualcomm",
        "Adreno (TM) 730",
    ),
    android(
        "galaxy-s22",
        "Samsung Galaxy S22",
        "SM-S901U",
        360,
        780,
        3.0,
        "Qualcomm",
        "Adreno (TM) 730",
    ),
    android(
        "galaxy-s21",
        "Samsung Galaxy S21",
        "SM-G991U",
        360,
        800,
        3.0,
        "Qualcomm",
        "Adreno (TM) 660",
    ),
    android(
        "galaxy-a54",
        "Samsung Galaxy A54",
        "SM-A546B",
        412,
        892,
        2.625,
        "ARM",
        "Mali-G68",
    ),
    android(
        "galaxy-a35",
        "Samsung Galaxy A35",
        "SM-A356B",
        412,
        892,
        2.625,
        "ARM",
        "Mali-G68",
    ),
    android(
        "galaxy-a53",
        "Samsung Galaxy A53",
        "SM-A536B",
        412,
        915,
        2.625,
        "ARM",
        "Mali-G68",
    ),
    android(
        "galaxy-a52",
        "Samsung Galaxy A52",
        "SM-A525F",
        412,
        915,
        2.625,
        "Qualcomm",
        "Adreno (TM) 618",
    ),
    android(
        "redmi-note-13",
        "Xiaomi Redmi Note 13",
        "23129RAA4G",
        393,
        873,
        2.75,
        "Qualcomm",
        "Adreno (TM) 610",
    ),
    android(
        "redmi-note-12",
        "Xiaomi Redmi Note 12",
        "23021RAAEG",
        393,
        873,
        2.75,
        "Qualcomm",
        "Adreno (TM) 610",
    ),
    android(
        "oneplus-nord-ce3-lite",
        "OnePlus Nord CE 3 Lite",
        "CPH2465",
        412,
        915,
        2.625,
        "Qualcomm",
        "Adreno (TM) 619",
    ),
];

pub fn device(id: &str) -> Option<&'static MobileDevice> {
    DEVICES.iter().find(|d| d.id == id)
}

/// The mobile device a stored profile runs as, if any.
pub fn device_of(cfg: &Map<String, Value>) -> Option<&'static MobileDevice> {
    cfg.get("mobile")
        .and_then(|m| m.get("device"))
        .and_then(Value::as_str)
        .and_then(device)
}

/// A phone/tablet to render — from the built-in table OR a self-describing config,
/// so premium/custom devices the app has never seen still get the right screen, UA,
/// touch and GPU. Owned so it can be built at runtime from a profile's `mobile` block.
pub struct MobileView {
    pub os: String,
    pub width: u32,
    pub height: u32,
    pub dpr: f32,
    pub cores: u32,
    pub gpu_vendor: String,
    pub gpu_renderer: String,
    pub model: String,
    pub ipad: bool,
}

/// Build a view from a profile's self-describing `mobile` block (needs width + height).
/// Returns None for the built-in form (`mobile: { device: "<id>" }`), which device_of handles.
pub fn view_from_cfg(cfg: &Map<String, Value>) -> Option<MobileView> {
    let m = cfg.get("mobile")?.as_object()?;
    let width = m.get("width")?.as_u64()? as u32;
    let height = m.get("height")?.as_u64()? as u32;
    if width == 0 || height == 0 {
        return None;
    }
    Some(MobileView {
        os: m.get("os").and_then(Value::as_str).unwrap_or("Android").to_string(),
        width,
        height,
        dpr: m.get("dpr").and_then(Value::as_f64).unwrap_or(3.0) as f32,
        cores: m.get("cores").and_then(Value::as_u64).unwrap_or(8) as u32,
        gpu_vendor: m.get("gpu_vendor").and_then(Value::as_str).unwrap_or("Qualcomm").to_string(),
        gpu_renderer: m.get("gpu_renderer").and_then(Value::as_str).unwrap_or("Adreno (TM) 740").to_string(),
        model: m.get("model").and_then(Value::as_str).unwrap_or("").to_string(),
        ipad: m.get("ipad").and_then(Value::as_bool).unwrap_or(false),
    })
}

impl MobileDevice {
    pub fn view(&self) -> MobileView {
        MobileView {
            os: self.os.to_string(),
            width: self.width,
            height: self.height,
            dpr: self.dpr,
            cores: self.cores,
            gpu_vendor: self.gpu_vendor.to_string(),
            gpu_renderer: self.gpu_renderer.to_string(),
            model: self.model.to_string(),
            ipad: self.ipad,
        }
    }

    /// Library payload; `mobile.device` is what launch looks up.
    pub fn preset_payload(&self) -> Value {
        let platform = match self.os {
            "iOS" if self.ipad => "MacIntel",
            "iOS" => "iPhone",
            _ => "Android",
        };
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

}

impl MobileView {
    pub fn user_agent(&self) -> String {
        match self.os.as_str() {
            "iOS" if self.ipad => IPADOS_UA.to_string(),
            "iOS" => IOS_UA.to_string(),
            _ => format!(
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Mobile Safari/537.36",
                crate::engine::ENGINE_VERSION.split('.').next().unwrap_or("148")
            ),
        }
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
            "platform": match self.os.as_str() { "iOS" if self.ipad => "MacIntel", "iOS" => "iPhone", _ => "Linux armv81" },
            "vendor": if is_ios { "Apple Computer, Inc." } else { "Google Inc." },
            "width": self.width, "height": self.height, "dpr": self.dpr,
            "cores": self.cores, "ios": is_ios, "model": self.model,
            "major": crate::engine::ENGINE_VERSION.split('.').next().unwrap_or("148"),
        });
        format!(
            r#"(() => {{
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
"#
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iphone_runs_with_safari_ua_and_phone_window() {
        let d = device("iphone-15").unwrap().view();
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
        let d = device("pixel-8").unwrap().view();
        let major = crate::engine::ENGINE_VERSION.split('.').next().unwrap();
        assert_eq!(d.user_agent(), format!(
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Mobile Safari/537.36"));
        assert!(d.page_script().contains(r#""model":"Pixel 8""#));
    }

    #[test]
    fn ipad_reports_a_mac_with_touch_like_real_ipados() {
        let d = device("ipad-pro-13-m4").unwrap();
        assert!(d.view().user_agent().contains("Macintosh"));
        assert_eq!(d.preset_payload()["navigator"]["platform"], "MacIntel");
    }

    #[test]
    fn stored_profile_finds_its_device() {
        let cfg = device("galaxy-s24").unwrap().preset_payload();
        assert_eq!(
            device_of(cfg.as_object().unwrap()).unwrap().label,
            "Samsung Galaxy S24"
        );
    }

    #[test]
    fn self_describing_mobile_config_renders_without_a_builtin() {
        // A premium/custom phone the built-in table has never heard of.
        let cfg = json!({ "mobile": {
            "os": "Android", "model": "Pixel 8 Pro", "width": 448, "height": 998,
            "dpr": 3.0, "cores": 8, "gpu_vendor": "Qualcomm", "gpu_renderer": "Adreno (TM) 750"
        }});
        let obj = cfg.as_object().unwrap();
        assert!(device_of(obj).is_none(), "not in the built-in table");
        let v = view_from_cfg(obj).expect("built from the self-describing block");
        assert_eq!(v.launch_args()[1], "--window-size=448,1086");
        let js = v.page_script();
        assert!(js.contains(r#""model":"Pixel 8 Pro""#), "{js}");
        assert!(js.contains(r#""width":448"#), "{js}");
        // The built-in form (device id only) is NOT self-describing — device_of handles it.
        let builtin = device("galaxy-s24").unwrap().preset_payload();
        assert!(view_from_cfg(builtin.as_object().unwrap()).is_none());
    }
}

#[cfg(test)]
mod sample {
    /// Prints a device's page script for a manual browser check: VEILO_MOBILE_JS=pixel-8
    #[test]
    #[ignore]
    fn print_page_script() {
        let id = std::env::var("VEILO_MOBILE_JS").unwrap();
        print!("{}", super::device(&id).unwrap().view().page_script());
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn device_ids_are_unique_and_ipads_are_wider_than_phones() {
        let mut ids: Vec<&str> = DEVICES.iter().map(|d| d.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), DEVICES.len());
        for d in DEVICES {
            assert!(d.height > d.width, "{} must be portrait", d.id);
            assert_eq!(d.ipad, d.width >= 744, "{} phone/tablet size", d.id);
        }
    }
}
