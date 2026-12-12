import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { formatBytes, headersToText, prettyBody, textToHeaders, toCurl, type Header } from "./traffic-format";
import { openPath, openUrl } from "@tauri-apps/plugin-opener";
import { librarySections } from "./library-sections";
import { randomPersonName } from "./profile-names";
import { deleteGroupFromRegistry, renameGroupInRegistry } from "./browser-groups";
import { VIBES, migrateVibe, type Vibe } from "./theme";
import "./App.css";

// Host OS of the launcher window (never spoofed) — drives default OS tab + titlebar.
function detectHostOs(): "macOS" | "Windows" | "Linux" {
  const ua = navigator.userAgent;
  if (/Windows/i.test(ua)) return "Windows";
  if (/Macintosh|Mac OS X/i.test(ua)) return "macOS";
  if (/Linux|X11|CrOS/i.test(ua)) return "Linux";
  return "macOS";
}
const HOST_OS = detectHostOs();

// OS clipboard via Tauri plugin (webview navigator.clipboard throws).
const clip = {
  write: (text: string) => invoke("clipboard_write", { text }),
  read: () => invoke<string>("clipboard_read"),
};

const readTextFile = (path: string) => invoke<string>("read_text_file", { path });

// Docs URL behind the proxy UDP/No-UDP pill.
const UDP_DOCS_URL = "https://github.com/veilonow/browser#proxies";

// ---- toasts (global queue, auto-expiry; push via toast.ok / toast.err) ----

type ToastItem = { id: number; kind: "ok" | "err" | "info"; text: string };
let toastSeq = 0;
const toastSubs = new Set<(items: ToastItem[]) => void>();
let toastList: ToastItem[] = [];
const pushToast = (kind: ToastItem["kind"], text: string) => {
  const id = ++toastSeq;
  toastList = [...toastList, { id, kind, text }];
  toastSubs.forEach((cb) => cb(toastList));
  setTimeout(() => {
    toastList = toastList.filter((t) => t.id !== id);
    toastSubs.forEach((cb) => cb(toastList));
  }, 5500);
};
const toast = {
  ok: (t: string) => pushToast("ok", t),
  err: (t: string) => pushToast("err", t),
  info: (t: string) => pushToast("info", t),
};

function ToastHost() {
  const [items, setItems] = useState<ToastItem[]>(toastList);
  useEffect(() => {
    toastSubs.add(setItems);
    return () => { toastSubs.delete(setItems); };
  }, []);
  if (items.length === 0) return null;
  return (
    <div className="toast-host">
      {items.map((t) => (
        <div key={t.id} className={`toast toast-${t.kind}`}>
          <span className="toast-icon">{t.kind === "ok" ? "✓" : t.kind === "err" ? "✕" : "ℹ"}</span>
          <span>{t.text}</span>
        </div>
      ))}
    </div>
  );
}

// ---- confirm modal (replaces unreliable native confirm) ----

type ConfirmButton = { label: string; value: any; danger?: boolean; primary?: boolean };
type ConfirmReq = {
  title?: string;
  message: string;
  buttons: ConfirmButton[];
  resolve: (v: any) => void;
};
let confirmSub: ((req: ConfirmReq | null) => void) | null = null;

function confirmModal(opts: {
  title?: string;
  message: string;
  buttons?: ConfirmButton[];
  danger?: boolean;
}): Promise<any> {
  return new Promise((resolve) => {
    const buttons =
      opts.buttons ?? [
        { label: "Cancel", value: false },
        { label: opts.danger ? "Delete" : "OK", value: true, danger: opts.danger, primary: !opts.danger },
      ];
    confirmSub?.({ title: opts.title, message: opts.message, buttons, resolve });
  });
}

function ConfirmHost() {
  const [req, setReq] = useState<ConfirmReq | null>(null);
  useEffect(() => {
    confirmSub = setReq;
    return () => { if (confirmSub === setReq) confirmSub = null; };
  }, []);
  if (!req) return null;
  const done = (v: any) => { req.resolve(v); setReq(null); };
  return (
    <div className="dialog-bg" onClick={() => done(null)}>
      <div className="dialog dialog-confirm" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2>{req.title ?? "Confirm"}</h2>
          <button className="icon-btn" onClick={() => done(null)}>✕</button>
        </header>
        <div className="dialog-body">
          <p className="confirm-msg">{req.message}</p>
        </div>
        <div className="confirm-actions">
          {req.buttons.map((b, i) => (
            <button
              key={i}
              className={`btn-sm ${b.primary ? "btn-primary" : "btn-ghost"} ${b.danger ? "danger" : ""}`}
              onClick={() => done(b.value)}
            >
              {b.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

// ---- context menu ----

type ContextItem = { label: string; onClick: () => void; danger?: boolean; sep?: boolean };
function useContextMenu() {
  const [menu, setMenu] = useState<{ x: number; y: number; items: ContextItem[] } | null>(null);
  const close = () => setMenu(null);
  useEffect(() => {
    if (!menu) return;
    const dismiss = () => close();
    window.addEventListener("click", dismiss);
    window.addEventListener("scroll", dismiss, true);
    return () => {
      window.removeEventListener("click", dismiss);
      window.removeEventListener("scroll", dismiss, true);
    };
  }, [menu]);
  const open = (e: React.MouseEvent, items: ContextItem[]) => {
    e.preventDefault();
    setMenu({ x: e.clientX, y: e.clientY, items });
  };
  // Clamp menu into viewport post-layout.
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!menu || !el) return;
    const { width, height } = el.getBoundingClientRect();
    const pad = 8;
    let left = menu.x;
    let top = menu.y;
    if (left + width > window.innerWidth - pad) {
      left = Math.max(pad, window.innerWidth - width - pad);
    }
    if (top + height > window.innerHeight - pad) {
      top = Math.max(pad, window.innerHeight - height - pad);
    }
    el.style.left = `${left}px`;
    el.style.top = `${top}px`;
  }, [menu]);
  const node = menu ? (
    <div ref={ref} className="ctx-menu" style={{ left: menu.x, top: menu.y }} onClick={(e) => e.stopPropagation()}>
      {menu.items.map((it, i) =>
        it.sep ? (
          <div key={i} className="ctx-sep" />
        ) : (
          <button
            key={i}
            className={`ctx-item ${it.danger ? "ctx-danger" : ""}`}
            onClick={() => { it.onClick(); close(); }}
          >
            {it.label}
          </button>
        ),
      )}
    </div>
  ) : null;
  return { open, node };
}

// ---- backend types ----

type ProfileMeta = {
  id: string;
  name: string;
  notes: string;
  proxy_id: string | null;
  last_launched_at: string | null;
  created_at: string | null;
  pinned: boolean;
  folder: string;
  /// Cumulative engine uptime in ms across every launch.  Increased when
  /// the engine exits — for the currently-running session add `running[id]`
  /// (Date.now() - sessionStartTs) on top.
  total_runtime_ms: number;
  /// Set only for profiles returned from the Trash listing.
  deleted_at?: string | null;
};
type ProfileActionCommand = {
  action_id: string;
  command_id: string;
  label: string;
  description: string;
  requires_running: boolean;
  requires_stopped: boolean;
  mode: string;
};
type ActionRunResult = {
  success: boolean;
  message: string;
  stdout: string;
  stderr: string;
};
type ProxyEntry = {
  id: string;
  name: string;
  kind: "socks5" | "http" | "https" | "vless";
  host: string;
  port: number;
  username: string;
  password: string;
  country: string;
  notes: string;
  /** vless:// share link when kind is "vless". */
  link?: string;
};

type VeiloSync = {
  added: number;
  updated: number;
  total: number;
  active: boolean;
  buy_url: string;
  manage_url: string;
};
type Settings = {
  browser_path: string | null;
  theme: string;
  geo_checker?: string | null;
  screen_resolution_mode?: string | null;
  api_enabled?: boolean;
  api_port?: number;
  api_secret?: string;
  android_manager_host?: string;
  android_manager_port?: number;
  android_manager_token?: string;
  android_manager_runtime?: "windows_avd" | "redroid" | "fake" | string;
  android_manager_fake_runtime?: boolean;
  android_auto_create_default_instance?: boolean;
  open_check_on_launch?: boolean;
  extensions_enabled?: boolean;
  extension_ids?: string[];
  warmup_sites?: string[];
  warmup_dwell_secs?: number;
};
type ApiInfo = {
  enabled: boolean;
  port: number;
  base_url: string;
  token: string;
};
type Section = "browsers" | "android" | "iphone" | "traffic" | "proxies" | "fingerprints" | "premium" | "androidTemplates" | "account" | "settings" | "extensions" | "warmup" | "trash";
type AndroidManagerStatus = { running: boolean; pid: number | null; base_url: string; config_path: string };
type AndroidHostCheck = { name: string; ok: boolean; detail: string };
type AndroidValidation = { ok: boolean; runtime?: string; checks: AndroidHostCheck[] };
type AndroidTemplate = {
  id: string;
  label: string;
  vendor: string;
  codename: string;
  androidVersion: string;
  runtime: "redroid" | "docker-android";
  image: string;
  deviceType: "phone" | "tablet";
  screen: string;
  source: "Veilo" | "MiCode" | "docker-android";
  notes: string;
};
type AndroidInstance = {
  id: string;
  name: string;
  image: string;
  adb_host: string;
  adb_port: number;
  container_name: string;
  volume_name: string;
  status: string;
  proxy_id?: string | null;
  created_at: string;
  updated_at: string;
};

const ANDROID_TEMPLATES: AndroidTemplate[] = [
  {
    id: "veilo-default-redroid-12",
    label: "Veilo Default Android",
    vendor: "Veilo",
    codename: "default-redroid-12",
    androidVersion: "12",
    runtime: "redroid",
    image: "redroid/redroid:12.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "Veilo",
    notes: "Safe default for fake runtime and Linux ReDroid host.",
  },
  {
    id: "pixel-like-redroid-13",
    label: "Pixel-like ReDroid 13",
    vendor: "Google-like",
    codename: "pixel-redroid-13",
    androidVersion: "13",
    runtime: "redroid",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "Veilo",
    notes: "Metadata-only profile for newer Android app testing.",
  },
  {
    id: "xiaomi-sunstone-u",
    label: "Redmi Note 12 5G",
    vendor: "Xiaomi",
    codename: "sunstone",
    androidVersion: "U",
    runtime: "redroid",
    image: "redroid/redroid:12.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "MiCode",
    notes: "Codename metadata inspired by Xiaomi kernel source index; runtime remains ReDroid.",
  },
  {
    id: "xiaomi-agate-u",
    label: "Xiaomi 11T",
    vendor: "Xiaomi",
    codename: "agate",
    androidVersion: "U",
    runtime: "redroid",
    image: "redroid/redroid:12.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "MiCode",
    notes: "Device metadata only; no Xiaomi kernel source is bundled or used.",
  },
  {
    id: "docker-android-galaxy-s10",
    label: "Samsung Galaxy S10",
    vendor: "Samsung",
    codename: "galaxy-s10",
    androidVersion: "11",
    runtime: "docker-android",
    image: "redroid/redroid:12.0.0-latest",
    deviceType: "phone",
    screen: "1440x3040",
    source: "docker-android",
    notes: "Reference device name from docker-android; MVP creates a ReDroid-compatible instance.",
  },
  {
    id: "docker-android-nexus-5",
    label: "Nexus 5",
    vendor: "Google",
    codename: "nexus-5",
    androidVersion: "9",
    runtime: "docker-android",
    image: "redroid/redroid:12.0.0-latest",
    deviceType: "phone",
    screen: "1080x1920",
    source: "docker-android",
    notes: "Reference device name from docker-android; MVP creates a ReDroid-compatible instance.",
  },
  {
    id: "veilo-redroid-14",
    label: "Veilo ReDroid 14",
    vendor: "Veilo",
    codename: "default-redroid-14",
    androidVersion: "14",
    runtime: "redroid",
    image: "redroid/redroid:14.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "Veilo",
    notes: "Latest Android 14 default for the fake runtime and Linux ReDroid host.",
  },
  {
    id: "veilo-tablet-redroid-13",
    label: "Veilo Tablet (ReDroid 13)",
    vendor: "Veilo",
    codename: "tablet-redroid-13",
    androidVersion: "13",
    runtime: "redroid",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "tablet",
    screen: "1600x2560",
    source: "Veilo",
    notes: "Tablet-form metadata (larger screen) for app testing on bigger layouts.",
  },
  {
    id: "xiaomi-garnet-u",
    label: "Redmi Note 13 Pro",
    vendor: "Xiaomi",
    codename: "garnet",
    androidVersion: "U",
    runtime: "redroid",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1220x2712",
    source: "MiCode",
    notes: "Device metadata only; runtime remains ReDroid.",
  },
  {
    id: "xiaomi-fuxi-u",
    label: "Xiaomi 13",
    vendor: "Xiaomi",
    codename: "fuxi",
    androidVersion: "U",
    runtime: "redroid",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "MiCode",
    notes: "Device metadata only; no Xiaomi kernel source is bundled or used.",
  },
  {
    id: "xiaomi-marble-u",
    label: "POCO F5",
    vendor: "Xiaomi",
    codename: "marble",
    androidVersion: "U",
    runtime: "redroid",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "MiCode",
    notes: "Codename metadata inspired by the Xiaomi index; runtime remains ReDroid.",
  },
  {
    id: "docker-android-pixel-7",
    label: "Pixel 7",
    vendor: "Google",
    codename: "panther",
    androidVersion: "13",
    runtime: "docker-android",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1080x2400",
    source: "docker-android",
    notes: "Reference device name from docker-android; MVP creates a ReDroid-compatible instance.",
  },
  {
    id: "docker-android-pixel-8-pro",
    label: "Pixel 8 Pro",
    vendor: "Google",
    codename: "husky",
    androidVersion: "14",
    runtime: "docker-android",
    image: "redroid/redroid:14.0.0-latest",
    deviceType: "phone",
    screen: "1344x2992",
    source: "docker-android",
    notes: "Reference device name from docker-android; MVP creates a ReDroid-compatible instance.",
  },
  {
    id: "docker-android-galaxy-s22",
    label: "Samsung Galaxy S22",
    vendor: "Samsung",
    codename: "galaxy-s22",
    androidVersion: "13",
    runtime: "docker-android",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1080x2340",
    source: "docker-android",
    notes: "Reference device name from docker-android; MVP creates a ReDroid-compatible instance.",
  },
  {
    id: "docker-android-oneplus-11",
    label: "OnePlus 11",
    vendor: "OnePlus",
    codename: "oneplus-11",
    androidVersion: "13",
    runtime: "docker-android",
    image: "redroid/redroid:13.0.0-latest",
    deviceType: "phone",
    screen: "1440x3216",
    source: "docker-android",
    notes: "Reference device name from docker-android; MVP creates a ReDroid-compatible instance.",
  },
];

const ANDROID_DEFAULT_TEMPLATE = ANDROID_TEMPLATES[0];

function androidInstanceBodyFromTemplate(t: AndroidTemplate) {
  return {
    name: t.label,
    image: t.image,
    proxy_id: null,
  };
}

/// Library fingerprint backing the editor GPU select; payload supplies the coherent base.
type FingerprintEntry = {
  id: string;
  label: string;
  platform: string;
  chrome: string;
  gpu: string;
  tag_color: string;
  builtin: boolean;
  listed_at?: string;
  payload: any;
};

// ---- profile form ----

type NoiseMode = "real" | "auto";
type WebRtcMode = "auto" | "tcp_only" | "block";
type GeoMode = "auto" | "manual";

type ProfileForm = {
  id: string;
  name: string;
  notes: string;
  proxy_id: string | null;

  gpu_preset_id: string;
  /** Browser the profile presents itself as; "" keeps the device preset's. */
  browser_brand: string;
  /** Real engine version (major) the profile runs on; "" = newest. */
  engine_major: string;
  user_agent: string;
  /** When true, force `user_agent` as the UA instead of the engine-generated one. */
  ua_override: boolean;
  hardware_concurrency: number;
  device_memory: number;
  /// Sec-CH-UA-Platform-Version override; empty = use donor preset's value.
  platform_version: string;

  timezone: string;
  language: string;

  webrtc: WebRtcMode;
  do_not_track: boolean;

  noise_canvas: NoiseMode;
  noise_webgl: NoiseMode;
  noise_audio: NoiseMode;
  noise_client_rects: NoiseMode;
  noise_sensors: NoiseMode;
  /// Fonts: "real" passes host fonts through; "auto" hides a ~3% per-profile subset.
  noise_fonts: NoiseMode;
  /// TCP ports the browser refuses to connect to (RDP/VNC/TeamViewer/Squid).
  blocked_ports: number[];

  geo_mode: GeoMode;
  geo_lat: number;
  geo_lng: number;
  geo_accuracy: number;

  media_audio_in: number;
  media_audio_out: number;
  media_video_in: number;
};

// Constrained options: stay within values Chrome actually reports.
const CPU_OPTIONS = [2, 4, 6, 8, 10, 12, 14, 16, 20, 24];

/// Common remote-control/proxy ports to block from outgoing browser connects.
const DEFAULT_BLOCKED_PORTS = [
  3389, // RDP
  5900, // VNC
  5901, // VNC
  5800, // VNC HTTP
  7070, // RealVNC / RealAudio
  6568, // AnyDesk
  5938, // TeamViewer
  1080, // SOCKS
  8080, // HTTP proxy
  3128, // Squid
  3030, // misc
];

/// "auto" sentinel; the Rust launch resolver replaces with concrete TZ.
const AUTO_TZ = "auto";
const AUTO_LANG = "auto";

const TIMEZONES = [
  AUTO_TZ,
  "America/Chicago", "America/Denver", "America/Los_Angeles", "America/New_York",
  "America/Sao_Paulo", "America/Toronto",
  "Asia/Bangkok", "Asia/Dubai", "Asia/Hong_Kong", "Asia/Jakarta", "Asia/Kolkata",
  "Asia/Seoul", "Asia/Shanghai", "Asia/Singapore", "Asia/Tokyo",
  "Australia/Sydney",
  "Europe/Amsterdam", "Europe/Athens", "Europe/Berlin", "Europe/Bucharest",
  "Europe/Helsinki", "Europe/Istanbul", "Europe/Kyiv", "Europe/Lisbon",
  "Europe/London", "Europe/Madrid", "Europe/Moscow", "Europe/Paris",
  "Europe/Prague", "Europe/Rome", "Europe/Stockholm", "Europe/Warsaw",
  "Europe/Vienna", "Europe/Zurich",
  "Pacific/Auckland", "UTC",
];

const LOCALES: { code: string; label: string }[] = [
  { code: AUTO_LANG, label: "Auto (from proxy geo)" },
  { code: "en-US", label: "English (US)" },
  { code: "en-GB", label: "English (UK)" },
  { code: "en-CA", label: "English (Canada)" },
  { code: "en-AU", label: "English (Australia)" },
  { code: "de-DE", label: "Deutsch (Deutschland)" },
  { code: "es-ES", label: "Español (España)" },
  { code: "es-MX", label: "Español (México)" },
  { code: "fr-FR", label: "Français (France)" },
  { code: "it-IT", label: "Italiano" },
  { code: "nl-NL", label: "Nederlands" },
  { code: "pl-PL", label: "Polski" },
  { code: "pt-BR", label: "Português (Brasil)" },
  { code: "pt-PT", label: "Português (Portugal)" },
  { code: "ro-RO", label: "Română" },
  { code: "ru-RU", label: "Русский" },
  { code: "uk-UA", label: "Українська" },
  { code: "tr-TR", label: "Türkçe" },
  { code: "el-GR", label: "Ελληνικά" },
  { code: "cs-CZ", label: "Čeština" },
  { code: "sv-SE", label: "Svenska" },
  { code: "fi-FI", label: "Suomi" },
  { code: "no-NO", label: "Norsk" },
  { code: "da-DK", label: "Dansk" },
  { code: "hu-HU", label: "Magyar" },
  { code: "zh-CN", label: "中文 (简体)" },
  { code: "zh-TW", label: "中文 (繁體)" },
  { code: "ja-JP", label: "日本語" },
  { code: "ko-KR", label: "한국어" },
  { code: "ar-SA", label: "العربية" },
  { code: "he-IL", label: "עברית" },
  { code: "id-ID", label: "Bahasa Indonesia" },
  { code: "vi-VN", label: "Tiếng Việt" },
  { code: "th-TH", label: "ไทย" },
  { code: "hi-IN", label: "हिन्दी" },
];

/// Build accept-language chain (primary → base → English fallback).
function deriveAcceptLanguage(loc: string): string {
  if (!loc) return "en-US,en;q=0.9";
  const base = loc.split("-")[0];
  if (loc === "en-US") return "en-US,en;q=0.9";
  return `${loc},${base};q=0.9,en-US;q=0.8,en;q=0.7`;
}

function deriveLanguagesArray(loc: string): string[] {
  if (!loc) return ["en-US", "en"];
  const base = loc.split("-")[0];
  if (loc === "en-US") return ["en-US", "en"];
  return [loc, base, "en-US", "en"];
}

const defaultForm = (): ProfileForm => ({
  id: "",
  name: "",
  notes: "",
  proxy_id: null,

  // Empty until snapped to gpusForOs[0] by useEffect.
  gpu_preset_id: "",
  browser_brand: "",
  engine_major: "",
  user_agent:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36",
  ua_override: false,
  hardware_concurrency: 8,
  device_memory: 16,
  // Empty = inherit donor; setGpu refreshes via enrich_picks_for_preset.
  platform_version: "",

  timezone: AUTO_TZ,
  language: AUTO_LANG,

  webrtc: "auto",
  do_not_track: false,

  noise_canvas: "auto",
  noise_webgl: "auto",
  noise_audio: "auto",
  noise_client_rects: "auto",
  noise_sensors: "auto",
  noise_fonts: "auto",
  blocked_ports: DEFAULT_BLOCKED_PORTS.slice(),

  geo_mode: "auto",
  geo_lat: 52.2297,
  geo_lng: 21.0122,
  geo_accuracy: 50,

  media_audio_in: 1,
  media_audio_out: 1,
  media_video_in: 1,
});

function fromStored(stored: any): ProfileForm {
  const f = defaultForm();
  if (!stored) return f;
  f.id = stored?._meta?.id ?? "";
  f.proxy_id = stored?._meta?.proxy_id ?? null;
  f.name = stored?.name ?? "";
  f.notes = stored?.notes ?? "";
  // Empty for legacy profiles; snapped by useEffect.
  f.gpu_preset_id = stored?._meta?.gpu_preset_id ?? "";
  f.browser_brand = stored?.browser?.brand ?? "";
  f.engine_major = stored?.browser?.engine ?? "";
  f.user_agent = stored?.navigator?.user_agent ?? f.user_agent;
  f.ua_override = stored?.navigator?.ua_override ?? false;
  f.hardware_concurrency = stored?.navigator?.hardware_concurrency ?? 8;
  f.device_memory = stored?.navigator?.device_memory ?? 16;
  f.timezone = stored?.timezone ?? AUTO_TZ;
  f.language = stored?.navigator?.language ?? AUTO_LANG;
  f.webrtc = (stored?.webrtc === "replace" ? "tcp_only" : stored?.webrtc) ?? "auto";
  f.do_not_track = !!stored?.navigator?.do_not_track;

  const noise = stored?.noise ?? {};
  // Absent noise = engine default (spoofing on); only an explicit false is "real".
  const noiseMode = (n: any): NoiseMode => (n?.enabled === false ? "real" : "auto");
  f.noise_canvas = noiseMode(noise.canvas);
  f.noise_webgl = noiseMode(noise.webgl);
  f.noise_audio = noiseMode(noise.audio);
  f.noise_client_rects = noiseMode(noise.client_rects);
  f.noise_sensors = noiseMode(noise.sensors);
  // Fonts default OFF (real); mirrors C++ default.
  f.noise_fonts = noiseMode(noise.fonts);
  f.blocked_ports = Array.isArray(stored?.blocked_ports)
    ? stored.blocked_ports.filter((n: any) => typeof n === "number")
    : DEFAULT_BLOCKED_PORTS.slice();

  const geo = stored?.geolocation ?? {};
  f.geo_mode = geo.mode === "manual" ? "manual" : "auto";
  f.geo_lat = typeof geo.latitude === "number" ? geo.latitude : f.geo_lat;
  f.geo_lng = typeof geo.longitude === "number" ? geo.longitude : f.geo_lng;
  f.geo_accuracy = typeof geo.accuracy === "number" ? geo.accuracy : f.geo_accuracy;

  const md = stored?.media_devices ?? {};
  f.media_audio_in = md.audio_input_count ?? 1;
  f.media_audio_out = md.audio_output_count ?? 1;
  f.media_video_in = md.video_input_count ?? 1;

  return f;
}

/// Deterministic per-profile per-slot 32-bit hash (stable noise seeds).
function noiseSeed(profileId: string, slot: string): number {
  const s = `${profileId || "new"}::${slot}`;
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/// Build on-disk FingerprintConfig from library payload + user-edited fields.
function toStored(f: ProfileForm, lib: FingerprintEntry | null): any {
  const base: any = lib && lib.payload ? JSON.parse(JSON.stringify(lib.payload)) : {};

  base._meta = {
    id: f.id,
    proxy_id: f.proxy_id,
    last_launched_at: null,
    gpu_preset_id: f.gpu_preset_id,
  };
  base.name = f.name || "untitled";
  base.notes = f.notes;
  // "auto" sentinel: resolver replaces at launch; persists across edits.
  base.timezone = f.timezone;
  base.icu_locale = f.language === AUTO_LANG ? null : f.language;
  base.webrtc = f.webrtc;

  base.navigator = {
    ...(base.navigator || {}),
    language: f.language,
    accept_language: f.language === AUTO_LANG ? null : deriveAcceptLanguage(f.language),
    languages: f.language === AUTO_LANG ? null : deriveLanguagesArray(f.language),
    user_agent: f.user_agent,
    ua_override: f.ua_override,
    hardware_concurrency: f.hardware_concurrency,
    device_memory: f.device_memory,
    // Empty → inherit donor; set → write to both navigator + client_hints.
    ...(f.platform_version ? { platform_version: f.platform_version } : {}),
    do_not_track: f.do_not_track ? "1" : null,
  };
  if (f.platform_version) {
    base.client_hints = {
      ...(base.client_hints || {}),
      platform_version: f.platform_version,
    };
  }

  const isFirefox = f.browser_brand === "Firefox";
  if (f.browser_brand || f.engine_major) {
    base.browser = {
      ...(f.browser_brand ? { brand: f.browser_brand } : {}),
      ...(isFirefox ? { family: "firefox" } : {}),
      ...(f.engine_major ? { engine: f.engine_major } : {}),
    };
  }
  if (f.browser_brand && !isFirefox) base.client_hints = { ...(base.client_hints || {}), brand: f.browser_brand };

  base.media_devices = {
    audio_input_count: f.media_audio_in,
    audio_output_count: f.media_audio_out,
    video_input_count: f.media_video_in,
  };

  base.geolocation =
    f.geo_mode === "manual"
      ? { mode: "manual", latitude: f.geo_lat, longitude: f.geo_lng, accuracy: f.geo_accuracy }
      : { mode: "auto" };

  base.noise = {
    canvas:       { enabled: f.noise_canvas === "auto",       seed: noiseSeed(f.id, "canvas") },
    webgl:        { enabled: f.noise_webgl === "auto",        seed: noiseSeed(f.id, "webgl"), intensity: f.noise_webgl === "auto" ? 0.0005 : 0 },
    audio:        { enabled: f.noise_audio === "auto",        seed: noiseSeed(f.id, "audio") },
    client_rects: { enabled: f.noise_client_rects === "auto", seed: noiseSeed(f.id, "client_rects"), max_offset: f.noise_client_rects === "auto" ? 1 : 0 },
    sensors:      { enabled: f.noise_sensors === "auto",      seed: noiseSeed(f.id, "sensors") },
    fonts:        { enabled: f.noise_fonts === "auto",        seed: noiseSeed(f.id, "fonts") },
  };
  base.blocked_ports = [...f.blocked_ports].sort((a, b) => a - b);

  return base;
}

// ---- app shell ----

const readVibe = (): Vibe => migrateVibe(localStorage.getItem("veilo-theme"));

export default function App() {
  const [section, setSection] = useState<Section>("browsers");
  // Invite-only pages the shop turned on for this account (Admin → Accounts → "iPhone beta").
  const [features, setFeatures] = useState<string[]>([]);
  useEffect(() => {
    const load = () => {
      invoke<AccountStatus>("account_status").then((s) => setFeatures(s.features ?? [])).catch(() => {});
      invoke("account_report_version").catch(() => {});
    };
    load();
    const t = window.setInterval(load, 60_000);
    window.addEventListener(ACCOUNT_CHANGED, load);
    return () => { window.clearInterval(t); window.removeEventListener(ACCOUNT_CHANGED, load); };
  }, []);
  const [vibe, setVibe] = useState<Vibe>(readVibe);
  useEffect(() => {
    document.documentElement.setAttribute("data-vibe", vibe);
    localStorage.setItem("veilo-theme", vibe);
  }, [vibe]);
  return (
    <>
      {/* Custom title bar; drag-region outside .app stays clickable above modals. */}
      <div
        className={`titlebar ${HOST_OS === "macOS" ? "titlebar-mac" : "titlebar-custom"}`}
        data-tauri-drag-region
      >
        <span className="titlebar-title">Veil<span className="brand-o">o</span> <span className="brand-sub">Browser</span></span>
        {/* Custom min/max/close on Win/Linux (macOS uses native traffic lights). */}
        {HOST_OS !== "macOS" && (
          <div className="titlebar-controls">
            <button
              className="tb-btn"
              aria-label="Minimize"
              onClick={() => getCurrentWindow().minimize()}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <line x1="1" y1="5" x2="9" y2="5" stroke="currentColor" strokeWidth="1" />
              </svg>
            </button>
            <button
              className="tb-btn"
              aria-label="Maximize"
              onClick={() => getCurrentWindow().toggleMaximize()}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" strokeWidth="1" />
              </svg>
            </button>
            <button
              className="tb-btn tb-close"
              aria-label="Close"
              onClick={() => getCurrentWindow().close()}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <line x1="1" y1="1" x2="9" y2="9" stroke="currentColor" strokeWidth="1" />
                <line x1="9" y1="1" x2="1" y2="9" stroke="currentColor" strokeWidth="1" />
              </svg>
            </button>
          </div>
        )}
      </div>
      <AccountGate>
      <FirstRunGate>
        <div className="app">
          <Sidebar
            section={section}
            onSelect={setSection}
            iphone={features.includes("iphone")}
            traffic={features.includes("traffic")}
            android={features.includes("android")}
            vibe={vibe}
            setVibe={setVibe}
          />
          <main className="main">
            {section === "browsers" && <BrowsersView />}
            {section === "android" && features.includes("android") && <AndroidView />}
            {section === "iphone" && features.includes("iphone") && <IphoneView />}
            {section === "traffic" && features.includes("traffic") && <TrafficView />}
            {section === "proxies" && <ProxiesView />}
            {section === "fingerprints" && <FingerprintsView />}
            {section === "premium" && <FingerprintsView premium />}
            {section === "androidTemplates" && features.includes("android") && <AndroidTemplatesView onOpenAndroid={() => setSection("android")} />}
            {section === "account" && <AccountView onOpenFingerprints={() => setSection("fingerprints")} />}
            {section === "settings" && <SettingsView />}
            {section === "extensions" && <ExtensionsView />}
            {section === "warmup" && <WarmupView />}
            {section === "trash" && <TrashView />}
          </main>
          <ToastHost />
          <WarmupHost />
          <EngineDownloadHost />
          <ConfirmHost />
        </div>
      </FirstRunGate>
      </AccountGate>
    </>
  );
}

function Sidebar({
  section, onSelect, iphone, traffic, android, vibe, setVibe,
}: {
  section: Section;
  onSelect: (s: Section) => void;
  iphone: boolean;
  traffic: boolean;
  android: boolean;
  vibe: Vibe;
  setVibe: (v: Vibe) => void;
}) {
  const sections: { label: string; items: { id: Section; label: string; svg: ReactNode; star?: boolean }[] }[] = [
    {
      label: "Workspace",
      items: [
        { id: "browsers", label: "Browsers", svg: <IconShard /> },
        ...(android ? [{ id: "android" as Section, label: "Android", svg: <IconPhone /> }] : []),
        ...(iphone ? [{ id: "iphone" as Section, label: "iPhone", svg: <IconPhone /> }] : []),
        { id: "proxies", label: "Proxies", svg: <IconWire /> },
        ...(traffic ? [{ id: "traffic" as Section, label: "Traffic", svg: <IconWire /> }] : []),
      ],
    },
    {
      label: "Library",
      items: [
        { id: "fingerprints", label: "Veilo Fingerprints", svg: <IconHex /> },
        { id: "premium" as Section, label: "Premium Fingerprints", svg: <IconHex />, star: true },
        ...(android ? [{ id: "androidTemplates" as Section, label: "Android Fingerprints", svg: <IconPhone /> }] : []),
      ],
    },
    {
      label: "System",
      items: [
        { id: "account", label: "My account", svg: <IconUser /> },
        { id: "trash", label: "Trash", svg: <IconTrash /> },
        { id: "settings", label: "App settings", svg: <IconCog /> },
        { id: "extensions", label: "Extensions", svg: <IconPuzzle /> },
        { id: "warmup", label: "Warm-up", svg: <IconFlame /> },
      ],
    },
  ];

  // Automation/MCP quick widget (fills the sidebar's lower space).
  const [autoUrl, setAutoUrl] = useState("");
  const [mcpBusy, setMcpBusy] = useState(false);
  useEffect(() => {
    invoke<{ base_url: string; enabled: boolean }>("api_info")
      .then((i) => setAutoUrl(i.enabled ? i.base_url : ""))
      .catch(() => {});
  }, []);
  const downloadMcp = async () => {
    const dir = await open({ directory: true, title: "Where to download the MCP server" });
    if (typeof dir !== "string") return;
    setMcpBusy(true);
    try {
      const p = await invoke<string>("mcp_download", { dir });
      toast.ok(`MCP downloaded to ${p}`);
    } catch (e) { toast.err("MCP download failed: " + String(e)); }
    finally { setMcpBusy(false); }
  };

  return (
    <aside className="sidebar">
      <div className="brand">
        <ShardLogo />
        <span>Veilo Browser</span>
      </div>
      <nav>
        {sections.map((sec) => (
          <div key={sec.label} className="nav-group">
            <div className="nav-group-label">{sec.label}</div>
            {sec.items.map((it) => (
              <button
                key={it.id}
                className={`nav-item ${section === it.id ? "active" : ""}`}
                onClick={() => onSelect(it.id)}
              >
                <span className="nav-icon">{it.svg}</span>
                <span>{it.label}</span>
                {it.star && <span className="nav-star" title="Premium — copy a specific real computer">★</span>}
                {section === it.id && <span className="nav-active-dot" />}
              </button>
            ))}
          </div>
        ))}
      </nav>
      <div className="sidebar-foot">
        <div className="side-auto">
          <div className="side-auto-head">Automation API</div>
          {autoUrl ? (
            <button
              className="side-auto-url"
              title="Copy API base URL"
              onClick={() => { clip.write(autoUrl); toast.ok("Copied API URL"); }}
            >
              <span className="mono">{autoUrl.replace(/^https?:\/\//, "")}</span>
              <Icon.Clone />
            </button>
          ) : (
            <div className="side-auto-off">API off — enable in Settings</div>
          )}
          <button className="side-auto-btn" onClick={downloadMcp} disabled={mcpBusy}>
            <Icon.Download /> {mcpBusy ? "Downloading…" : "Download MCP"}
          </button>
          <button
            className="side-auto-btn"
            onClick={() => {
              openUrl("https://github.com/veilonow/browser/blob/main/openapi.yaml").catch(() => {});
            }}
            title="Open the Automation API schema"
          >
            <Icon.Info /> Documentation
          </button>
        </div>
        <div className="vibe-dots-row" role="group" aria-label="App theme">
          {VIBES.map((v) => (
            <button
              key={v.id}
              type="button"
              className={`vibe-dot ${vibe === v.id ? "active" : ""}`}
              style={{ background: `linear-gradient(135deg, ${v.colors[0]}, ${v.colors[1]})` }}
              onClick={() => setVibe(v.id)}
              aria-pressed={vibe === v.id}
              title={v.name}
            />
          ))}
        </div>
        <VersionPill />
      </div>
    </aside>
  );
}

// ---- logos / icons ----

function ShardLogo() {
  return (
    <svg width="22" height="22" viewBox="0 0 512 512" className="shard-logo">
      <defs>
        <linearGradient id="g1" x1="0" x2="1" y1="0" y2="1">
          <stop offset="0%" stopColor="#7c5cff" />
          <stop offset="55%" stopColor="#5b7bff" />
          <stop offset="100%" stopColor="#22d3ee" />
        </linearGradient>
      </defs>
      <rect width="512" height="512" rx="118" fill="url(#g1)" />
      <g fill="none" stroke="#fff" strokeLinejoin="round" strokeLinecap="round">
        <path d="M256 96 L392 224 L256 424 L120 224 Z" strokeWidth="26" />
        <path d="M120 224 H392" strokeWidth="15" strokeOpacity="0.5" />
        <path d="M256 96 L198 224 L256 424 M256 96 L314 224 L256 424" strokeWidth="15" strokeOpacity="0.5" />
      </g>
    </svg>
  );
}
const IconShard = () => (
  <svg width="14" height="14" viewBox="0 0 14 14"><path d="M7 1L13 7L7 13L1 7Z" fill="currentColor" /></svg>
);
const IconWire = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
    <path d="M2 4H10M4 10H12M3 4L1 6L3 8M11 6L13 8L11 10" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round"/>
  </svg>
);
const IconPhone = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
    <rect x="4" y="1.5" width="6" height="11" rx="1.4" stroke="currentColor" strokeWidth="1.3"/>
    <path d="M6.3 10.5h1.4" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
  </svg>
);
const IconHex = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
    <path d="M7 1L12 4V10L7 13L2 10V4Z" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round"/>
  </svg>
);
const IconUser = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
    <circle cx="7" cy="4.6" r="2.4" stroke="currentColor" strokeWidth="1.4"/>
    <path d="M2.2 12.6c.6-2.4 2.5-3.8 4.8-3.8s4.2 1.4 4.8 3.8" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round"/>
  </svg>
);
const IconCog = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
    <circle cx="7" cy="7" r="2" stroke="currentColor" strokeWidth="1.4"/>
    <path d="M7 1V3M7 11V13M1 7H3M11 7H13M2.5 2.5L4 4M10 10L11.5 11.5M2.5 11.5L4 10M10 4L11.5 2.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round"/>
  </svg>
);
const IconCopy = () => (
  <svg width="13" height="13" viewBox="0 0 14 14" fill="none">
    <rect x="4.4" y="4.4" width="7.2" height="7.2" rx="1.4" stroke="currentColor" strokeWidth="1.3"/>
    <path d="M9.4 2.4H3.1c-.66 0-1.2.54-1.2 1.2v6.3" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
  </svg>
);
/// Read-only value with inline copy glyph.
function CopyField({ value, secret }: { value: string; secret?: boolean }) {
  return (
    <div className="copy-field">
      <input readOnly type={secret ? "password" : "text"} value={value} />
      <button
        type="button"
        className="copy-icon"
        title="Copy"
        onClick={async () => { try { await clip.write(value); toast.ok("Copied"); } catch (e) { toast.err(String(e)); } }}
      >
        <IconCopy />
      </button>
    </div>
  );
}
const IconTrash = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none" aria-hidden="true">
    <path d="M2.5 3.5h9M5.5 3.5V2.5h3v1M3.5 3.5l.6 8h5.8l.6-8M6 6v4M8 6v4" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round"/>
  </svg>
);
const IconPuzzle = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none" aria-hidden="true">
    <path d="M5.3 2.1a1 1 0 0 1 1.9 0c.1.5.6.7 1 .5l.9-.3 1 2.4-.8.4c-.4.2-.4.8 0 1l.8.4-1 2.4-.9-.3c-.4-.2-.9 0-1 .5a1 1 0 0 1-1.9 0c-.1-.5-.6-.7-1-.5l-.9.3-1-2.4.8-.4c.4-.2.4-.8 0-1l-.8-.4 1-2.4.9.3c.4.2.9 0 1-.5Z" stroke="currentColor" strokeWidth="1.1" strokeLinejoin="round"/>
  </svg>
);
const IconFlame = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="none" aria-hidden="true">
    <path d="M7 1.5c.4 2-1 2.8-1.9 3.9C4 6.8 3.5 8 3.5 9a3.5 3.5 0 0 0 7 0c0-1.2-.6-2.3-1.4-3.1.1.9-.4 1.5-1 1.6.4-1.3-.2-2.8-1.1-6Z" stroke="currentColor" strokeWidth="1.1" strokeLinejoin="round"/>
  </svg>
);

