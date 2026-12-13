# OpenEditor desktop (Tauri) — `apps/desktop-tauri`

Experimental **Tauri 2** shell for OpenReel/OpenEditor: the same
`apps/web` renderer packaged in a native window with a Rust host, **in
parallel with** the canonical Electron shell in `apps/desktop`.

> **Scope:** this is a scaffold/spike being migrated namespace-by-namespace.
> It is **not** at feature parity with Electron and does not replace it.
> Electron remains in the repo (and remains the supported desktop build)
> until parity — see Rollback in `docs/TAURI_RELEASE.md`. Authoritative
> phase/gap tracking lives in `docs/TAURI_MIGRATION.md` (T1); building and
> releasing from GitHub is covered by [`docs/TAURI_RELEASE.md`](../../docs/TAURI_RELEASE.md).

## Structure

```text
apps/desktop-tauri/
├── package.json                  # "@openeditor/desktop-tauri"; scripts: tauri / dev / build
└── src-tauri/
    ├── Cargo.toml                # openeditor-desktop crate: tauri 2, dialog/shell/single-instance, serde, tokio (minimal), uuid
    ├── build.rs                  # tauri_build::build()
    ├── tauri.conf.json           # productName "OpenEditor", identifier video.openeditor.desktop,
    │                             # frontendDist + devUrl, window "main", bundle targets nsis+msi,
    │                             # externalBin "binaries/ffmpeg"
    ├── capabilities/
    │   └── default.json          # "default" capability for window "main":
    │                             # core + dialog + shell:allow-open / shell:allow-execute
    ├── icons/
    │   └── icon.png              # committed source icon; full icon set (incl. icon.ico)
    │                             # is generated in CI from ../desktop/build/icon.png
    ├── binaries/
    │   └── .gitkeep              # ffmpeg sidecar lands here at build time (gitignored binary)
    └── src/
        ├── main.rs               # binary entry -> openeditor_desktop_lib::run()
        ├── lib.rs                # Builder: single-instance, dialog, shell plugins;
        │                         # the ONE generate_handler![...] registration lives here
        └── commands/
            └── mod.rs            # #[tauri::command] modules (see commands/*.rs);
                                  # `ping` is the smoke command, not the only one
```

Notes for contributors:

- **One handler only.** Tauri 2 supports a single `generate_handler![...]`
  in `src/lib.rs`. Every new command module must be added to that one list
  (see the comment block in `lib.rs` / `commands/mod.rs`); a command not
  listed there is not invocable from the frontend.
- Commands are no longer scaffold-only: `invoke('ping')` → `"pong"` is just
  the smoke test, and **129+ commands are wired** in the single
  `generate_handler!` in `src/lib.rs` (T25; see the dated parity snapshot
  in `docs/TAURI_RELEASE.md` for the current count, which was still moving
  during the 2026-12-14 integration wave), plus
  dialog/shell/single-instance plugins. Per-namespace parity — including
  where a registered command is still a stub/degraded rather than a full
  port — is tracked in that parity table and in `docs/TAURI_MIGRATION.md`
  (below); a wired command name does not by itself imply Electron parity.

## Build on GitHub (the supported path today)

Cargo is **absent on the local dev machine by design**, so Tauri builds run
in CI. Full detail (triggers, asset list, signing, checksums, rollback) is
in [`docs/TAURI_RELEASE.md`](../../docs/TAURI_RELEASE.md); the short version:

1. **Artifact-only build:** GitHub → *Actions* → **Tauri Desktop (Rust)** →
   *Run workflow* from a branch with `release` left `false`. The run uploads
   the `tauri-windows-x64` workflow artifact (NSIS + MSI + raw exe +
   `SHA256SUMS.txt`). Nothing is published.
2. **Draft release:** push a `tauri-v*` tag (e.g. `tauri-v2.0.1`, own
   namespace — not the Electron `v*`), or dispatch with `release=true` from
   a `tauri-v*` tag ref. The workflow creates/reuses a **draft** GitHub
   release for the tag and uploads the assets; a maintainer reviews and
   publishes manually. Builds are **unsigned** (no signing secrets wired
   up) — see the release guide.

Toolchain the workflow provisions itself: Node 22 + pnpm, Rust stable
(`x86_64-pc-windows-msvc`), then `pnpm build:wasm`, the desktop-mode
renderer build, ffmpeg staging, icon generation, and
`pnpm exec tauri build --bundles nsis,msi`.

For the future local flow (`pnpm exec tauri dev` / `cargo tauri dev`, once
a Rust toolchain is deliberately installed), see “Local development” in
`docs/TAURI_RELEASE.md`.

