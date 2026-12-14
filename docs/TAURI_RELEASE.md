# OpenReel — Tauri desktop release guide

How the experimental **Tauri** desktop build (`apps/desktop-tauri`) is built
and released, how it differs from the Electron build, and how to roll it back.

> **Status: parallel / experimental, not a replacement (yet) — scaffold
> complete on paper, not runtime-verified.** The Electron shell in
> `apps/desktop` remains the canonical desktop app until Tauri reaches
> feature parity. Do not delete `apps/desktop` — see
> [Rollback](#rollback-electron-stays-until-parity) below. The authoritative
> migration / gap map is `docs/TAURI_MIGRATION.md` (T1); this file covers
> release mechanics only. For the canonical Electron build, see
> `docs/BUILDING.md` and `apps/desktop/DISTRIBUTION.md`.
>
> Scaffold and bridge (static counts, T801/T843 recount at HEAD `5dacf27`
> — Tauri tree unchanged from `59fb03c`, the T801 basis): **210 registered
> commands**, matching **210/210** defined `#[tauri::command]`s (0
> registered-but-undefined, 0 defined-but-not-registered; regex parse of
> the single `generate_handler!` in `src/lib.rs`, skipping intervening
> `#[allow(...)]` lines between attribute and `fn`, plus literal
> first-arg `inv`/`invokeOrUnavailable` sites in `tauri-bridge.ts` — see
> Parity status). The frontend bridge covers **163/163** `window.openreel`
> names by shape; the invoke-name audit finds **154 unique** bridge
> command names (162 call sites), **154/154 matched** to a registered
> command and **0 with no registered backend** (all 34
> `invokeOrUnavailable` names are now registered), with **56 registered
> commands not invoked from `tauri-bridge.ts`** — 9 of those are invoked
> elsewhere in `apps/web/src`, leaving **47 JS-uncalled** (see Parity
> status for the tiers). Shape presence is not a working backend.
>
> CI and memory: `tauri-check` is now proven green on the committed tree —
> run 8 (`6fa67f0`) **SUCCESS, all steps**, and run 9 (`6c1558c`)
> **SUCCESS** (T443) — so renderer `tsc`, Cargo compile, and `cargo test`
> (184 tests + doctests) have all passed in CI, and the `Cargo.lock` from
> run 8 is committed (`6c1558c`; see the Ready-for-CI checklist below). A
> `tauri-desktop` build run (`49192091818`) was dispatched and **in
> progress at the time of writing**, so the Tauri exe has **not yet been
> built green or memory-measured**; the Electron baseline for comparison
> is **385 MiB private** (T84, 60-second idle,
> `ci-logs/memory-electron-baseline.json`), and the
> [measurement protocol](#memory-rationale-and-measurement-protocol) below
> must be run before quoting any saving. Fixes landed after `6c1558c`
> (T448 segment join, T447/T455 audio guards, T453 keychain fail-closed,
> T456 trivial warnings) are **in the working tree, pending commit**, and
> are not yet CI-verified (run 10 pending). Until the `tauri-desktop`
> build is green and the install / launch / export smoke passes, every
> “Implemented” entry below means file/registration presence only —
> **not runtime-verified**.

Related docs:

- `apps/desktop-tauri/README.md` — scaffold scope, structure, `frontendDist`
  and ffmpeg-sidecar staging notes.
- `docs/TAURI_MIGRATION.md` (T1) — Phase A/B/C gap map and parity tracking.
- `docs/BUILDING.md` — Electron/web/Android builds and the `v*` release flow.

## How Tauri builds and releases work

### Workflow at a glance

| | |
| --- | --- |
| Workflow | `.github/workflows/tauri-desktop.yml` ("Tauri Desktop (Rust)") |
| App scaffold | `apps/desktop-tauri` (`src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`) |
| Runner | `windows-latest`, 90-minute timeout |
| Toolchains | Node 22 + pnpm (version from root `packageManager`); Rust stable, target `x86_64-pc-windows-msvc` |
| Bundles built | `pnpm exec tauri build --bundles nsis,msi` (manual `tauri build`, not `tauri-apps/tauri-action`) |
| Publish behaviour | **Never publishes automatically.** Tag builds only ever create/update a **draft** GitHub release; a maintainer reviews and publishes manually. |

The workflow mirrors `.github/workflows/release.yml` (Electron) and
`.github/workflows/android.yml` deliberately: manual `gh release` steps,
draft-only releases, and artifact staging with checksums you can verify
before publishing.

### Triggers: `workflow_dispatch` vs `tauri-v*` tags

| Trigger | Result |
| --- | --- |
| `workflow_dispatch` from a branch, `release=false` (default) | Build only. Uploads the workflow artifact `tauri-windows-x64` (7-day retention). **No draft release is created.** |
| `workflow_dispatch` from a branch, `release=true` | Build only, plus a warning. Draft creation is a no-op from a non-tag ref — dispatch from a `tauri-v*` tag to cut a release. |
| `workflow_dispatch` from a `tauri-v*` tag ref, `release=true` | Build, create/reuse the draft release for that tag, upload assets to it. |
| Push of a `tauri-v*` tag | Build, create/reuse the draft release for that tag, upload assets to it. |

`tauri-v*` is its **own tag namespace**, independent of the Electron `v*`
tags: pushing `v2.0.2` triggers the Electron release workflow, pushing
`tauri-v2.0.2` triggers this one. Example for the current scaffold version:

```bash
git tag tauri-v2.0.2
git push origin tauri-v2.0.2
```

On a `tauri-v*` tag push, `tauri-desktop.yml` fails fast with its
“Verify Tauri version matches tag” step (PowerShell/`pwsh`, right after
checkout) if the tag version does not match the version sources in the
[version-bump checklist](#version-bump-checklist) below — the same guard
pattern Electron's `release.yml` uses. The guard runs on tag push only
and is skipped on `workflow_dispatch`, so check the list manually before
dispatching from a tag with `release=true`.

### Version bump checklist

Before tagging a Tauri release, set every version below to the same
`X.Y.Z` and tag in the `tauri-vX.Y.Z` format:

- [ ] `apps/desktop-tauri/src-tauri/Cargo.toml` — `[package]` `version`
- [ ] `apps/desktop-tauri/src-tauri/tauri.conf.json` — `version`
- [ ] `package.json` versions — `apps/desktop-tauri/package.json` `version`
  and the repo-root `package.json` `version` (the repo keeps the version in
  sync across its `package.json` files — see `docs/BUILDING.md`)
- [ ] Tag `tauri-vX.Y.Z`, e.g.
  `git tag tauri-v2.0.2 && git push origin tauri-v2.0.2`

The “Verify Tauri version matches tag” step parses the `tauri-vX.Y.Z` tag
on tag pushes and fails with a per-file mismatch message if any version
above differs from the tag (or cannot be read); it is skipped on
`workflow_dispatch`.

### What the workflow does

1. **Install** — `pnpm install --no-frozen-lockfile`. (Not `--frozen-lockfile`
   yet: `apps/desktop-tauri` was added without regenerating the root lockfile.
   Switch back once the lockfile regen is committed — see the comment in the
   workflow.)
2. **WASM** — `pnpm build:wasm` (gitignored outputs are absent on a fresh
   checkout).
3. **Renderer** — `OPENREEL_DESKTOP=1 pnpm --filter @openreel/web build`
   (step-level env, `NODE_OPTIONS=--max-old-space-size=6144`), writing to
   `apps/web/dist`. The workflow then verifies `apps/web/dist/index.html`
   exists, because `frontendDist` must point at a populated directory.
4. **ffmpeg sidecar staging** — copies the Electron-fetched binary
   `apps/desktop/resources/bin/win32-x64/ffmpeg.exe` (fetching it via
   `pnpm --filter @openreel/desktop fetch:ffmpeg` first if missing) to the
   target-triple-suffixed name the Tauri bundler requires:
   `apps/desktop-tauri/src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe`.
   See “ffmpeg sidecar staging” in `apps/desktop-tauri/README.md`.
5. **Rust** — `dtolnay/rust-toolchain@stable` with target
   `x86_64-pc-windows-msvc`, with the Cargo registry/`target` dir cached
   keyed on `Cargo.lock` (either `apps/desktop-tauri/Cargo.lock` or
   `apps/desktop-tauri/src-tauri/Cargo.lock`).
6. **Icons** — `pnpm exec tauri icon ../desktop/build/icon.png` from
   `apps/desktop-tauri`, then verifies `src-tauri/icons/icon.ico` was
   generated. `tauri build` fails without it; the committed scaffold only
   carries `icons/icon.png`.
7. **Bundle** — `pnpm exec tauri build --bundles nsis,msi` from
   `apps/desktop-tauri` (`CI=true`, `OPENREEL_DESKTOP=1` repeated so a future
   `beforeBuildCommand` would inherit desktop mode).
8. **Stage + checksums** — copies the installers/raw exe flat into
   `tauri-artifacts/` and writes `SHA256SUMS.txt` over the bare filenames.
9. **Draft release (tag builds only)** — `gh release create --draft
   --generate-notes --verify-tag` if the release for the tag does not exist
   yet, verifies it is still a draft, then `gh release upload --clobber`.

### Draft-release assets

For every tag build the draft release receives (names are the bundler's;
globs are the workflow's):

| Asset | What it is | Source in the workflow |
| --- | --- | --- |
| NSIS installer `*.exe` | **The file end users download and run** (Windows installer, x64) | `src-tauri/target/release/bundle/nsis/*.exe` |
| MSI installer `*.msi` | Windows Installer package, also staged by the current workflow | `src-tauri/target/release/bundle/msi/*.msi` |
| Raw app `*.exe` | The unbundled Tauri app executable (no installer; not a substitute for the NSIS install) | `src-tauri/target/release/*.exe` |
| `SHA256SUMS.txt` | SHA-256 checksums of the staged `.exe`/`.msi` files, bare filenames | generated in `tauri-artifacts/` |

> Note: older planning shorthand described the release as “NSIS exe + raw
> exe + SHA256SUMS”. The workflow **as committed also builds and uploads the
> MSI** (`--bundles nsis,msi`). Treat `.github/workflows/tauri-desktop.yml`
> as the source of truth for the asset list; if that line ever drops the
> MSI, update this table in the same change.

Verify a download against `SHA256SUMS.txt` before running it, e.g. in
Git Bash: `sha256sum -c SHA256SUMS.txt`, or in PowerShell compare
`(Get-FileHash <file> -Algorithm SHA256).Hash` with the listed digest.

### Draft-release review checklist

Before publishing a `tauri-v*` draft manually:

1. Asset names match the table above (NSIS exe present, raw exe present,
   `SHA256SUMS.txt` present — plus the MSI if that run produced one).
2. `SHA256SUMS.txt` digests match the downloaded files.
3. The unsigned-build note (below) is in the release body, SmartScreen
   instructions included.
4. Smoke-launch the NSIS install on a clean-ish Windows machine: window
   opens, editor loads, an export exercises the ffmpeg sidecar. (Launch the
   raw exe in place as well, but do not treat it as a portable substitute
   for the installer.)
5. Confirm you are publishing the **Tauri** `tauri-v*` draft, not an Electron
   `v*` release (different product name/identifier — see Rollback).

## Signing: unsigned sideload, like the Electron build

`tauri-desktop.yml` wires up **no code-signing secrets** — the build is
**unsigned**, exactly like the default Electron Windows build when
`WIN_CSC_LINK`/`WIN_CSC_KEY_PASSWORD` are unset (see `docs/BUILDING.md`).
Consequences, to state plainly in every Tauri release body:

- Windows SmartScreen will likely show “Windows protected your PC” on first
  run of the NSIS/MSI/raw exe. That is expected for an unsigned sideload
  build: only continue from the release page you trust — **More info → Run
  anyway**.
- There is no Tauri updater feed in the scaffold (`tauri.conf.json` has no
  updater block), so updates are manual: download a newer installer from a
  newer `tauri-v*` release and run it, same posture as this fork's Electron
  build.
- The ffmpeg sidecar is **not** separately signed (the Electron macOS build
  signs its bundled ffmpeg only as part of a signed app bundle; there is no
  equivalent step here).

If Authenticode signing is ever added, do it as its own reviewed change:
secrets, signing step, and a rewrite of this section — do not silently start
signing in an unrelated PR.

## Local development (future — Cargo is absent locally by design)

**Cargo is not installed on the current dev machine, by design.** `cargo`
and `rustc` are absent from `PATH` here, so no local Tauri compile is
expected or possible yet; the GitHub workflow above is the way Tauri builds
today. The commands below are the documented **future** local flow for the
day someone deliberately installs a Rust toolchain.

Prerequisites (future): Node 22 + pnpm, Rust stable with the
`x86_64-pc-windows-msvc` target (and, for the Cargo form, the Tauri CLI as a
Cargo subcommand), plus per the steps below a built renderer and a staged
ffmpeg sidecar.

```bash
# 1. JS deps + WASM (repo root)
pnpm install
pnpm build:wasm

# 2. Renderer in desktop mode -> apps/web/dist (frontendDist target)
#    PowerShell: $env:OPENREEL_DESKTOP = "1"   (posix: OPENREEL_DESKTOP=1)
pnpm --filter @openreel/web build

# 3. Stage the ffmpeg sidecar under its target-triple name
pnpm --filter @openreel/desktop fetch:ffmpeg
# copy apps/desktop/resources/bin/win32-x64/ffmpeg.exe to
# apps/desktop-tauri/src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe

# 4. Icons (CI does this too; tauri build fails without icon.ico)
#    from apps/desktop-tauri:
pnpm exec tauri icon ../desktop/build/icon.png

# 5. Dev: Tauri window against the Vite dev server (devUrl http://localhost:5173
#    in tauri.conf.json; there is no beforeDevCommand, so run the web dev
#    server yourself first with `pnpm dev` at the root)
pnpm --filter @openeditor/desktop-tauri dev        # runs `tauri dev`
# equivalent spellings, from apps/desktop-tauri:
#   pnpm exec tauri dev
#   cargo tauri dev                                 # future, once Cargo exists locally

# 6. Bundled local build (no installer publish; mirrors CI step 7 values)
#    from apps/desktop-tauri:
pnpm exec tauri build --bundles nsis,msi
```

## Parity status (per T1 namespace, snapshot 2026-12-14)

Status legend (Tauri side, audited against files on disk, not runtime
behaviour): **Implemented** = Rust `#[tauri::command]` file present in
`apps/desktop-tauri/src-tauri/src/commands/` (or `src-tauri/src/`) **and**
listed in the single `generate_handler!` in `src/lib.rs` at snapshot time;
**Stub/degraded** = commands registered but partial, deliberately inert,
plaintext/insecure stand-in, or defined in Rust but not yet registered in
`lib.rs` (therefore not invocable); **Pending** = no Rust command — the
bridge (`apps/web/src/desktop/tauri-bridge.ts`) has no backend for it
(`invokeOrUnavailable(...)` → structured `unavailable: <name>` error, or a
frontend-only stub). “Implemented” here does **not** mean runtime-verified:
no local Cargo build was run for this audit (Cargo is absent locally by
design, see above), and several modules say so in their headers.

Bridge shape coverage: **158/163** callable `window.openreel` methods have a
shim entry (T29); the remaining 5 are shape-present without a registered
Rust backend — do not read 158/163 as 158 working Rust commands.

Command inventory at snapshot (T801/T843 recount, 2026-12-14, basis HEAD
`59fb03c`, re-verified at HEAD `5dacf27` — the Tauri tree is unchanged
between them; regex parse of the single `generate_handler!` list in
`src/lib.rs` vs `#[tauri::command]` definitions under `src-tauri/src/`,
searching forward past intervening attribute lines such as
`#[allow(clippy::too_many_arguments)]` between the attribute and `fn` —
a next-line parser misses 7 commands that way): **210 defined
occurrences / 210 unique fn names, and 210 registered** (210 handler
entries, no duplicates, **0 registered-but-undefined** and **0
defined-but-not-registered**). Raw text search finds 212
`#[tauri::command]` strings; the 2 extra are doc-comment mentions
(`lib.rs`, `export_args.rs` header), not definitions. The dead
`commands::system::cloud_fetch` stub is a plain (non-command) fn, so it
is not a duplicate definition; the functional
`commands::cloud::cloud_fetch` is the registered one. 0 orphan module
files — every on-disk command module is declared in `commands/mod.rs`,
including `media_ops`; some modules additionally carry
not-yet-`#[tauri::command]` helper fns (see the `mcp` row).
Re-run the recount before quoting these numbers — counts moved
repeatedly during 2026-12-14 as integration waves landed. The old
“only `ping` is registered” scaffold note is obsolete, plus the
`dialog`, `shell`, and `single-instance` plugins.

> **Post-T100 wiring update (2026-12-14, T60 + T245 recount):** since the
> T100 recount below, `export_probe.rs` (9 registered), `mcp_files.rs`
> (8 registered incl. `mcp_get_policy`/`mcp_set_policy` T89,
> `mcp_test_connection`, `mcp_get_client_status`), `plughost_probe`,
> `export_segments_join` (T76; `export_segments.rs` now 9 registered incl.
> `export_segments_complete_segment` T251), and `fonts_brotli_decompress`
> (T68), `microphone_open_settings` (`services.rs`, now 14 registered),
> the 8 `media_ops` commands, and `mcp_ready` (`mcp.rs`, now 4 registered)
> have all landed in `lib.rs`. Conversely `linked_comp_post`,
> `plughost_cancel`/`plughost_unblock`, and `plughost_live_set` were
> defined in Rust but not yet registered at that snapshot; all four are
> now registered — see the updated inventory above (`linked_comp_post`
> at `lib.rs:404`, called via `invokeOrUnavailable` in the bridge).
> Re-grep before quoting any count in the two T100 paragraphs / inventory
> above; this snapshot is dated 2026-12-14 and these counts were still
> moving on that day.

Bridge recount (T801/T843, same methodology, HEAD `5dacf27` as above,
`apps/web/src/desktop/tauri-bridge.ts` only): 162
`inv`/`invokeOrUnavailable` call sites, 154 unique command names. Plain
`inv(...)` — 128 sites / 120 unique, **120 matched** to registered
commands, **0 with no registered backend**. `invokeOrUnavailable(...)` —
34 sites / 34 unique, **34 matched**, **0 with no registered backend**
(the wrapper is now transparent on success for every name it carries;
it only shapes the not-found error). **154/154 unique bridge names match
a registered command; 0 missing.** 56 registered commands are not
invoked from `tauri-bridge.ts`; 9 of those are invoked elsewhere in
`apps/web/src` (`asset_allow_directory`/`asset_allow_file` via
`tauri-asset.ts`, `plughost_live_open`/`plughost_live_send` via
`plughost-tauri-live.ts`, `menu_set_labels` via `DesktopApp.tsx`,
`export_build_args`/`export_segments_complete_segment`/`fs_copy_file`
via the Tauri export/segment backends, and `segment_worker_open` via
`parallel-segment-export.ts`), leaving **47 registered commands with no
JS invoke site in `apps/web/src`** (JS-uncalled, final tier). The
inv/`invokeOrUnavailable` split no longer indicates a missing backend —
every name on both wrappers is registered. This invoke-name metric is
separate from the T29 158/163 shape-coverage count above; neither
implies runtime verification.

| Namespace (T1 §, methods) | Electron (`apps/desktop`) | Tauri status | Rust file(s) / notes |
| --- | --- | --- | --- |
| `fs` (§1.1, 17) | Done | **Implemented** (degraded in part) | `commands/fs.rs` (28 cmds registered incl. `fs_lock_project`/`fs_unlock_project`, aliases/extras beyond preload). Remaining gap: `pathForFile` has no Tauri equivalent (bridge returns `""`; dialog/drag-drop paths are the workaround). |
| `export` (§1.2, 12) | Done | **Stub/degraded** | `commands/ffmpeg.rs` (`export_start`/`export_cancel`), `export_pipe.rs` (4 frame-pipe cmds), `export_args.rs` (1 argv builder), `export_probe.rs` (9 registered: source/GOP/audio probes, Dolby encode, staged-WAV write/chunk/finish). Still deferred in `export_probe.rs` header: `prepareAudioCopy` validates then declines (`{declined: "unavailable: …"}`) and `copyRun` always errors `unavailable:` (smart-render session not ported); staged-WAV registry integration caveats in that header; no MessagePort transfer — bridge `export.start` resolves `{jobId}` only, so the Electron frame backend stalls until its Tauri transport is used end-to-end. |
| `probeHardware` (§1.3, 1) | Done | **Stub/degraded** | `commands/ffmpeg.rs::probe_hardware` registered, but returns encoders only (`gpuName: ""`, no cpu/memory/GPU list per its header). |
| `mcp` (§1.4, 10) | Done | **Stub/degraded** | `src/mcp.rs` (4 registered: `mcp_get_status`/`mcp_rotate_token`/`mcp_respond`/`mcp_ready`; loopback server started in `lib.rs` setup) + `commands/mcp_files.rs` (8 registered incl. `mcp_app_info`, `mcp_files_resolve`(+alias), `mcp_files_place_output`, `mcp_get_policy`/`mcp_set_policy` (T89), `mcp_test_connection`, `mcp_get_client_status` — all listed in `lib.rs`). Remaining gap: policy roots do not yet include open-project/watch roots (see `mcp_files.rs` header). |
| `watchFolders` (§1.5, 8) | Done | **Stub/degraded** | `commands/media.rs`: `watch_list`/`add`/`remove`/`set_enabled` + `watch_folders_update`/`pick_output`/`retry`/`clear_finished` (+aliases, 24 cmds total in file) registered at snapshot, poller started in `lib.rs` — semantics remain degraded per header: ingest batches parked (emit-only, no open-project context); export/render now rendered by the poller itself (simplified libx264 lane, folder preset or defaults, source moved to `done/`/`failed/`) with project files, progress reporting and the `wav` preset still unported; ledger keyed by path, with fingerprint dedupe (in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): the handled-version check adds a content fingerprint (size + FNV-1a of the first/last 256 KiB — Electron's sample shape with a std hash instead of SHA-1) to the fast (size, mtime) match, so an mtime-only touch is absorbed (ledger mtime refreshed, no re-emit/re-render) while a same-size content edit still re-emits as `"changed"`; legacy entries without a fingerprint fall back to path+size, and duplicate content under a new name still re-emits (Electron fingerprints across names). |
| `mediaBrowser` (§1.6, 9) | Done | **Implemented** | `commands/media.rs` (24 cmds total for this + ingest-stat + watch): `media_places`/`media_list`/`probe_media`/`media_thumbnail` + `media_browser_probe_clip`/`filmstrip`/`preview`/`prepare_import`/`read_xmp`/`write_sidecar` registered at snapshot. |
| `ingest` (§1.7, 15) | Done | **Implemented** (degraded in part) | `commands/ingest.rs` (11 registered: resolve/proxy-enqueue·list·cancel·retry·ack·concurrency/copy/pick/scan) + `media.rs::ingest_stat`/`ingest_read_bytes` for `stat`/`readProxy`. Deliberate deltas in header: no ffmpeg priority lowering; stale-`.part` sweep by mtime only. |
| `projectManager` (§1.8, 4) | Done | **Stub/degraded** | `commands/project.rs` (3 of its 5 cmds): `project_estimate`/`project_start`/`project_cancel` registered — copy/collect plus simplified transcode/proxy/trim ffmpeg lanes are present (per `project.rs` header; trim errors honestly before creating `targetDir` when no clip ranges exist), but still a skeleton vs Electron: no ffprobe planning/`planProjectManager` (estimate reports on-disk source sizes, flagged via its `note`), no disk guard (still a gap — Electron refuses when free space < 1.25× estimate + 8 MiB; std has no portable free-space API), and no structured `applyPlan` rewrite. Token rewrite landed (T471, in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): path rewriting replaces only whole quoted JSON string tokens exactly equal to a produced file's old path (canonical serde escaping, single left-to-right pass), so a path occurring inside a longer sibling path or free-text value is left alone — a path stored with non-canonical escapes (`\/`, `\uXXXX`) would be missed, and trim `inPoint`s are not offset-adjusted. |
| `win` (§1.9, 4) | Done | **Implemented** | `commands/window.rs` (10 registered; minimize/toggle-maximize/close/is-maximized, +drag/title/focus extras). |
| `media` (§1.10, 9) | Done | **Implemented** (degraded in part) | `commands/media_ops.rs` (8 registered: `media_generate_proxy`, `media_transcode`, `media_extract_audio_wav`, `media_develop_raw_still`, `media_fetch_url`, `media_native_probe`/`native_frame`/`native_stats` — all listed in `lib.rs` at snapshot). Header caveats: `media_fetch_url`/`media_native_frame` byte bodies need bridge `Uint8Array` conversion; native frame is one-shot-per-miss (not Electron's persistent decode streams); RAW stills fall back to ffmpeg off macOS. Exception (unchanged): `probeAudioStreams` rides `probe_media` (bridge comment) — not `media.*` parity. |
| `plugins` (§1.11, 4) | Done | **Implemented** | `commands/plugins.rs` (7 registered: `plugins_list`/`put`/`remove`/`reveal_folder` + `list_info`/`set_enabled`/`open_folder` extras). |
| `plughost` (§1.12, 14+1) | Done | **Stub/degraded** | `commands/plughost.rs` (9 defined, all 9 registered incl. `plughost_probe`/`plughost_unblock`/`plughost_cancel`: helper-path/scan/describe/render/ui-spawn/ui-kill) + `plughost_live.rs` (5 defined, all 5 registered incl. `plughost_live_set`) — registration verified against `lib.rs` on the current tree (see the T801/T843 inventory recount above). Cancel remains a between-blocks flag and live-set merges direct params only (no lane automation, no in-flight interruption). Bridge mapping fixed (T472, in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): `plughost.render` nests Electron's flat `{jobId, pluginId, …}` under `request` (jobId reachable via either slot), converts `Float32Array` channels to `number[][]` for `Vec<Vec<f32>>`, and maps Rust `{available, ok, kind?, channels}` onto Electron's `RenderOutcome` — failure (including missing helper) becomes `{ok: false, kind, message}` with no result, so dry echoed channels can never be mistaken for a successful render. Remaining gaps in headers: no scan-probing/blocklist parity, no render progress, UI stdout events not forwarded, Windows helper UI is a stub (inert); live path is one-plugin-per-session. Missing helper ⇒ structured bypass (by design), but that is not parity. |
| `aurora` (§1.13, 7) | Done | **Stub/degraded** | `commands/aurora.rs` (6 registered) is a parity stub by its own header: `aurora_probe` → `{available:false}`, all render/session commands reject `AuroraUnavailable`, no session event streams, no native renderer bundled (`resources: []`). Safe only because callers fall back to the JS renderer. Bridge Error normalization (in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): `startSequenceSession` normalizes the structured `AuroraUnavailable` rejection to an `Error` carrying `message`/`code`/`reason` (Electron `Error(string)` shape, so queue callers surface the unavailable reason instead of a generic failure) — deliberately not a resolve-decline, since that caller requires `{sessionId}` and would hang awaiting events from a session that never started. |
| `cloud` (§1.14, 1) | Done | **Implemented** | `commands/cloud.rs::cloud_fetch` (1, registered; functional BYOK proxy replacing the dead `system.rs` stub). Caveat inherited from `services.rs`: keys resolve OS-keyring-first (`keyring` 3.6.3, Windows Credential Manager/DPAPI, gated by `keychain-index.json`); pre-existing legacy plaintext in `openreel-keys.json` is a read-only fallback/migration source only — `set` fails closed on keyring error, so no new plaintext is written (see `keychain`). |
| `crash` (§1.15, 1) | Done | **Implemented** | `commands/system.rs::crash_report` registered (local-only log; `install_crash_hook` called in `lib.rs` setup). Matches the fork’s local-only Electron behaviour; no network collector. |
| `updater` (§1.16, 3) | Done (disabled) | **Stub/degraded** | `commands/system.rs` (3 registered) is hard-disabled by design: status always `disabled`, download/install always error, `onStatus` is a frontend no-op — mirrors Electron `updatesEnabled=false`; there is no Tauri updater feed. |
| `lifecycle` (§1.17, 2) | Done | **Implemented** | `commands/window.rs::lifecycle_reply`/`lifecycle_flush_reply` registered; builder-wide close guard + quit routing wired in `lib.rs` (`on_window_event`, `ExitRequested`). |
| `exportSegments` (§1.18, 8) | Done | **Stub/degraded** | `commands/export_segments.rs` (9 registered session-store cmds incl. `export_segments_join` (T76) and caller-reported `export_segments_complete_segment` (T251)) + `segments.rs` (4 spawn/join/cancel/plan-check) + `windows_aux.rs::segment_worker_open`. Gaps in header: `start` now opens worker windows best-effort (T102); no encoder probing/`resolveExportArgs`; simplified tiling (no clip/history cuts); join gates on completion for planned sessions but verifies no per-segment frame counts. T448 (in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing) adds the Electron `buildAssembleArgs` join extras that apply here — validated `start.chaptersMetadata` muxed as chapters, `-tag:v hvc1` for HEVC, `-video_track_timescale` pinned to the frame grid, and the session WAV re-encoded (AAC clamped 32..512k, `pcm_s24le` for ProRes) instead of stream-copied PCM (plus the T447 refusal of an expected-but-unfinished WAV) — but not Dolby/smart-audio copy, caption inputs, or start timecode, and non-ProRes segments still go through the concat demuxer rather than Electron's byte-append (boundary drift unverified); the separate `segments::segment_join` remains concat-demuxer video-only (no audio/chapters/tag/timescale args; MXF OP-Atom unsupported). |
| `linkedComp` (§1.19, 3) | Done | **Stub/degraded** | `commands/windows_aux.rs`: `linkedcomp_open`/`linkedcomp_close` registered; `linked_comp_post` defined there (hub relay + envelope validation) is now **registered** in `lib.rs:404` and called by the bridge fire-and-forget via `invokeOrUnavailable` (caught, `tauri-bridge.ts:1856`). |
| `renderCache` (§1.20, 13) | Done | **Implemented** | `commands/render_cache.rs` (12 registered: consolidated `rendercache_get_settings`/`set_settings`/`dir`/`stats`/`clear` plus `render_cache_open`/`put`/`get`/`delete`/`list`/`stat`/`pick_scratch`, covering all 13 preload methods at snapshot). |
| `rigging` (§1.21, 2) | Done | **Implemented** (degraded in part) | `commands/rigging.rs` (4 registered incl. aliases `rigging_probe`/`rigging_rig`): probe + headless Blender rig, structured failures. Failure envelopes refined (in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): an https model URL now fails pre-flight — before the Blender probe, with case-insensitive scheme checks — with the structured `MODEL_DOWNLOAD_FAILED` envelope instead of being masked by `BACKEND_UNAVAILABLE` on a stock install (and the probe now lists the attempted Blender candidates). Gaps unchanged: https model URLs still fail (std-only HTTP, no TLS — pass a local path or `file://` URL); bundled Blender is gitignored/not bundled by `tauri.conf.json` (integrator must bundle it). |
| `keychain` (§1.22, 3) | Done | **Implemented** (degraded in part) | `commands/services.rs` (14 cmds registered; `keychain_get`/`set`/`delete` + extras) — OS keyring primary via `keyring` 3.6.3 (Windows Credential Manager/DPAPI via the `windows-native` feature, service `OpenEditor`), gated by `keychain-index.json` (ids only); legacy `openreel-keys.json` is read/migration-only and `set` fails closed on keyring error (index insert rolled back, no plaintext write, error returned), matching Electron `safeStorage` refusal. Electron-stored keys do not carry over. Re-verified not regressed against the current tree (in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): `keychain_set_locked` still rolls back the index insert and returns `Err` on keyring failure with no plaintext write (fail-closed test present in `services.rs`). |
| `fonts` (§1.23, 1) | Done | **Implemented** | `commands/fonts.rs::fonts_brotli_decompress` (T68; 1, registered; 64 MiB caps mirrored). Note `services.rs::fonts_list` is a Tauri-only extra listing, not the Electron `brotliDecompress`. |
| `samples` (§1.24, 2) | Done | **Implemented** | `commands/services.rs::samples_list`/`samples_get` registered. |
| `language` (§1.25, 1) | Done | **Stub/degraded** | `commands/services.rs::language_set` (+`language_get`) registered and persists `language.json`, but the Electron side effects — dictionary load and native-menu rebuild — are not ported (`menu.rs` header: localisation TODO). |
| `ollama` (§1.26, 1) | Done | **Implemented** | `commands/services.rs::ollama_probe` registered (loopback HTTP probe; chunked-body handling is best-effort per header). |
| `microphone` (§1.27, 3) | Done | **Implemented** (degraded in part) | `commands/services.rs::microphone_permission_status`/`_request`/`_open_settings` registered — Windows WinRT status is now real (in tree `2e8a104`+`18d2363`, CI run 11+ pending at writing): `DeviceAccessInformation.CreateFromDeviceClass(AudioCapture)` (the same API Electron's `getMediaAccessStatus` uses on win32) via the `windows` crate, mapped `Allowed`→`granted`, `DeniedByUser`→`denied`, `DeniedBySystem`→`restricted`, unspecified→`not-determined` (WinRT failure falls back to `granted`, like Electron, so recording is never blocked on a bridge hiccup), and Windows `request` simply re-queries (Electron's win32 path triggers no prompt either). Remaining degraded part: macOS status is still the stub `"not-determined"` (no AVFoundation binding) and non-Windows `request` shows an informational dialog that grants nothing; `open_settings` opens the OS privacy-settings pane. |
| `onboarding` (§1.28, 2) | Done | **Implemented** | `commands/onboarding.rs` (6 registered: `onboarding_get_state`/`set_state` for `get`/`set`, + skip/complete/automation extras). |
| `automation` (§1.29, value) | Done | **Stub/degraded** | `commands/onboarding.rs::onboarding_automation`/`automation_invoke` registered, but Tauri invoke is async-only: the synchronous preload boolean cannot be reproduced 1:1 (bridge must await/stamp it before first render). |
| `openFiles` (§1.30, 2) | Done | **Implemented** | `src/openfiles.rs::openfiles_take_queued` registered; argv scan + single-instance forwarding + `openfiles://opened` emit wired in `lib.rs`. macOS `open-file` delivery has no direct equivalent (T1 §4.8). |
| `onMenuAction` (§1.31, 1) | Done | **Implemented** (event) | `src-tauri/src/menu.rs` (1 registered cmd, `menu_set_labels`) builds the native menu in `lib.rs` and re-emits actions as the `menu://action` event (bridge listens). Localisation rebuild gap is counted under `language` above. |
| `appleSiliconDownload` (§1.32, value) | Done | **Pending** (frontend-only) | No Rust command; bridge sets `appleSiliconDownload: undefined` (native arm64 build ⇒ permanently undefined per T1 §1.32 — shape parity only). |
| `publicOrigin` (§1.33, value) | Done | **Implemented** (frontend-only) | No Rust command needed: bridge sets the identical constant `"https://openreel-3pq.pages.dev"` synchronously at install. |
| `platform` (§1.34, value) | Done | **Implemented** (frontend-only) | No Rust command needed: bridge sets the literal `"desktop"` synchronously (plus a Tauri marker), preserving the ~40 `platform === "desktop"` gates. |

Reading the table: Electron stays canonical until every **Stub/degraded**
and **Pending** row above is cleared *and* runtime-verified (install,
launch, export smoke per the draft-release checklist) — file presence in
this snapshot is not that verification. Tauri-only inventory with no T1
preload counterpart (not rows above): `assets.rs` (`asset_allow_*`,
2), `paths.rs` (2), `ping` (1), and the extra commands inside `fs.rs`/
`services.rs`/`plugins.rs` noted per row.

### Ready-for-CI checklist (T100, 2026-12-14; updated T380, T464)

CI state (T464): `.github/workflows/tauri-check.yml` runs 1–3 failed at
the renderer `tsc --noEmit` step (25 → 8 → 2 TS errors; fixes via
**T321/T351/T234** and **`7fe5e19`**), and later runs triaged the
first Cargo compile/test failures. **Run 8 (`6fa67f0`) was SUCCESS on
all steps, and run 9 (`6c1558c`) was SUCCESS (T443)** — Cargo compile
and `cargo test` (184 tests + doctests) are proven on the committed
tree, and the generated `Cargo.lock` was committed in `6c1558c` (see
the checked bullet below). **`tauri-desktop` run `49192091818` was
dispatched and in progress at the time of writing** — the exe /
NSIS + MSI bundle build is not yet proven green. Fixes landed after
`6c1558c` (T448 segment join, T447/T455 audio guards, T453 keychain
fail-closed, T456 trivial warnings) are **in the working tree, pending
commit**, and have not yet run in CI; committing them and a green
run 10 are pending (see below). (Separate workflow: the Android tag
`android-v2.0.2` was pushed, its build failed on a transient Maven 429,
and a rerun is pending (T457).)

Checked against current code:

- [x] **T71 `assets.rs` trait (+ Cargo feature) — FIXED.**
  `app.asset_protocol_scope()` needs the Cargo feature (conf alone is
  insufficient): `Cargo.toml` now has
  `tauri = { version = "2", features = ["protocol-asset"] }`, and
  `tauri.conf.json` carries `withGlobalTauri: true` +
  `assetProtocol.enable`/scope. (Was a hard E0599 at audit start.)
- [x] **T72 `plughost_live` Clone — FIXED/avoided.** Event payloads
  `LiveBlockEvent`/`LiveStatusEvent` derive `Clone + Serialize` (as
  `emit` requires); `HelperFailure` is `Debug`-only and never cloned
  (send sites construct fresh errors); sessions are shared as
  `Arc<LiveSession>` and `PlughostLiveState` is `Default` over an `Arc`
  map. No `.clone()` on a non-`Clone` type found by grep.
- [x] **T73 `fs` dialog builder — FIXED/appears correct.**
  `apply_dialog_options` consumes `FileDialogBuilder<R>` by value and
  reassigns through `set_title`/`set_directory`/`set_file_name`/
  `add_filter`; `DialogExt` is imported and the dialog plugin is
  registered in `lib.rs`. Residual risk is ordinary first-compile noise.
- [x] **Media braces — FIXED on `main`.** The brace/syntax errors in
  `commands/media.rs` are fixed on `main` and are no longer a
  first-compile blocker for that file.
- [x] **Handler completeness 210/210 (T801/T843 recount, HEAD `5dacf27`)
  — CHECKED.** The single `generate_handler!` in `src/lib.rs` lists 210
  registered commands and every one is defined (0 registered-but-undefined,
  0 defined-but-not-registered; regex parse skipping intervening
  `#[allow(...)]` lines — see Parity status). Re-run the recount before
  tagging in case a later wave drifts the count.
- [x] **Renderer `tsc` errors, runs 1–3 — FIXED, verified green in
  runs 8–9.** Run 1's 25 errors and run 2's remaining 8 (segment test,
  T321/T351/T234) led to run 3; run 3's 2 errors are fixed in
  `7fe5e19` (`shareHint` used at `export-delivery.ts:238`, stems cast
  at `stems-job-runner.ts:121`). Runs 8 (`6fa67f0`) and 9 (`6c1558c`)
  passed all steps, including the renderer `tsc --noEmit` step.
- [x] **Cargo compile + `cargo test` — PROVEN (runs 8–9).** Run 8
  (`6fa67f0`) SUCCESS on all steps; run 9 (`6c1558c`) SUCCESS (T443).
  `cargo test` green: 184 tests + doctests. The first-compile/test
  error tail from the intervening runs was triaged in those runs'
  fix commits. (Post-`6c1558c` working-tree fixes below are not
  covered by runs 8–9.)
- [x] **Cargo.lock committed (`6c1558c`).**
  `apps/desktop-tauri/src-tauri/Cargo.lock` — 481 packages, `tauri`
  2.13.1, SHA-256
  `68F2CD07AEE71A90F45143BACE0037692BB4E09B87EFC56231CB08890E81862A`,
  committed from green run 8.

Pending, in order — commit post-`6c1558c` fixes → run 10
`tauri-check` green → `tauri-desktop` build green → smoke + RAM:

- [ ] **Commit post-`6c1558c` fixes + run 10 green.** T448 (segment
  join: AAC re-encode / chapters / `hvc1` / timescale), T447/T455
  (audio guards), T453 (keychain fail-closed), and T456 (trivial
  warnings) are **in the working tree, pending commit** at the time of
  writing and have not run in CI. Commit them, then redispatch
  `tauri-check` as run 10 and require it green before treating them
  as verified.
- [ ] **`tauri-desktop` build green — run `49192091818` IN PROGRESS
  at the time of writing.** Dispatched from the committed tree to
  build the exe / NSIS + MSI bundles via
  `.github/workflows/tauri-desktop.yml`; only a green result proves
  the bundle build. (That run predates the pending commit above, so
  the post-`6c1558c` fixes still need their own `tauri-desktop` run
  after run 10.)
- [ ] **Exe smoke + RAM measure vs Electron baseline.** Smoke-launch
  the built exe (window opens, editor loads, an export exercises the
  ffmpeg sidecar), then run the
  [60-second idle measurement protocol](#memory-rationale-and-measurement-protocol)
  below and record the result against the Electron baseline of
  **385 MiB private** (T84, 60-second idle,
  `ci-logs/memory-electron-baseline.json`). The Tauri exe has not yet
  been built green (run `49192091818` in progress at writing) or
  memory-measured.
- [ ] **Registration drift guard:** re-run the recount before tagging —
  counts moved repeatedly during 2026-12-14 as modules were wired (210
  registered at the T801/T843 recount, HEAD `5dacf27`); a half-landed
  wave can reintroduce registered-but-undefined or orphan-module
  compile failures.

## Memory rationale and measurement protocol

### Why Tauri *might* use less memory — hypothesis, not a result

- **Electron** ships its own bundled Chromium and Node runtime. Every
  Electron window is (at least) a browser process, a renderer, a GPU
  process and utility processes, all from the bundled Chromium.
- **Tauri** ships a small Rust host and renders through the **operating
  system's WebView** — on Windows that is the system-installed Microsoft
  Edge **WebView2** (Evergreen) runtime, *shared* with other apps rather
  than bundled per-app. No Chromium/Node runtime is duplicated inside the
  installer.

That suggests a smaller installer and possibly lower idle memory. It is
**not** a guarantee, and no numbers are claimed in this repo until measured:

- The WebView2 renderer is still Chromium-based, and the editor's own
  JS/WASM/media working set dominates once a project is loaded, whichever
  shell hosts it.
- WebView2's shared-runtime cost is paid by the OS, not counted in the
  app's own processes — idle-RAM comparisons must state how WebView2 child
  processes were attributed (below) or they will flatter Tauri.
- Installer size and idle RAM are different claims; record both, separately.

### Expected measurement protocol (60-second idle private working set)

Run this protocol, on the same machine, before quoting any memory saving:

1. Install both builds (Electron `v*` NSIS and Tauri `tauri-v*` NSIS) at the
   same app version. Close unrelated apps (especially other WebView2 /
   Electron apps, which pollute `msedgewebview2` process lists).
2. Launch **one app at a time**. Open it to the same starting state (e.g.
   the welcome screen / a fresh empty project — whichever both builds reach
   identically), start no playback, export, or import, and leave it
   **idle for 60 seconds** with the screen on.
3. Record the **private working set after 60s idle**, summing **all**
   processes belonging to that app instance:
   - **Task Manager:** *Details* tab → right-click a column header and
     enable **Private working set** → sum the column over the app's process
     group (Electron: main + renderer(s) + GPU/utility; Tauri: app process
     + its WebView2 child processes as grouped under the app).
   - **PowerShell** (same rule, both apps; adjust names to the installed
     process names and record which PIDs you included):

     ```powershell
     Get-Process |
       Where-Object ProcessName -Match 'OpenEditor|OpenReel|electron|msedgewebview2' |
       Select-Object ProcessName, Id,
         @{Name='WorkingSetMB';    Expression={[math]::Round($_.WorkingSet64/1MB,1)}},
         @{Name='PrivateMemoryMB'; Expression={[math]::Round($_.PrivateMemorySize64/1MB,1)}} |
       Sort-Object ProcessName, Id
     ```

     (`PrivateMemorySize64` is the `Get-Process` counterpart of Task
     Manager's private-memory figure; label columns honestly in your notes
     rather than renaming one metric as the other.)
4. Repeat 3 launches per app and record the **median**, not the best run.
   Note any WebView2 processes you could not attribute to the app — if
   attribution is ambiguous, record the range instead of silently dropping
   them.
5. Log results in this table (and keep the raw per-process listing with the
   run notes):

| Run | Date / machine (Windows build) | App + version | Idle state | Summed private working set (MB) | Processes counted (names/PIDs) | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | | Electron `v…` | 60s idle, welcome screen | | | |
| 2 | | Electron `v…` | 60s idle, welcome screen | | | |
| 3 | | Electron `v…` | 60s idle, welcome screen | | | |
| 1 | | Tauri `tauri-v…` | 60s idle, welcome screen | | | |
| 2 | | Tauri `tauri-v…` | 60s idle, welcome screen | | | |
| 3 | | Tauri `tauri-v…` | 60s idle, welcome screen | | | |

Also record each NSIS installer's size (MB) from the release assets,
labelled as installer size — do not present it as a RAM measurement.

## Rollback (Electron stays until parity)

- **Electron remains in the repo until parity.** `apps/desktop` is not
  deleted, renamed, or repurposed by Tauri work; the Tauri scaffold is
  additive (`apps/desktop-tauri/` + `tauri-desktop.yml` + these docs).
- The two shells are independently releasable on separate tag namespaces
  (`v*` vs `tauri-v*`) and have distinct identities — Electron
  `video.openreel.desktop` / “OpenReel” vs Tauri `video.openeditor.desktop`
  / “OpenEditor” (`tauri.conf.json`) — so a Tauri install is not an in-place
  upgrade of the Electron app, and uninstalling one does not touch the other.
- **To roll back a Tauri release:** simply do not publish the `tauri-v*`
  draft (or unpublish/withdraw it if published in error). Users stay on the
  current Electron `v*` release. No Electron artifact, tag, or workflow is
  affected, so there is nothing to revert on the Electron side.
- **To roll back the Tauri work entirely:** revert/remove
  `apps/desktop-tauri/`, `.github/workflows/tauri-desktop.yml`, and these
  docs. `apps/desktop` must remain untouched by that revert — if a change
  to the Tauri scaffold ever requires editing `apps/desktop`, that is a
  separate, reviewed decision (and a parity-gating one), not part of a
  routine rollback.
- Replacement criteria are owned by the T1 map (`docs/TAURI_MIGRATION.md`):
  Electron is only retired once every namespace row there is `Done` on the
  Tauri side and the memory protocol above has been run and recorded.

## Troubleshooting quick hits

| Symptom | Likely cause |
| --- | --- |
| `frontendDist` / empty-window errors in CI | Renderer build step did not write `apps/web/dist/index.html` — the workflow verifies this and fails fast; check `OPENREEL_DESKTOP=1` was set. |
| `tauri build` fails on missing `ffmpeg-x86_64-pc-windows-msvc.exe` | Sidecar staging step did not run/copy — `externalBin` requires the triple-suffixed name under `src-tauri/binaries/` (see `apps/desktop-tauri/README.md`). |
| `tauri build` fails on missing `icon.ico` | Icons step (`tauri icon …`) did not run or could not find the `tauri` bin — it must run from `apps/desktop-tauri` so pnpm resolves `@tauri-apps/cli`. |
| `pnpm install` “lockfile is not up to date” elsewhere | Known interim state: the Tauri workflow uses `--no-frozen-lockfile` until the root lockfile is regenerated with `apps/desktop-tauri` included. |
| `cargo: command not found` locally | Expected today — Cargo is absent locally by design; use the GitHub workflow. |