/// Inline-SVG icon set; stroke-based at 14x14, inherits color, `size` override.
type IconProps = { size?: number; className?: string };
const Icon = {
  Shuffle: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" className={className}>
      <path d="M16 3h5v5M4 20 21 3M21 16v5h-5M15 15l6 6M4 4l5 5" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"/>
    </svg>
  ),
  Pin: ({ size = 13, className }: IconProps) => (
    // Upright thumbtack (Lucide "pin").
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" className={className}>
      <path d="M12 17v5" stroke="currentColor" strokeWidth="2" strokeLinecap="round"/>
      <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"
            stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round"/>
    </svg>
  ),
  Edit: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M10 1.5l2.5 2.5M9 2.5l2.5 2.5M2.5 9l6.5-6.5 2.5 2.5L5 11.5l-3 0.5z"
            stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" strokeLinecap="round"/>
    </svg>
  ),
  Clone: ({ size = 13, className }: IconProps) => (
    // "Duplicate" — two offset rounded rectangles.
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <rect x="4.5" y="4.5" width="8" height="8" rx="1.5" stroke="currentColor" strokeWidth="1.3"/>
      <path d="M2 9.5V2.5C2 1.95 2.45 1.5 3 1.5h7" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
    </svg>
  ),
  More: ({ size = 13, className }: IconProps) => (
    // Vertical kebab — opens the same menu as right-click.
    <svg width={size} height={size} viewBox="0 0 14 14" fill="currentColor" className={className}>
      <circle cx="7" cy="2.5" r="1.3" />
      <circle cx="7" cy="7" r="1.3" />
      <circle cx="7" cy="11.5" r="1.3" />
    </svg>
  ),
  Trash: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M2 3.5h10M5 3.5V2.2C5 1.8 5.3 1.5 5.7 1.5h2.6c0.4 0 0.7 0.3 0.7 0.7v1.3M3.3 3.5l0.7 8.4c0 0.4 0.4 0.6 0.7 0.6h4.6c0.4 0 0.7-0.2 0.7-0.6L10.7 3.5"
            stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round"/>
      <path d="M6 6v4M8 6v4" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
    </svg>
  ),
  Refresh: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M12 7a5 5 0 1 1-1.5-3.5M12 1.5v3h-3" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round"/>
    </svg>
  ),
  Info: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <circle cx="7" cy="7" r="5.5" stroke="currentColor" strokeWidth="1.3"/>
      <path d="M7 6.3v3.7" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
      <circle cx="7" cy="4.4" r="0.75" fill="currentColor"/>
    </svg>
  ),
  Folder: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M1.5 4.5V3c0-0.5 0.4-1 1-1h3l1.5 1.5h5c0.5 0 1 0.5 1 1V11c0 0.5-0.5 1-1 1H2.5c-0.6 0-1-0.5-1-1V4.5z"
            stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round"/>
    </svg>
  ),
  Upload: ({ size = 13, className }: IconProps) => (
    // Up-arrow into a tray — used for "Export".
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M7 1.5v7M4 4.5l3-3 3 3M2.5 9.5V12c0 0.3 0.2 0.5 0.5 0.5h8c0.3 0 0.5-0.2 0.5-0.5V9.5"
            stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round"/>
    </svg>
  ),
  Download: ({ size = 13, className }: IconProps) => (
    // Down-arrow into a tray — used for "Import".
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M7 8.5v-7M4 5.5l3 3 3-3M2.5 9.5V12c0 0.3 0.2 0.5 0.5 0.5h8c0.3 0 0.5-0.2 0.5-0.5V9.5"
            stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round"/>
    </svg>
  ),
  Globe: ({ size = 14, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <circle cx="7" cy="7" r="5.5" stroke="currentColor" strokeWidth="1.3"/>
      <path d="M1.5 7h11M7 1.5c1.8 2 1.8 9 0 11M7 1.5c-1.8 2-1.8 9 0 11" stroke="currentColor" strokeWidth="1.2"/>
    </svg>
  ),
  Clock: ({ size = 14, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <circle cx="7" cy="7" r="5.5" stroke="currentColor" strokeWidth="1.3"/>
      <path d="M7 3.5V7l2.5 1.5" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
    </svg>
  ),
  Building: ({ size = 14, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" fill="none" className={className}>
      <path d="M3 12.5V2.5h6v10M9 6.5h2.5V12.5M5 4.5h2M5 6.5h2M5 8.5h2M5 10.5h2"
            stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" strokeLinecap="round"/>
    </svg>
  ),
  Pin2: ({ size = 11, className }: IconProps) => (
    // Filled inline pin marker (11px).
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" className={className}>
      <path d="M12 17v5" stroke="currentColor" strokeWidth="2" strokeLinecap="round"/>
      <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"
            fill="currentColor" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round"/>
    </svg>
  ),
  Stop: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" className={className}>
      <rect x="3" y="3" width="8" height="8" rx="1" fill="currentColor"/>
    </svg>
  ),
  Play: ({ size = 13, className }: IconProps) => (
    <svg width={size} height={size} viewBox="0 0 14 14" className={className}>
      <path d="M4 2.5l8 4.5-8 4.5z" fill="currentColor"/>
    </svg>
  ),
};

// ---- Browsers view ----

function BrowsersView() {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [proxies, setProxies] = useState<ProxyEntry[]>([]);
  const [search, setSearch] = useState("");
  const [folder, setFolder] = useState("all");
  const [expanded, setExpanded] = useState<string | null>(null);
  const [draft, setDraft] = useState<ProfileForm | null>(null);
  // Value = epoch ms at which the engine was first observed running. Used
  // both as a truthy flag (any number = running) and as the anchor for the
  // ticking uptime display in the Status column.
  const [running, setRunning] = useState<Record<string, number>>({});
  // Re-render trigger so the uptime label ticks every second without
  // re-fetching the process list (which polls every 2s).
  const [, setUptimeTick] = useState(0);
  useEffect(() => {
    if (Object.keys(running).length === 0) return;
    const h = setInterval(() => setUptimeTick((t) => t + 1), 1000);
    return () => clearInterval(h);
  }, [running]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [viewMode, setViewMode] = useState<"list" | "cards">(
    () => (localStorage.getItem("veilo-view") === "cards" ? "cards" : "list"),
  );
  const switchView = (m: "list" | "cards") => {
    setViewMode(m);
    try { localStorage.setItem("veilo-view", m); } catch { /* ignore */ }
  };
  // Profile clicked in card view: opens a brief detail panel.
  const [detail, setDetail] = useState<ProfileMeta | null>(null);
  const [detailStored, setDetailStored] = useState<any | null>(null);
  const openDetail = async (p: ProfileMeta) => {
    setDetail(p);
    setDetailStored(null);
    try { setDetailStored(await invoke<any>("profile_get", { id: p.id })); } catch { /* best effort */ }
  };
  const [templatePickerOpen, setTemplatePickerOpen] = useState(false);
  const [fingerprints, setFingerprints] = useState<FingerprintEntry[]>([]);
  const [quickEdit, setQuickEdit] = useState<{ kind: "proxy" | "notes"; profile: ProfileMeta } | null>(null);
  // Empty folders persist in localStorage until a profile lands in them.
  const [folderRegistry, setFolderRegistry] = useState<string[]>(() => {
    try { return JSON.parse(localStorage.getItem("veilo-folders") || "[]"); }
    catch { return []; }
  });
  const [groupModal, setGroupModal] = useState<
    | { mode: "create" }
    | { mode: "move"; profileId: string }
    | { mode: "rename"; group: string }
    | { mode: "bulk" }
    | null
  >(null);
  // Folder name currently highlighted as a drag-and-drop target ("__all__"
  // for the All tab).  Cleared in dragleave/drop.
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const rememberFolder = (f: string) =>
    setFolderRegistry((r) => {
      const next = r.includes(f) ? r : [...r, f];
      localStorage.setItem("veilo-folders", JSON.stringify(next));
      return next;
    });
  const replaceGroupInRegistry = (oldName: string, newName: string) =>
    setFolderRegistry((groups) => {
      const next = renameGroupInRegistry(groups, oldName, newName);
      localStorage.setItem("veilo-folders", JSON.stringify(next));
      return next;
    });
  const forgetGroup = (name: string) =>
    setFolderRegistry((groups) => {
      const next = deleteGroupFromRegistry(groups, name);
      localStorage.setItem("veilo-folders", JSON.stringify(next));
      return next;
    });
  const ctx = useContextMenu();

  const reload = async () => {
    try {
      setProfiles(await invoke<ProfileMeta[]>("profile_list"));
      setProxies(await invoke<ProxyEntry[]>("proxy_list"));
    } catch (e) {
      toast.err(String(e));
    }
  };
  useEffect(() => { reload(); }, []);
  useEffect(() => {
    invoke<FingerprintEntry[]>("fingerprint_list").then(setFingerprints).catch((e) => toast.err(String(e)));
  }, []);

  // Scroll the expanded editor into view after expand animation.
  useEffect(() => {
    if (!expanded || expanded === "__new__") return;
    const t = setTimeout(() => {
      const el = document.querySelector<HTMLElement>(".row-wrap.row-expanded .inline-editor");
      el?.scrollIntoView({ behavior: "smooth", block: "center" });
    }, 60);
    return () => clearTimeout(t);
  }, [expanded]);

  // 2s poll for real child status; not optimistic UI state.  Uptime is
  // anchored to the moment the engine actually started (now - uptime_ms),
  // preserved across polls so the displayed clock doesn't jitter.  When a
  // profile transitions running → not-running, the backend has just bumped
  // its persisted `total_runtime_ms` — re-fetch profile_list so the Time
  // column reflects the new total (otherwise it shows whatever was on
  // disk before this session started, looking like a "reset").
  useEffect(() => {
    let cancelled = false;
    const tick = async () => {
      try {
        const list = await invoke<{ profile_id: string; pid: number; uptime_ms: number }[]>("process_list");
        if (cancelled) return;
        const now = Date.now();
        setRunning((prev) => {
          const next: Record<string, number> = {};
          for (const r of list) {
            next[r.profile_id] = prev[r.profile_id] ?? (now - r.uptime_ms);
          }
          // Detect any profile that was running on the previous tick but
          // dropped off this one — those need a profile_list refresh so
          // the freshly-accumulated total_runtime_ms appears in the UI.
          const justExited = Object.keys(prev).some((id) => !(id in next));
          if (justExited) {
            // Defer to next tick so React commits `next` before reload()
            // races against it.
            setTimeout(() => { if (!cancelled) reload(); }, 0);
          }
          return next;
        });
      } catch {}
    };
    tick();
    const handle = setInterval(tick, 2000);
    return () => { cancelled = true; clearInterval(handle); };
  }, []);

  const proxyMap = useMemo(() => Object.fromEntries(proxies.map((p) => [p.id, p])), [proxies]);

  // Folder tabs derived from profile assignments; "all" always first.
  const folders = useMemo(() => {
    const set = new Set<string>(folderRegistry);
    for (const p of profiles) if (p.folder) set.add(p.folder);
    return [...set].sort((a, b) => a.localeCompare(b));
  }, [profiles, folderRegistry]);

  const visible = useMemo(
    () =>
      profiles.filter(
        (p) =>
          (folder === "all" || p.folder === folder) &&
          p.name.toLowerCase().includes(search.toLowerCase()),
      ),
    [profiles, search, folder],
  );

  // Native non-passive wheel handler turns vertical scroll into horizontal tab scroll.
  const folderTabsRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = folderTabsRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (el.scrollWidth <= el.clientWidth || e.deltaY === 0) return;
      e.preventDefault();
      el.scrollLeft += e.deltaY;
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  // Pagination of the (filtered) profile list.
  const PAGE_SIZE = 20;
  const [page, setPage] = useState(1);
  const pageCount = Math.max(1, Math.ceil(visible.length / PAGE_SIZE));
  // Reset to page 1 when the filter changes; clamp if the list shrank.
  useEffect(() => { setPage(1); }, [folder, search]);
  useEffect(() => { if (page > pageCount) setPage(pageCount); }, [pageCount, page]);
  const paged = useMemo(
    () => visible.slice((page - 1) * PAGE_SIZE, page * PAGE_SIZE),
    [visible, page],
  );

  // Fall back to "all" when the active folder tab becomes empty.
  useEffect(() => {
    if (folder !== "all" && !folders.includes(folder)) setFolder("all");
  }, [folders, folder]);

  const runningCount = Object.values(running).filter(Boolean).length;

  // Block the Start button until `invoke("launch")` returns (success or
  // failure).  The launch includes pre-flight steps that can take real time
  // — UDP probe, geo lookup, Widevine pre-warm — and surfacing the busy
  // state for the whole window is what the user sees as "did it work?".
  // On failure we unlock immediately and toast the error.
  const [startBusy, setStartBusy] = useState<Set<string>>(new Set());
  const startStop = async (p: ProfileMeta) => {
    if (running[p.id]) {
      try {
        await invoke<boolean>("process_kill", { profileId: p.id });
      } catch (e) {
        toast.err(String(e));
      }
      return;
    }
    if (startBusy.has(p.id)) return;
    setStartBusy((s) => new Set([...s, p.id]));
    try {
      await invoke<number>("launch", { profileId: p.id });
      // Don't optimistically flip `running` here; the 2s poll above picks
      // up the new child immediately and anchors the uptime clock.
    } catch (e) {
      const msg = String(e);
      const limit = msg.match(/TRIAL_FP_LIMIT:(\d+)/);
      if (limit) {
        if ((await confirmModal({
          title: "Daily free-fingerprint limit reached",
          message: `Trial accounts can run ${limit[1]} free fingerprints per day. Upgrade to a plan for unlimited fingerprints and profiles.`,
          buttons: [{ label: "Later", value: false }, { label: "See plans", value: true, primary: true }],
        })) === true) {
          openUrl("https://veilonow.io/browser.php#pricing").catch(() => {});
        }
      } else {
        toast.err(msg);
      }
    } finally {
      setStartBusy((s) => {
        const n = new Set(s);
        n.delete(p.id);
        return n;
      });
    }
  };

  const remove = async (id: string) => {
    if ((await confirmModal({ title: "Move to Trash", message: "Move this profile to the Trash? You can restore it later from the Trash, or delete it for good there." })) !== true) return;
    await invoke("profile_delete", { id });
    toast.ok("Moved to Trash. Restore it any time from the Trash.");
    reload();
  };

  const cloneProfile = async (id: string) => {
    try {
      await invoke<ProfileMeta>("profile_clone", { id });
      reload();
    } catch (e) { toast.err(String(e)); }
  };

  const warmUp = async (p: ProfileMeta) => {
    if (running[p.id]) { toast.err("Close this profile's window first — warm-up runs its own private session."); return; }
    toast.info(`Warming up ${p.name || "profile"} in the background…`);
    try {
      const r = await invoke<{ visited: number; failed: number }>("profile_warmup", { profileId: p.id });
      toast.ok(`Warm-up done — visited ${r.visited} site${r.visited === 1 ? "" : "s"}, built history & cookies.`);
    } catch (e) { toast.err(String(e)); }
  };

  const exportCookies = async (p: ProfileMeta) => {
    try {
      const path = await saveDialog({
        defaultPath: `${(p.name || p.id).replace(/[^\w.-]+/g, "_")}-cookies.json`,
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
      if (typeof path !== "string") return; // cancelled
      const n = await invoke<number>("cookies_export_to_file", { profileId: p.id, path });
      toast.ok(`Exported ${n} cookie${n === 1 ? "" : "s"}`);
      // Open the containing folder so the user sees exactly where it went.
      const dir = path.replace(/[/\\][^/\\]*$/, "");
      try { await openPath(dir); } catch {}
    } catch (e) { toast.err(String(e)); }
  };

  const importCookies = async (p: ProfileMeta) => {
    if (running[p.id]) { toast.err("Stop the profile before importing cookies"); return; }
    try {
      const path = await open({
        multiple: false, directory: false, title: "Select cookies JSON",
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
      if (typeof path !== "string") return;
      const text = await invoke<string>("read_text_file", { path });
      const cookies = JSON.parse(text);
      if (!Array.isArray(cookies)) { toast.err("Expected a JSON array of cookies"); return; }
      const n = await invoke<number>("cookies_import", { profileId: p.id, cookies });
      toast.ok(`Imported ${n} cookie${n === 1 ? "" : "s"}`);
    } catch (e) { toast.err(String(e)); }
  };

  // Per-profile action menu shared by right-click and ⋮ button.
  const runProfileAction = async (p: ProfileMeta, action: ProfileActionCommand) => {
    try {
      const result = await invoke<ActionRunResult>("actions_run", {
        profileId: p.id,
        actionId: action.action_id,
        commandId: action.command_id,
      });
      const output = [result.stdout, result.stderr].filter(Boolean).join("\n").trim();
      if (result.success) {
        toast.ok(output ? `${result.message}: ${output}` : result.message);
      } else {
        toast.err(output ? `${result.message}: ${output}` : result.message);
      }
    } catch (e) { toast.err(String(e)); }
  };

  const openActionsConfig = async () => {
    try {
      const path = await invoke<string>("actions_config_path");
      await openPath(path);
    } catch (e) { toast.err(String(e)); }
  };

  const openProfileMenu = async (e: React.MouseEvent, p: ProfileMeta) => {
    e.preventDefault();
    e.stopPropagation();
    const [actionsResult] = await Promise.allSettled([
      invoke<ProfileActionCommand[]>("actions_list", { profileId: p.id }),
    ]);
    if (actionsResult.status === "rejected") toast.err(String(actionsResult.reason));
    const actions = actionsResult.status === "fulfilled" ? actionsResult.value : [];
    ctx.open(e, profileMenu(p, actions));
  };

  const profileMenu = (
    p: ProfileMeta,
    actions: ProfileActionCommand[] = [],
  ) => [
    { label: running[p.id] ? "Stop" : "Launch", onClick: () => startStop(p) },
    { label: "Edit", onClick: () => expand(p.id) },
    { label: "Warm up", onClick: () => warmUp(p) },
    { label: "Clone", onClick: () => cloneProfile(p.id) },
    { label: p.pinned ? "Unpin" : "Pin to top", onClick: () => togglePin(p) },
    { sep: true, label: "", onClick: () => {} },
    { label: "Add to group…", onClick: () => setGroupModal({ mode: "move", profileId: p.id }) },
    ...(p.folder
      ? [{ label: "Remove from group", onClick: () => setProfileFolder(p.id, "") }]
      : []),
    { sep: true, label: "", onClick: () => {} },
    { label: "Export cookies", onClick: () => exportCookies(p) },
    { label: "Import cookies", onClick: () => importCookies(p) },
    { sep: true, label: "", onClick: () => {} },
    ...actions.map((action) => ({
      label: `Action: ${action.label}`,
      onClick: () => runProfileAction(p, action),
    })),
    { label: "Edit actions config", onClick: openActionsConfig },
    { sep: true, label: "", onClick: () => {} },
    { label: "Delete", onClick: () => remove(p.id), danger: true },
  ];

  const togglePin = async (p: ProfileMeta) => {
    try {
      await invoke("profile_set_pin", { id: p.id, pinned: !p.pinned });
      reload();
    } catch (e) { toast.err(String(e)); }
  };

  const setProfileFolder = async (id: string, f: string) => {
    try {
      await invoke("profile_set_folder", { id, folder: f });
      if (f) rememberFolder(f);
      reload();
    } catch (e) { toast.err(String(e)); }
  };

  const renameGroup = async (oldName: string, newName: string) => {
    const trimmed = newName.trim();
    if (!trimmed || trimmed === oldName) {
      setGroupModal(null);
      return;
    }
    try {
      const count = await invoke<number>("folder_rename", { old: oldName, new: trimmed });
      replaceGroupInRegistry(oldName, trimmed);
      if (folder === oldName) setFolder(trimmed);
      setGroupModal(null);
      await reload();
      toast.ok(`Renamed group to “${trimmed}” (${count} profile${count === 1 ? "" : "s"})`);
    } catch (e) { toast.err(String(e)); }
  };

  const deleteGroup = async (name: string) => {
    const count = profiles.filter((p) => p.folder === name).length;
    const confirmed = await confirmModal({
      title: `Delete group “${name}”`,
      message: count > 0
        ? `Delete this group? Its ${count} profile${count === 1 ? "" : "s"} will move back to All. No profiles will be deleted.`
        : "Delete this empty group? No profiles will be deleted.",
      danger: true,
    });
    if (confirmed !== true) return;
    try {
      const moved = await invoke<number>("folder_delete", {
        folder: name,
        deleteProfiles: false,
      });
      forgetGroup(name);
      if (folder === name) setFolder("all");
      await reload();
      toast.ok(`Deleted group “${name}” (${moved} profile${moved === 1 ? "" : "s"} moved to All)`);
    } catch (e) { toast.err(String(e)); }
  };

  const addSelectedToGroup = async (targetGroup: string) => {
    const ids = [...selected];
    if (ids.length === 0) {
      setGroupModal(null);
      return;
    }
    try {
      for (const id of ids) {
        await invoke("profile_set_folder", { id, folder: targetGroup });
      }
      rememberFolder(targetGroup);
      setSelected(new Set());
      setGroupModal(null);
      await reload();
      toast.ok(`Added ${ids.length} profile${ids.length === 1 ? "" : "s"} to “${targetGroup}”`);
    } catch (e) { toast.err(String(e)); }
  };

  const bulkLaunch = async () => {
    for (const id of selected) {
      if (running[id]) continue;
      try { await invoke<number>("launch", { profileId: id }); } catch {}
    }
    setSelected(new Set());
  };

  const bulkStop = async () => {
    for (const id of selected) {
      try { await invoke<boolean>("process_kill", { profileId: id }); } catch {}
    }
    setSelected(new Set());
  };

  const bulkDelete = async () => {
    const ids = [...selected];
    if (ids.length === 0) return;
    if ((await confirmModal({ title: "Move to Trash", message: `Move ${ids.length} profile${ids.length === 1 ? "" : "s"} to the Trash? You can restore them from the Trash.` })) !== true) return;
    for (const id of ids) {
      try { await invoke("profile_delete", { id }); } catch (e) { toast.err(String(e)); }
    }
    setSelected(new Set());
    reload();
    toast.ok(`Moved ${ids.length} to Trash`);
  };

  /// Dump selected profile FingerprintConfigs as a JSON array to clipboard.
  const bulkExport = async () => {
    const ids = [...selected];
    if (ids.length === 0) return;
    try {
      const payloads = await Promise.all(ids.map((id) => invoke<any>("profile_get", { id })));
      await clip.write(JSON.stringify(payloads, null, 2));
      toast.ok(`Copied ${payloads.length} to clipboard`);
    } catch (e) { toast.err(String(e)); }
  };

  // Paste profile JSON from clipboard → fresh profiles.
  const bulkImport = async () => {
    try {
      const text = await clip.read();
      if (!text.trim()) { toast.err("Clipboard is empty"); return; }
      const data = JSON.parse(text);
      const arr = Array.isArray(data) ? data : [data];
      const n = await invoke<number>("profile_import", { payloads: arr });
      reload();
      toast.ok(`Imported ${n} profile${n === 1 ? "" : "s"}`);
    } catch (e) { toast.err("Import failed: " + String(e)); }
  };

  const expand = async (id: string) => {
    if (expanded === id) { setExpanded(null); setDraft(null); return; }
    const stored = await invoke<any>("profile_get", { id });
    setDraft(fromStored(stored));
    setExpanded(id);
  };

  const newProfile = async () => {
    // The inline editor lives in the list; creating always shows it there.
    switchView("list");
    setDraft({ ...defaultForm(), name: randomPersonName(profiles.map((p) => p.name)) });
    setExpanded("__new__");
  };
  // Edit from the card detail panel: jump to the list and open the inline editor.
  const editFromDetail = async (p: ProfileMeta) => {
    setDetail(null);
    switchView("list");
    await expand(p.id);
  };

  const saveDraft = async () => {
    if (!draft) return;
    try {
      const fp = fingerprints.find((g) => g.id === draft.gpu_preset_id) ?? null;
      const saved = await invoke<ProfileMeta>("profile_save", { payload: toStored(draft, fp) });
      await invoke("profile_bind_proxy", { profileId: saved.id, proxyId: draft.proxy_id });
      // A profile created while a folder tab is active should land in that
      // folder (otherwise it pops into "All" and the user has to drag it
      // back themselves).  `__new__` test scopes this to creations only —
      // edits preserve whatever folder the profile already had.
      if (!draft.id && folder && folder !== "all") {
        try { await invoke("profile_set_folder", { id: saved.id, folder }); }
        catch (e) { console.warn("auto-assign folder failed:", e); }
      }
      setExpanded(null);
      setDraft(null);
      reload();
      toast.ok(draft.id ? "Profile saved" : `Created "${saved.name}"`);
    } catch (e) { toast.err(String(e)); }
  };

  const toggleSel = (id: string) => {
    setSelected((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id); else n.add(id);
      return n;
    });
  };

  return (
    <section className="page">
      <Topbar crumbs={["Workspace", "Browsers"]} search={search} onSearch={setSearch} />

      <div className="metric-strip">
        <Metric label="Profiles" value={String(profiles.length)} accent />
        <Metric label="Running" value={String(runningCount)} pulse={runningCount > 0} />
        <Metric label="Proxies" value={String(proxies.length)} />
        <Metric label="Fingerprints" value={String(fingerprints.length)} />
      </div>

      <div className="page-title">
        <div className="title-with-tabs">
          <h1>Browsers</h1>
          <div className="folder-tabs" ref={folderTabsRef}>
            <button
              className={`folder-tab ${folder === "all" ? "active" : ""} ${dropTarget === "__all__" ? "folder-tab-drop" : ""}`}
              onClick={() => setFolder("all")}
              // Unconditional preventDefault on dragover is the *only* way
              // HTML5 marks the element as a valid drop target — any extra
              // logic inside the handler is fine, but the preventDefault
              // itself must fire on every event or `drop` never lands.
              onDragOver={(e) => {
                e.preventDefault();
                e.dataTransfer.dropEffect = "move";
                if (dropTarget !== "__all__") setDropTarget("__all__");
              }}
              onDragLeave={(e) => {
                // Ignore enter-into-child events: relatedTarget will be a
                // descendant of the button, in which case the drag is still
                // over us — clearing the highlight here would steal the drop.
                if (!e.currentTarget.contains(e.relatedTarget as Node)) {
                  setDropTarget(null);
                }
              }}
              onDrop={(e) => {
                e.preventDefault();
                setDropTarget(null);
                const id = e.dataTransfer.getData("application/x-veilo-profile")
                        || e.dataTransfer.getData("text/plain");
                if (id) setProfileFolder(id, "");           // "" = unassign folder
              }}
            >
              All<span className="tab-count">{profiles.length}</span>
            </button>
            {folders.map((f) => (
              <button
                key={f}
                className={`folder-tab ${folder === f ? "active" : ""} ${dropTarget === f ? "folder-tab-drop" : ""}`}
                onClick={() => setFolder(f)}
                title="Right-click for group actions · drop profiles to add them"
                onContextMenu={(e) =>
                  ctx.open(e, [
                    { label: "Rename group…", onClick: () => setGroupModal({ mode: "rename", group: f }) },
                    { label: "Delete group…", onClick: () => deleteGroup(f), danger: true },
                  ])
                }
                onDragOver={(e) => {
                  e.preventDefault();
                  e.dataTransfer.dropEffect = "move";
                  if (dropTarget !== f) setDropTarget(f);
                }}
                onDragLeave={(e) => {
                  if (!e.currentTarget.contains(e.relatedTarget as Node)) {
                    setDropTarget(null);
                  }
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  setDropTarget(null);
                  const id = e.dataTransfer.getData("application/x-veilo-profile")
                          || e.dataTransfer.getData("text/plain");
                  if (id) setProfileFolder(id, f);
                }}
              >
                {f}
                <span className="tab-count">
                  {profiles.filter((p) => p.folder === f).length}
                </span>
              </button>
            ))}
            <button
              className="folder-tab folder-tab-add"
              title="Create a new group"
              onClick={() => setGroupModal({ mode: "create" })}
            >
              +
            </button>
          </div>
        </div>
        <div className="page-actions">
          {selected.size > 0 && (
            <div className="bulk-bar">
              <span>{selected.size} selected</span>
              <button className="btn-ghost btn-sm" onClick={() => setGroupModal({ mode: "bulk" })}>
                <Icon.Folder /> Add to group
              </button>
              <button className="btn-ghost btn-sm" onClick={bulkLaunch}><Icon.Play /> Launch</button>
              <button className="btn-ghost btn-sm" onClick={bulkStop}><Icon.Stop /> Stop</button>
              <button className="btn-ghost btn-sm" onClick={bulkExport}><Icon.Upload /> Export</button>
              <button className="btn-ghost btn-sm" onClick={bulkDelete}><Icon.Trash /> Delete</button>
              <button className="btn-ghost btn-sm" onClick={() => setSelected(new Set())}>Clear</button>
            </div>
          )}
          <div className="view-toggle" role="group" aria-label="View mode">
            <button
              className={viewMode === "list" ? "active" : ""}
              onClick={() => switchView("list")}
              title="List view"
              aria-label="List view"
            >
              <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round"><path d="M5 4h8M5 8h8M5 12h8"/><circle cx="2.2" cy="4" r=".6" fill="currentColor" stroke="none"/><circle cx="2.2" cy="8" r=".6" fill="currentColor" stroke="none"/><circle cx="2.2" cy="12" r=".6" fill="currentColor" stroke="none"/></svg>
            </button>
            <button
              className={viewMode === "cards" ? "active" : ""}
              onClick={() => switchView("cards")}
              title="Card view"
              aria-label="Card view"
            >
              <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4"><rect x="2" y="2" width="5" height="5" rx="1"/><rect x="9" y="2" width="5" height="5" rx="1"/><rect x="2" y="9" width="5" height="5" rx="1"/><rect x="9" y="9" width="5" height="5" rx="1"/></svg>
            </button>
          </div>
          <button className="btn-ghost" onClick={bulkImport} title="Create profiles from exported JSON in the clipboard"><Icon.Download /> Import</button>
          <button className="btn-ghost" onClick={() => setTemplatePickerOpen(true)}><ShardMini /> From template</button>
          <button className="btn-primary" onClick={newProfile}>+ New profile</button>
        </div>
      </div>
      {templatePickerOpen && (
        <TemplatePicker
          fingerprints={fingerprints}
          onPick={async (tplId) => {
            try {
              const meta = await invoke<ProfileMeta>("profile_create_from_template", { templateId: tplId });
              setTemplatePickerOpen(false);
              reload();
              toast.ok(`Profile "${meta.name}" created`);
              // Auto-open the new profile in editor
              setTimeout(async () => {
                const stored = await invoke<any>("profile_get", { id: meta.id });
                setDraft(fromStored(stored));
                setExpanded(meta.id);
              }, 50);
            } catch (e) { toast.err(String(e)); }
          }}
          onClose={() => setTemplatePickerOpen(false)}
        />
      )}
      {groupModal && (() => {
        if (groupModal.mode === "create") {
          return (
            <GroupModal
              mode="create"
              existing={folders}
              onSubmit={(name) => {
                const group = name.trim();
                if (!group) return;
                rememberFolder(group);
                setFolder(group);
                setGroupModal(null);
              }}
              onClose={() => setGroupModal(null)}
            />
          );
        }
        if (groupModal.mode === "rename") {
          return (
            <GroupModal
              mode="rename"
              existing={folders.filter((name) => name !== groupModal.group)}
              initialName={groupModal.group}
              onSubmit={(name) => void renameGroup(groupModal.group, name)}
              onClose={() => setGroupModal(null)}
            />
          );
        }
        if (groupModal.mode === "bulk") {
          return (
            <GroupModal
              mode="bulk"
              existing={folders}
              onPick={(group) => void addSelectedToGroup(group)}
              onClose={() => setGroupModal(null)}
            />
          );
        }
        const moving = profiles.find((profile) => profile.id === groupModal.profileId) ?? null;
        const pickable = folders.filter((name) => name !== moving?.folder);
        const assign = (group: string) => {
          void setProfileFolder(groupModal.profileId, group);
          setGroupModal(null);
        };
        return (
          <GroupModal
            mode="move"
            existing={pickable}
            onPick={assign}
            onSubmit={(name) => {
              const group = name.trim();
              if (group) assign(group);
            }}
            onClose={() => setGroupModal(null)}
          />
        );
      })()}

      {viewMode === "list" && (
      <div className="rows">
        <div className="rows-head t-cols">
          <div></div>
          <div>
            <input
              type="checkbox"
              title="Select all on this page"
              // Header checkbox toggles only visible page rows; other pages preserved.
              checked={paged.length > 0 && paged.every((p) => selected.has(p.id))}
              ref={(el) => {
                if (!el) return;
                const anySel = paged.some((p) => selected.has(p.id));
                const allSel = paged.length > 0 && paged.every((p) => selected.has(p.id));
                el.indeterminate = anySel && !allSel;
              }}
              onChange={(e) => {
                setSelected((prev) => {
                  const next = new Set(prev);
                  if (e.target.checked) {
                    for (const p of paged) next.add(p.id);
                  } else {
                    for (const p of paged) next.delete(p.id);
                  }
                  return next;
                });
              }}
            />
          </div>
          <div>Name</div><div>Status</div><div>Proxy</div><div>Notes</div><div className="head-time">Time</div><div className="head-lastrun">Last run</div><div></div>
        </div>
        {expanded === "__new__" && draft && (
          <div className="row-wrap row-expanded row-new">
            <InlineEditor
              draft={draft}
              setDraft={setDraft}
              proxies={proxies}
              fingerprints={fingerprints}
              onProxiesChanged={reload}
              onSave={saveDraft}
              onCancel={() => { setExpanded(null); setDraft(null); }}
            />
          </div>
        )}
        {paged.map((p) => {
          const px = p.proxy_id ? proxyMap[p.proxy_id] : null;
          const isRunning = !!running[p.id];
          const isExpanded = expanded === p.id;
          const isSel = selected.has(p.id);
          return (
            <div
              key={p.id}
              className={`row-wrap ${isRunning ? "row-running" : ""} ${isExpanded ? "row-expanded" : ""} ${p.pinned ? "row-pinned" : ""}`}
              onContextMenu={(e) => openProfileMenu(e, p)}
              draggable={!isExpanded}
              onDragStart={(e) => {
                e.dataTransfer.effectAllowed = "move";
                // Set BOTH a custom MIME (so non-folder drop zones can ignore
                // it) and text/plain (because Firefox refuses to start a
                // drag at all without text/plain, and some Chromium variants
                // hide custom MIME values from `dataTransfer.types` during
                // dragover for cross-origin reasons).
                e.dataTransfer.setData("application/x-veilo-profile", p.id);
                e.dataTransfer.setData("text/plain", p.id);
                // Replace the default full-row ghost (it obscures the folder
                // tabs and stops the drop event firing on them) with a tiny
                // chip that floats next to the cursor.
                const chip = document.createElement("div");
                chip.className = "drag-chip";
                chip.textContent = p.name || p.id.slice(0, 8);
                document.body.appendChild(chip);
                e.dataTransfer.setDragImage(chip, 12, 12);
                // The ghost is rasterised synchronously from the live DOM,
                // so we can safely remove it on the next tick.
                setTimeout(() => chip.remove(), 0);
              }}
            >
              <div className="row t-cols">
                <div className="cell-strip">
                  <span className={`shard ${isRunning ? "shard-on" : "shard-off"}`} />
                </div>
                <div>
                  <input type="checkbox" checked={isSel} onChange={() => toggleSel(p.id)} />
                </div>
                <div className="cell-name" onClick={() => expand(p.id)}>
                  <div className="name-main">
                    {p.pinned && <span className="pin-mark" title="Pinned"><Icon.Pin2 /></span>}
                    {p.name}
                  </div>
                  <div className="name-sub">{p.id.slice(0, 8)}</div>
                </div>
                <div>
                  <span className={`pill-status ${isRunning ? "ps-on" : "ps-off"}`}>
                    <i className="dot" />
                    {isRunning ? "Running" : "Idle"}
                  </span>
                </div>
                <div className="cell-click" onClick={() => setQuickEdit({ kind: "proxy", profile: p })} title="Change proxy">
                  {px ? (
                    <div className="proxy-cell">
                      <span className={`badge badge-${px.kind}`}>{px.kind}</span>
                      <span className="proxy-loc">
                        {px.country && (
                          <>
                            <CountryFlag cc={px.country} />
                            <span className="flag">{px.country}</span>
                          </>
                        )}
                        <span className="mono small">{px.host}:{px.port}</span>
                      </span>
                    </div>
                  ) : <span className="muted small">— direct —</span>}
                </div>
                <div
                  className="cell-notes cell-click"
                  title={p.notes || "Click to edit notes"}
                  onClick={() => setQuickEdit({ kind: "notes", profile: p })}
                >
                  {p.notes || <span className="muted">—</span>}
                </div>
                <div className="cell-time">
                  <span className={`small ${isRunning ? "" : "muted"}`}>
                    {(() => {
                      const live = isRunning ? Date.now() - running[p.id] : 0;
                      const total = p.total_runtime_ms + live;
                      return total > 0 ? fmtUptime(total) : "—";
                    })()}
                  </span>
                </div>
                <div className="cell-lastrun"><span className="muted small">{p.last_launched_at ? fmtTs(p.last_launched_at) : "never"}</span></div>
                <div className="row-actions">
                  <button
                    className={`btn-launch ${isRunning ? "btn-launch-stop" : ""}`}
                    onClick={() => startStop(p)}
                    disabled={!isRunning && startBusy.has(p.id)}
                    title={!isRunning && startBusy.has(p.id) ? "Starting (UDP probe + geo + spawn)…" : undefined}
                  >
                    {isRunning ? (
                      <><span className="btn-launch-ico"><Icon.Stop size={10} /></span><span>Stop</span></>
                    ) : startBusy.has(p.id) ? (
                      <><span className="btn-launch-ico spin"><Icon.Play size={10} /></span><span>Starting…</span></>
                    ) : (
                      <><span className="btn-launch-ico"><Icon.Play size={10} /></span><span>Start</span></>
                    )}
                  </button>
                  <button
                    className={`icon-btn ${p.pinned ? "icon-btn-on" : ""}`}
                    onClick={() => togglePin(p)}
                    title={p.pinned ? "Unpin" : "Pin to top"}
                  >
                    <Icon.Pin />
                  </button>
                  <button className="icon-btn" onClick={() => expand(p.id)} title="Edit"><Icon.Edit /></button>
                  <button className="icon-btn" onClick={() => cloneProfile(p.id)} title="Clone"><Icon.Clone /></button>
                  <button className="icon-btn danger" onClick={() => remove(p.id)} title="Delete"><Icon.Trash /></button>
                  <button
                    className="icon-btn"
                    onClick={(e) => openProfileMenu(e, p)}
                    title="More actions"
                  ><Icon.More /></button>
                </div>
              </div>
              {isExpanded && draft && (
                <InlineEditor
                  draft={draft}
                  setDraft={setDraft}
                  proxies={proxies}
                  fingerprints={fingerprints}
                  onProxiesChanged={reload}
                  onSave={saveDraft}
                  onCancel={() => { setExpanded(null); setDraft(null); }}
                />
              )}
            </div>
          );
        })}
        {visible.length === 0 && !expanded && (
          <div className="empty-rich">
            <div className="empty-shard"><ShardLogo /></div>
            <h3>No profiles yet</h3>
            <p>Pick a fingerprint template to start from a curated real-Chrome snapshot, or build one from scratch.</p>
            <div className="empty-cta">
              <button className="btn-ghost" onClick={() => setTemplatePickerOpen(true)}><ShardMini /> From template</button>
              <button className="btn-primary" onClick={newProfile}>+ New profile</button>
            </div>
          </div>
        )}
      </div>
      )}
      {viewMode === "cards" && (
        <div className="cards-grid">
          {paged.map((p) => {
            const px = p.proxy_id ? proxyMap[p.proxy_id] : null;
            const isRunning = !!running[p.id];
            const isSel = selected.has(p.id);
            // Stable accent colour per profile, so cards are easy to tell apart.
            const hue = [...p.id].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 7) % 360;
            return (
              <div
                key={p.id}
                className={`pcard ${isRunning ? "pcard-running" : ""} ${p.pinned ? "pcard-pinned" : ""} ${isSel ? "pcard-sel" : ""}`}
                style={{ ["--pcard-accent" as any]: `hsl(${hue} 72% 58%)`, ["--pcard-tint" as any]: `hsl(${hue} 72% 58% / 0.08)` }}
                onClick={() => openDetail(p)}
                onContextMenu={(e) => openProfileMenu(e, p)}
              >
                <div className="pcard-top">
                  <span className={`pill-status ${isRunning ? "ps-on" : "ps-off"}`}><i className="dot" />{isRunning ? "Running" : "Idle"}</span>
                  <input type="checkbox" checked={isSel} onClick={(e) => e.stopPropagation()} onChange={() => toggleSel(p.id)} />
                </div>
                <div className="pcard-name">{p.pinned && <span className="pin-mark" title="Pinned"><Icon.Pin2 /></span>}{p.name}</div>
                <div className="pcard-sub mono">{p.id.slice(0, 8)}</div>
                <div className="pcard-proxy">
                  {px ? (
                    <>
                      <span className={`badge badge-${px.kind}`}>{px.kind}</span>
                      {px.country && (<><CountryFlag cc={px.country} /><span className="flag">{px.country}</span></>)}
                      <span className="mono small">{px.host}:{px.port}</span>
                    </>
                  ) : <span className="muted small">— direct —</span>}
                </div>
                {p.notes ? <div className="pcard-notes" title={p.notes}>{p.notes}</div> : null}
                <div className="pcard-meta">
                  <span className="muted small">{(() => { const live = isRunning ? Date.now() - running[p.id] : 0; const total = p.total_runtime_ms + live; return total > 0 ? fmtUptime(total) : "—"; })()}</span>
                  <span className="muted small">{p.last_launched_at ? fmtTs(p.last_launched_at) : "never"}</span>
                </div>
                <div className="pcard-actions" onClick={(e) => e.stopPropagation()}>
                  <button
                    className={`btn-launch ${isRunning ? "btn-launch-stop" : ""}`}
                    onClick={() => startStop(p)}
                    disabled={!isRunning && startBusy.has(p.id)}
                  >
                    {isRunning ? (
                      <><span className="btn-launch-ico"><Icon.Stop size={10} /></span><span>Stop</span></>
                    ) : startBusy.has(p.id) ? (
                      <><span className="btn-launch-ico spin"><Icon.Play size={10} /></span><span>…</span></>
                    ) : (
                      <><span className="btn-launch-ico"><Icon.Play size={10} /></span><span>Start</span></>
                    )}
                  </button>
                  <button className="icon-btn" onClick={() => editFromDetail(p)} title="Edit"><Icon.Edit /></button>
                  <button className="icon-btn" onClick={(e) => openProfileMenu(e, p)} title="More actions"><Icon.More /></button>
                </div>
              </div>
            );
          })}
          {visible.length === 0 && (
            <div className="empty-rich" style={{ gridColumn: "1 / -1" }}>
              <div className="empty-shard"><ShardLogo /></div>
              <h3>No profiles yet</h3>
              <p>Pick a fingerprint template to start from a curated real-Chrome snapshot, or build one from scratch.</p>
              <div className="empty-cta">
                <button className="btn-ghost" onClick={() => setTemplatePickerOpen(true)}><ShardMini /> From template</button>
                <button className="btn-primary" onClick={newProfile}>+ New profile</button>
              </div>
            </div>
          )}
        </div>
      )}
      {pageCount > 1 && (
        <div className="pager">
          <button className="btn-ghost btn-sm" disabled={page <= 1}
            onClick={() => setPage((p) => Math.max(1, p - 1))}>‹ Prev</button>
          <span className="pager-info">Page {page} of {pageCount} · {visible.length} profiles</span>
          <button className="btn-ghost btn-sm" disabled={page >= pageCount}
            onClick={() => setPage((p) => Math.min(pageCount, p + 1))}>Next ›</button>
        </div>
      )}
      {ctx.node}
      {detail && (() => {
        const p = detail;
        const px = p.proxy_id ? proxyMap[p.proxy_id] : null;
        const isRunning = !!running[p.id];
        const fp = detailStored ? fingerprints.find((x) => x.id === detailStored?._meta?.gpu_preset_id) : null;
        const ua = detailStored?.user_agent as string | undefined;
        const tz = detailStored?.timezone as string | undefined;
        const live = isRunning ? Date.now() - running[p.id] : 0;
        const total = p.total_runtime_ms + live;
        return (
          <div className="dialog-bg" onClick={() => setDetail(null)}>
            <div className="dialog pdetail" onClick={(e) => e.stopPropagation()}>
              <header className="dialog-head">
                <h2><ShardMini /> {p.name}</h2>
                <button className="icon-btn" onClick={() => setDetail(null)}>✕</button>
              </header>
              <div className="pdetail-body">
                <div className="pd-row"><span>Status</span><b><span className={`pill-status ${isRunning ? "ps-on" : "ps-off"}`}><i className="dot" />{isRunning ? "Running" : "Idle"}</span></b></div>
                <div className="pd-row"><span>ID</span><b className="mono small">{p.id}</b></div>
                {p.folder && <div className="pd-row"><span>Group</span><b>{p.folder}</b></div>}
                <div className="pd-row"><span>Proxy</span><b>{px ? `${px.kind.toUpperCase()} · ${px.country ? px.country + " · " : ""}${px.host}:${px.port}` : "— direct —"}</b></div>
                <div className="pd-row"><span>Device</span><b>{fp ? fp.label : (detailStored ? "Custom" : "…")}</b></div>
                {fp && <div className="pd-row"><span>OS / GPU</span><b>{fp.platform} · {fp.gpu}</b></div>}
                {tz && <div className="pd-row"><span>Time zone</span><b>{tz === AUTO_TZ ? "Auto — matches proxy" : tz}</b></div>}
                {ua && <div className="pd-row"><span>User-Agent</span><b className="mono small pd-ua">{ua}</b></div>}
                <div className="pd-row"><span>Created</span><b>{p.created_at ? fmtTs(p.created_at) : "—"}</b></div>
                <div className="pd-row"><span>Last run</span><b>{p.last_launched_at ? fmtTs(p.last_launched_at) : "never"}</b></div>
                <div className="pd-row"><span>Total uptime</span><b>{total > 0 ? fmtUptime(total) : "—"}</b></div>
                {p.notes && <div className="pd-row"><span>Notes</span><b>{p.notes}</b></div>}
              </div>
              <div className="pdetail-foot">
                <button className={`btn-launch ${isRunning ? "btn-launch-stop" : ""}`} onClick={() => startStop(p)}>{isRunning ? "Stop" : "Start"}</button>
                <button className="btn-ghost" onClick={() => editFromDetail(p)}><Icon.Edit /> Edit</button>
                <button className="btn-ghost" onClick={() => { cloneProfile(p.id); setDetail(null); }}><Icon.Clone /> Clone</button>
                <button className="btn-ghost danger" onClick={() => { remove(p.id); setDetail(null); }}><Icon.Trash /> Delete</button>
              </div>
            </div>
          </div>
        );
      })()}
      {quickEdit && (
        <QuickEditDialog
          kind={quickEdit.kind}
          profile={quickEdit.profile}
          proxies={proxies}
          onClose={() => setQuickEdit(null)}
          onSaved={() => { setQuickEdit(null); reload(); }}
        />
      )}
    </section>
  );
}

function QuickEditDialog({
  kind, profile, proxies, onClose, onSaved,
}: {
  kind: "proxy" | "notes";
  profile: ProfileMeta;
  proxies: ProxyEntry[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const [proxyId, setProxyId] = useState<string | null>(profile.proxy_id);
  const [notes, setNotes] = useState(profile.notes);

  const saveProxy = async () => {
    try {
      await invoke("profile_bind_proxy", { profileId: profile.id, proxyId });
      toast.ok("Proxy updated");
      onSaved();
    } catch (e) { toast.err(String(e)); }
  };

  const saveNotes = async () => {
    try {
      // Round-trip the whole profile JSON so the user's other fields stay intact.
      const stored = await invoke<any>("profile_get", { id: profile.id });
      stored.notes = notes;
      await invoke<ProfileMeta>("profile_save", { payload: stored });
      toast.ok("Notes saved");
      onSaved();
    } catch (e) { toast.err(String(e)); }
  };

  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> {kind === "proxy" ? "Bind proxy" : "Edit notes"} — {profile.name}</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          {kind === "proxy" ? (
            <label>
              <span className="lbl">Proxy</span>
              <select value={proxyId ?? ""} onChange={(e) => setProxyId(e.target.value || null)}>
                <option value="">— direct connection —</option>
                {proxies.map((px) => (
                  <option key={px.id} value={px.id}>
                    {px.name || `${px.host}:${px.port}`} · {px.country || px.kind}
                  </option>
                ))}
              </select>
            </label>
          ) : (
            <label>
              <span className="lbl">Notes</span>
              <textarea rows={6} value={notes} onChange={(e) => setNotes(e.target.value)} autoFocus />
            </label>
          )}
        </div>
        <footer className="dialog-foot">
          <button className="btn-ghost" onClick={onClose}>Cancel</button>
          <button className="btn-primary" onClick={kind === "proxy" ? saveProxy : saveNotes}>
            <ShardMini /> Save
          </button>
        </footer>
      </div>
    </div>
  );
}

// ---- inline editor ----

type OsPlatform = "macOS" | "Windows" | "Linux" | "iOS" | "Android";
const OS_OPTIONS: { id: OsPlatform; label: string }[] = [
  { id: "macOS",   label: "macOS"   },
  { id: "Windows", label: "Windows" },
  { id: "Linux",   label: "Linux"   },
  { id: "iOS",     label: "iPhone"  },
  { id: "Android", label: "Android" },
];

type EngineBuild = { major: string; version: string; default: boolean; installed: boolean };
const BROWSER_BRANDS = ["Chrome", "Edge", "Opera", "Vivaldi", "Brave"];

/** Bottom-corner progress while an older browser engine downloads on a profile's first start. */
function EngineDownloadHost() {
  const [p, setP] = useState<{ label: string; phase: string; percent: number } | null>(null);
  useEffect(() => {
    let un: (() => void) | null = null;
    listen<{ label: string; phase: string; percent: number }>("engine:progress", (e) => {
      setP(e.payload.phase === "done" ? null : e.payload);
    }).then((f) => { un = f; }).catch(() => {});
    return () => { un?.(); };
  }, []);
  if (!p) return null;
  return (
    <div className="engine-dl card">
      <div className="small"><b>{p.label}</b></div>
      <UsageBar share={p.percent / 100} left={p.phase === "extract" ? "Unpacking…" : "Downloading…"} right={`${p.percent}%`} />
      <div className="muted small">Only the first time a profile uses this version.</div>
    </div>
  );
}

const OS_ICON: Record<OsPlatform, string> = { macOS: "💻", Windows: "🪟", Linux: "🐧", iOS: "📱", Android: "🤖" };

function InlineEditor({
  draft, setDraft, proxies, fingerprints, onProxiesChanged, onSave, onCancel,
}: {
  draft: ProfileForm;
  setDraft: (f: ProfileForm) => void;
  proxies: ProxyEntry[];
  fingerprints: FingerprintEntry[];
  onProxiesChanged: () => void;
  onSave: () => void;
  onCancel: () => void;
}) {
  const f = draft;
  const u = <K extends keyof ProfileForm>(k: K, v: ProfileForm[K]) => setDraft({ ...f, [k]: v });

  // OS filter init from bound fingerprint's platform; new profile uses host OS.
  const currentFp = fingerprints.find((x) => x.id === f.gpu_preset_id);
  const [chromiumBuilds, setChromiumBuilds] = useState<EngineBuild[]>([]);
  const [firefoxBuilds, setFirefoxBuilds] = useState<EngineBuild[]>([]);
  useEffect(() => {
    invoke<EngineBuild[]>("engine_builds").then(setChromiumBuilds).catch(() => {});
    invoke<EngineBuild[]>("firefox_builds").then(setFirefoxBuilds).catch(() => {});
  }, []);
  const onFirefox = f.browser_brand === "Firefox";
  const engines = onFirefox ? firefoxBuilds : chromiumBuilds;
  const brandOptions = firefoxBuilds.length ? [...BROWSER_BRANDS, "Firefox"] : BROWSER_BRANDS;
  const [osFilter, setOsFilter] = useState<OsPlatform>(
    (currentFp?.platform as OsPlatform) ?? HOST_OS
  );
  const gpusForOs = useMemo(
    () => fingerprints.filter((fp) => fp.platform === osFilter),
    [fingerprints, osFilter],
  );

  /// Pick GPU = full fingerprint snap; toStored carries lib.payload at save.
  const setGpu = async (id: string) => {
    const fp = fingerprints.find((x) => x.id === id);
    if (!fp) return;
    const nav = fp.payload?.navigator ?? {};
    // Ask Rust for the same hw + platform_version triplet save uses.
    let picks: { hardware_concurrency?: number; device_memory?: number; platform_version?: string } = {};
    try {
      picks = await invoke<{ hardware_concurrency?: number; device_memory?: number; platform_version?: string }>(
        "enrich_picks_for_preset",
        { presetId: id }
      );
    } catch {
      // Fall back to preset's nav defaults if Rust enrich fails.
    }
    setDraft({
      ...f,
      gpu_preset_id: id,
      hardware_concurrency: picks.hardware_concurrency ?? nav.hardware_concurrency ?? f.hardware_concurrency,
      device_memory: picks.device_memory ?? nav.device_memory ?? f.device_memory,
      platform_version: picks.platform_version ?? f.platform_version,
      user_agent: nav.user_agent ?? f.user_agent,
    });
  };

  // One-click coherent device: a random preset of the current OS. setGpu snaps
  // the GPU, UA, CPU, memory and platform version together, so they always match.
  const smartSelect = () => {
    const pool = gpusForOs.length > 0 ? gpusForOs : fingerprints;
    if (pool.length === 0) return;
    const pick = pool[Math.floor(Math.random() * pool.length)];
    if (pick) setGpu(pick.id);
  };

  // Snap unknown / empty gpu_preset_id to a random GPU of the active OS.
  useEffect(() => {
    if (fingerprints.length === 0) return;
    const exists = fingerprints.some((g) => g.id === f.gpu_preset_id);
    if (!exists) {
      const pool = gpusForOs.length > 0 ? gpusForOs : fingerprints;
      const pick = pool[Math.floor(Math.random() * pool.length)];
      if (pick) setGpu(pick.id);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fingerprints, osFilter, f.gpu_preset_id]);

  const pickOs = (os: OsPlatform) => {
    setOsFilter(os);
    // Switch GPU to first of new OS if current doesn't match.
    if (currentFp && currentFp.platform !== os) {
      const first = fingerprints.find((g) => g.platform === os);
      if (first) setGpu(first.id);
    }
  };

  return (
    <div className="inline-editor">
      <div className="ie-stripe" />
      <div className="ie-grid">
        {/* ----- col 1: identity + hardware ----- */}
        <div className="ie-section">
          <div className="ie-section-title">Identity</div>
          <Field label="Profile name" value={f.name} onChange={(v) => u("name", v)} placeholder="e.g. shop-pl-1" />

          <label>
            <span className="lbl">Operating system</span>
            <div className="os-pick" role="radiogroup" aria-label="Operating system">
              {OS_OPTIONS.map((o) => (
                <button
                  key={o.id}
                  type="button"
                  role="radio"
                  aria-checked={osFilter === o.id}
                  className={`os-chip ${osFilter === o.id ? "active" : ""}`}
                  onClick={() => pickOs(o.id)}
                >
                  <span className="os-chip-ico" aria-hidden>{OS_ICON[o.id]}</span>
                  {o.label}
                </button>
              ))}
            </div>
          </label>

          <label>
            <span className="lbl lbl-row">
              <span>Device preset</span>
              <button type="button" className="smart-select" onClick={smartSelect}
                title="Pick a random real device — GPU, screen, CPU, memory and User-Agent all matching">
                ⚡ Smart select
              </button>
            </span>
            <CSSelect
              value={f.gpu_preset_id}
              onChange={(v) => setGpu(v)}
              placeholder={`— no ${osFilter} fingerprints in library —`}
              options={gpusForOs.map((g) => ({ value: g.id, label: g.label }))}
            />
          </label>

          {(osFilter === "Windows" || osFilter === "macOS" || osFilter === "Linux") && (
            <div className="ie-row2">
              <label>
                <span className="lbl">Browser</span>
                <CSSelect
                  value={f.browser_brand || (currentFp?.chrome && BROWSER_BRANDS.includes(currentFp.chrome) ? currentFp.chrome : "Chrome")}
                  onChange={(v) => {
                    const switched = (v === "Firefox") !== onFirefox;
                    setDraft({ ...f, browser_brand: v, engine_major: switched ? "" : f.engine_major });
                  }}
                  options={brandOptions.map((b) => ({ value: b, label: b }))}
                />
              </label>
              <label>
                <span className="lbl">Version</span>
                <CSSelect
                  value={f.engine_major || (engines[0]?.major ?? "")}
                  onChange={(v) => u("engine_major", engines[0] && v === engines[0].major ? "" : v)}
                  options={engines.map((e) => ({
                    value: e.major,
                    label: `${e.major}${e.default ? " (newest)" : ""}${e.installed ? "" : " · downloads on first start"}`,
                  }))}
                />
              </label>
            </div>
          )}
          {onFirefox && (
            <p className="ie-note">
              Firefox profiles run on Camoufox, a Firefox build made for antidetect use. Automation (CDP) and the cookie tools work
              with Chromium-family profiles only.
            </p>
          )}

          {!onFirefox && (
            <div className="ie-ua">
              <label className="row-inline">
                <input type="checkbox" checked={f.ua_override} onChange={(e) => u("ua_override", e.target.checked)} />
                <span className="lbl">Custom User-Agent (advanced)</span>
              </label>
              {f.ua_override && (
                <>
                  <textarea className="ie-ua-input" rows={3} spellCheck={false} value={f.user_agent}
                    onChange={(e) => u("user_agent", e.target.value)} />
                  <p className="ie-note">
                    Forces this exact User-Agent. Veilo keeps the Sec-CH-UA version in step with the Chrome version in your string — but make sure the platform and device match too. A mismatch (e.g. an Android UA on a Windows profile) is exactly what detection and your profile check flag. Leave this off to let the engine generate a coherent UA.
                  </p>
                </>
              )}
            </div>
          )}

          <SelectField
            label="CPU cores"
            value={f.hardware_concurrency}
            onChange={(v) => u("hardware_concurrency", v)}
            options={CPU_OPTIONS}
          />

          <label>
            <span className="lbl">Proxy</span>
            <ProxyPicker
              proxies={proxies}
              value={f.proxy_id ?? ""}
              onChange={(v) => u("proxy_id", v)}
              onSync={async () => {
                try {
                  const r = await invoke<VeiloSync>("account_veilo_proxies");
                  onProxiesChanged();
                  if (r.total === 0) toast.info("This account has no Veilo proxy plan yet — buy one on veilonow.io");
                  else toast.ok(`Added ${r.added + r.updated} Veilo location${r.added + r.updated === 1 ? "" : "s"}`);
                } catch (e) { toast.err(String(e)); }
              }}
            />
          </label>
        </div>

        {/* ----- col 2: locale + noise ----- */}
        <div className="ie-section">
          <div className="ie-section-title">Locale</div>
          <div className="form-row">
            <label>
              <span className="lbl">Timezone</span>
              <CSSelect
                value={f.timezone}
                onChange={(v) => u("timezone", v)}
                options={TIMEZONES.map((tz) => ({
                  value: tz,
                  label: tz === AUTO_TZ ? "Auto (from proxy geo)" : tz,
                }))}
              />
            </label>
            <label>
              <span className="lbl">Language</span>
              <CSSelect
                value={f.language}
                onChange={(v) => u("language", v)}
                options={LOCALES.map((l) => ({ value: l.code, label: l.label }))}
              />
            </label>
          </div>

          <div className="ie-section-title" style={{ marginTop: 6 }}>Noise</div>
          <div className="noise-grid noise-grid-3">
            <Pair label="Canvas"        value={f.noise_canvas}        on={(v) => u("noise_canvas", v)} />
            <Pair label="WebGL"         value={f.noise_webgl}         on={(v) => u("noise_webgl", v)} />
            <Pair label="Audio"         value={f.noise_audio}         on={(v) => u("noise_audio", v)} />
            <Pair label="Client rects"  value={f.noise_client_rects}  on={(v) => u("noise_client_rects", v)} />
            <Pair label="Fonts"         value={f.noise_fonts}         on={(v) => u("noise_fonts", v)} onText="Noise" />
          </div>
        </div>

        {/* ----- col 3: privacy + media + notes ----- */}
        <div className="ie-section">
          <div className="ie-section-title">Protection</div>
          <p className="muted small" style={{ margin: "0 0 10px" }}>
            Each profile gets its own stable fingerprint (GPU, canvas, audio, fonts and
            User-Agent) generated from the device preset. WebRTC and all other traffic
            stay inside the proxy; UDP that could leak your real IP is blocked. Networking is
            fail-closed: if the proxy drops, the profile loses its connection rather than
            falling back to your real IP.
          </p>

          {(() => {
            const prBrand = f.browser_brand && f.browser_brand !== "Firefox" ? f.browser_brand : (onFirefox ? "Firefox" : "Chrome");
            const prVersion = f.engine_major || engines[0]?.major || "";
            const prProxy = f.proxy_id ? proxies.find((p) => p.id === f.proxy_id) : null;
            const prRow = (k: string, v: string) => (
              <div className="ie-preview-row"><span>{k}</span><b>{v}</b></div>
            );
            return (
              <div className="ie-preview">
                <div className="ie-preview-title">What sites will see</div>
                {prRow("Browser", `${prBrand}${prVersion ? ` ${prVersion}` : ""}`)}
                {prRow("Operating system", osFilter)}
                {currentFp && prRow("Device", currentFp.label)}
                {prRow("CPU / memory", `${f.hardware_concurrency} cores · ${f.device_memory} GB`)}
                {prRow("Time zone", f.timezone === AUTO_TZ ? "Auto — matches proxy" : f.timezone)}
                {prRow("Language", f.language === AUTO_LANG ? "Auto — matches proxy" : f.language)}
                {prRow("Connection", prProxy ? `${prProxy.country || prProxy.kind} · ${prProxy.name || `${prProxy.host}:${prProxy.port}`}` : "Direct — your real IP")}
              </div>
            );
          })()}

          <label>
            <span className="lbl">Notes</span>
            <textarea rows={2} value={f.notes} onChange={(e) => u("notes", e.target.value)} placeholder="Free-form notes…" />
          </label>
        </div>
      </div>
      <div className="ie-foot">
        <button className="btn-ghost" onClick={onCancel}>Cancel</button>
        <button className="btn-primary" onClick={onSave}>
          <ShardMini /> {f.id ? "Save changes" : "Create profile"}
        </button>
      </div>
    </div>
  );
}

function ShardMini() {
  return <svg width="12" height="12" viewBox="0 0 12 12"><path d="M6 1L11 6L6 11L1 6Z" fill="currentColor" /></svg>;
}

// ---- shared inputs ----

type FieldProps = {
  label: string;
  value: string;
  onChange: (v: string) => void;
  type?: string;
  placeholder?: string;
  mono?: boolean;
};
function Field({ label, value, onChange, type = "text", placeholder, mono }: FieldProps) {
  return (
    <label>
      <span className="lbl">{label}</span>
      <input className={mono ? "mono" : ""} type={type} value={value} placeholder={placeholder} onChange={(e) => onChange(e.target.value)} />
    </label>
  );
}

function NumField({ label, value, onChange, step }: { label: string; value: number; onChange: (v: number) => void; step?: number }) {
  return (
    <label>
      <span className="lbl">{label}</span>
      <input type="number" step={step ?? 1} value={value} onChange={(e) => onChange(parseFloat(e.target.value) || 0)} />
    </label>
  );
}

function Pair({
  label, value, on, blockLabel, onText,
}: {
  label: string;
  value: NoiseMode;
  on: (v: NoiseMode) => void;
  /// Allow/Block labels instead of Real/Auto (used by Ports).
  blockLabel?: boolean;
  /// Custom "on" label (default "Auto noise"; Fonts passes "Noise").
  onText?: string;
}) {
  const opts: NoiseMode[] = ["real", "auto"];
  const labelFor = (o: NoiseMode) =>
    blockLabel
      ? (o === "real" ? "Allow" : "Block")
      : (o === "real" ? "Real" : (onText ?? "Auto noise"));
  return (
    <label>
      <span className="lbl">{label}</span>
      <div className="tri tri-2">
        {opts.map((o) => (
          <button key={o} className={`tri-btn ${value === o ? "active" : ""}`} onClick={() => on(o)}>
            {labelFor(o)}
          </button>
        ))}
      </div>
    </label>
  );
}

type CSOption<T> = { value: T; label: ReactNode };

/// Themed dropdown replacing the native select inside the profile editor.
function CSSelect<T extends string | number>({
  value, options, onChange, placeholder,
}: {
  value: T;
  options: CSOption<T>[];
  onChange: (v: T) => void;
  placeholder?: string;
}) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  // Body portal so ancestor overflow:hidden can't clip the menu.
  const [anchor, setAnchor] = useState<{ left: number; top: number; width: number; up: boolean } | null>(null);

  const place = () => {
    const el = triggerRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const menuH = Math.min(280, options.length * 38 + 10);
    // Flip up if no room below.
    const up = r.bottom + menuH + 8 > window.innerHeight && r.top - menuH - 8 > 0;
    setAnchor({
      left: r.left,
      top: up ? r.top - menuH - 4 : r.bottom + 4,
      width: r.width,
      up,
    });
  };

  const toggle = () => {
    if (!open) place();
    setOpen((v) => !v);
  };

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      const t = e.target as Node;
      if (triggerRef.current?.contains(t) || menuRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    // Re-anchor on page scroll/resize; ignore scrolls inside the menu.
    const onScroll = (e: Event) => {
      if (menuRef.current && menuRef.current.contains(e.target as Node)) return;
      place();
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open]);

  const current = options.find((o) => o.value === value);
  return (
    <div className={`cs ${open ? "cs-open" : ""}`}>
      <button ref={triggerRef} type="button" className="cs-trigger" onClick={toggle}>
        <span className="cs-value">{current?.label ?? placeholder ?? ""}</span>
        <span className="cs-caret" aria-hidden>▾</span>
      </button>
      {open && anchor && createPortal(
        <div
          ref={menuRef}
          className="cs-menu"
          role="listbox"
          style={{ left: anchor.left, top: anchor.top, width: anchor.width }}
        >
          {options.map((o) => (
            <div
              key={String(o.value)}
              role="option"
              aria-selected={o.value === value}
              className={`cs-opt ${o.value === value ? "active" : ""}`}
              onClick={() => { onChange(o.value); setOpen(false); }}
            >
              {o.label}
            </div>
          ))}
        </div>,
        document.body,
      )}
    </div>
  );
}

// ---- Veilo proxy helpers (one provider, locations picked per profile) ----
export const isVeiloProxy = (px: ProxyEntry) => (px.name || "").startsWith("Veilo");
export const stripVeilo = (name: string) => name.replace(/^Veilo\s*·\s*/i, "");
export const flagEmoji = (cc: string) => {
  const c = (cc || "").trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(c)) return "🌐";
  return String.fromCodePoint(...[...c].map((ch) => 0x1f1e6 + ch.charCodeAt(0) - 65));
};
export const countryName = (cc: string) => {
  const c = (cc || "").trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(c)) return cc || "Other";
  try { return new Intl.DisplayNames(["en"], { type: "region" }).of(c) || c; } catch { return c; }
};
/// Veilo proxies grouped by country, country order preserved; same country can hold
/// several routes (e.g. US rotating + US sticky), which become the per-profile Route menu.
export const veiloByCountry = (veilo: ProxyEntry[]): { cc: string; entries: ProxyEntry[] }[] => {
  const order: string[] = [];
  const m = new Map<string, ProxyEntry[]>();
  for (const p of veilo) {
    const cc = (p.country || "").toUpperCase();
    if (!m.has(cc)) { m.set(cc, []); order.push(cc); }
    m.get(cc)!.push(p);
  }
  return order.map((cc) => ({ cc, entries: m.get(cc)! }));
};

/// Profile editor proxy control: Direct / Veilo Proxies / an external proxy.
/// Choosing Veilo reveals a Location (country) picker, then a Route picker when that
/// country offers more than one route; the profile still binds to a single proxy id.
function ProxyPicker({ proxies, value, onChange, onSync }: {
  proxies: ProxyEntry[];
  value: string;
  onChange: (v: string | null) => void;
  onSync: () => void;
}) {
  const veilo = proxies.filter(isVeiloProxy);
  const external = proxies.filter((p) => !isVeiloProxy(p));
  const groups = veiloByCountry(veilo);
  const curIsVeilo = !!value && veilo.some((p) => p.id === value);
  const primary = !value ? "direct" : curIsVeilo ? "veilo" : value;

  const primaryOpts = [
    { value: "direct", label: "— Direct connection —" },
    ...(groups.length ? [{ value: "veilo", label: `Veilo Proxies · ${groups.length} location${groups.length === 1 ? "" : "s"}` }] : []),
    ...external.map((px) => ({ value: px.id, label: `${px.name || `${px.host}:${px.port}`} · ${px.country || px.kind}` })),
  ];
  const onPrimary = (v: string) => {
    if (v === "direct") onChange(null);
    else if (v === "veilo") onChange((curIsVeilo ? value : veilo[0]?.id) ?? null);
    else onChange(v);
  };

  const curEntry = veilo.find((p) => p.id === value) ?? veilo[0];
  const curGroup = groups.find((g) => g.cc === (curEntry?.country || "").toUpperCase()) ?? groups[0];
  const countryOpts = groups.map((g) => ({
    value: g.cc,
    label: <span className="loc-opt"><CountryFlag cc={g.cc} height={13} /> {countryName(g.cc)}</span>,
  }));
  const routeOpts = (curGroup?.entries ?? []).map((px) => ({ value: px.id, label: stripVeilo(px.name) }));
  const onCountry = (cc: string) => {
    const g = groups.find((x) => x.cc === cc);
    if (g?.entries[0]) onChange(g.entries[0].id);
  };

  return (
    <>
      <CSSelect value={primary} onChange={onPrimary} options={primaryOpts} />
      {primary === "veilo" && groups.length > 0 && (
        <div className="veilo-loc">
          <span className="lbl">Location</span>
          <CSSelect value={curGroup?.cc ?? ""} onChange={onCountry} options={countryOpts} />
          {routeOpts.length > 1 && (
            <>
              <span className="lbl" style={{ marginTop: 8 }}>Route</span>
              <CSSelect value={curEntry?.id ?? ""} onChange={(v) => onChange(v)} options={routeOpts} />
            </>
          )}
          <p className="ie-note">Each profile picks its own location and route — run one on US rotating and another on France at the same time.</p>
        </div>
      )}
      {veilo.length === 0 && (
        <button type="button" className="btn-link" onClick={onSync}>+ Get my Veilo proxies</button>
      )}
    </>
  );
}

function SelectField<T extends string | number>({
  label, value, onChange, options, format,
}: {
  label: string;
  value: T;
  onChange: (v: T) => void;
  options: readonly T[];
  format?: (v: T) => string;
}) {
  const opts: CSOption<T>[] = options.map((o) => ({
    value: o,
    label: format ? format(o) : String(o),
  }));
  return (
    <label>
      <span className="lbl">{label}</span>
      <CSSelect value={value} options={opts} onChange={onChange} />
    </label>
  );
}

// ---- topbar + metrics ----

function Topbar({ crumbs, search, onSearch }: { crumbs: string[]; search: string; onSearch: (v: string) => void }) {
  return (
    <div className="topbar">
      <div className="crumbs">
        {crumbs.map((c, i) => (
          <span key={i}>
            {i > 0 && <span className="sep">›</span>}
            <span className={i === crumbs.length - 1 ? "crumb-now" : ""}>{c}</span>
          </span>
        ))}
      </div>
      <div className="search">
        <span className="search-icon">⌕</span>
        <input placeholder="Search…   ⌘K" value={search} onChange={(e) => onSearch(e.target.value)} />
      </div>
    </div>
  );
}

function Metric({ label, value, accent, pulse }: { label: string; value: string; accent?: boolean; pulse?: boolean }) {
  return (
    <div className={`metric ${accent ? "metric-accent" : ""}`}>
      <div className="m-k">{label}</div>
      <div className={`m-v ${pulse ? "m-v-pulse" : ""}`}>{value}</div>
    </div>
  );
}

function AndroidTemplatesView({ onOpenAndroid }: { onOpenAndroid: () => void }) {
  const [busyId, setBusyId] = useState<string | null>(null);
  const groups = useMemo(() => {
    const buckets = new Map<string, AndroidTemplate[]>();
    for (const t of ANDROID_TEMPLATES) {
      const key = `${t.source} - ${t.runtime}`;
      if (!buckets.has(key)) buckets.set(key, []);
      buckets.get(key)!.push(t);
    }
    return [...buckets.entries()];
  }, []);

  const useTemplate = async (t: AndroidTemplate) => {
    setBusyId(t.id);
    try {
      await invoke("android_start");
      await invoke("android_post", { path: "/instances", body: androidInstanceBodyFromTemplate(t) });
      toast.ok(`Created "${t.label}"`);
      onOpenAndroid();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <section className="page android-template-view">
      <Topbar crumbs={["Library", "Android Fingerprints"]} search="" onSearch={() => {}} />
      <div className="page-title">
        <h1>Android Fingerprints</h1>
        <div className="page-actions">
          <button className="btn-ghost" onClick={onOpenAndroid}><IconPhone /> Android tab</button>
        </div>
      </div>
      <p className="muted small" style={{ marginBottom: 14 }}>
        Metadata-only templates for creating Android Manager instances. Xiaomi and docker-android entries provide device hints; MVP runtime remains ReDroid-compatible.
      </p>
      <div className="lib-groups">
        {groups.map(([group, list]) => (
          <div key={group} className="lib-group">
            <div className="lib-group-head">
              <span className="lib-group-dot lib-dot-android" />
              <h3>{group}</h3>
              <span className="lib-group-count">{list.length}</span>
            </div>
            <div className="android-template-grid">
              {list.map((t) => (
                <article key={t.id} className="android-template-card">
                  <div className="android-template-head">
                    <div>
                      <h4>{t.label}</h4>
                      <p>{t.vendor} / {t.codename}</p>
                    </div>
                    <span className={`status-pill ${t.runtime === "redroid" ? "status-active" : ""}`}>{t.runtime}</span>
                  </div>
                  <div className="android-template-meta">
                    <span>Android {t.androidVersion}</span>
                    <span>{t.deviceType}</span>
                    <span>{t.screen}</span>
                    <span className="mono">{t.image}</span>
                  </div>
                  <p className="muted small">{t.notes}</p>
                  <div className="row-actions">
                    <button className="btn-ghost btn-sm" onClick={() => useTemplate(t)} disabled={busyId !== null}>
                      {busyId === t.id ? "Creating..." : "Use ->"}
                    </button>
                  </div>
                </article>
              ))}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}

/** "veilo_android_phone_1_5562" -> "phone-1", as the manager titles the screen window. */
function phoneName(name: string): string {
  if (!name.startsWith("veilo_android_")) return name;
  return name.slice("veilo_android_".length).replace(/_\d{4,5}$/, "").replace(/_/g, "-") || name;
}

const ANDROID_NAMES: Record<number, string> = { 36: "Android 16", 35: "Android 15", 34: "Android 14", 33: "Android 13", 31: "Android 12", 30: "Android 11", 29: "Android 10" };
/** "system-images;android-34;google_apis;x86_64" -> "Android 14". */
function androidLabel(image: string): string {
  const api = Number(image.split(";")[1]?.replace("android-", ""));
  return ANDROID_NAMES[api] ?? (api ? `Android API ${api}` : "");
}

type VphoneProgress = { running: boolean; boot_line: string; boot_log_kb: number; error: string };

type VphoneStatus = {
  installed: boolean;
  install: { launcher: string; ctl: string | null } | null;
  ram_gb: number | null;
  wsl: boolean;
  windows: boolean;
  phones: { id: string; name: string; folder: string; free_gb: number | null; built: boolean }[];
  releases_url: string;
};

/** Experimental iPhones through vphone-windows; shown only to invited accounts. */
// ---------- Traffic inspector (beta) ----------

type TrafficRow = {
  id: number; rev: number; method: string; url: string; rtype: string; status: number | null; mime: string;
  size: number | null; started: number; duration_ms: number | null; failed: string | null; edited: boolean; done: boolean;
};
type TrafficEntry = TrafficRow & {
  status_text: string; protocol: string; remote_ip: string; req_headers: Header[]; post_data: string | null; resp_headers: Header[];
};
type PausedReq = { id: number; method: string; url: string; rtype: string; headers: Header[]; post_data: string | null };
type ReplaceRule = { on: boolean; find: string; replace: string; target: string };
type InterceptCfg = { on: boolean; filter: string; types: string[]; rules: ReplaceRule[] };
type TrafficSnap = { alive: boolean; rows: TrafficRow[]; rev: number; generation: number; reset: boolean; paused: PausedReq[]; intercept?: InterceptCfg };

const INTERCEPT_TYPES = ["Document", "XHR", "Fetch", "Script", "Stylesheet", "Image", "Font", "Media", "Other"];
const RULE_TARGETS: { value: string; label: string }[] = [
  { value: "req_headers", label: "Request header" },
  { value: "req_body", label: "Request body" },
  { value: "resp_headers", label: "Response header" },
  { value: "resp_body", label: "Response body" },
];

function TrafficView() {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [phones, setPhones] = useState<AndroidInstance[]>([]);
  const [pid, setPid] = useState<string>("");
  const phoneId = pid.startsWith("android:") ? pid.slice("android:".length) : null;
  const [snap, setSnap] = useState<{ alive: boolean; paused: PausedReq[] }>({ alive: false, paused: [] });
  const [rows, setRows] = useState<Map<number, TrafficRow>>(new Map());
  const cursor = useRef({ rev: 0, generation: 0 });
  const [cfg, setCfg] = useState<InterceptCfg>({ on: false, filter: "", types: [], rules: [] });
  const [search, setSearch] = useState("");
  const [busy, setBusy] = useState(false);
  const [pollError, setPollError] = useState<string | null>(null);
  const [sel, setSel] = useState<TrafficEntry | null>(null);
  const [body, setBody] = useState<{ id: number; text: string } | null>(null);
  const [edit, setEdit] = useState<{ id: number; method: string; url: string; headers: string; body: string } | null>(null);
  const [apps, setApps] = useState<{ package: string; name: string }[]>([]);
  const [appPick, setAppPick] = useState("");
  const [hooked, setHooked] = useState<string | null>(null);

  useEffect(() => {
    invoke<ProfileMeta[]>("profile_list").then((l) => {
      setProfiles(l);
      setPid((cur) => cur || l[0]?.id || "");
    }).catch(() => {});
    // Phones come from the Android manager, which may not be running; then the list is just empty.
    invoke<AndroidInstance[]>("android_get", { path: "/instances" }).then((l) => setPhones(Array.isArray(l) ? l : [])).catch(() => {});
  }, []);

  // Poll the inspector: only rows that changed since the last poll come back.
  useEffect(() => {
    if (!pid) return;
    // rev 0 returns every row, so a fresh view needs no special generation value.
    cursor.current = { rev: 0, generation: 0 };
    setRows(new Map());
    setSel(null);
    setApps([]); setAppPick(""); setHooked(null);
    let stop = false;
    const tick = async () => {
      try {
        const s = await invoke<TrafficSnap>("traffic_rows", { profileId: pid, sinceRev: cursor.current.rev, generation: cursor.current.generation });
        if (stop) return;
        cursor.current = { rev: s.rev, generation: s.generation };
        setSnap({ alive: s.alive, paused: s.paused });
        if (s.intercept && s.alive) setCfg((c) => (c.on === s.intercept!.on ? c : { ...c, on: s.intercept!.on }));
        if (s.reset || s.rows.length) {
          setRows((prev) => {
            const next = s.reset ? new Map<number, TrafficRow>() : new Map(prev);
            for (const r of s.rows) next.set(r.id, r);
            return next;
          });
        }
      } catch (e) {
        if (!stop) setPollError(String(e));
        return;
      }
      setPollError(null);
    };
    tick();
    const t = setInterval(tick, 700);
    return () => { stop = true; clearInterval(t); };
  }, [pid]);

  // The editor follows the oldest paused request.
  const head = snap.paused[0];
  useEffect(() => {
    if (!head) { setEdit(null); return; }
    setEdit((e) => (e && e.id === head.id ? e : { id: head.id, method: head.method, url: head.url, headers: headersToText(head.headers), body: head.post_data ?? "" }));
  }, [head?.id]);

  const run = async (fn: () => Promise<unknown>, ok?: string) => {
    setBusy(true);
    try { await fn(); if (ok) toast.ok(ok); } catch (e) { toast.err(String(e)); } finally { setBusy(false); }
  };
  const applyIntercept = (next: InterceptCfg) => {
    setCfg(next);
    if (snap.alive) run(() => invoke("traffic_set_intercept", { profileId: pid, cfg: next }));
  };
  const openProfile = () => run(async () => {
    if (phoneId) {
      await invoke("android_inspect_start", { instanceId: phoneId });
    } else {
      await invoke("traffic_open", { profileId: pid });
    }
    if (cfg.on || cfg.rules.some((r) => r.on && r.find)) await invoke("traffic_set_intercept", { profileId: pid, cfg });
  }, phoneId
    ? "Inspecting the phone. Close and reopen the apps you want to see, so they pick up the new certificate."
    : "Inspector attached. Browse in the profile's window and requests appear here.");
  const detach = () => run(
    () => (phoneId ? invoke("android_inspect_stop", { instanceId: phoneId }) : invoke("traffic_close", { profileId: pid })),
    phoneId ? "Stopped inspecting. The phone uses its own proxy again." : "Inspector detached. The profile keeps running.",
  );
  const targetName = phoneId ? phoneName(phones.find((p) => p.id === phoneId)?.name ?? "phone") : profiles.find((p) => p.id === pid)?.name;
  const forward = () => edit && run(() => {
    const original = snap.paused.find((p) => p.id === edit.id);
    const changed = !original || original.method !== edit.method || original.url !== edit.url
      || headersToText(original.headers) !== edit.headers || (original.post_data ?? "") !== edit.body;
    return invoke("traffic_forward", {
      profileId: pid, id: edit.id,
      edit: changed ? { method: edit.method.trim().toUpperCase(), url: edit.url.trim(), headers: textToHeaders(edit.headers), post_data: edit.body ? edit.body : null } : null,
    });
  });
  const exportHar = () => run(async () => {
    const name = targetName ?? "traffic";
    const path = await saveDialog({ defaultPath: `${name.replace(/[^\w .-]/g, "")} traffic.har`, filters: [{ name: "HAR", extensions: ["har"] }] });
    if (!path) return;
    const n = await invoke<number>("traffic_export_har", { profileId: pid, path });
    toast.ok(`Saved ${n} requests. Open the file in Burp, Chrome DevTools or Fiddler.`);
  });
  const select = async (id: number) => {
    setBody(null);
    try { setSel(await invoke<TrafficEntry>("traffic_entry", { profileId: pid, id })); } catch (e) { toast.err(String(e)); }
  };
  const loadBody = (id: number) => run(async () => {
    const r = await invoke<{ body: string; base64: boolean }>("traffic_body", { profileId: pid, id });
    setBody({ id, text: r.base64 ? `(binary, ${formatBytes(r.body.length * 0.75)}: not shown)` : prettyBody(r.body, sel?.mime ?? "") });
  });
  const loadApps = () => run(async () => {
    const r = await invoke<{ apps: { package: string; name: string }[] }>("android_get", { path: `/instances/${phoneId}/apps` });
    setApps(r.apps ?? []);
    if (!r.apps?.length) toast.ok("No user-installed apps found on this phone.");
  });
  const inspectApp = () => appPick && run(async () => {
    const r = await invoke<{ package: string }>("android_post", { path: `/instances/${phoneId}/frida/launch`, body: { package: appPick } });
    setHooked(r.package);
  }, "App restarted with its certificate-pinning and root checks switched off. Its traffic now appears here.");
  const stopApp = () => run(async () => {
    await invoke("android_post", { path: `/instances/${phoneId}/frida/stop`, body: {} });
    setHooked(null);
  }, "Stopped. The app runs normally again.");

  const q = search.trim().toLowerCase();
  const list = [...rows.values()].filter((r) => !q || r.url.toLowerCase().includes(q) || r.method.toLowerCase() === q || String(r.status ?? "").startsWith(q)).sort((a, b) => b.id - a.id).slice(0, 800);
  const statusTone = (r: TrafficRow) => (r.failed ? "err" : r.status == null ? "" : r.status >= 400 ? "err" : r.status >= 300 ? "warn" : "ok");
  const short = (u: string) => { try { const x = new URL(u); return { host: x.host, path: x.pathname + x.search }; } catch { return { host: "", path: u }; } };

  return (
    <section className="page traffic-page">
      <Topbar crumbs={["Workspace", "Traffic"]} search="" onSearch={() => {}} />
      <div className="page-title">
        <h1>Traffic</h1>
        <div className="page-actions">
          <div className="traffic-profile">
            <CSSelect value={pid} onChange={(v) => setPid(v)} placeholder="Choose a profile or phone" options={[
              ...profiles.map((p) => ({ value: p.id, label: p.name })),
              ...phones.map((p) => ({ value: `android:${p.id}`, label: `📱 ${phoneName(p.name)}${p.status === "running" ? "" : " (off)"}` })),
            ]} />
          </div>
          {snap.alive
            ? <button className="btn-ghost" onClick={detach} disabled={busy}>{phoneId ? "Stop inspecting" : "Detach"}</button>
            : <button className="btn-primary" onClick={openProfile} disabled={busy || !pid}>{phoneId ? "Inspect phone" : "Open with inspector"}</button>}
          <button className="btn-ghost" onClick={() => run(() => invoke("traffic_clear", { profileId: pid }))} disabled={busy || !snap.alive}>Clear</button>
          <button className="btn-ghost" onClick={exportHar} disabled={busy || !snap.alive || rows.size === 0}>Export HAR</button>
        </div>
      </div>

      {pollError && <div className="card warn-text small">Can't read the inspector: {pollError}</div>}
      {!snap.alive && phoneId && (
        <div className="card">
          <p className="small" style={{ margin: 0 }}>
            Inspect every app on this phone, not just Chrome. Turn the phone on first, then click <b>Inspect phone</b>: Veilo makes the
            phone trust its own certificate and sends the phone's web traffic through the inspector. Nothing is changed for good: a phone
            restart removes the certificate. Some apps (banks, Instagram, TikTok, Google's own) pin their certificates and refuse to be
            inspected; they're passed through untouched so they keep working, marked <b>Pinned</b>. Sites see Veilo's connection instead of
            the phone's, so use this for testing, not on accounts you care about.
          </p>
        </div>
      )}
      {!snap.alive && !phoneId && (
        <div className="card">
          <p className="small" style={{ margin: 0 }}>
            See every request a profile makes, and pause, edit or drop them before they leave, like Burp Suite. It works from inside
            the browser, so there's no certificate to install and websites still see the profile's normal connection. Pick a profile and
            click <b>Open with inspector</b>; if it's already open, close its window first. Works with Chrome-family profiles, not Firefox.
          </p>
        </div>
      )}

      {snap.alive && phoneId && (
        <div className="card traffic-rules">
          <div className="traffic-rules-head">
            <b>Inspect a pinned app</b>
            {hooked
              ? <button className="btn-ghost btn-sm" onClick={stopApp} disabled={busy}>Stop</button>
              : <button className="btn-ghost btn-sm" onClick={loadApps} disabled={busy}>Load apps</button>}
          </div>
          <p className="muted small" style={{ margin: "0 0 8px" }}>
            For apps marked <b>Pinned</b>, or ones that refuse to run on a rooted phone. Pick one and Veilo restarts it with its
            certificate-pinning and root checks switched off, so its traffic flows into the list below. One app at a time; the first use
            downloads a small helper (~45 MB).
          </p>
          {apps.length > 0 && !hooked && (
            <div className="traffic-rule">
              <select className="traffic-rule-target" style={{ flex: 1 }} value={appPick} onChange={(e) => setAppPick(e.target.value)}>
                <option value="">Choose an app…</option>
                {apps.map((a) => <option key={a.package} value={a.package}>{a.name} — {a.package}</option>)}
              </select>
              <button className="btn-primary btn-sm" onClick={inspectApp} disabled={busy || !appPick}>Inspect app</button>
            </div>
          )}
          {hooked && <p className="small" style={{ margin: 0 }}>Bypassing <b>{hooked}</b>. Open the app and use it, then watch its requests below.</p>}
        </div>
      )}

      {snap.alive && (
        <div className="traffic-bar">
          <button className={`traffic-toggle ${cfg.on ? "on" : ""}`} onClick={() => applyIntercept({ ...cfg, on: !cfg.on })} disabled={busy}>
            <span className="dot" />Intercept {cfg.on ? "on" : "off"}
          </button>
          <input className="traffic-filter" placeholder="Only pause URLs containing…" value={cfg.filter}
            onChange={(e) => setCfg({ ...cfg, filter: e.target.value })}
            onBlur={() => applyIntercept(cfg)} onKeyDown={(e) => { if (e.key === "Enter") applyIntercept(cfg); }} />
          {!phoneId && (
            <div className="traffic-types" title="Leave all off to pause every request">
              <span className="traffic-types-label">{cfg.types.length ? "Only:" : "All types"}</span>
              {INTERCEPT_TYPES.map((t) => (
                <button key={t} className={`chip ${cfg.types.includes(t) ? "on" : ""}`}
                  onClick={() => applyIntercept({ ...cfg, types: cfg.types.includes(t) ? cfg.types.filter((x) => x !== t) : [...cfg.types, t] })}>{t}</button>
              ))}
            </div>
          )}
        </div>
      )}

      {snap.alive && (
        <div className="card traffic-rules">
          <div className="traffic-rules-head">
            <b>Match &amp; replace in request headers</b>
            <button className="btn-ghost btn-sm" onClick={() => applyIntercept({ ...cfg, rules: [...cfg.rules, { on: true, find: "", replace: "", target: "req_headers" }] })} disabled={busy}>Add rule</button>
          </div>
          <p className="muted small" style={{ margin: "0 0 8px" }}>
            Each rule searches the part you pick for the exact text on the left and swaps it for the text on the right — on every request or response, whether or not you're pausing. Add as many as you need.
          </p>
          {cfg.rules.map((r, i) => {
            const setRule = (patch: Partial<ReplaceRule>, apply: boolean) => {
              const rules = cfg.rules.map((x, j) => (j === i ? { ...x, ...patch } : x));
              apply ? applyIntercept({ ...cfg, rules }) : setCfg({ ...cfg, rules });
            };
            return (
              <div className={`traffic-rule ${r.on ? "" : "off"}`} key={i}>
                <input type="checkbox" checked={r.on} title="Turn this rule on or off" onChange={(e) => setRule({ on: e.target.checked }, true)} />
                <select className="traffic-rule-target" value={r.target} onChange={(e) => setRule({ target: e.target.value }, true)}>
                  {RULE_TARGETS.map((t) => <option key={t.value} value={t.value}>{t.label}</option>)}
                </select>
                <input className="mono" placeholder="Find this exact text" value={r.find}
                  onChange={(e) => setRule({ find: e.target.value }, false)} onBlur={() => applyIntercept(cfg)} />
                <span className="traffic-rule-arrow">→</span>
                <input className="mono" placeholder="Replace with (blank = delete it)" value={r.replace}
                  onChange={(e) => setRule({ replace: e.target.value }, false)} onBlur={() => applyIntercept(cfg)} />
                <button className="traffic-rule-del" title="Remove this rule" onClick={() => applyIntercept({ ...cfg, rules: cfg.rules.filter((_, j) => j !== i) })}>✕</button>
              </div>
            );
          })}
          {cfg.rules.length === 0 && <p className="muted small" style={{ margin: 0 }}>No rules yet. Click <b>Add rule</b> to rewrite a request or response — a token in a header, a value in the body, or a flag the server sends back.</p>}
        </div>
      )}

      {edit && head && (
        <div className="card traffic-paused">
          <div className="traffic-paused-head">
            <b>Paused · {head.rtype}</b>
            <span className="muted small">{snap.paused.length > 1 ? `${snap.paused.length - 1} more waiting` : "Edit it, then send it on or drop it"}</span>
          </div>
          <div className="traffic-line">
            <input className="mono traffic-method" value={edit.method} onChange={(e) => setEdit({ ...edit, method: e.target.value })} />
            <input className="mono" value={edit.url} onChange={(e) => setEdit({ ...edit, url: e.target.value })} />
          </div>
          <label className="lbl">Headers (one per line)</label>
          <textarea className="mono" rows={7} value={edit.headers} onChange={(e) => setEdit({ ...edit, headers: e.target.value })} />
          <label className="lbl">Body</label>
          <textarea className="mono" rows={3} value={edit.body} placeholder="(no body)" onChange={(e) => setEdit({ ...edit, body: e.target.value })} />
          <div className="row-actions">
            <button className="btn-primary btn-sm" onClick={forward} disabled={busy}>Forward</button>
            <button className="btn-ghost btn-sm danger" onClick={() => run(() => invoke("traffic_drop", { profileId: pid, id: edit.id }))} disabled={busy}>Drop</button>
            <button className="btn-ghost btn-sm" onClick={() => run(() => invoke("traffic_forward_all", { profileId: pid }))} disabled={busy}>Forward all ({snap.paused.length})</button>
          </div>
        </div>
      )}

      {snap.alive && (
        <div className="traffic-body">
          <div className="traffic-list">
            <input className="traffic-search" placeholder="Search URL, method or status…" value={search} onChange={(e) => setSearch(e.target.value)} />
            <div className="table-wrap">
              <table className="traffic-table">
                <thead><tr><th>#</th><th>Method</th><th>Status</th><th>Type</th><th>URL</th><th>Size</th><th>Time</th></tr></thead>
                <tbody>
                  {list.map((r) => {
                    const u = short(r.url);
                    return (
                      <tr key={r.id} className={sel?.id === r.id ? "sel" : ""} onClick={() => select(r.id)}>
                        <td className="muted">{r.id}</td>
                        <td className="mono">{r.method}{r.edited && <span className="traffic-edited" title="You edited this request">✎</span>}</td>
                        <td className={`mono st-${statusTone(r)}`} title={r.failed ?? undefined}>{r.failed ? r.failed.replace(/^net::ERR_/, "").replace(/_/g, " ").toLowerCase() : r.status ?? (r.done ? "—" : "…")}</td>
                        <td className="muted">{r.rtype}</td>
                        <td className="traffic-url" title={r.url}><span className="host">{u.host}</span><span className="path">{u.path}</span></td>
                        <td className="muted">{formatBytes(r.size)}</td>
                        <td className="muted">{r.duration_ms != null ? `${Math.round(r.duration_ms)} ms` : ""}</td>
                      </tr>
                    );
                  })}
                  {list.length === 0 && <tr><td colSpan={7} className="muted small">Nothing yet. Load a page in the profile's window.</td></tr>}
                </tbody>
              </table>
            </div>
          </div>
          {sel && (
            <div className="card traffic-detail">
              <div className="traffic-detail-head">
                <div className="mono small traffic-detail-url">{sel.method} {sel.url}</div>
                <div className="row-actions">
                  <button className="btn-ghost btn-sm" onClick={() => { navigator.clipboard.writeText(toCurl(sel.method, sel.url, sel.req_headers, sel.post_data)); toast.ok("Copied as curl"); }}>Copy as curl</button>
                  <button className="btn-ghost btn-sm" onClick={() => setSel(null)}>Close</button>
                </div>
              </div>
              <p className="muted small">{sel.status ?? "—"} {sel.status_text} · {sel.protocol || "?"} · {sel.remote_ip || "no IP"} · {sel.mime || "no type"}</p>
              <h4>Request headers</h4>
              <pre className="mono traffic-pre">{headersToText(sel.req_headers) || "(none)"}</pre>
              {sel.post_data && (<><h4>Request body</h4><pre className="mono traffic-pre">{prettyBody(sel.post_data, "")}</pre></>)}
              <h4>Response headers</h4>
              <pre className="mono traffic-pre">{headersToText(sel.resp_headers) || "(none yet)"}</pre>
              <h4>Response body</h4>
              {body?.id === sel.id
                ? <pre className="mono traffic-pre">{body.text || "(empty)"}</pre>
                : <button className="btn-ghost btn-sm" onClick={() => loadBody(sel.id)} disabled={busy || !sel.done}>Load body</button>}
            </div>
          )}
        </div>
      )}
    </section>
  );
}

function IphoneView() {
  const [st, setSt] = useState<VphoneStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [log, setLog] = useState<{ id: string; text: string } | null>(null);
  // Phone being started in this session: when, and what vphone's logs say so far.
  const [boot, setBoot] = useState<{ id: string; since: number; prog: VphoneProgress | null; grewAt: number; size: number } | null>(null);
  const [now, setNow] = useState(Date.now());
  const refresh = () => invoke<VphoneStatus>("vphone_status").then(setSt).catch((e) => toast.err(String(e)));
  useEffect(() => { refresh(); }, []);
  useEffect(() => {
    if (!boot) return;
    const tick = async () => {
      setNow(Date.now());
      const prog = await invoke<VphoneProgress>("vphone_progress", { id: boot.id }).catch(() => null);
      if (!prog) return;
      setBoot((b) => b && b.id === boot.id ? {
        ...b, prog,
        grewAt: prog.boot_log_kb !== b.size ? Date.now() : b.grewAt,
        size: prog.boot_log_kb,
      } : b);
    };
    tick();
    const t = window.setInterval(tick, 3000);
    return () => window.clearInterval(t);
  }, [boot?.id]);
  const run = async (label: string, fn: () => Promise<unknown>) => {
    setBusy(true);
    try { await fn(); if (label) toast.ok(label); await refresh(); }
    catch (e) { toast.err(String(e)); }
    finally { setBusy(false); }
  };
  const addFolder = () => run("", async () => {
    const dir = await open({ directory: true, title: "Choose a phone folder made in vphone-windows" });
    if (typeof dir !== "string") return;
    const p = await invoke<{ name: string }>("vphone_add", { folder: dir, name: "" });
    toast.ok(`Added ${p.name}`);
  });
  const start = (id: string, name: string) => run(`${name} is starting. The first start can take 10–15 minutes.`, async () => {
    await invoke("vphone_start", { id });
    setBoot({ id, since: Date.now(), prog: null, grewAt: Date.now(), size: -1 });
  });
  const mmss = (ms: number) => { const s = Math.max(0, Math.floor(ms / 1000)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`; };
  /** Stage of the phone being started, from vphone's process and boot log. */
  const bootState = (id: string): { label: string; detail: string; tone: "busy" | "ok" | "err" } | null => {
    if (!boot || boot.id !== id) return null;
    const elapsed = now - boot.since;
    const p = boot.prog;
    if (p?.error) return { label: "Problem starting", detail: p.error, tone: "err" };
    if (!p || !p.running) {
      if (elapsed > 90_000) return { label: "Not running", detail: "vphone stopped. Open Log to see why.", tone: "err" };
      return { label: `Starting… ${mmss(elapsed)}`, detail: "Launching vphone", tone: "busy" };
    }
    // Booted once the boot log has stopped growing for a minute while the phone runs.
    if (p.boot_log_kb > 0 && now - boot.grewAt > 60_000) return { label: "On", detail: "Use the vphone window", tone: "ok" };
    return { label: `Booting iOS… ${mmss(elapsed)}`, detail: p.boot_line || "Waiting for the first boot messages", tone: "busy" };
  };
  if (!st) return null;
  const checks = [
    { ok: st.windows, label: "Windows 10 or 11 (64-bit)" },
    { ok: (st.ram_gb ?? 0) >= 15, label: `16 GB memory or more${st.ram_gb ? ` (this PC: ${st.ram_gb} GB)` : ""}` },
    { ok: st.wsl, label: "WSL2 installed (admin PowerShell: wsl --install --no-distribution, then restart)" },
    { ok: st.installed, label: "vphone-windows installed" },
  ];
  return (
    <section className="page">
      <Topbar crumbs={["Workspace", "iPhone"]} search="" onSearch={() => {}} />
      <div className="page-title">
        <h1>iPhone</h1>
        <div className="page-actions">
          <button className="btn-ghost" onClick={() => refresh()} disabled={busy}>Refresh</button>
          {st.installed && <button className="btn-ghost" onClick={() => run("vphone-windows opened. Use “Make a phone folder…” there.", () => invoke("vphone_open_app"))} disabled={busy}>Make a new iPhone…</button>}
          {st.installed && <button className="btn-primary" onClick={addFolder} disabled={busy}>Add phone folder</button>}
        </div>
      </div>
      <div className="card iphone-intro">
        <p className="small" style={{ margin: 0 }}>
          A virtual iPhone running real iOS on this PC, through the open-source <b>vphone-windows</b> project. It's early:
          slow next to a real phone, no App Store or Apple ID sign-in, and the phone uses this PC's own internet connection (no proxy yet).
          Each phone needs about 150 GB of free disk space and an NVIDIA graphics card.
        </p>
      </div>
      <ul className="android-setup-parts iphone-checks">
        {checks.map((c) => <li key={c.label} className={c.ok ? "ok" : ""}>{c.ok ? "✓" : "○"} {c.label}</li>)}
      </ul>
      {!st.installed && (
        <div className="account-row" style={{ justifyContent: "flex-start" }}>
          <button className="btn-primary" onClick={() => openUrl(st.releases_url).catch(() => {})}>Download vphone-windows</button>
          <button className="btn-ghost" onClick={() => refresh()}>I've installed it — check again</button>
        </div>
      )}
      {st.installed && st.phones.length === 0 && (
        <div className="empty">
          No iPhones yet. Click <b>Make a new iPhone…</b>, create a phone folder in vphone-windows (the first time takes a while),
          then come back and click <b>Add phone folder</b>.
        </div>
      )}
      {st.phones.length > 0 && (
        <div className="table-wrap android-table-wrap">
          <table>
            <thead><tr><th>Name</th><th>Status</th><th>Folder</th><th>Free space</th><th>Actions</th></tr></thead>
            <tbody>
              {st.phones.map((p) => (
                <tr key={p.id}>
                  <td>{p.name}</td>
                  <td className="iphone-status">
                    {(() => {
                      const b = bootState(p.id);
                      if (!p.built) return (
                        <>
                          <span className="iphone-pill busy">Not built yet</span>
                          <div className="muted small iphone-detail">
                            In vphone: “Make a phone folder…”, pick this folder, click Start. Takes about 2 hours, once.
                          </div>
                        </>
                      );
                      if (!b) return <span className="muted small">Off</span>;
                      return (
                        <>
                          <span className={`iphone-pill ${b.tone}`}>{b.tone === "busy" && <span className="iphone-spin" />}{b.label}</span>
                          <div className="muted small iphone-detail" title={b.detail}>{b.detail}</div>
                          {b.tone === "busy" && <div className="iphone-indet"><i /></div>}
                        </>
                      );
                    })()}
                  </td>
                  <td className="mono small" title={p.folder}>{p.folder}</td>
                  <td className={p.free_gb !== null && p.free_gb < 20 ? "warn-text" : ""}>{p.free_gb !== null ? `${p.free_gb} GB` : "—"}</td>
                  <td>
                    <div className="row-actions">
                      {p.built
                        ? <button className="btn-primary btn-sm" onClick={() => start(p.id, p.name)} disabled={busy || !st.installed || ["busy", "ok"].includes(bootState(p.id)?.tone ?? "")}>Turn on</button>
                        : <button className="btn-primary btn-sm" onClick={() => run("vphone opened. Choose “Make a phone folder…” and pick this phone's folder.", () => invoke("vphone_open_app"))} disabled={busy || !st.installed}>Build in vphone</button>}
                      <button className="btn-ghost btn-sm" onClick={() => run("Shutting down", async () => { await invoke("vphone_stop"); setBoot(null); })} disabled={busy || !st.installed}>Turn off</button>
                      <button className="btn-ghost btn-sm" onClick={() => run("", () => invoke("vphone_control", { action: "home" }))} disabled={busy || !st.install?.ctl}>Home</button>
                      <button className="btn-ghost btn-sm" onClick={() => run("", () => invoke("vphone_control", { action: "unlock" }))} disabled={busy || !st.install?.ctl}>Unlock</button>
                      <button className="btn-ghost btn-sm" onClick={() => run("", async () => {
                        const path = await invoke<string | null>("vphone_control", { action: "screenshot" });
                        if (path) await openPath(path);
                      })} disabled={busy || !st.install?.ctl}>Screenshot</button>
                      <button className="btn-ghost btn-sm" onClick={async () => setLog({ id: p.id, text: (await invoke<string>("vphone_log", { id: p.id })) || "The log is empty." })}>Log</button>
                      <button className="btn-ghost btn-sm danger" onClick={async () => {
                        if ((await confirmModal({ title: "Remove from list", message: `Remove ${p.name} from this list? Its folder and the phone stay on disk.`, danger: true })) === true) run("Removed from the list", () => invoke("vphone_remove", { id: p.id }));
                      }}>Remove</button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {log && (
        <div className="card" style={{ marginTop: 12 }}>
          <div className="acct-head"><h3>vphone log</h3><button className="btn-ghost btn-sm" onClick={() => setLog(null)}>Close</button></div>
          <pre className="mono small iphone-log">{log.text}</pre>
        </div>
      )}
    </section>
  );
}

type AndroidImages = {
  images: { api: number; label: string; image: string; installed: boolean }[];
  job: { running: boolean; step: string; percent: number; error: string | null; done: boolean };
};

type AndroidSetupStatus = {
  ready: boolean;
  parts: { id: string; label: string; ok: boolean }[];
  job: { running: boolean; step: string; percent: number; error: string | null; done: boolean };
  licence_url: string;
  accel: { ok: boolean; detail: string } | null;
  download_gb: number;
};

/** One-click install of the emulator, Java, SDK tools and scrcpy, then a speed (virtualization) check. */
function AndroidSetupPanel({ online, onStart, busy, onReady }: { online: boolean; onStart: () => void; busy: boolean; onReady: () => void }) {
  const [st, setSt] = useState<AndroidSetupStatus | null>(null);
  const [accept, setAccept] = useState(false);
  const [hyperAsked, setHyperAsked] = useState(false);
  const wasRunning = useRef(false);
  useEffect(() => {
    if (!online) { setSt(null); return; }
    let stop = false;
    const tick = () => invoke<AndroidSetupStatus>("android_get", { path: "/setup" }).then((v) => {
      if (stop) return;
      setSt(v);
      if (wasRunning.current && !v.job.running && v.job.done) {
        toast.ok(v.job.step || "Android is installed");
        invoke("android_post", { path: "/setup/accel-check", body: {} }).then(() => tick()).catch(() => {});
        onReady();
      }
      wasRunning.current = v.job.running;
    }).catch(() => {});
    tick();
    const t = window.setInterval(tick, 1500);
    return () => { stop = true; window.clearInterval(t); };
  }, [online]);

  if (!online) {
    return (
      <div className="card android-setup">
        <h3>Android on this PC</h3>
        <p className="muted small">Start the Android Manager to check what this PC needs.</p>
        <button className="btn-primary btn-sm" onClick={onStart} disabled={busy}><IconPhone /> Start manager</button>
      </div>
    );
  }
  if (!st) return null;
  const install = async () => {
    try { setSt(await invoke<AndroidSetupStatus>("android_post", { path: "/setup/install", body: { accept_licence: accept } })); }
    catch (e) { toast.err(String(e)); }
  };
  const checkSpeed = async () => {
    try { await invoke("android_post", { path: "/setup/accel-check", body: {} }); setSt(await invoke<AndroidSetupStatus>("android_get", { path: "/setup" })); }
    catch (e) { toast.err(String(e)); }
  };
  const enableHyper = async () => {
    try { await invoke("android_post", { path: "/setup/enable-hypervisor", body: {} }); setHyperAsked(true); }
    catch (e) { toast.err(String(e)); }
  };

  if (st.ready) {
    return (
      <div className={`card android-setup ${st.accel && !st.accel.ok ? "warn" : ""}`}>
        <div className="android-setup-row">
          <span className="pill-ok">Android tools installed</span>
          {!st.accel && <button className="btn-ghost btn-sm" onClick={checkSpeed}>Check speed support</button>}
          {st.accel?.ok && <span className="muted small">Fast mode (virtualization) is on.</span>}
        </div>
        {st.accel && !st.accel.ok && (
          <div className="android-setup-accel">
            <p className="small" style={{ margin: 0 }}>
              <b>Phones will be very slow:</b> Windows Hypervisor Platform is off. Turn it on (Windows asks for permission), then restart your PC.
            </p>
            <p className="muted small mono" style={{ margin: 0 }}>{st.accel.detail}</p>
            {hyperAsked
              ? <p className="small" style={{ margin: 0 }}>If you approved the Windows prompt, restart your PC, then click Check again.</p>
              : <button className="btn-primary btn-sm" onClick={enableHyper}>Turn on Windows Hypervisor Platform</button>}
            <button className="btn-ghost btn-sm" onClick={checkSpeed}>Check again</button>
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="card android-setup">
      <h3>Set up Android on this PC</h3>
      <p className="muted small">
        Veilo runs Android phones with Google's official Android Emulator. One click downloads it and everything it needs
        into Veilo's own folder (about {st.download_gb} GB). No Android Studio needed.
      </p>
      <ul className="android-setup-parts">
        {st.parts.map((p) => <li key={p.id} className={p.ok ? "ok" : ""}>{p.ok ? "✓" : "○"} {p.label}</li>)}
      </ul>
      {st.job.running ? (
        <div className="android-setup-progress">
          <UsageBar share={st.job.percent / 100} left={st.job.step} right={`${st.job.percent}%`} />
          <p className="muted small" style={{ margin: 0 }}>You can keep using Veilo Browser while this runs.</p>
        </div>
      ) : (
        <>
          {st.job.error && <p className="small" style={{ color: "var(--err)", margin: 0 }}>Install stopped: {st.job.error}</p>}
          <label className="row-inline android-setup-licence">
            <input type="checkbox" checked={accept} onChange={(e) => setAccept(e.target.checked)} />
            <span>
              I accept Google's{" "}
              <a href="#" onClick={(e) => { e.preventDefault(); openUrl(st.licence_url).catch(() => {}); }}>Android SDK License Agreement</a>
            </span>
          </label>
          <button className="btn-primary btn-sm" disabled={!accept} onClick={install}>
            {st.job.error ? "Try again" : `Download and install (${st.download_gb} GB)`}
          </button>
        </>
      )}
    </div>
  );
}

function AndroidView() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [status, setStatus] = useState<AndroidManagerStatus | null>(null);
  const [validation, setValidation] = useState<AndroidValidation | null>(null);
  const [instances, setInstances] = useState<AndroidInstance[]>([]);
  const [busy, setBusy] = useState(false);
  const [name, setName] = useState("phone-1");
  const [apkPath, setApkPath] = useState("");
  const [savedProxies, setSavedProxies] = useState<ProxyEntry[]>([]);
  const [customFor, setCustomFor] = useState<Record<string, string>>({}); // phone id -> "host:port" being typed
  const [images, setImages] = useState<AndroidImages | null>(null);
  const [newImage, setNewImage] = useState<string>("");
  const reapplied = useRef<Set<string>>(new Set());
  const busyRef = useRef(false);
  const refreshInFlightRef = useRef(false);

  const refresh = async () => {
    if (refreshInFlightRef.current) return;
    refreshInFlightRef.current = true;
    const [cfg, st, val, list] = await Promise.allSettled([
      invoke<Settings>("settings_get"),
      invoke<AndroidManagerStatus>("android_status"),
      invoke<AndroidValidation>("android_validate"),
      invoke<AndroidInstance[]>("android_get", { path: "/instances" }),
    ]);
    if (cfg.status === "fulfilled") setSettings(cfg.value);
    if (st.status === "fulfilled") setStatus(st.value);
    if (val.status === "fulfilled") setValidation(val.value);
    if (list.status === "fulfilled") {
      setInstances(list.value);
      reapplySavedProxies(list.value).catch(() => {});
    }
    invoke<ProxyEntry[]>("proxy_list").then(setSavedProxies).catch(() => {});
    invoke<AndroidImages>("android_get", { path: "/setup/images" }).then(setImages).catch(() => {});
    refreshInFlightRef.current = false;
  };

  useEffect(() => { busyRef.current = busy; }, [busy]);
  useEffect(() => {
    refresh().catch(() => { refreshInFlightRef.current = false; });
    const timer = window.setInterval(() => {
      if (!busyRef.current) refresh().catch(() => { refreshInFlightRef.current = false; });
    }, 2000);
    return () => window.clearInterval(timer);
  }, []);

  const run = async (label: string, fn: () => Promise<unknown>, reload = true) => {
    setBusy(true);
    try {
      await fn();
      toast.ok(label);
      if (reload) await refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const activeAndroidRuntime = settings?.android_manager_fake_runtime ? "fake" : settings?.android_manager_runtime;

  const openAndroidScreen = async (item: AndroidInstance) => {
    const result = await invoke<{ ok?: boolean; opened?: boolean; message?: string }>("android_post", {
      path: `/instances/${item.id}/open-screen`,
      body: {},
    });
    if (result.opened === false) throw new Error(result.message || "Fake runtime active; no Android window opened");
  };

  const createInstance = () => run("Android instance created", async () => {
    const item = await invoke<AndroidInstance>("android_post", { path: "/instances", body: { name, image: chosenImage?.image } });
    if (activeAndroidRuntime === "fake") {
      toast.err("Fake runtime only marks Android as running; no real screen is opened on Windows.");
    } else {
      await openAndroidScreen(item);
      toast.ok("Screen opened");
    }
  });

  const importDevices = () => run("Android devices imported", async () => {
    await invoke("android_post", { path: "/instances/import-avds", body: {} });
  });

  const startManagerAndMaybeCreateDefault = () => run("Android Manager started", async () => {
    await invoke("android_start");
    const setup = await invoke<AndroidSetupStatus>("android_get", { path: "/setup" }).catch(() => null);
    if (setup && !setup.ready) return;
    const list = await invoke<AndroidInstance[]>("android_get", { path: "/instances" }).catch(() => []);
    const autoCreate = settings?.android_auto_create_default_instance ?? true;
    if (autoCreate && list.length === 0) {
      await invoke("android_post", { path: "/instances", body: androidInstanceBodyFromTemplate(ANDROID_DEFAULT_TEMPLATE) });
      toast.ok("Default Android instance created");
    }
  });

  const chooseApk = async () => {
    const selected = await open({ multiple: false, filters: [{ name: "Android APK", extensions: ["apk"] }] });
    if (typeof selected === "string") setApkPath(selected);
  };

  // Picks the APK right away, so the button works without filling the APK field first.
  const installApk = async (item: AndroidInstance) => {
    let path = apkPath.trim();
    if (!path) {
      const selected = await open({ multiple: false, filters: [{ name: "Android app (APK)", extensions: ["apk"] }] });
      if (typeof selected !== "string") return;
      path = selected;
      setApkPath(selected);
    }
    await run(`Installed ${path.split(/[\\/]/).pop()} on ${phoneName(item.name)}`, async () => {
      await invoke("android_post", { path: `/instances/${item.id}/install-apk`, body: { apk_path: path } });
    });
  };

  // A saved proxy runs through a local front that ends with the app, so running phones get it back.
  const reapplySavedProxies = async (list: AndroidInstance[]) => {
    const live = new Set(await invoke<string[]>("android_proxy_fronts").catch(() => [] as string[]));
    for (const item of list) {
      if (!item.proxy_id || item.status !== "running" || live.has(item.id) || reapplied.current.has(item.id)) continue;
      reapplied.current.add(item.id);
      const saved = item.proxy_id.startsWith("saved:") ? item.proxy_id.slice(6) : null;
      const [host, port] = item.proxy_id.split(":");
      const apply = saved
        ? invoke("android_use_saved_proxy", { instanceId: item.id, proxyId: saved })
        : invoke("android_post", { path: `/instances/${item.id}/set-proxy`, body: { host, port: Number(port), proxy_id: item.proxy_id } });
      apply.catch(() => reapplied.current.delete(item.id));
    }
  };

  const proxyLabel = (pid: string | null | undefined) => {
    if (!pid) return "-";
    if (!pid.startsWith("saved:")) return pid;
    const p = savedProxies.find((x) => x.id === pid.slice(6));
    return p ? p.name : "Removed proxy";
  };

  // Each phone has its own proxy. A running phone switches now; a phone that is off keeps
  // the choice and gets it when it boots (see reapplySavedProxies).
  const chooseProxy = (item: AndroidInstance, choice: string) => run(choice ? "Proxy set" : "Proxy removed", async () => {
    const on = item.status === "running";
    reapplied.current.delete(item.id);
    if (!choice) {
      if (on) await invoke("android_clear_proxy", { instanceId: item.id });
      else await invoke("android_post", { path: `/instances/${item.id}/proxy-choice`, body: { proxy_id: null } });
      return;
    }
    if (choice.startsWith("saved:")) {
      if (on) {
        const r = await invoke<{ exit_ip?: string }>("android_use_saved_proxy", { instanceId: item.id, proxyId: choice.slice(6) });
        if (r.exit_ip) toast.ok(`${phoneName(item.name)} now browses from ${r.exit_ip}`);
      } else {
        await invoke("android_post", { path: `/instances/${item.id}/proxy-choice`, body: { proxy_id: choice } });
      }
      return;
    }
    const m = choice.trim().match(/^([^\s:]+):(\d{1,5})$/);
    if (!m) throw new Error("Type the proxy as host:port, for example 127.0.0.1:8080");
    if (on) await invoke("android_post", { path: `/instances/${item.id}/set-proxy`, body: { host: m[1], port: Number(m[2]), proxy_id: `${m[1]}:${m[2]}` } });
    else await invoke("android_post", { path: `/instances/${item.id}/proxy-choice`, body: { proxy_id: `${m[1]}:${m[2]}` } });
    setCustomFor(({ [item.id]: _, ...rest }) => rest);
  });

  const installedImages = images?.images.filter((i) => i.installed) ?? [];
  const chosenImage = images?.images.find((i) => i.image === newImage) ?? installedImages[0] ?? null;
  const imageJob = images?.job;
  const downloadImage = (api: number) => run("Download started", async () => {
    setImages(await invoke<AndroidImages>("android_post", { path: "/setup/install-image", body: { api } }));
  }, false);

  const openScreenshot = (item: AndroidInstance) => run("Screenshot captured", async () => {
    const path = await invoke<string>("android_screenshot", { path: `/instances/${item.id}/screenshot` });
    await openPath(path);
  }, false);

  const startInstance = async (item: AndroidInstance) => {
    setBusy(true);
    try {
      await invoke("android_post", { path: `/instances/${item.id}/start`, body: {} });
      if (activeAndroidRuntime === "fake") {
        toast.err("Fake runtime only marks Android as running; no real screen is opened on Windows.");
      } else {
        await openAndroidScreen(item);
        toast.ok("Started and screen opened");
      }
      await refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const endpoint = status?.base_url || "http://127.0.0.1:40327";
  const managerOnline = status?.running === true;

  return (
    <div className="launcher-panel android-view">
      <div className="panel-head">
        <div>
          <p className="eyebrow">Android Cloud Phone</p>
          <h2>Android instances</h2>
        </div>
        <div className="toolbar-actions">
          <button className="btn-ghost" onClick={importDevices} disabled={busy || !managerOnline}><Icon.Download /> Import devices</button>
          <button className="btn-ghost" onClick={() => refresh()} disabled={busy}>Refresh</button>
          {status?.running ? (
            <button className="btn-ghost danger" onClick={() => run("Android Manager stopped", () => invoke("android_stop"))} disabled={busy}>Stop manager</button>
          ) : (
            <button className="btn-primary" onClick={startManagerAndMaybeCreateDefault} disabled={busy}><IconPhone /> Start manager</button>
          )}
        </div>
      </div>

      <div className="android-status-strip" aria-label="Android manager status">
        <div className={`android-status-item ${status?.running ? "ok" : "warn"}`}>
          <span>Manager</span>
          <strong>{status?.running ? "Running" : "Stopped"}</strong>
        </div>
        <div className={`android-status-item ${validation?.ok ? "ok" : "warn"}`}>
          <span>Host</span>
          <strong>{validation?.ok ? "Ready" : "Needs setup"}</strong>
        </div>
        <div className="android-status-item">
          <span>Runtime</span>
          <strong>{validation?.runtime || activeAndroidRuntime || "redroid"}</strong>
        </div>
        <div className="android-status-item">
          <span>Devices</span>
          <strong>{instances.length}</strong>
        </div>
        <div className="android-status-item endpoint">
          <span>Endpoint</span>
          <strong>{endpoint.replace("http://", "")}</strong>
        </div>
      </div>

      <AndroidSetupPanel online={managerOnline} onStart={startManagerAndMaybeCreateDefault} busy={busy} onReady={() => refresh()} />

      {validation && !validation.ok && activeAndroidRuntime !== "windows_avd" && (
        <div className="hint-list android-checks">
          {validation.checks.map((check) => (
            <span key={check.name} className={check.ok ? "ok" : "warn"}>{check.name}: {check.ok ? "ok" : check.detail}</span>
          ))}
        </div>
      )}

      <div className="form-row android-create-row">
        <Field label="Name" value={name} onChange={setName} />
        <label className="android-version-pick">
          <span className="lbl">Android version</span>
          <select value={chosenImage?.image ?? newImage} onChange={(e) => setNewImage(e.target.value)} disabled={!images}>
            {(images?.images ?? []).map((i) => (
              <option key={i.image} value={i.image}>{i.label}{i.installed ? "" : " · download first (about 1.5 GB)"}</option>
            ))}
          </select>
        </label>
        {chosenImage && !chosenImage.installed ? (
          <button className="btn-primary" onClick={() => downloadImage(chosenImage.api)} disabled={busy || !managerOnline || imageJob?.running}>
            Download {chosenImage.label}
          </button>
        ) : (
          <button className="btn-primary" onClick={createInstance} disabled={busy || !managerOnline || !name.trim() || !chosenImage}><IconPhone /> Create phone</button>
        )}
      </div>

      {imageJob?.running && (
        <div className="android-setup-progress" style={{ marginBottom: 12 }}>
          <UsageBar share={imageJob.percent / 100} left={imageJob.step} right={`${imageJob.percent}%`} />
        </div>
      )}
      {imageJob?.error && !imageJob.running && <p className="small" style={{ color: "var(--err)" }}>Download stopped: {imageJob.error}</p>}

      <div className="android-tools">
        <Field label="APK path" value={apkPath} onChange={setApkPath} />
        <button className="btn-ghost" onClick={chooseApk} disabled={busy}>Browse</button>
      </div>

      <div className="table-wrap android-table-wrap">
        <table>
          <thead>
            <tr><th>Name</th><th>Status</th><th>Proxy</th><th>Created</th><th>Actions</th></tr>
          </thead>
          <tbody>
            {instances.map((item) => (
              <tr key={item.id}>
                <td title={`${item.name} · ${item.image} · ADB ${item.adb_host}:${item.adb_port}`}>{phoneName(item.name)}<div className="muted small">{androidLabel(item.image)}</div></td>
                <td><span className={`status-pill status-${item.status.toLowerCase()}`}>{item.status === "running" ? "on" : "off"}</span></td>
                <td className="android-proxy-cell">
                  {customFor[item.id] !== undefined ? (
                    <div className="android-custom-proxy">
                      <input className="mono" autoFocus placeholder="127.0.0.1:8080" value={customFor[item.id]}
                        onChange={(e) => setCustomFor({ ...customFor, [item.id]: e.target.value })}
                        onKeyDown={(e) => { if (e.key === "Enter") chooseProxy(item, customFor[item.id]); if (e.key === "Escape") setCustomFor(({ [item.id]: _, ...rest }) => rest); }} />
                      <button className="btn-primary btn-sm" onClick={() => chooseProxy(item, customFor[item.id])} disabled={busy}>Set</button>
                    </div>
                  ) : (
                    <select value={item.proxy_id && !item.proxy_id.startsWith("saved:") ? "__custom_current" : (item.proxy_id ?? "")}
                      disabled={busy || !managerOnline} title="This phone's own proxy"
                      onChange={(e) => {
                        const v = e.target.value;
                        if (v === "__custom") setCustomFor({ ...customFor, [item.id]: item.proxy_id && !item.proxy_id.startsWith("saved:") ? item.proxy_id : "127.0.0.1:" });
                        else if (v !== "__custom_current") chooseProxy(item, v);
                      }}>
                      <option value="">No proxy (direct)</option>
                      {savedProxies.length > 0 && (
                        <optgroup label="My proxies">
                          {savedProxies.map((p) => <option key={p.id} value={`saved:${p.id}`}>{p.name} · {p.kind.toUpperCase()}</option>)}
                        </optgroup>
                      )}
                      {item.proxy_id?.startsWith("saved:") && !savedProxies.some((p) => `saved:${p.id}` === item.proxy_id) && (
                        <option value={item.proxy_id}>{proxyLabel(item.proxy_id)}</option>
                      )}
                      {item.proxy_id && !item.proxy_id.startsWith("saved:") && <option value="__custom_current">{item.proxy_id}</option>}
                      <option value="__custom">Type an address (host:port)…</option>
                    </select>
                  )}
                </td>
                <td>{new Date(item.created_at).toLocaleString()}</td>
                <td>
                  <div className="row-actions">
                    {item.status === "running" ? (
                      <>
                        <button className="btn-primary btn-sm" onClick={() => run("Screen opened", () => openAndroidScreen(item), false)} disabled={busy || !managerOnline}
                          title="Open the phone's screen in a window. Closing that window leaves the phone running.">Show screen</button>
                        <button className="btn-ghost btn-sm" onClick={() => run("Phone turned off", () => invoke("android_post", { path: `/instances/${item.id}/stop`, body: {} }))} disabled={busy || !managerOnline}
                          title="Shut the phone down. Its apps and data are kept.">Turn off</button>
                        <button className="btn-ghost btn-sm" onClick={() => installApk(item)} disabled={busy || !managerOnline}
                          title={apkPath.trim() ? "Install the APK chosen above" : "Pick an APK file and install it"}>Install APK</button>
                        <button className="btn-ghost btn-sm" onClick={() => openScreenshot(item)} disabled={busy || !managerOnline}>Screenshot</button>
                      </>
                    ) : (
                      <button className="btn-primary btn-sm" onClick={() => startInstance(item)} disabled={busy || !managerOnline}
                        title="Boot the phone and open its screen">Turn on</button>
                    )}
                    <button className="btn-ghost btn-sm danger" onClick={async () => { if ((await confirmModal({ title: "Delete phone", message: `Delete ${item.name}? Its apps and data are erased.`, danger: true })) === true) run("Phone deleted", () => invoke("android_delete", { path: `/instances/${item.id}` })); }} disabled={busy || !managerOnline}>Delete</button>
                  </div>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {instances.length === 0 && <div className="empty">No Android instances yet.</div>}
    </div>
  );
}

type ProxyTestSnapshot = {
  first_seen: string;
  last_seen: string;
  ip: string;
  country_code: string;
  country: string;
  region: string;
  city: string;
  isp: string;
  timezone: string;
  latitude: number;
  longitude: number;
  tcp_ms: number | null;
  udp_ms: number | null;
  udp_error: string | null;
  provider: string;
};

function ProxiesView() {
  const [proxies, setProxies] = useState<ProxyEntry[]>([]);
  const [editing, setEditing] = useState<ProxyEntry | null>(null);
  const [bulkOpen, setBulkOpen] = useState(false);
  const [snapshots, setSnapshots] = useState<Record<string, ProxyTestSnapshot>>({});
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const [infoFor, setInfoFor] = useState<{ proxy: ProxyEntry; anchor: { x: number; y: number } } | null>(null);
  const [proxySel, setProxySel] = useState<Set<string>>(new Set());
  const [renaming, setRenaming] = useState<{ id: string; draft: string } | null>(null);
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [search, setSearch] = useState("");
  const [testingAll, setTestingAll] = useState(false);
  const ctx = useContextMenu();

  // Veilo routes collapse into one provider card; the list below is external only.
  const veilo = useMemo(() => proxies.filter(isVeiloProxy), [proxies]);
  const veiloGroups = useMemo(() => veiloByCountry(veilo), [veilo]);
  const external = useMemo(() => proxies.filter((p) => !isVeiloProxy(p)), [proxies]);

  // Search filter over external proxies: name / host / port / country / notes /
  // username *and* the latest snapshot's exit IP. Whitespace-trimmed, case-insensitive.
  const filteredProxies = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return external;
    return external.filter((p) => {
      const ip = (snapshots[p.id]?.ip ?? "").toLowerCase();
      const city = (snapshots[p.id]?.city ?? "").toLowerCase();
      const isp = (snapshots[p.id]?.isp ?? "").toLowerCase();
      return (
        p.name.toLowerCase().includes(q) ||
        p.host.toLowerCase().includes(q) ||
        String(p.port).includes(q) ||
        p.country.toLowerCase().includes(q) ||
        p.notes.toLowerCase().includes(q) ||
        p.username.toLowerCase().includes(q) ||
        ip.includes(q) ||
        city.includes(q) ||
        isp.includes(q)
      );
    });
  }, [external, snapshots, search]);

  // Pagination over the filtered list.
  const PROXY_PAGE_SIZE = 20;
  const [proxyPage, setProxyPage] = useState(1);
  const proxyPageCount = Math.max(1, Math.ceil(filteredProxies.length / PROXY_PAGE_SIZE));
  useEffect(() => {
    if (proxyPage > proxyPageCount) setProxyPage(proxyPageCount);
  }, [proxyPageCount, proxyPage]);
  // Reset to page 1 when the search narrows the list to fewer pages.
  useEffect(() => { setProxyPage(1); }, [search]);
  const pagedProxies = useMemo(
    () => filteredProxies.slice((proxyPage - 1) * PROXY_PAGE_SIZE, proxyPage * PROXY_PAGE_SIZE),
    [filteredProxies, proxyPage],
  );
  const failedVisibleProxies = useMemo(
    () => filteredProxies.filter((p) => snapshots[p.id]?.tcp_ms == null && snapshots[p.id]),
    [filteredProxies, snapshots],
  );

  const commitRename = async () => {
    if (!renaming) return;
    const entry = proxies.find((p) => p.id === renaming.id);
    if (!entry) { setRenaming(null); return; }
    const newName = renaming.draft.trim();
    if (newName === entry.name) { setRenaming(null); return; }
    try {
      await invoke("proxy_save", { entry: { ...entry, name: newName } });
      setRenaming(null);
      reload();
    } catch (e) { toast.err(String(e)); }
  };

  const reload = async () => {
    try {
      setProxies(await invoke<ProxyEntry[]>("proxy_list"));
      // Profile list powers the per-proxy bound-count column.
      setProfiles(await invoke<ProfileMeta[]>("profile_list"));
    } catch (e) { toast.err(String(e)); }
  };
  useEffect(() => { reload(); }, []);

  // proxy_id → bound-profile count (O(n) tally; n is small).
  const profileCountByProxy = useMemo(() => {
    const out: Record<string, number> = {};
    for (const p of profiles) {
      if (p.proxy_id) out[p.proxy_id] = (out[p.proxy_id] ?? 0) + 1;
    }
    return out;
  }, [profiles]);

  // Fetch latest snapshot per proxy so rows survive a launcher restart.
  useEffect(() => {
    if (proxies.length === 0) return;
    let cancelled = false;
    (async () => {
      const entries = await Promise.all(
        proxies.map(async (p) => {
          try {
            const snap = await invoke<ProxyTestSnapshot | null>("proxy_last_test", { id: p.id });
            return [p.id, snap] as const;
          } catch {
            return [p.id, null] as const;
          }
        }),
      );
      if (cancelled) return;
      const next: Record<string, ProxyTestSnapshot> = {};
      for (const [id, snap] of entries) if (snap) next[id] = snap;
      setSnapshots(next);
    })();
    return () => { cancelled = true; };
  }, [proxies]);

  const fullTest = async (p: ProxyEntry, refreshAfter = true): Promise<ProxyTestSnapshot | null> => {
    setBusy((s) => ({ ...s, [p.id]: true }));
    try {
      const snap = await invoke<ProxyTestSnapshot>("proxy_full_test", { entry: p });
      setSnapshots((s) => ({ ...s, [p.id]: snap }));
      // Refresh: backend may have just populated the country tag.
      if (refreshAfter) reload();
      return snap;
    } catch (e) {
      toast.err(`${p.name || p.host}: ${e}`);
      return null;
    } finally {
      setBusy((s) => ({ ...s, [p.id]: false }));
    }
  };

  const testAllVisible = async () => {
    const targets = filteredProxies;
    if (targets.length === 0 || testingAll) return;
    setTestingAll(true);
    toast.info(`Testing ${targets.length} prox${targets.length === 1 ? "y" : "ies"}...`);
    const CONCURRENCY = 5;
    let i = 0;
    let tested = 0;
    let alive = 0;
    await Promise.all(
      Array.from({ length: Math.min(CONCURRENCY, targets.length) }, async () => {
        while (i < targets.length) {
          const p = targets[i++];
          if (!p) break;
          const snap = await fullTest(p, false);
          tested += 1;
          if (snap?.tcp_ms != null) alive += 1;
        }
      }),
    );
    setTestingAll(false);
    reload();
    toast.ok(`Test all done: ${alive}/${tested} active`);
  };

  const remove = async (id: string) => {
    if ((await confirmModal({ title: "Delete proxy", message: "Delete this proxy?", danger: true })) !== true) return;
    try { await invoke("proxy_delete", { id }); reload(); toast.ok("Proxy deleted"); }
    catch (e) { toast.err(String(e)); }
  };

  // Capped-parallel bulk TCP/UDP/geo to avoid socket fan-out.
  const bulkTest = async () => {
    const ids = [...proxySel];
    if (ids.length === 0) return;
    toast.info(`Testing ${ids.length} prox${ids.length === 1 ? "y" : "ies"}…`);
    const targets = proxies.filter((p) => proxySel.has(p.id));
    const CONCURRENCY = 5;
    let i = 0;
    await Promise.all(
      Array.from({ length: Math.min(CONCURRENCY, targets.length) }, async () => {
        while (i < targets.length) {
          const p = targets[i++];
          if (!p) break;
          await fullTest(p, false);
        }
      }),
    );
    reload();
    toast.ok("Bulk test done");
  };

  const bulkDelete = async () => {
    const ids = [...proxySel];
    if (ids.length === 0) return;
    if ((await confirmModal({ title: "Delete proxies", message: `Delete ${ids.length} prox${ids.length === 1 ? "y" : "ies"}?`, danger: true })) !== true) return;
    for (const id of ids) {
      try { await invoke("proxy_delete", { id }); } catch (e) { toast.err(String(e)); }
    }
    setProxySel(new Set());
    reload();
    toast.ok(`Deleted ${ids.length}`);
  };

  const deleteFailedVisible = async () => {
    const targets = failedVisibleProxies;
    if (targets.length === 0) return;
    if ((await confirmModal({
      title: "Delete failed proxies",
      message: `Delete ${targets.length} failed prox${targets.length === 1 ? "y" : "ies"} in the current filtered list?`,
      danger: true,
    })) !== true) return;
    let deleted = 0;
    for (const p of targets) {
      try { await invoke("proxy_delete", { id: p.id }); deleted += 1; }
      catch (e) { toast.err(String(e)); }
    }
    setProxySel((prev) => {
      const next = new Set(prev);
      for (const p of targets) next.delete(p.id);
      return next;
    });
    setSnapshots((prev) => {
      const next = { ...prev };
      for (const p of targets) delete next[p.id];
      return next;
    });
    reload();
    toast.ok(`Deleted ${deleted} failed prox${deleted === 1 ? "y" : "ies"}`);
  };

  // Export in bulk-import format so round-trip preserves country tag.
  const bulkExport = () => {
    const targets = proxies.filter((p) => proxySel.has(p.id));
    if (targets.length === 0) return;
    const lines = targets.map((p) => {
      if (p.kind === "vless") return p.link ?? "";
      const auth = p.username || p.password ? `${p.username}:${p.password}@` : "";
      const base = `${p.kind}://${auth}${p.host}:${p.port}`;
      const tag = p.country ? `  # country=${p.country}` : "";
      return base + tag;
    });
    const text = lines.join("\n");
    clip.write(text).then(
      () => toast.ok(`Copied ${targets.length} to clipboard`),
      (e) => toast.err("Copy failed: " + String(e)),
    );
  };

  // Import from clipboard (one per line, bulkExport format).
  const bulkImportClipboard = async () => {
    try {
      const text = await clip.read();
      if (!text.trim()) { toast.err("Clipboard is empty"); return; }
      const n = await invoke<number>("proxy_bulk_import", { text, kind: "socks5" });
      reload();
      toast.ok(`Imported ${n} prox${n === 1 ? "y" : "ies"}`);
    } catch (e) { toast.err("Import failed: " + String(e)); }
  };

  // Pull the signed-in account's Veilo connections into the list.
  const syncVeilo = async () => {
    try {
      const r = await invoke<VeiloSync>("account_veilo_proxies");
      reload();
      if (r.total === 0) {
        if ((await confirmModal({
          title: "No Veilo connection yet",
          message: "This account has no Veilo proxy plan. Buy a data package on veilonow.io and come back here.",
          buttons: [{ label: "Later", value: false }, { label: "Open veilonow.io", value: true, primary: true }],
        })) === true) openUrl(r.buy_url).catch(() => {});
        return;
      }
      toast.ok(r.added || r.updated
        ? `Veilo: ${r.added} added, ${r.updated} updated`
        : "Veilo connections are up to date");
      if (!r.active) toast.info("Your Veilo plan has ended or run out of data — renew on veilonow.io");
    } catch (e) { toast.err(String(e)); }
  };

  return (
    <section className="page">
      <Topbar crumbs={["Workspace", "Proxies"]} search={search} onSearch={setSearch} />
      <div className="page-title">
        <h1>Proxies</h1>
        <div className="page-actions">
          {proxySel.size > 0 && (
            <div className="bulk-bar">
              <span>{proxySel.size} selected</span>
              <button className="btn-ghost btn-sm" onClick={bulkTest}><Icon.Refresh /> Test</button>
              <button className="btn-ghost btn-sm" onClick={bulkExport}><Icon.Upload /> Export</button>
              <button className="btn-ghost btn-sm" onClick={bulkDelete}><Icon.Trash /> Delete</button>
              <button className="btn-ghost btn-sm" onClick={() => setProxySel(new Set())}>Clear</button>
            </div>
          )}
          <button className="btn-ghost" onClick={testAllVisible} disabled={testingAll || filteredProxies.length === 0} title="Test all proxies in the current filtered list">
            <Icon.Refresh /> {testingAll ? "Testing..." : "Test all"}
          </button>
          <button className="btn-ghost danger" onClick={deleteFailedVisible} disabled={testingAll || failedVisibleProxies.length === 0} title="Delete proxies with failed TCP test in the current filtered list">
            <Icon.Trash /> Delete failed{failedVisibleProxies.length > 0 ? ` (${failedVisibleProxies.length})` : ""}
          </button>
          <button className="btn-ghost" onClick={syncVeilo} title="Add the Veilo connections from your account">Veilo proxies</button>
          <button className="btn-ghost" onClick={bulkImportClipboard} title="Import proxies (or vless:// links) from the clipboard"><Icon.Download /> Import</button>
          <button className="btn-primary" onClick={() => setBulkOpen(true)}>+ New proxy</button>
        </div>
      </div>
      {veilo.length > 0 && (
        <div className="veilo-provider">
          <span className="vp-ico" aria-hidden="true">
            <svg viewBox="0 0 100 100" fill="none" stroke="#fff" strokeLinejoin="round"><path d="M50 16 80 46 50 86 20 46Z" strokeWidth="7"/><path d="M20 46H80" strokeWidth="4" strokeOpacity=".5"/></svg>
          </span>
          <div className="vp-body">
            <div className="vp-head">
              <h3>Veilo Proxies</h3>
              <span className="vp-pill">Active · {veiloGroups.length} location{veiloGroups.length === 1 ? "" : "s"}</span>
            </div>
            <p className="muted small">Private VLESS Reality from your account. Pick the location and route on each profile — nothing to copy.</p>
            <div className="vp-flags">
              {veiloGroups.slice(0, 10).map((g) => (
                <span key={g.cc} className="vp-flag"><CountryFlag cc={g.cc} height={12} /> {countryName(g.cc)}{g.entries.length > 1 ? ` · ${g.entries.length} routes` : ""}</span>
              ))}
              {veiloGroups.length > 10 && <span className="vp-flag">+{veiloGroups.length - 10} more</span>}
            </div>
          </div>
          <button className="btn-ghost btn-sm" onClick={syncVeilo} title="Refresh locations from your account">Refresh</button>
        </div>
      )}
      <div className="my-proxies-label">My proxies</div>
      <div className="rows">
        <div className="rows-head p-cols">
          <div>
            <input
              type="checkbox"
              title="Select all on this page"
              // Page-only header toggle (matches profile table behaviour).
              checked={pagedProxies.length > 0 && pagedProxies.every((p) => proxySel.has(p.id))}
              ref={(el) => {
                if (!el) return;
                const any = pagedProxies.some((p) => proxySel.has(p.id));
                const all = pagedProxies.length > 0 && pagedProxies.every((p) => proxySel.has(p.id));
                el.indeterminate = any && !all;
              }}
              onChange={(e) => {
                setProxySel((prev) => {
                  const next = new Set(prev);
                  if (e.target.checked) {
                    for (const p of pagedProxies) next.add(p.id);
                  } else {
                    for (const p of pagedProxies) next.delete(p.id);
                  }
                  return next;
                });
              }}
            />
          </div>
          <div>Name</div><div>Type</div><div>Host:Port</div><div>Latency</div><div>Country</div><div>Profiles</div><div>Test result</div><div></div>
        </div>
        {pagedProxies.map((p) => {
          const r = snapshots[p.id];
          const isBusy = !!busy[p.id];
          const cc = r?.country_code || p.country || "";
          const isSel = proxySel.has(p.id);
          return (
            <div
              key={p.id}
              className="row-wrap"
              onContextMenu={(e) =>
                ctx.open(e, [
                  { label: "Test (TCP/UDP/geo)", onClick: () => fullTest(p) },
                  { label: "View details", onClick: () => setInfoFor({ proxy: p, anchor: { x: e.clientX, y: e.clientY } }) },
                  { label: "Edit", onClick: () => setEditing(p) },
                  { sep: true, label: "", onClick: () => {} },
                  { label: "Delete", onClick: () => remove(p.id), danger: true },
                ])
              }
            >
              <div className="row p-cols">
                <div>
                  <input
                    type="checkbox"
                    checked={isSel}
                    onChange={() => {
                      setProxySel((s) => {
                        const n = new Set(s);
                        if (n.has(p.id)) n.delete(p.id); else n.add(p.id);
                        return n;
                      });
                    }}
                  />
                </div>
                <div className="cell-name">
                  {renaming?.id === p.id ? (
                    <input
                      autoFocus
                      className="inline-rename"
                      value={renaming.draft}
                      onChange={(e) => setRenaming({ id: p.id, draft: e.target.value })}
                      onBlur={commitRename}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") commitRename();
                        else if (e.key === "Escape") setRenaming(null);
                      }}
                    />
                  ) : (
                    <span
                      className="cell-click"
                      onClick={() => setRenaming({ id: p.id, draft: p.name })}
                      title="Click to rename"
                    >
                      {p.name || "—"}
                    </span>
                  )}
                </div>
                <div><span className={`badge badge-${p.kind}`}>{p.kind}</span></div>
                <div className="cell-hostport">
                  <span className="mono small cell-click" onClick={() => setEditing(p)} title="Edit proxy">
                    {p.host}:{p.port}
                  </span>
                </div>
                <div className="mono small">
                  {r?.tcp_ms != null ? r.tcp_ms + " ms" : <span className="muted">—</span>}
                </div>
                <div>
                  {cc ? (
                    <span className="proxy-country">
                      <CountryFlag cc={cc} />
                      <span className="flag">{cc}</span>
                      {r?.city && <span className="muted small">{r.city}</span>}
                    </span>
                  ) : <span className="muted small">—</span>}
                </div>
                <div>
                  <span className="profile-count" title={`${profileCountByProxy[p.id] ?? 0} profile(s) bound to this proxy`}>
                    {profileCountByProxy[p.id] ?? 0}
                  </span>
                </div>
                <div className="proxy-test-cell">
                  {!r && !isBusy && <span className="muted small">not tested</span>}
                  {isBusy && <span className="muted small">testing…</span>}
                  {r && !isBusy && (
                    <div className="proxy-test">
                      <span
                        className={`status-pill ${r.tcp_ms != null ? "status-active" : "status-failed"}`}
                        title={r.tcp_ms != null ? `TCP ${r.tcp_ms} ms` : "TCP failed"}
                      >
                        {r.tcp_ms != null ? "Active" : "Failed"}
                      </span>
                      {/* UDP pill: clickable to docs explaining what the
                          presence/absence of UDP means for QUIC + WebRTC.
                          Shown for any proxy type — HTTP proxies never
                          have UDP, but the badge still tells the user why
                          QUIC will be force-disabled at launch. */}
                      {r.udp_ms != null && p.kind === "socks5" && (
                        <button
                          type="button"
                          className="status-pill status-udp status-link"
                          title={`UDP relay works (${r.udp_ms} ms) — QUIC enabled at launch. Click for docs.`}
                          onClick={() => { openUrl(UDP_DOCS_URL).catch(() => {}); }}
                        >
                          UDP
                        </button>
                      )}
                      {r.udp_ms == null && (
                        <button
                          type="button"
                          className="status-pill status-no-udp status-link"
                          title="No UDP support — QUIC/HTTP-3 disabled at launch. Click for docs."
                          onClick={() => { openUrl(UDP_DOCS_URL).catch(() => {}); }}
                        >
                          UDP
                        </button>
                      )}
                      {r.tcp_ms != null && r.ip && (
                        <span className="test-ip mono small" title={r.isp}>{r.ip}</span>
                      )}
                    </div>
                  )}
                </div>
                <div className="row-actions">
                  <button
                    className="icon-btn"
                    onClick={(e) => setInfoFor({ proxy: p, anchor: { x: e.clientX, y: e.clientY } })}
                    title="Details + history"
                  ><Icon.Info /></button>
                  <button className="icon-btn" onClick={() => fullTest(p)} disabled={isBusy} title="Test TCP + UDP + geo"><Icon.Refresh /></button>
                  <button className="icon-btn" onClick={() => setEditing(p)} title="Edit"><Icon.Edit /></button>
                  <button className="icon-btn danger" onClick={() => remove(p.id)} title="Delete"><Icon.Trash /></button>
                </div>
              </div>
            </div>
          );
        })}
        {external.length === 0 && (
          <div className="empty-rich">
            <div className="empty-shard"><IconWire /></div>
            <h3>No proxies of your own yet</h3>
            <p>{veilo.length > 0 ? "You have Veilo Proxies above — pick a location on each profile. Add your own SOCKS5/HTTP(S) endpoints here too." : "Add a SOCKS5/HTTP(S) endpoint so profiles can route through it."}</p>
            <div className="empty-cta">
              <button className="btn-primary" onClick={() => setBulkOpen(true)}>+ New proxy</button>
            </div>
          </div>
        )}
      </div>
      {proxyPageCount > 1 && (
        <div className="pager">
          <button className="btn-ghost btn-sm" disabled={proxyPage <= 1}
            onClick={() => setProxyPage((p) => Math.max(1, p - 1))}>‹ Prev</button>
          <span className="pager-info">Page {proxyPage} of {proxyPageCount} · {external.length} proxies</span>
          <button className="btn-ghost btn-sm" disabled={proxyPage >= proxyPageCount}
            onClick={() => setProxyPage((p) => Math.min(proxyPageCount, p + 1))}>Next ›</button>
        </div>
      )}
      {editing && <ProxyEditor initial={editing} onClose={() => { setEditing(null); reload(); }} />}
      {bulkOpen && <ProxyBulkImporter onClose={() => { setBulkOpen(false); reload(); }} />}
      {infoFor && (
        <ProxyInfoPopover
          proxy={infoFor.proxy}
          anchor={infoFor.anchor}
          latest={snapshots[infoFor.proxy.id]}
          onClose={() => setInfoFor(null)}
        />
      )}
      {ctx.node}
    </section>
  );
}

/// Proxy detail popover: latest IP/geo + UDP + IP-change history.
function ProxyInfoPopover({
  proxy, anchor, latest, onClose,
}: {
  proxy: ProxyEntry;
  anchor: { x: number; y: number };
  latest?: ProxyTestSnapshot;
  onClose: () => void;
}) {
  const [history, setHistory] = useState<ProxyTestSnapshot[]>([]);
  useEffect(() => {
    invoke<ProxyTestSnapshot[]>("proxy_history", { id: proxy.id })
      .then((h) => setHistory([...h].reverse()))
      .catch((e) => toast.err(String(e)));
  }, [proxy.id]);
  useEffect(() => {
    const onDoc = (e: MouseEvent) => {
      const t = e.target as HTMLElement;
      if (!t.closest(".proxy-popover")) onClose();
    };
    window.addEventListener("mousedown", onDoc);
    return () => window.removeEventListener("mousedown", onDoc);
  }, [onClose]);

  // Clamp inside viewport to avoid clipping at the right edge.
  const left = Math.min(anchor.x, window.innerWidth - 360);
  const top = Math.min(anchor.y + 8, window.innerHeight - 320);

  return (
    <div className="proxy-popover" style={{ left, top }} onClick={(e) => e.stopPropagation()}>
      <div className="popover-section">
        {latest?.ip ? (
          <>
            <div className="pop-row">
              <span className="pop-ico"><Icon.Globe /></span>
              <span className="mono">{latest.ip}</span>
            </div>
            <div className="pop-row">
              <span className="pop-ico">{latest.country_code ? <CountryFlag cc={latest.country_code} height={14} /> : <Icon.Globe />}</span>
              <span>{[latest.region, latest.city].filter(Boolean).join(", ") || latest.country || "—"}</span>
            </div>
            {latest.timezone && (
              <div className="pop-row">
                <span className="pop-ico"><Icon.Clock /></span>
                <span>{latest.timezone}</span>
              </div>
            )}
            {latest.isp && (
              <div className="pop-row">
                <span className="pop-ico"><Icon.Building /></span>
                <span className="muted small">{latest.isp}</span>
              </div>
            )}
            <div className="pop-row pop-row-split">
              <span className={`pop-pill ${latest.tcp_ms != null ? "ok" : "err"}`}>
                TCP {latest.tcp_ms != null ? `${latest.tcp_ms} ms` : "✗"}
              </span>
              {proxy.kind === "socks5" && (
                <span
                  className={`pop-pill ${latest.udp_ms != null ? "ok" : "err"}`}
                  title={latest.udp_error ?? undefined}
                >
                  UDP {latest.udp_ms != null ? `${latest.udp_ms} ms` : "✗"}
                </span>
              )}
            </div>
          </>
        ) : (
          <div className="muted small">Not tested yet — click ↻ on the row.</div>
        )}
      </div>
      <div className="popover-divider">IP HISTORY</div>
      <div className="popover-history">
        {history.length === 0 && <div className="muted small" style={{ padding: "10px 0" }}>No history yet</div>}
        {history.map((s, i) => (
          <div key={`${s.ip}-${s.first_seen}-${i}`} className="history-item">
            <div className="hi-head">
              <span className="mono">{s.ip || "—"}</span>
              {s.country_code && (
                <>
                  <CountryFlag cc={s.country_code} />
                  <span className="flag">{s.country_code}</span>
                </>
              )}
              {s.city && <span className="muted small">{s.city}</span>}
            </div>
            <div className="hi-meta muted small">
              {fmtTs(s.first_seen)}
              {s.first_seen !== s.last_seen && <> → {fmtTs(s.last_seen)}</>}
              {s.udp_ms != null && <> · UDP ✓</>}
              {s.udp_error && <> · UDP ✗</>}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

/// Flat rectangular country flag (flag-icons sprite); empty input renders nothing.
function CountryFlag({ cc, height = 17 }: { cc: string; height?: number }) {
  if (!cc || cc.length !== 2 || !/^[a-zA-Z]{2}$/.test(cc)) return null;
  const code = cc.toLowerCase();
  // `fi fi-XX`; omit `fis` to keep 4:3 rectangle.
  return (
    <span
      className={`fi fi-${code} flag-sq`}
      style={{ height, width: Math.round(height * 4 / 3) }}
      aria-hidden
    />
  );
}

/// "@1700000000" → "May 26, 14:30" (UTC for cross-timezone consistency).
function fmtTs(stamp: string): string {
  if (!stamp.startsWith("@")) return stamp;
  const n = parseInt(stamp.slice(1), 10);
  if (!Number.isFinite(n)) return stamp;
  const d = new Date(n * 1000);
  return d.toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

/// Format ms uptime as "1h 23m" / "12m 30s" / "45s".
function fmtUptime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${sec.toString().padStart(2, "0")}s`;
  return `${sec}s`;
}

type BulkRowState = {
  entry: ProxyEntry;
  selected: boolean;
  status: "idle" | "testing" | "ok" | "fail";
  tcp_ms?: number | null;
  udp_ms?: number | null;
  country?: string;
  error?: string;
};

/// Two-step bulk import: paste → parse → (optional Test-all + dedup) → Save selected.
function ProxyBulkImporter({ onClose }: { onClose: () => void }) {
  const [text, setText] = useState("");
  const [kind, setKind] = useState<ProxyEntry["kind"]>("socks5");
  const [rows, setRows] = useState<BulkRowState[]>([]);
  const [busy, setBusy] = useState(false);

  const parse = async () => {
    if (!text.trim()) { toast.err("Nothing to parse"); return; }
    try {
      const parsed = await invoke<ProxyEntry[]>("proxy_bulk_parse", { text, kind });
      if (parsed.length === 0) { toast.err("No valid proxy lines found"); return; }
      setRows(parsed.map((e) => ({ entry: e, selected: true, status: "idle" })));
    } catch (e) { toast.err(String(e)); }
  };

  const testOne = async (idx: number) => {
    setRows((rs) => rs.map((r, i) => i === idx ? { ...r, status: "testing" } : r));
    const entry = rows[idx]?.entry;
    if (!entry) return;
    try {
      const snap = await invoke<ProxyTestSnapshot>("proxy_full_test", { entry });
      setRows((rs) => rs.map((r, i) =>
        i === idx
          ? {
              ...r,
              status: snap.tcp_ms != null ? "ok" : "fail",
              tcp_ms: snap.tcp_ms,
              udp_ms: snap.udp_ms,
              country: snap.country_code || r.country,
              entry: { ...r.entry, country: snap.country_code || r.entry.country },
            }
          : r,
      ));
    } catch (e) {
      setRows((rs) => rs.map((r, i) => i === idx ? { ...r, status: "fail", error: String(e) } : r));
    }
  };

  const testAll = async () => {
    setBusy(true);
    const CONCURRENCY = 5;
    const queue = rows.map((_, i) => i);
    let cursor = 0;
    await Promise.all(
      Array.from({ length: Math.min(CONCURRENCY, queue.length) }, async () => {
        while (cursor < queue.length) {
          const i = queue[cursor++];
          if (i == null) break;
          await testOne(i);
        }
      }),
    );
    setBusy(false);
  };

  const saveSelected = async () => {
    const entries = rows.filter((r) => r.selected).map((r) => r.entry);
    if (entries.length === 0) { toast.err("Nothing selected"); return; }
    try {
      const n = await invoke<number>("proxy_bulk_save", { entries });
      toast.ok(`Imported ${n} prox${n === 1 ? "y" : "ies"}`);
      onClose();
    } catch (e) { toast.err(String(e)); }
  };

  const allSel = rows.length > 0 && rows.every((r) => r.selected);
  const selCount = rows.filter((r) => r.selected).length;

  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog dialog-wide" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> Bulk import proxies</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          {rows.length === 0 ? (
            <>
              <label>
                <span className="lbl">Default type (used when a line has no scheme)</span>
                <select value={kind} onChange={(e) => setKind(e.target.value as ProxyEntry["kind"])}>
                  <option value="socks5">SOCKS5</option>
                  <option value="http">HTTP</option>
                  <option value="https">HTTPS</option>
                </select>
              </label>
              <label>
                <span className="lbl">Paste one proxy per line</span>
                <textarea
                  rows={12}
                  className="mono"
                  value={text}
                  onChange={(e) => setText(e.target.value)}
                  placeholder={`socks5://user:pass@host:1080
user:pass@host:1080
host:1080:user:pass     # country=PL
host:8080               # no auth
# lines starting with # are ignored`}
                />
              </label>
              <p className="muted small">
                Duplicates (same host:port:user) are skipped on save.
              </p>
            </>
          ) : (
            <>
              <div className="bulk-preview-head">
                <label className="bulk-preview-checkall">
                  <input
                    type="checkbox"
                    checked={allSel}
                    onChange={(e) =>
                      setRows((rs) => rs.map((r) => ({ ...r, selected: e.target.checked })))
                    }
                  />
                  <span>{selCount} of {rows.length} selected</span>
                </label>
                <div style={{ marginLeft: "auto", display: "flex", gap: 6 }}>
                  <button className="btn-ghost btn-sm" onClick={() => setRows([])}>← Back</button>
                  <button className="btn-ghost btn-sm" onClick={testAll} disabled={busy}>
                    {busy ? "Testing…" : <><Icon.Refresh /> Test all</>}
                  </button>
                  <button
                    className="btn-ghost btn-sm"
                    onClick={() =>
                      setRows((rs) =>
                        rs.map((r) => ({ ...r, selected: r.status === "ok" }))
                      )
                    }
                    title="Tick only proxies whose latest test succeeded"
                  >
                    ✓ Keep working only
                  </button>
                </div>
              </div>
              <div className="bulk-preview-list">
                {rows.map((r, i) => (
                  <div key={`${r.entry.host}:${r.entry.port}:${i}`} className={`bulk-row bulk-row-${r.status}`}>
                    <input
                      type="checkbox"
                      checked={r.selected}
                      onChange={() =>
                        setRows((rs) => rs.map((x, j) => j === i ? { ...x, selected: !x.selected } : x))
                      }
                    />
                    <span className={`badge badge-${r.entry.kind}`}>{r.entry.kind}</span>
                    <span className="mono small bulk-host" title={`${r.entry.host}:${r.entry.port}${r.entry.username ? " @" + r.entry.username : ""}`}>
                      {r.entry.host}:{r.entry.port}
                      {r.entry.username && <span className="muted"> · {r.entry.username}</span>}
                    </span>
                    <div className="bulk-status">
                      {r.status === "idle" && <span className="muted small">not tested</span>}
                      {r.status === "testing" && <span className="muted small">testing…</span>}
                      {r.status === "ok" && (
                        <>
                          <span className="status-pill status-active" title={`TCP ${r.tcp_ms} ms`}>Active</span>
                          {r.entry.kind === "socks5" && r.udp_ms != null && (
                            <span className="status-pill status-udp" title={`UDP relay works (${r.udp_ms} ms)`}>UDP</span>
                          )}
                          {r.country && (
                            <>
                              <CountryFlag cc={r.country} />
                              <span className="flag">{r.country}</span>
                            </>
                          )}
                        </>
                      )}
                      {r.status === "fail" && (
                        <span className="status-pill status-failed" title={r.error}>Failed</span>
                      )}
                    </div>
                    <button className="btn-sm btn-ghost icon-only" onClick={() => testOne(i)} disabled={r.status === "testing"} title="Test this row"><Icon.Refresh /></button>
                  </div>
                ))}
              </div>
            </>
          )}
        </div>
        <footer className="dialog-foot">
          <button className="btn-ghost" onClick={onClose}>Cancel</button>
          {rows.length === 0 ? (
            <button className="btn-primary" onClick={parse}><ShardMini /> Parse →</button>
          ) : (
            <button className="btn-primary" onClick={saveSelected}>
              <ShardMini /> Import {selCount}
            </button>
          )}
        </footer>
      </div>
    </div>
  );
}

/** Host and port from a vless:// link, for the list columns; Xray reads the link itself. */
function vlessAddress(link: string): { host: string; port: number } {
  try {
    const u = new URL(link.trim());
    return { host: u.hostname.replace(/^\[|\]$/g, ""), port: Number(u.port) || 443 };
  } catch {
    return { host: "", port: 443 };
  }
}

function ProxyEditor({ initial, onClose }: { initial: ProxyEntry; onClose: () => void }) {
  const [p, setP] = useState<ProxyEntry>(initial);
  const save = async () => {
    try {
      await invoke("proxy_save", { entry: p });
      toast.ok(initial.id ? "Proxy saved" : "Proxy added");
      onClose();
    } catch (e) { toast.err(String(e)); }
  };
  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> {initial.id ? "Edit proxy" : "New proxy"}</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          <Field label="Name" value={p.name} onChange={(v: string) => setP({ ...p, name: v })} />
          <div className="form-row">
            <label>
              <span className="lbl">Type</span>
              <select value={p.kind} onChange={(e) => setP({ ...p, kind: e.target.value as ProxyEntry["kind"] })}>
                <option value="socks5">SOCKS5</option><option value="http">HTTP</option><option value="https">HTTPS</option>
                <option value="vless">VLESS link</option>
              </select>
            </label>
            <Field label="Country" value={p.country} onChange={(v: string) => setP({ ...p, country: v })} />
          </div>
          {p.kind === "vless" ? (
            <Field label="vless:// link" value={p.link ?? ""} mono onChange={(v: string) => setP({ ...p, ...vlessAddress(v), link: v })} />
          ) : (<>
          <div className="form-row">
            <Field label="Host" value={p.host} onChange={(v: string) => setP({ ...p, host: v })} />
            <NumField label="Port" value={p.port} onChange={(v) => setP({ ...p, port: v as any })} />
          </div>
          <div className="form-row">
            <Field label="Username" value={p.username} onChange={(v: string) => setP({ ...p, username: v })} />
            <Field label="Password" value={p.password} onChange={(v: string) => setP({ ...p, password: v })} type="password" />
          </div>
          </>)}
        </div>
        <footer className="dialog-foot">
          <button className="btn-ghost" onClick={onClose}>Cancel</button>
          <button className="btn-primary" onClick={save}><ShardMini /> Save</button>
        </footer>
      </div>
    </div>
  );
}

function FingerprintsView({ premium = false }: { premium?: boolean }) {
  const [items, setItems] = useState<FingerprintEntry[]>([]);
  const [importerOpen, setImporterOpen] = useState(false);
  const [saleDates, setSaleDates] = useState<Record<string, string>>({});

  const reload = () =>
    invoke<FingerprintEntry[]>("fingerprint_list").then(setItems).catch((e) => toast.err(String(e)));
  useEffect(() => { reload(); }, []);
  // Pull the day's fresh free presets into the library + premium sale dates; quiet when signed out.
  useEffect(() => {
    invoke<{ free_added: number; free_total: number; premium_dates: Record<string, string> }>("account_fp_catalog")
      .then((r) => { setSaleDates(r.premium_dates || {}); if (r.free_added > 0) reload(); })
      .catch(() => {});
  }, []);

  const use = async (id: string) => {
    try {
      const meta = await invoke<ProfileMeta>("profile_create_from_template", { templateId: id });
      toast.ok(`Created "${meta.name}" — open Browsers to edit`);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const remove = async (id: string) => {
    if ((await confirmModal({ title: "Remove fingerprint", message: "Remove this fingerprint from the library?", danger: true })) !== true) return;
    try {
      await invoke("fingerprint_delete", { id });
      toast.ok("Removed");
      reload();
    } catch (e) { toast.err(String(e)); }
  };

  const importJsonFile = async () => {
    const path = await open({
      multiple: false,
      directory: false,
      title: "Pick a FingerprintConfig JSON",
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    if (typeof path !== "string") return;
    try {
      const txt = await readTextFile(path);
      const e = await invoke<FingerprintEntry>("fingerprint_import", { jsonText: txt, idHint: null });
      toast.ok(`Imported "${e.label}"`);
      reload();
    } catch (e) { toast.err(String(e)); }
  };

  const [shopOv, setShopOv] = useState<Overview | null>(null);
  const openShop = () => invoke<Overview>("account_overview").then(setShopOv).catch((e) => toast.err(String(e)));

  const getPremium = async () => {
    try {
      const r = await invoke<{ added: number; owned: number; available: number; shop_url: string }>("account_premium_fingerprints");
      reload();
      if (r.owned === 0) {
        if ((await confirmModal({
          title: "No premium fingerprints yet",
          message: `There are ${r.available} premium devices to buy, paid from your wallet.`,
          buttons: [{ label: "Later", value: false }, { label: "Buy premium", value: true, primary: true }],
        })) === true) openShop();
        return;
      }
      toast.ok(r.added ? `Added ${r.added} premium fingerprint${r.added === 1 ? "" : "s"}` : `All ${r.owned} premium fingerprints are here`);
    } catch (e) { toast.err(String(e)); }
  };

  return (
    <section className="page">
      <Topbar crumbs={["Library", premium ? "Premium Fingerprints" : "Veilo Fingerprints"]} search="" onSearch={() => {}} />
      <div className="page-title">
        <h1>{premium ? <>Premium Fingerprints <span className="h1-star">★</span></> : "Veilo Fingerprints"}</h1>
        <div className="page-actions">
          {!premium && (
            <>
              <button
                className="btn-ghost"
                onClick={async () => {
                  try {
                    const path = await invoke<string>("fingerprint_dir");
                    // Reveal folder via tauri-plugin-opener.
                    await openPath(path);
                  } catch (e) { toast.err(String(e)); }
                }}
                title="Reveal the on-disk library folder; drop JSONs here to add them"
              >
                <Icon.Folder /> Library folder
              </button>
              <button className="btn-ghost" onClick={importJsonFile}><Icon.Folder /> Import from file</button>
            </>
          )}
          <button className="btn-ghost" onClick={openShop}>Buy premium</button>
          <button className="btn-primary" onClick={getPremium}>Get my premium fingerprints</button>
        </div>
      </div>
      <p className="muted small" style={{ marginBottom: 14 }}>
        {premium ? (
          <>Premium fingerprints copy a <strong>specific real computer</strong> — its exact graphics card, CPU
          and Windows version — so profiles look like genuine, named machines. Buy them from your wallet, then
          pick one in the profile editor's <strong>Device preset</strong>.</>
        ) : (
          <>Free device presets plus any premium fingerprints you bought on veilonow.io. Pick one in the
          profile editor's <strong>Device preset</strong>. Premium ones copy a real computer, with its own
          graphics card, CPU and Windows version.</>
        )}
      </p>
      {!premium && items.length === 0 ? (
        <div className="empty">Library is empty — click "Import from file" or "Paste JSON".</div>
      ) : (
        <LibraryGroups items={items} saleDates={saleDates} onUse={use} onRemove={remove} onBuy={openShop} premiumOnly={premium} />
      )}
      {shopOv && (
        <PremiumShop overview={shopOv} onClose={() => setShopOv(null)} onBought={reload} />
      )}
      {importerOpen && (
        <FingerprintImporter onClose={() => { setImporterOpen(false); reload(); }} />
      )}
    </section>
  );
}

/// Library entries grouped by OS (macOS → Windows → Linux → other).
function LibraryGroups({
  items, onUse, onRemove, onBuy, premiumOnly = false, saleDates = {},
}: {
  items: FingerprintEntry[];
  onUse: (id: string) => void;
  onRemove: (id: string) => void;
  onBuy: () => void;
  premiumOnly?: boolean;
  saleDates?: Record<string, string>;
}) {
  const sections = useMemo(() => {
    const s = librarySections(items);
    return premiumOnly ? s.filter((g) => g.kind === "premium") : s;
  }, [items, premiumOnly]);
  const title = (k: string, kind: string) =>
    kind === "premium" ? "My premium fingerprints" : kind === "imported" ? "My imported fingerprints" : `${k} presets`;

  return (
    <div className="lib-groups">
      {sections.map(({ key, kind, items: list }) => (
        <div key={key} className={`lib-group ${kind === "premium" ? "lib-group-premium" : ""}`}>
          <div className="lib-group-head">
            <span className={`lib-group-dot ${kind === "premium" ? "lib-dot-premium" : `lib-dot-${key.toLowerCase()}`}`} />
            <h3>{title(key, kind)}</h3>
            <span className="lib-group-count">{list.length}</span>
            {kind === "premium" && <button className="btn-sm btn-ghost" style={{ marginLeft: "auto" }} onClick={onBuy}>+ Buy more</button>}
          </div>
          {kind === "premium" && (
            <p className="muted small lib-group-note">
              {list.length
                ? "Real computers you bought. They are yours on every computer you sign in to."
                : "You have none yet. Each one copies a real computer, with its own graphics card, CPU and Windows version, paid from your wallet."}
            </p>
          )}
          {list.length > 0 && (
            <div className="lib-grid">
              {list.map((t) => (
                <div key={t.id} className={`lib-card ${kind === "premium" ? "lib-card-premium" : ""}`} style={{ ['--accent' as any]: t.tag_color }}>
                  <div className="lib-card-head">
                    <span className="lib-label">{t.label}</span>
                    {kind === "premium"
                      ? <span className="lib-chrome lib-premium-badge">★ Premium</span>
                      : t.chrome && <span className="lib-chrome">{/^\d/.test(t.chrome) ? `Chrome ${t.chrome}` : t.chrome}</span>}
                  </div>
                  <div className="lib-gpu mono" title={t.gpu}>{t.gpu || "—"}</div>
                  {(t.listed_at || saleDates[t.id]) && (
                    <div className="lib-sale">On sale since {t.listed_at || saleDates[t.id]}</div>
                  )}
                  <div className="lib-card-foot">
                    <button className="btn-sm btn-ghost" onClick={() => onUse(t.id)}>Use →</button>
                    {t.builtin
                      ? <span className="lib-tag">built-in</span>
                      : kind === "premium"
                        ? <span className="lib-tag">owned</span>
                        : <button className="btn-sm btn-ghost danger" onClick={() => onRemove(t.id)} title="Remove">✕</button>}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

function FingerprintImporter({ onClose }: { onClose: () => void }) {
  const [text, setText] = useState("");
  const [name, setName] = useState("");
  const save = async () => {
    try {
      const e = await invoke<FingerprintEntry>("fingerprint_import", { jsonText: text, idHint: name || null });
      toast.ok(`Imported "${e.label}"`);
      onClose();
    } catch (e) { toast.err(String(e)); }
  };
  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog dialog-wide" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> Paste FingerprintConfig JSON</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          <Field label="Name (optional, becomes the file id)" value={name} onChange={setName} placeholder="e.g. mac-m4-pro-real" />
          <label>
            <span className="lbl">Paste the full JSON</span>
            <textarea rows={14} className="mono" value={text} onChange={(e) => setText(e.target.value)} placeholder='{ "name": "...", "navigator": { ... }, "webgl": { ... }, ... }' />
          </label>
        </div>
        <footer className="dialog-foot">
          <button className="btn-ghost" onClick={onClose}>Cancel</button>
          <button className="btn-primary" onClick={save}><ShardMini /> Import</button>
        </footer>
      </div>
    </div>
  );
}

/// Group picker/editor modal used by Browser profile management.
function GroupModal({
  mode, existing, initialName = "", onPick, onSubmit, onClose,
}: {
  mode: "create" | "move" | "rename" | "bulk";
  existing: string[];
  initialName?: string;
  onPick?: (group: string) => void;
  onSubmit?: (name: string) => void;
  onClose: () => void;
}) {
  const [name, setName] = useState(initialName);
  const ref = useRef<HTMLInputElement>(null);
  const acceptsName = mode !== "bulk";
  useEffect(() => { if (acceptsName) ref.current?.focus(); }, [acceptsName]);
  const trimmed = name.trim();
  const duplicate = existing.includes(trimmed);
  const submit = () => {
    if (trimmed && !duplicate) onSubmit?.(trimmed);
  };
  const title = mode === "create"
    ? "New group"
    : mode === "rename"
      ? "Rename group"
      : "Add to group";
  const showList = (mode === "move" || mode === "bulk") && existing.length > 0;
  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> {title}</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          {showList && (
            <>
              <span className="lbl">Existing groups</span>
              <div className="folder-pick-list">
                {existing.map((group) => (
                  <button key={group} className="folder-pick" onClick={() => onPick?.(group)}>
                    <Icon.Folder /> {group}
                  </button>
                ))}
              </div>
              {mode === "move" && <div className="folder-pick-sep"><span>or create new</span></div>}
            </>
          )}
          {mode === "bulk" && existing.length === 0 && (
            <div className="empty">No groups exist yet. Create a group first.</div>
          )}
          {acceptsName && (
            <label>
              <span className="lbl">{mode === "move" && showList ? "New group name" : "Group name"}</span>
              <input
                ref={ref}
                value={name}
                placeholder="e.g. GPT, Shops, QA…"
                onChange={(e) => setName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") submit();
                  if (e.key === "Escape") onClose();
                }}
              />
            </label>
          )}
          {duplicate && (
            <div className="muted small" style={{ color: "var(--err)" }}>
              Group “{trimmed}” already exists.
            </div>
          )}
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 10, marginTop: 4 }}>
            <button className="btn-ghost" onClick={onClose}>Cancel</button>
            {acceptsName && (
              <button className="btn-primary" disabled={!trimmed || duplicate} onClick={submit}>
                {mode === "rename" ? "Rename" : mode === "move" ? "Create & add" : "Create"}
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

function TemplatePicker({
  fingerprints,
  onPick,
  onClose,
}: {
  /** When passed in, skip the fingerprint_list IO and the visible mount
   *  flash that used to happen while the 170-entry list streamed back. */
  fingerprints?: FingerprintEntry[];
  onPick: (id: string) => void;
  onClose: () => void;
}) {
  const [lib, setLib] = useState<FingerprintEntry[]>(fingerprints ?? []);
  const [host, setHost] = useState<string>("");
  useEffect(() => {
    if (!fingerprints) {
      invoke<FingerprintEntry[]>("fingerprint_list").then(setLib).catch(() => {});
    }
    invoke<string>("host_platform").then(setHost).catch(() => {});
  }, [fingerprints]);
  // Only host-matching fingerprints (UA/fonts/WebGL renderer are host-coupled).
  const tpls = host ? lib.filter((e) => e.platform === host) : [];
  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog dialog-wide" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> Pick a {host || ""} fingerprint</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          {tpls.length === 0 ? (
            <div className="empty">
              No {host} fingerprints in the library yet. Add some on the
              Fingerprints page (or drop JSONs into the library folder).
            </div>
          ) : (
            <div className="tpl-grid">
              {tpls.map((t) => (
                <button key={t.id} className="tpl-card" onClick={() => onPick(t.id)} style={{ ['--accent' as any]: t.tag_color }}>
                  <div className="tpl-accent" />
                  <div className="tpl-head">
                    <span className="tpl-platform">{t.platform}</span>
                    <span className="tpl-chrome">Chrome {t.chrome}</span>
                  </div>
                  <div className="tpl-label">{t.label}</div>
                  <div className="tpl-gpu">{t.gpu}</div>
                </button>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/// First-run gate: fullscreen overlay until runtime is on disk.
type AccountStatus = {
  signed_in: boolean;
  valid: boolean;
  email: string | null;
  plan: string | null;
  profiles: number;
  until: number;
  buy_url: string;
  reason: string | null;
  features?: string[];
  email_verified: boolean;
  notice: string | null;
};

const SIGNUP_URL = "https://veilonow.io/signup.php";
/** Fired after a sign-out or refresh elsewhere, so the sign-in gate re-checks at once. */
const ACCOUNT_CHANGED = "veilo-account-changed";

/** Blocks the app until this computer holds a valid Veilo Browser license. */
function AccountGate({ children }: { children: ReactNode }) {
  const [st, setSt] = useState<AccountStatus | null>(null);
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [resent, setResent] = useState(false);

  useEffect(() => {
    const check = () => invoke<AccountStatus>("account_status").then(setSt).catch(() => {});
    check();
    // The backend refreshes the license in the background; pick up its result.
    const t = window.setInterval(check, 60_000);
    window.addEventListener(ACCOUNT_CHANGED, check);
    return () => { window.clearInterval(t); window.removeEventListener(ACCOUNT_CHANGED, check); };
  }, []);

  const run = async (cmd: string, args?: Record<string, unknown>) => {
    setBusy(true);
    setErr(null);
    try {
      setSt(await invoke<AccountStatus>(cmd, args));
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const resend = async () => {
    setBusy(true);
    setErr(null);
    try {
      await invoke("account_resend_verification");
      setResent(true);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!st) return null;
  if (st.valid) return <>{children}</>;

  return (
    <div className="account-gate">
      <div className="account-card">
        <ShardLogo />
        <div className="gate-brand">Veil<span>o</span></div>
        {!st.signed_in ? (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              run("account_login", { email, password });
            }}
          >
            <h2>Sign in to Veilo Browser</h2>
            <p className="muted small">
              Use your veilonow.io account. New accounts get a free trial on first sign-in.
            </p>
            <input type="email" placeholder="Email" value={email} autoFocus
              onChange={(e) => setEmail(e.target.value)} required />
            <input type="password" placeholder="Password" value={password}
              onChange={(e) => setPassword(e.target.value)} required />
            <button className="btn-primary" type="submit" disabled={busy}>
              {busy ? "Signing in…" : "Sign in"}
            </button>
            <p className="muted small">
              No account?{" "}
              <a href="#" onClick={(e) => { e.preventDefault(); openUrl(SIGNUP_URL).catch(() => {}); }}>
                Create one free
              </a>
              {" · "}
              <a href="#" onClick={(e) => { e.preventDefault(); openUrl("https://veilonow.io/forgot.php").catch(() => {}); }}>
                Forgot password
              </a>
            </p>
          </form>
        ) : !st.email_verified ? (
          <div>
            <h2>Confirm your email</h2>
            <p className="muted small">
              {st.notice ??
                `We sent a confirmation link${st.email ? " to " + st.email : ""}. Open it to activate your account, then your free trial starts here automatically.`}
            </p>
            {st.email && <p className="small">Signed in as <b>{st.email}</b></p>}
            <button className="btn-primary" disabled={busy || resent} onClick={resend}>
              {resent ? "Email sent ✓" : busy ? "Sending…" : "Resend confirmation email"}
            </button>
            <div className="account-row">
              <button className="btn-ghost btn-sm" disabled={busy} onClick={() => { setResent(false); run("account_refresh"); }}>
                {busy ? "Checking…" : "I've confirmed — check again"}
              </button>
              <button className="btn-ghost btn-sm" disabled={busy} onClick={() => run("account_logout")}>
                Sign out
              </button>
            </div>
          </div>
        ) : (
          <div>
            <h2>{st.notice ? "Free trial unavailable" : st.until && st.until * 1000 < Date.now() ? "Your subscription has ended" : "Subscription check needed"}</h2>
            <p className="muted small">{st.notice ?? st.reason}</p>
            {st.email && <p className="small">Signed in as <b>{st.email}</b>{st.plan ? ` · ${st.plan}` : ""}</p>}
            <button className="btn-primary" onClick={() => openUrl(st.buy_url).catch(() => {})}>
              Choose a plan
            </button>
            <div className="account-row">
              <button className="btn-ghost btn-sm" disabled={busy} onClick={() => run("account_refresh")}>
                {busy ? "Checking…" : "I've paid — check again"}
              </button>
              <button className="btn-ghost btn-sm" disabled={busy} onClick={() => run("account_logout")}>
                Sign out
              </button>
            </div>
          </div>
        )}
        {err && <div className="account-err">{err}</div>}
      </div>
    </div>
  );
}

type Overview = {
  browser: { email: string; active: boolean; plan: string; profiles: number; devices: number; devices_used: number; until: number };
  wallet_cents: number;
  proxy: null | { error?: string; used_bytes?: number; total_bytes?: number; expiry_ms?: number; active?: boolean; trial?: boolean };
  premium: { owned: number; catalog: PremiumItem[] };
  urls: { topup: string; proxies: string; browser: string; account: string };
};
type PremiumItem = { code: string; name: string; category: string; browser: string; gpu: string; price_cents: number; owned: boolean };

const usd = (cents: number) => `$${(cents / 100).toFixed(2)}`;
const gb = (b: number) => `${(b / 1e9).toFixed(b >= 1e10 ? 1 : 2)} GB`;
// Everyday sites a real person visits; the warm-up button fills a shuffled handful
// so each profile builds a plausible history/cookie trail before first use.
const POPULAR_SITES = [
  "https://www.wikipedia.org", "https://www.yahoo.com", "https://www.aol.com", "https://www.cnn.com",
  "https://www.bbc.com", "https://www.reddit.com", "https://www.youtube.com", "https://www.amazon.com",
  "https://www.nytimes.com", "https://www.ebay.com", "https://www.imdb.com", "https://www.weather.com",
  "https://www.microsoft.com", "https://www.apple.com", "https://www.espn.com", "https://www.forbes.com",
  "https://www.bing.com", "https://www.pinterest.com", "https://www.linkedin.com", "https://www.quora.com",
];
function randomPopularSites(n: number): string[] {
  const a = [...POPULAR_SITES];
  for (let i = a.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [a[i], a[j]] = [a[j], a[i]]; }
  return a.slice(0, n);
}

const daysLeft = (secs: number) => { const d = Math.max(1, Math.ceil(secs / 86400)); return `${d} day${d === 1 ? "" : "s"} left`; };
const day = (secs: number) => new Date(secs * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });

/** Fill bar with "used" and "left" captions; `share` is 0..1 of the allowance used. */
function UsageBar({ share, left, right, warn }: { share: number; left: string; right: string; warn?: boolean }) {
  return (
    <div className="usage">
      <div className="usage-track"><i className={warn ? "warn" : ""} style={{ width: `${Math.min(100, Math.max(0, share * 100))}%` }} /></div>
      <div className="usage-caps"><span>{left}</span><span>{right}</span></div>
    </div>
  );
}

/** Settings card: browser plan, wallet, proxy data and premium fingerprints of the signed-in account. */
/** Round avatar: the account's initials over a gradient, or a locally-set photo (per device). */
function AccountAvatar({ email }: { email?: string | null }) {
  const [photo, setPhoto] = useState<string | null>(() => { try { return localStorage.getItem("veilo-avatar"); } catch { return null; } });
  const fileRef = useRef<HTMLInputElement>(null);
  const initials = ((email ?? "").replace(/@.*/, "").replace(/[^a-zA-Z0-9]/g, "").slice(0, 2).toUpperCase()) || "V";
  return (
    <div className="acct-avatar-wrap">
      <button className="acct-avatar" type="button" onClick={() => fileRef.current?.click()} title="Set a profile photo">
        {photo ? <img src={photo} alt="" /> : <span>{initials}</span>}
        <span className="acct-avatar-edit" aria-hidden="true">✎</span>
      </button>
      <input ref={fileRef} type="file" accept="image/*" hidden
        onChange={(e) => {
          const f = e.target.files?.[0];
          if (!f) return;
          const r = new FileReader();
          r.onload = () => { const d = String(r.result); try { localStorage.setItem("veilo-avatar", d); } catch { /* quota */ } setPhoto(d); };
          r.readAsDataURL(f);
          e.target.value = "";
        }} />
      {photo && <button className="acct-avatar-clear" type="button" onClick={() => { try { localStorage.removeItem("veilo-avatar"); } catch { /* ignore */ } setPhoto(null); }}>Remove</button>}
    </div>
  );
}

function AccountCard({ onOpenFingerprints }: { onOpenFingerprints?: () => void }) {
  const [st, setSt] = useState<AccountStatus | null>(null);
  const [ov, setOv] = useState<Overview | null>(null);
  const [ovErr, setOvErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [shop, setShop] = useState(false);
  const [profiles, setProfiles] = useState<number | null>(null);
  useEffect(() => { invoke<ProfileMeta[]>("profile_list").then((l) => setProfiles(l.length)).catch(() => {}); }, []);
  const loadOverview = () =>
    invoke<Overview>("account_overview").then((o) => { setOv(o); setOvErr(null); return true; }).catch((e) => { setOvErr(String(e)); return false; });
  useEffect(() => {
    invoke<AccountStatus>("account_status").then((s) => { setSt(s); if (s.signed_in) loadOverview(); }).catch(() => {});
  }, []);
  const run = async (cmd: string) => {
    setBusy(true);
    try {
      const s = await invoke<AccountStatus>(cmd);
      setSt(s);
      window.dispatchEvent(new Event(ACCOUNT_CHANGED));
      if (cmd === "account_logout" || !s.valid) { setOv(null); if (cmd === "account_logout") toast.ok("Signed out"); return; }
      if (await loadOverview()) toast.ok("Account refreshed");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };
  if (!st) return null;
  const b = ov?.browser;
  const now = Date.now() / 1000;
  const p = ov?.proxy;
  return (
    <div className="card acct" style={{ marginBottom: 14 }}>
      <div className="acct-hero">
        <AccountAvatar email={st.email} />
        <div className="acct-hero-info">
          <div className="acct-hero-name">{(st.email ?? "Veilo user").replace(/@.*/, "")}</div>
          <div className="acct-hero-email">{st.email ?? "—"}</div>
          <div className="acct-hero-tags">
            {b?.plan
              ? (b.active ? <span className="pill-ok">{b.plan} · Active</span> : <span className="pill-off">{b.plan} · Ended</span>)
              : <span className="pill-off">No plan</span>}
            {ov && <span className="acct-hero-wallet">{usd(ov.wallet_cents)} wallet</span>}
          </div>
        </div>
      </div>
      {ovErr && <p className="small muted">Could not load your account details: {ovErr}</p>}

      <div className="acct-grid">
        <div className="acct-box">
          <div className="acct-label">Veilo Browser</div>
          {b ? (
            <>
              <div className="acct-big">{b.plan || "No plan"} {b.active ? <span className="pill-ok">Active</span> : <span className="pill-off">Ended</span>}</div>
              {profiles !== null && (
                <UsageBar share={profiles / Math.max(1, b.profiles)} warn={profiles >= b.profiles}
                  left={`${profiles} of ${b.profiles} profiles used`} right={`${Math.max(0, b.profiles - profiles)} free`} />
              )}
              <div className="small muted">
                {b.until > 0 && (b.active ? `${daysLeft(b.until - now)} · until ${day(b.until)}` : `Ended ${day(b.until)}`)}
                {` · ${b.devices_used}/${b.devices} computers`}
              </div>
              <button className="btn-ghost btn-sm" onClick={() => openUrl(ov!.urls.browser).catch(() => {})}>Renew or upgrade</button>
            </>
          ) : (
            <div className="small">{st.plan ? `${st.plan} plan · up to ${st.profiles} profiles` : "—"}{st.until > 0 ? ` · until ${day(st.until)}` : ""}</div>
          )}
        </div>

        <div className="acct-box">
          <div className="acct-label">Veilo Proxies data</div>
          {!ov ? <div className="small muted">…</div> : !p ? (
            <>
              <div className="acct-big">No proxy plan</div>
              <div className="small muted">Proxies give each profile its own IP and location.</div>
              <button className="btn-ghost btn-sm" onClick={() => openUrl(ov.urls.proxies).catch(() => {})}>See proxy plans</button>
            </>
          ) : p.error ? <div className="small muted">{p.error}</div> : (
            <>
              <div className="acct-big">
                {p.total_bytes ? `${gb(Math.max(0, p.total_bytes - (p.used_bytes ?? 0)))} left` : "Unlimited"}{" "}
                {p.active ? <span className="pill-ok">Active</span> : <span className="pill-off">Stopped</span>}
              </div>
              {p.total_bytes ? (
                <UsageBar
                  share={(p.used_bytes ?? 0) / p.total_bytes}
                  warn={(p.used_bytes ?? 0) / p.total_bytes > 0.9}
                  left={`${gb(p.used_bytes ?? 0)} used`}
                  right={`of ${gb(p.total_bytes)}`}
                />
              ) : <div className="small muted">{gb(p.used_bytes ?? 0)} used</div>}
              <div className="small muted">{p.expiry_ms ? `Valid until ${day(p.expiry_ms / 1000)}` : "Never expires"}{p.trial ? " · free trial" : ""}</div>
              <button className="btn-ghost btn-sm" onClick={() => openUrl(ov.urls.proxies).catch(() => {})}>Add data</button>
            </>
          )}
        </div>

        <div className="acct-box">
          <div className="acct-label">Wallet</div>
          <div className="acct-big">{ov ? usd(ov.wallet_cents) : "…"}</div>
          <div className="small muted">Spend it on premium fingerprints here, or on browser plans, proxy data and bundles on veilonow.io.</div>
          <button className="btn-ghost btn-sm" onClick={() => ov && openUrl(ov.urls.topup).catch(() => {})}>Top up</button>
        </div>

        <div className="acct-box">
          <div className="acct-label">Premium fingerprints</div>
          <div className="acct-big">{ov ? `${ov.premium.owned} owned` : "…"}</div>
          <div className="small muted">
            {ov ? `${ov.premium.catalog.filter((c) => !c.owned).length} more real devices to buy` : ""}
            {ov && ov.premium.catalog.length ? `, ${usd(Math.min(...ov.premium.catalog.map((c) => c.price_cents)))} each from your wallet.` : "."}
          </div>
          <div className="account-row" style={{ margin: "auto 0 0", justifyContent: "flex-start" }}>
            <button className="btn-primary btn-sm" disabled={!ov} onClick={() => setShop(true)}>Buy with wallet</button>
            {onOpenFingerprints && ov && ov.premium.owned > 0 && <button className="btn-ghost btn-sm" onClick={onOpenFingerprints}>See mine</button>}
          </div>
        </div>
      </div>

      <div className="account-row" style={{ justifyContent: "flex-end" }}>
        <button className="btn-ghost btn-sm" onClick={() => openUrl(ov?.urls.account ?? "https://veilonow.io/account.php").catch(() => {})}>My account on veilonow.io</button>
        <button className="btn-ghost btn-sm" disabled={busy} onClick={() => run("account_refresh")}>Refresh</button>
        <button className="btn-ghost btn-sm" disabled={busy} onClick={() => run("account_logout")}>Sign out</button>
      </div>
      {shop && ov && <PremiumShop overview={ov} onClose={() => setShop(false)} onBought={loadOverview} />}
    </div>
  );
}

/** Sidebar "My account": plan, wallet, proxy data and premium fingerprints. */
function AccountView({ onOpenFingerprints }: { onOpenFingerprints: () => void }) {
  return (
    <section className="page settings-page">
      <Topbar crumbs={["System", "My account"]} search="" onSearch={() => {}} />
      <div className="page-title"><h1>My account</h1></div>
      <AccountCard onOpenFingerprints={onOpenFingerprints} />
      <DeviceIdCard />
    </section>
  );
}

function DeviceIdCard() {
  const [id, setId] = useState("");
  useEffect(() => { invoke<string>("device_id").then(setId).catch(() => {}); }, []);
  const grouped = id ? (id.slice(0, 16).match(/.{1,4}/g)?.join(" · ").toUpperCase() ?? "") : "…";
  return (
    <div className="card" style={{ marginTop: 14 }}>
      <h3>Device ID</h3>
      <p className="muted small" style={{ marginBottom: 10 }}>
        This computer is identified by its hardware. Free trials are bound to this device — one per machine — so reinstalling Windows or making a new account on the same computer won't unlock another trial.
      </p>
      <code className="device-id">{grouped}</code>
      {id && <div style={{ marginTop: 10 }}><CopyField value={id} /></div>}
    </div>
  );
}

/** Pick premium fingerprints and pay from the wallet; bought ones land in the library at once. */
function PremiumShop({ overview, onClose, onBought }: { overview: Overview; onClose: () => void; onBought: () => void }) {
  const [pick, setPick] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const items = overview.premium.catalog;
  const [q, setQ] = useState("");
  const [vendor, setVendor] = useState("all");
  const vendorOf = (g: string) => /nvidia/i.test(g) ? "NVIDIA" : /radeon|\bamd\b/i.test(g) ? "AMD" : /intel/i.test(g) ? "Intel" : /apple/i.test(g) ? "Apple" : "Other";
  const filtered = items.filter((i) => {
    if (vendor !== "all" && vendorOf(i.gpu) !== vendor) return false;
    const t = q.trim().toLowerCase();
    return !t || i.name.toLowerCase().includes(t) || i.gpu.toLowerCase().includes(t) || i.category.toLowerCase().includes(t);
  });
  const cats = Array.from(new Set(filtered.map((i) => i.category)));
  const total = items.filter((i) => pick.has(i.code)).reduce((s, i) => s + i.price_cents, 0);
  const short = total > overview.wallet_cents;
  const toggle = (code: string) => setPick((cur) => { const n = new Set(cur); n.has(code) ? n.delete(code) : n.add(code); return n; });
  const buy = async () => {
    setBusy(true);
    try {
      const r = await invoke<{ bought: number; charged_cents: number; wallet_cents: number; added: number }>("account_buy_premium", { codes: Array.from(pick) });
      toast.ok(`Bought ${r.bought} premium fingerprint${r.bought === 1 ? "" : "s"} for ${usd(r.charged_cents)}. They are in your Fingerprint library.`);
      onBought();
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="dialog-bg" onClick={onClose}>
      <div className="dialog dialog-wide" onClick={(e) => e.stopPropagation()}>
        <header className="dialog-head">
          <h2><ShardMini /> Premium fingerprints</h2>
          <button className="icon-btn" onClick={onClose}>✕</button>
        </header>
        <div className="dialog-body">
          <p className="small muted" style={{ margin: 0 }}>
            Each one copies a real computer: its graphics card, CPU, memory and Windows version. Yours to keep, on every computer you sign in to.
            Wallet balance: <b>{usd(overview.wallet_cents)}</b>.
          </p>
          <div className="prem-filters">
            <input className="prem-search" placeholder="Search device or graphics card…" value={q} onChange={(e) => setQ(e.target.value)} />
            <div className="prem-vendors">
              {["all", "NVIDIA", "AMD", "Intel"].map((v) => (
                <button key={v} type="button" className={`chip ${vendor === v ? "on" : ""}`} onClick={() => setVendor(v)}>{v === "all" ? "All" : v}</button>
              ))}
            </div>
          </div>
          {filtered.length === 0 && <p className="small muted" style={{ marginTop: 10 }}>No devices match that search.</p>}
          {cats.map((c) => (
            <div key={c}>
              <span className="lbl">{c}</span>
              <div className="prem-grid">
                {filtered.filter((i) => i.category === c).map((i) => (
                  <div key={i.code} role="checkbox" aria-checked={i.owned || pick.has(i.code)} tabIndex={i.owned ? -1 : 0}
                    className={`prem-item ${i.owned ? "owned" : ""} ${pick.has(i.code) ? "on" : ""}`}
                    onClick={() => !i.owned && toggle(i.code)}
                    onKeyDown={(e) => { if (!i.owned && (e.key === " " || e.key === "Enter")) { e.preventDefault(); toggle(i.code); } }}>
                    <input type="checkbox" tabIndex={-1} readOnly disabled={i.owned} checked={i.owned || pick.has(i.code)} />
                    <span className="prem-name">{i.name}</span>
                    <span className="prem-meta">{i.gpu} · {i.browser}</span>
                    <span className="prem-price">{i.owned ? "Owned" : usd(i.price_cents)}</span>
                  </div>
                ))}
              </div>
            </div>
          ))}
        </div>
        <footer className="dialog-foot">
          {short && <span className="small" style={{ marginRight: "auto", color: "var(--warn)" }}>Your wallet is {usd(total - overview.wallet_cents)} short.</span>}
          {short
            ? <button className="btn-primary btn-sm" onClick={() => openUrl(overview.urls.topup).catch(() => {})}>Top up wallet</button>
            : <button className="btn-primary btn-sm" disabled={busy || pick.size === 0} onClick={buy}>
                {busy ? "Buying…" : pick.size ? `Buy ${pick.size} for ${usd(total)}` : "Pick fingerprints"}
              </button>}
        </footer>
      </div>
    </div>
  );
}

type RtStatus = {
  supported: boolean;
  installed: boolean;
  binary_path: string | null;
  installed_version: string | null;
  engine_version: string;
  update_available: boolean;
};
type RtProgress = {
  label: string;
  phase: "download" | "extract";
  received: number;
  total: number;
  percent: number;
};

function FirstRunGate({ children }: { children: ReactNode }) {
  // null = querying backend; true = reveal; false = show overlay.
  const [installed, setInstalled] = useState<boolean | null>(null);
  const [prog, setProg] = useState<RtProgress | null>(null);
  const [err, setErr] = useState<string | null>(null);
  // Single in-flight install at a time.
  const installing = useRef(false);

  const fmt = (b: number) =>
    b < 1024 * 1024 ? `${(b / 1024).toFixed(0)} KB` : `${(b / (1024 * 1024)).toFixed(1)} MB`;

  useEffect(() => {
    let cancelled = false;
    let unProg: (() => void) | undefined;
    let unDone: (() => void) | undefined;

    (async () => {
      // Subscribe BEFORE invoking so we don't miss the first event.
      unProg = await listen<RtProgress>("runtime:progress", (e) => {
        if (!cancelled) setProg(e.payload);
      });
      unDone = await listen("runtime:done", () => {
        if (!cancelled) { setProg(null); setInstalled(true); }
      });

      let status: RtStatus;
      try {
        status = await invoke<RtStatus>("runtime_status");
      } catch (e: any) {
        if (!cancelled) setErr(String(e));
        return;
      }
      if (cancelled) return;

      // Unsupported platform: let the user in; launch needs a manual browser path.
      if (!status.supported) {
        setInstalled(true);
        return;
      }
      if (status.installed && !status.update_available) {
        setInstalled(true);
        return;
      }

      setInstalled(false);
      if (installing.current) return;
      installing.current = true;
      try {
        await invoke<RtStatus>("runtime_install", { force: false });
        if (!cancelled) setInstalled(true);
      } catch (e: any) {
        if (!cancelled) setErr(typeof e === "string" ? e : (e?.message ?? String(e)));
      } finally {
        installing.current = false;
      }
    })();

    return () => {
      cancelled = true;
      unProg?.();
      unDone?.();
    };
  }, []);

  if (installed === null) {
    return null;
  }
  if (installed) {
    return <>{children}</>;
  }

  return (
    <div className="account-gate">
      <div className="account-card">
        <ShardLogo />
        <div className="gate-brand">Veil<span>o</span></div>
        <h2>Setting up Veilo Browser</h2>
        <p className="muted small">
          Downloading the browser engine. Done once per install and after engine updates
          (~{prog?.total ? fmt(prog.total) : "190 MB"}).
        </p>

        {prog && (
          <div className="firstrun-prog">
            <div className="muted small firstrun-prog-label">
              {prog.label} —{" "}
              {prog.phase === "download"
                ? `${fmt(prog.received)} / ${fmt(prog.total)} (${prog.percent}%)`
                : "extracting…"}
            </div>
            <div className="firstrun-track"><i style={{ width: `${prog.percent}%` }} /></div>
          </div>
        )}
        {!prog && !err && <p className="muted small" style={{ marginTop: 14 }}>Connecting…</p>}
        {err && <div className="account-err">{err}</div>}
      </div>
    </div>
  );
}

/// Sidebar version pill; tints amber when a newer GitHub Release exists.
type RtUpdate = {
  current: string;
  latest: string | null;
  update_available: boolean;
  release_url: string | null;
  can_install: boolean;
};

function VersionPill() {
  const [info, setInfo] = useState<RtUpdate | null>(null);
  const [pct, setPct] = useState<number | null>(null);
  const [checking, setChecking] = useState(false);
  useEffect(() => {
    invoke<RtUpdate>("launcher_update_check").then(setInfo).catch(() => {});
    const un = listen<{ received: number; total: number }>("update:progress", (e) => {
      const { received, total } = e.payload;
      setPct(total > 0 ? Math.floor((received * 100) / total) : 0);
    });
    return () => { un.then((f) => f()); };
  }, []);

  const recheck = async () => {
    setChecking(true);
    try {
      const fresh = await invoke<RtUpdate>("launcher_update_check");
      setInfo(fresh);
      toast.ok(fresh.update_available ? `Update available: v${fresh.latest}` : "You're on the latest version.");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setChecking(false);
    }
  };

  const click = async () => {
    if (pct !== null || checking) return;
    // No update pending → act as a manual "check for updates" button.
    if (!info?.update_available) { await recheck(); return; }
    if (!info.can_install) {
      if (info.release_url) openUrl(info.release_url).catch(() => {});
      return;
    }
    const ok = await confirmModal({
      title: `Update to ${info.latest}`,
      message: "Veilo Browser downloads the update and closes any running profiles. Windows then asks for permission to install — choose Yes — and the app opens again when it is done.",
      buttons: [{ label: "Later", value: false }, { label: "Update now", value: true, primary: true }],
    });
    if (ok !== true) return;
    setPct(0);
    try {
      await invoke("launcher_update_install");
    } catch (e) {
      setPct(null);
      toast.err(String(e));
    }
  };

  const busy = pct !== null;
  return (
    <button
      type="button"
      className={`version-pill ${info?.update_available ? "update-available" : ""}`}
      onClick={click}
      disabled={busy || checking}
      title={
        info?.update_available
          ? `Version ${info.latest} is available — click to ${info.can_install ? "install it" : "open the download page"}.`
          : info
          ? `Running ${info.current} — click to check for updates`
          : "Checking for updates…"
      }
    >
      <ShardMini />
      <div className="version-pill-text">
        <div className="version-pill-current">
          Veilo Browser v{info?.current ?? "..."}
        </div>
        <div className="version-pill-sub">
          {busy
            ? `Downloading update… ${pct}%`
            : checking
            ? "checking for updates…"
            : info === null
            ? "checking for updates…"
            : info.update_available
            ? `Update available → ${info.latest} · click to install`
            : info.latest
            ? "up to date · click to check"
            : "offline · click to retry"}
        </div>
      </div>
    </button>
  );
}

function TrashView() {
  const [rows, setRows] = useState<ProfileMeta[]>([]);
  const [busy, setBusy] = useState(false);
  const reload = () => invoke<ProfileMeta[]>("profile_list_trash").then(setRows).catch((e) => toast.err(String(e)));
  useEffect(() => { reload(); }, []);
  const run = async (ok: string, fn: () => Promise<unknown>) => {
    setBusy(true);
    try { await fn(); toast.ok(ok); await reload(); } catch (e) { toast.err(String(e)); } finally { setBusy(false); }
  };
  const restore = (id: string) => run("Profile restored", () => invoke("profile_restore", { id }));
  const deletePerm = async (p: ProfileMeta) => {
    if ((await confirmModal({ title: "Delete permanently", message: `Permanently delete "${p.name}"? This wipes its user-data folder and can't be undone.`, danger: true })) !== true) return;
    run("Deleted permanently", () => invoke("profile_delete_permanent", { id: p.id }));
  };
  const emptyAll = async () => {
    if ((await confirmModal({ title: "Empty Trash", message: `Permanently delete all ${rows.length} profile${rows.length === 1 ? "" : "s"} in the Trash? This can't be undone.`, danger: true })) !== true) return;
    run("Trash emptied", () => invoke("profile_empty_trash"));
  };

  return (
    <section className="page">
      <Topbar crumbs={["System", "Trash"]} search="" onSearch={() => {}} />
      <div className="page-title">
        <h1>Trash</h1>
        <div className="page-actions">
          <button className="btn-ghost danger" onClick={emptyAll} disabled={busy || rows.length === 0}>Empty Trash</button>
        </div>
      </div>
      {rows.length === 0 ? (
        <div className="card"><p className="small" style={{ margin: 0 }}>The Trash is empty. Deleted profiles land here and stay until you remove them, so you can always get one back.</p></div>
      ) : (
        <>
          <p className="muted small" style={{ margin: "0 0 12px" }}>Deleted profiles stay here until you remove them. Restore one to put it back exactly as it was, or delete it permanently to free its disk space. Profiles in the Trash still count toward your plan's profile limit — empty the Trash to free up slots.</p>
          <div className="trash-list">
            {rows.map((p) => (
              <div className="trash-row card" key={p.id}>
                <div className="trash-info">
                  <div className="trash-name">{p.name}</div>
                  <div className="muted small">Deleted {p.deleted_at ? fmtTs(p.deleted_at) : ""}{p.folder ? ` · was in ${p.folder}` : ""}</div>
                </div>
                <div className="trash-acts">
                  <button className="btn-ghost btn-sm" onClick={() => restore(p.id)} disabled={busy}>Restore</button>
                  <button className="btn-ghost btn-sm danger" onClick={() => deletePerm(p)} disabled={busy}>Delete permanently</button>
                </div>
              </div>
            ))}
          </div>
        </>
      )}
    </section>
  );
}

function ExtensionsView() {
  const [s, setS] = useState<Settings | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => { invoke<Settings>("settings_get").then(setS); }, []);
  const saveAndInstall = async () => {
    if (!s) return;
    setBusy(true);
    try {
      await invoke("settings_save", { value: s });
      const r = await invoke<{ installed: string[]; failed: [string, string][] }>("extensions_install");
      if (r.failed.length) toast.err(`${r.installed.length} ready, ${r.failed.length} failed (${r.failed.map((f) => f[0]).join(", ")})`);
      else toast.ok(`Extensions ready (${r.installed.length}).`);
    } catch (e) { toast.err(String(e)); }
    finally { setBusy(false); }
  };
  return (
    <section className="page settings-page">
      <Topbar crumbs={["System", "Extensions"]} search="" onSearch={() => {}} />
      <div className="page-title"><h1>Extensions</h1></div>
      {s && (
        <div className="card" style={{ marginBottom: 14 }}>
          <p className="muted small" style={{ marginBottom: 10 }}>Load curated Chrome extensions into every Chromium profile. Cookie-Editor is included so you can view and edit each profile's cookies. Add more by their Chrome Web Store ID — the 32-letter code in the store URL; pasting the whole link works too — one per line.</p>
          <label className="row-inline">
            <input type="checkbox" checked={s.extensions_enabled ?? true}
              onChange={(e) => setS({ ...s, extensions_enabled: e.target.checked })} />
            <span className="lbl">Load extensions into profiles</span>
          </label>
          <label style={{ marginTop: 10, display: "block" }}>
            <span className="lbl">Web Store extension IDs (one per line)</span>
            <textarea className="mono" rows={4} spellCheck={false}
              value={(s.extension_ids ?? []).join("\n")}
              onChange={(e) => setS({ ...s, extension_ids: e.target.value.split(/\s+/).map((x) => x.trim()).filter(Boolean) })} />
          </label>
          <button className="btn-ghost btn-sm" style={{ marginTop: 10 }} disabled={busy} onClick={saveAndInstall}>
            {busy ? "Installing…" : "Save & install extensions"}
          </button>
        </div>
      )}
    </section>
  );
}

/** Live corner overlay showing which page a warm-up is on, driven by backend events. */
function WarmupHost() {
  const [p, setP] = useState<{ url: string; index: number; total: number } | null>(null);
  useEffect(() => {
    const un = listen<{ url: string; index: number; total: number }>("warmup:progress", (e) => {
      setP({ url: e.payload.url, index: e.payload.index, total: e.payload.total });
      if (e.payload.index >= e.payload.total) window.setTimeout(() => setP(null), 2600);
    });
    return () => { un.then((f) => f()); };
  }, []);
  if (!p) return null;
  return (
    <div className="warmup-host">
      <span className="warmup-host-dot" />
      <div className="warmup-host-body">
        <div className="warmup-host-title">Warming up · {p.index}/{p.total}</div>
        <div className="warmup-host-url mono">{p.url.replace(/^https?:\/\//, "")}</div>
      </div>
    </div>
  );
}

function WarmupView() {
  const [s, setS] = useState<Settings | null>(null);
  useEffect(() => { invoke<Settings>("settings_get").then(setS); }, []);
  const save = async () => {
    if (!s) return;
    try { await invoke("settings_save", { value: s }); toast.ok("Warm-up settings saved"); }
    catch (e) { toast.err(String(e)); }
  };
  return (
    <section className="page settings-page">
      <Topbar crumbs={["System", "Warm-up"]} search="" onSearch={() => {}} />
      <div className="page-title"><h1>Profile warm-up</h1></div>
      {s && (
        <div className="card" style={{ marginBottom: 14 }}>
          <p className="muted small" style={{ marginBottom: 10 }}>Right-click a profile and choose <strong>Warm up</strong> to run a quick headless session through everyday sites, so the profile carries real history and cookies before you use it. Leave the sites box empty to use the built-in list.</p>
          <label>
            <span className="lbl">Seconds on each page</span>
            <input type="number" min={2} max={30} value={s.warmup_dwell_secs || 8}
              onChange={(e) => setS({ ...s, warmup_dwell_secs: Number(e.target.value) || 8 })} />
          </label>
          <label style={{ marginTop: 10, display: "block" }}>
            <div className="warmup-sites-head">
              <span className="lbl">Sites (one per line, optional)</span>
              <button className="btn-ghost btn-sm" type="button"
                onClick={() => setS({ ...s, warmup_sites: randomPopularSites(8) })}>
                <Icon.Shuffle /> Fill with popular sites
              </button>
            </div>
            <textarea className="mono" rows={6} spellCheck={false}
              value={(s.warmup_sites ?? []).join("\n")}
              onChange={(e) => setS({ ...s, warmup_sites: e.target.value.split(/\s+/).map((x) => x.trim()).filter(Boolean) })} />
          </label>
          <button className="btn-ghost btn-sm" style={{ marginTop: 10 }} onClick={save}>Save</button>
        </div>
      )}
    </section>
  );
}

function SettingsView() {
  const [s, setS] = useState<Settings>({
    browser_path: null,
    theme: "dark",
    geo_checker: "ip-api.com",
    screen_resolution_mode: "fingerprint",
    api_enabled: true,
    api_port: 40325,
    android_manager_host: "127.0.0.1",
    android_manager_port: 40327,
    android_manager_token: "",
    android_manager_runtime: HOST_OS === "Windows" ? "windows_avd" : "redroid",
    android_manager_fake_runtime: false,
    android_auto_create_default_instance: true,
    open_check_on_launch: true,
  });
  const [api, setApi] = useState<ApiInfo | null>(null);
  const refreshApi = () => invoke<ApiInfo>("api_info").then(setApi).catch(() => {});
  useEffect(() => { invoke<Settings>("settings_get").then(setS); refreshApi(); }, []);
  const regenToken = async () => {
    try { setApi(await invoke<ApiInfo>("api_regenerate_token")); toast.ok("Token regenerated"); }
    catch (e) { toast.err(String(e)); }
  };

  const [mcpBusy, setMcpBusy] = useState(false);
  // Download MCP server source; user manages install + client setup.
  const downloadMcp = async () => {
    const dir = await open({ directory: true, title: "Where to download the MCP server" });
    if (typeof dir !== "string") return;
    setMcpBusy(true);
    try {
      const path = await invoke<string>("mcp_download", { dir });
      toast.ok(`MCP downloaded to ${path}`);
    } catch (e) { toast.err("MCP download failed: " + String(e)); }
    finally { setMcpBusy(false); }
  };
  const save = async () => {
    try { await invoke("settings_save", { value: s }); toast.ok("Settings saved"); }
    catch (e) { toast.err(String(e)); }
  };
  return (
    <section className="page settings-page">
      <Topbar crumbs={["System", "App settings"]} search="" onSearch={() => {}} />
      <div className="page-title"><h1>App settings</h1></div>

      <div className="card" style={{ marginBottom: 14 }}>
        <h3>Profile launch</h3>
        <p className="muted small" style={{ marginBottom: 10 }}>When a profile opens, land it on the Veilo profile-check page so you can see at a glance that it looks clean — its IP, location, IP type and reputation, and whether anything leaks.</p>
        <label className="row-inline">
          <input
            type="checkbox"
            checked={s.open_check_on_launch ?? true}
            onChange={(e) => setS({ ...s, open_check_on_launch: e.target.checked })}
          />
          <span className="lbl">Open the profile check when a profile launches</span>
        </label>
      </div>

      <div className="card" style={{ marginBottom: 14 }}>
        <h3>Proxy geo checker</h3>
        <p className="muted small">Which free public IP-geo service to hit when you press the proxy <strong>Test</strong> button. All three are no-key, rate-limited.</p>
        <label>
          <span className="lbl">Provider</span>
          <select value={s.geo_checker ?? "ip-api.com"} onChange={(e) => setS({ ...s, geo_checker: e.target.value })}>
            <option value="ip-api.com">ip-api.com (45 req/min, HTTP)</option>
            <option value="ipapi.co">ipapi.co (1k/day, HTTPS)</option>
            <option value="ipwho.is">ipwho.is (10k/month, HTTPS)</option>
          </select>
        </label>
      </div>


      <div className="card" style={{ marginBottom: 14 }}>
        <h3>Automation API</h3>
        <p className="muted small">
          Local HTTP API (axum) for scripting — create/launch/close profiles
          and get a CDP WebSocket URL. Binds <strong>127.0.0.1</strong> only,
          JWT Bearer auth. Changes to enable/port apply after restarting the app.{" "}
          <a
            href="#"
            onClick={(e) => {
              e.preventDefault();
              openUrl("https://github.com/veilonow/browser/blob/main/openapi.yaml").catch(() => {});
            }}
          >
            Full API reference →
          </a>
        </p>
        <label className="row-inline">
          <input
            type="checkbox"
            checked={s.api_enabled ?? true}
            onChange={(e) => setS({ ...s, api_enabled: e.target.checked })}
          />
          <span className="lbl">Enable API server</span>
        </label>
        <label>
          <span className="lbl">Port</span>
          <input
            type="number"
            value={s.api_port ?? 40325}
            onChange={(e) => setS({ ...s, api_port: Number(e.target.value) || 40325 })}
          />
        </label>
        {api && (
          <>
            <label>
              <span className="lbl">Base URL</span>
              <CopyField value={api.base_url} />
            </label>
            <label>
              <span className="lbl">Bearer token</span>
              <CopyField value={api.token} secret />
            </label>
            <div className="row-inline" style={{ marginTop: 10, gap: 10 }}>
              <button className="btn-ghost" onClick={regenToken}>Regenerate token</button>
              <span className="muted small">Invalidates the current token immediately.</span>
            </div>
            <p className="muted small" style={{ marginTop: 8 }}>
              Send it as <code>Authorization: Bearer &lt;token&gt;</code>.
            </p>
          </>
        )}
      </div>

      <div className="card" style={{ marginBottom: 14 }}>
        <h3>Android Manager</h3>
        <p className="muted small">
          Controls Android instances through a local or remote manager API. Use <strong>Windows AVD</strong> for real Android on Windows; use <strong>ReDroid</strong> only on a Linux host with binder devices.
        </p>
        <label>
          <span className="lbl">Runtime</span>
          <select
            value={s.android_manager_fake_runtime ? "fake" : (s.android_manager_runtime ?? (HOST_OS === "Windows" ? "windows_avd" : "redroid"))}
            onChange={(e) => {
              const runtime = e.target.value;
              setS({
                ...s,
                android_manager_runtime: runtime === "fake" ? (s.android_manager_runtime === "fake" ? "windows_avd" : s.android_manager_runtime ?? "windows_avd") : runtime,
                android_manager_fake_runtime: runtime === "fake",
              });
            }}
          >
            <option value="windows_avd">Windows AVD (real local emulator)</option>
            <option value="redroid">ReDroid (Linux host)</option>
            <option value="fake">Fake (UI/API debug only)</option>
          </select>
        </label>
        <div className="form-row form-row-3">
          <label>
            <span className="lbl">Host</span>
            <input value={s.android_manager_host ?? "127.0.0.1"} onChange={(e) => setS({ ...s, android_manager_host: e.target.value })} />
          </label>
          <label>
            <span className="lbl">Port</span>
            <input type="number" value={s.android_manager_port ?? 40327} onChange={(e) => setS({ ...s, android_manager_port: Number(e.target.value) || 40327 })} />
          </label>
          <label>
            <span className="lbl">Token</span>
            <input type="password" value={s.android_manager_token ?? ""} onChange={(e) => setS({ ...s, android_manager_token: e.target.value })} />
          </label>
        </div>
        <label className="row-inline" style={{ marginTop: 10 }}>
          <input
            type="checkbox"
            checked={s.android_auto_create_default_instance ?? true}
            onChange={(e) => setS({ ...s, android_auto_create_default_instance: e.target.checked })}
          />
          <span className="lbl">Auto-create default Android after manager starts</span>
        </label>
      </div>

      <div className="card" style={{ marginBottom: 14 }}>
        <h3>MCP server</h3>
        <p className="muted small">
          Download the <strong>MCP</strong> server source (lets an AI client drive
          profiles and a CDP browser) into a folder you choose. The app does not run
          it — install its deps and register it with your MCP client per the included
          README. Requires Node.js.
        </p>
        <button className="btn-ghost" onClick={downloadMcp} disabled={mcpBusy}>
          <Icon.Download /> {mcpBusy ? "Downloading…" : "Download MCP server"}
        </button>
      </div>

      <div className="card-actions">
        <button className="btn-primary" onClick={async () => { await save(); refreshApi(); }}><ShardMini /> Save settings</button>
      </div>
    </section>
  );
}
