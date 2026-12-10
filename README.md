# Veilo Browser

Antidetect browser by [Veilo](https://veilonow.io). Every profile runs as its own
isolated Chromium instance with a stable fingerprint, its own proxy, cookies and
storage. It is built to pair with Veilo VLESS proxies, and works with any HTTP or
SOCKS5 proxy.

## Features

- **Isolated profiles**: a separate `user-data-dir` per profile, with persistent
  cookies, folders, pinning and cookie import/export.
- **Fingerprints**: each profile gets its own seed. The engine generates a
  consistent GPU, canvas, audio, client-rects, font and User-Agent fingerprint
  for the chosen device preset (Windows, macOS or Linux; Chrome or Edge).
- **Proxies**: bulk import, TCP/UDP/geo tests, and timezone and language set
  automatically from the proxy's location.
  - Proxies that need a username and password go through a built-in local relay,
    because the engine cannot authenticate to a proxy on its own.
  - QUIC and non-proxied UDP are off, so WebRTC cannot leak the real IP.
- **Veilo connections**: **Proxies → Veilo proxies** adds one VLESS connection
  per exit location your Veilo package allows, so each profile can exit from a
  different country at the same time, all sharing the package's data. You can also paste any `vless://` link. Each profile
  runs them through a bundled [Xray-core](https://github.com/XTLS/Xray-core)
  (MPL-2.0), which the app downloads on first use and checks against a pinned
  SHA-256.
- **Automation**:
  - A local HTTP API on `127.0.0.1:40325` with JWT auth (`openapi.yaml`).
  - A CDP endpoint for Playwright or Puppeteer.
  - An MCP server (`mcp/`).
- **Android manager**: optional ReDroid / AVD instances (`android_manager/`).

## Account

The app asks you to sign in with a [veilonow.io](https://veilonow.io/browser.php)
account. On first sign-in the account gets a free trial; after that, a Solo, Pro
or Team plan sets how many profiles and computers it can use. The site signs a
license that the app checks before each launch. That license works offline for up
to 7 days.

## Browser engine

On first launch, Veilo Browser downloads the pinned
[fingerprint-chromium](https://github.com/adryfish/fingerprint-chromium) release
from its GitHub releases page and checks its SHA-256 before unpacking it. The
version and checksums are pinned in `src-tauri/src/engine.rs`.

Firefox profiles (Windows, beta) run on [Camoufox](https://github.com/daijro/camoufox)
(MPL-2.0), downloaded on a profile's first start and SHA-256 checked the same
way; builds are pinned in `src-tauri/src/firefox.rs`.

- The engine is distributed under BSD-3-Clause.
- It is based on ungoogled-chromium and is not bundled in the installer.
- Windows x64 and Linux x64 have engine builds. On other platforms, set a browser
  path in Settings.

## Development

```bash
npm ci
npm run tauri dev        # app with hot reload
npm test                 # frontend tests (vitest)
cd src-tauri && cargo test --lib
```

The Windows installer (`.msi`) is built by `.github/workflows/build.yml` on every
push to `main` and on `v*` tags. Tagged builds are attached to a GitHub Release.

## License

MIT. Based on the BrProxies launcher (MIT). See `LICENSE`.
