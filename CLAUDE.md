# CLAUDE.md

Veilo Browser: an antidetect browser launcher, built with Tauri 2 (Rust and
React 19 / TypeScript / Vite). It is a fork of the MIT BrProxies launcher.

## Commands

```bash
npm run tauri dev                # app with hot reload
npm run build                    # tsc + vite
npm test                         # vitest, src/** only
cd src-tauri && cargo test --lib # Rust unit tests
cd android_manager && pytest     # Android manager sidecar
```

## Layout

- `src-tauri/src/`:
  - `engine.rs` pins the fingerprint-chromium release (version + sha256) and maps
    a stored profile to the engine's `--fingerprint*` switches.
  - `runtime.rs` downloads, verifies and unpacks that engine.
  - `relay.rs` is the local no-auth SOCKS5 front. The engine's `--proxy-server`
    cannot carry credentials, so proxies that need a username and password go
    through it. The relay lives as long as the browser process (`process.rs`
    `Tracker::track`).
  - `xray.rs` downloads the pinned Xray-core (sha256-checked) and turns a vless://
    link into a local SOCKS5 inbound. `tunnel.rs` picks relay, Xray or nothing for a
    profile's proxy; the tunnel lives as long as the browser. Live check:
    `cargo test --lib -- --ignored xray_e2e`.
  - `license.rs` signs in to veilonow.io (`browser-api.php`) and checks the signed
    license (ECDSA P-256) before every launch. `LICENSE_KEY_SPKI` must match the
    site's `browser-api.php?action=pubkey`. Set `VEILO_ACCOUNT_API` to test against
    a local copy of the shop.
  - `launch.rs` builds the command line.
  - `gpu_override.rs`: the engine spoofs GPU strings on Linux only, so on Windows
    and macOS each profile loads a generated extension (`<user-data-dir>/veilo-profile-ext`)
    that reports a seed-picked card for `UNMASKED_VENDOR/RENDERER_WEBGL`; WebGPU is off
    there. Manual check: `VEILO_GPU_EXT_OUT=/dir cargo test --lib -- --ignored write_sample_extension`.
  - `fingerprints.rs` holds the built-in device presets and user imports.
  - `traffic.rs` is the Traffic (beta) inspector: CDP Network logging per tab and Fetch
    interception on the browser session (catches a new tab's first request). Live check:
    `cargo test --lib -- --ignored traffic_live` (needs Chrome; `VEILO_CHROME` overrides the path).
  - `mitm.rs` inspects every app on an Android phone: Veilo's own CA (key in
    `<config>/inspector`), a transparent proxy for the phone's redirected TCP 443/80
    (SNI picks the host), pinned apps passed through. The phone side (adb root, CA on a
    tmpfs, iptables) is `android_manager/inspect_service.py`.
  - `api.rs` is the local HTTP API, `127.0.0.1:40325`, JWT.
  - `profile.rs`, `proxy.rs`, `cookies.rs`, `store.rs` (config dir `veilo-browser`).
- `src/App.tsx`: the whole UI.
- `mcp/`: Node MCP server wrapping the HTTP API (`openapi.yaml`).
- `android_manager/`: Python FastAPI sidecar.

## Rules

- Bumping the engine means changing `ENGINE_VERSION` and every archive's `file`,
  `sha256` and `top_dir` together; the same goes for `XRAY_VERSION` and its digests.
  Verify the digest against the GitHub release, and before shipping a new engine
  load a page that calls canvas `getImageData`/`toDataURL` and WebGL `readPixels`
  with `--fingerprint=<seed>`: 150.0.7871.186 crashes the tab there (upstream #94).
- The engine's flags have no geolocation, media-device, screen or WebRTC-mode
  controls. Don't add editor fields that nothing passes to the engine.
- Keep the MIT notice in `LICENSE` and the fingerprint-chromium BSD-3 credit in
  `README.md`.
- Commit as `veilonow <veilonow@users.noreply.github.com>`.
