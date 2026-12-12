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

- `.github/workflows/fingerprints.yml` runs this daily and uploads the batch as an artifact.
- **Next:** a `publish.mjs` step posts the validated configs to the shop's catalog endpoint
  (authenticated by a repo secret), which stores them dated and archives entries past a
  cutoff. The app's Premium tab and the website then show "on sale since <date>", and the
  app pulls the day's new **free** presets into the library.
- **Hardening:** before publish, launch each candidate headless with the engine and run the
  fingerprint-test + IP/leak checks, publishing only the ones that come back clean.
