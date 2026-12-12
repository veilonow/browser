# Fingerprint generator (daily catalog)

Generates fresh, **coherent** fingerprint configs for Veilo Browser — feeding both the
free library and the premium catalog — so the catalog grows every day instead of relying
on hand-sourced device snapshots.

## How it works

1. **Base layer** — a real, market-share-weighted, daily-updated user-agent + screen +
   navigator sample from [`intoli/user-agents`](https://github.com/intoli/user-agents)
   (BSD-2). We keep only Chrome desktop/Android records.
2. **GPU layer** — a coherent `UNMASKED_RENDERER`/vendor is attached from a curated pool
   of **real** strings, matched to the OS (Direct3D11 on Windows, Apple Metal on macOS,
   Mesa/OpenGL on Linux, Adreno/Mali on Android).
3. **Engine pin** — the UA's Chrome version is pinned to the engine's `ENGINE_VERSION`
   (see `src-tauri/src/engine.rs`); the engine's `--fingerprint` seed fills canvas/audio/
   WebGL noise at runtime, so those stay internally consistent.
4. **Coherence validation** — every candidate is checked (platform↔OS↔GPU↔UA, realistic
   cores, `deviceMemory` ≤ 8, plausible screen). Incoherent combos are rejected — that is
   the whole point: an Apple GPU on a Windows platform is more detectable, not less.
5. **Date + tier** — each config is stamped with `listed_at` (today) and a tier
   (`free` ~80%, `premium` ~20%; premium = a specific high-end named device).

Target OS mix: ~65% Windows / 18% macOS / 7% Android / 5% Linux.

## Usage

```bash
npm install
node generate.mjs 30     # writes sample_batch.json (+ sample_batch.md summary)
```

Output objects match the app's stored config shape (`navigator` + `gpu` + `pin`), with a
`_gen` block (id, listed_at, tier, os) and a `_validation` block. See
`sample_batch.example.json`.

## Pipeline (Stage 2)

- `.github/workflows/fingerprints.yml` runs this daily: generate → fail on any incoherent
  config → `publish.mjs` → upload the batch as an artifact.
- `publish.mjs` posts the validated configs to the shop endpoint `fp.php?action=fp_publish`
  (authenticated by the repo secret `VEILO_PUBLISH_SECRET`). The shop stores them dated —
  free presets in `free_fps`, premium devices in `premium_fps` at $0.80 — and archives free
  presets past a 30-day window. Get the secret once from
  `https://veilonow.io/fp.php?action=secret` (admin-only) and set it as the repo secret;
  without it the daily run still generates, validates and uploads, and just skips publish.
- The app pulls the day's new **free** presets and premium sale dates from
  `fp.php?action=fp_catalog`, so the library stays fresh and both tiers show "on sale since
  <date>".
## Coherence gate

`validate()` rejects any config a detector would flag as internally inconsistent:
platform ↔ OS ↔ GPU ↔ UA agreement, UA names the right OS, no mobile token on a desktop
UA, Chrome pinned to the engine, `deviceMemory` ≤ 8, realistic cores, sane screen. The
daily workflow runs `node --test` (see `validate.test.mjs`) and fails if any check
regresses or any generated config is incoherent.

A heavier **engine-launch leak check** — boot each candidate headless with the real
fingerprint-chromium engine and confirm it reports the intended values — is deferred: it
needs the engine binary plus an exact replica of the app's launch-flag mapping in the
runner, so it isn't shipped until it can be validated end to end rather than guessed.