## `frontendDist` path note

`tauri.conf.json` sets:

```json
"build": {
  "frontendDist": "../../web/dist",
  "devUrl": "http://localhost:5173"
}
```

`frontendDist` is resolved **relative to `apps/desktop-tauri/src-tauri/`**,
so `../../web/dist` = **`apps/web/dist`** — exactly where the Vite build
writes (`apps/web` has no custom `build.outDir`). Consequences:

- A desktop-mode renderer build must exist **before** `tauri build`, or the
  bundler packages an empty directory (CI builds it with
  `OPENREEL_DESKTOP=1 pnpm --filter @openreel/web build` and verifies
  `apps/web/dist/index.html`):

  ```bash
  pnpm build:wasm                                   # once per fresh checkout
  OPENREEL_DESKTOP=1 pnpm --filter @openreel/web build   # -> apps/web/dist
  ```

  On PowerShell set `$env:OPENREEL_DESKTOP = "1"` for the session instead
  of the inline POSIX form.
- `devUrl` is only for `tauri dev`: there is no `beforeDevCommand`, so run
  the web dev server yourself (`pnpm dev` at the repo root, port 5173)
  alongside `tauri dev`.
- The renderer is shared with Electron (`apps/desktop` packages the same
  `apps/web/dist`); the Tauri app adds no frontend of its own — JS-side
  Tauri calls go through `@tauri-apps/api` (`invoke`) to the Rust commands.

## ffmpeg sidecar staging

`tauri.conf.json` declares the sidecar as an external binary:

```json
"bundle": { "externalBin": ["binaries/ffmpeg"] }
```

Tauri requires the staged file to carry the host target-triple suffix, and
the binary itself is gitignored (see `binaries/.gitkeep` — **do not commit
it**). Staging therefore means: fetch/copy the same pinned ffmpeg the
Electron app uses, then rename it into place. CI does this automatically:

1. Source: `apps/desktop/resources/bin/win32-x64/ffmpeg.exe`, obtained via
   `pnpm --filter @openreel/desktop fetch:ffmpeg` when absent (the workflow
   runs that fetch if the gitignored source is missing).
2. Destination: `apps/desktop-tauri/src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe`
   (`binaries/ffmpeg` + `-x86_64-pc-windows-msvc` + `.exe`).

`tauri build` fails if the triple-matching file is absent. Locally (future
flow), stage it the same way before `tauri dev`/`tauri build`. Licensing
follows the Electron sidecar: GPL builds invoked as a separate process —
see `apps/desktop/LICENSES/FFMPEG.md` and `apps/desktop/resources/bin/MANIFEST.json`.

Icons are staged the same “generate in CI” way: the workflow runs
`pnpm exec tauri icon ../desktop/build/icon.png` from this directory and
requires `src-tauri/icons/icon.ico` to exist before bundling.

## Known gaps (Phase A/B/C)

Known gaps, migration phases, and parity status are tracked in
**[`docs/TAURI_MIGRATION.md`](../../docs/TAURI_MIGRATION.md)** (the T1 map:
what Phase A/B/C contain) and the per-namespace parity table in
**[`docs/TAURI_RELEASE.md`](../../docs/TAURI_RELEASE.md)** (current
Implemented / Stub-or-degraded / Pending status per namespace, audited
against the Rust files in `src-tauri/src/commands/`). This README does not
duplicate those lists: if a namespace is not marked Implemented in the
parity table, treat it as missing or degraded here, however complete the
scaffold looks.

Current reality (per that parity table, not the old scaffold): 129+
commands are wired (T25), so `ping` is no longer the only registered
command — but several namespaces are still stub/degraded or pending
(notably `export` audio/probe/dolby commands, the `media` namespace,
`aurora`/`updater`/`microphone` stubs, and the project-manager transcode
modes), and there is still no updater feed or signing.

## Links

- [`docs/TAURI_RELEASE.md`](../../docs/TAURI_RELEASE.md) — GitHub workflow,
  `tauri-v*` draft releases and assets, unsigned-sideload note, future local
  dev, per-namespace parity table, memory-measurement protocol, rollback.
- [`docs/TAURI_MIGRATION.md`](../../docs/TAURI_MIGRATION.md) (T1) — Phase
  A/B/C migration and gap map.
- `apps/desktop/` — the canonical Electron shell this app must reach parity
  with before it can replace it (do not delete).
- `docs/BUILDING.md` — Electron/web/Android build reference.
