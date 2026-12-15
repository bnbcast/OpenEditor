# Native editor migration — web editor → `apps/native-editor`

> **Agent T507.** Feature-area migration checklist only — no code.
> This file lives at `apps/native-editor/MIGRATION.md` (repo root = the
> `openreel-video/` checkout). All `apps/web/src/…` paths below are
> repo-relative to that root. Other agents create the native crates in
> parallel in this directory; this checklist is independent of them and
> is the coordination contract for *what* gets ported, in *which*
> milestone, gated on *what*.

## 0. How to read this document

- **Per item:** web source path(s) · native milestone (`M1` scaffold …
  `M8` polish) · depends-on · verification method.
- **Depends-on shorthand.** `T503/…` = the core-extraction task (T503)
  must land that slice of logic in the native core crate(s) first —
  project/timeline model, media probe, export-arg building, audio
  graph, captions, colour, effects catalogue, plugin protocol, etc.
  `—` = pure UI/shell work that can start without T503.
  **Rule:** UI alone never marks an item done. If the behaviour lives
  in `packages/core/src/**` or `apps/web/src/services/**` /
  `stores/**`, the item is done only when that logic is extracted
  (T503) *or* reimplemented natively and proven against fixtures.
- **Verification codes.**
  `U` unit tests (port of the web `.test.*` cases) ·
  `F` fixture/golden files (project JSON, caption files, ffmpeg-arg
  snapshots, frame hashes) · `I` integration (real ffmpeg sidecar,
  MCP client, Blender probe, soak) ·
  `G` manual GUI checklist + screenshots ·
  `P` perf/memory budget.
  Most items need `U/F` **and** `G`; `I` where a sidecar/network is involved.

## 1. Repo snapshot (explored 2026-12-14)

### 1.1 Web editor — the source of truth for behaviour

| Area | Files | Size |
|---|---:|---:|
| `apps/web/src` total | 1,573 | 295,612 LOC (`.ts` 146,758 · `.tsx` 143,167 · `.css` 5,687), tests included |
| `components/` | 862 | 162,587 ts/tsx LOC |
| `components/editor/` | 724 (460 prod) | 143,774 LOC total; 115,275 prod LOC; 264 test files |
| `components/editor/inspector/` | 198 (134 prod) | 36,779 prod LOC |
| `components/editor/preview/` + `Preview.tsx` | 59 prod + 1 | 8,903 prod LOC + **`Preview.tsx` alone is 9,205 LOC** (must be decomposed before porting) |
| `components/editor/timeline/` + `Timeline.tsx` | 53 prod + 1 | 9,460 prod LOC + 1,879 LOC |
| `components/welcome/` | 26 | 5,148 LOC |
| `components/onboarding/` | 69 (50 prod) | 7,220 LOC (`agent/ ai/ learn/ pro/ shell/`) |
| `components/audio-mixer/` | 16 | 3,811 LOC |
| `services/` | 417 | 70,433 LOC (163 test files) |
| `stores/` | 100 | 22,923 LOC — incl. `project-store.ts` 4,761 LOC + `stores/project/*` slices (16 prod files) |
| `bridges/` | 24 | 8,639 LOC (playback/render/effects/media/audio-text-sync…) |
| `desktop/` (Tauri/Electron renderer shims) | 14 | 5,308 LOC — `tauri-bridge.ts` 1,947, `plughost-tauri-live.ts` 973 |
| `workers/` | 14 | whisper, diarization, scene-detection, motion/planar tracking, scopes, raw-develop… (web-worker shims — become native jobs) |
| `packages/core/src` | 1,417 (825 prod) | 345,199 LOC; 244,045 prod LOC — `video/` 176 prod files/55,970 LOC, `audio/` 124/30,406, `motion/` 75/34,713, `export/` 39, `captions/` 24, `color/` 29, `interchange/` 26… |
| `packages/agent/src` | 55 prod | 46,106 prod LOC (MCP/agent tool surface) |
| `pages/` | 1 | `SharePage.tsx` only |

Largest single files to plan decomposition for, up front:
`Preview.tsx` (9,205), `project-store.ts` (4,761),
`ExportDialog.tsx` (3,347), `Timeline.tsx` (1,879),
`AssetsPanel.tsx` (1,686), `InspectorPanel.tsx` (1,181),
`TranscriptPanel.tsx` (1,023).

### 1.2 What already exists — do not re-derive it

- **Tauri shell (reference implementation, not the target):**
  `apps/desktop-tauri/src-tauri/` — 34 Rust files, **42,566 LOC**.
  `tauri.conf.json`: frameless `main` window (1600×900,
  `decorations:false`), asset protocol scoped to
  `$APPDATA/** $HOME/** $TEMP/**`, `ffmpeg` externalBin, NSIS/MSI bundles.
  `src/lib.rs`: single-instance plugin first, dialog+shell plugins, native
  menu (`.menu()` + `menu://action` event), builder-wide unsaved-changes
  close guard, **one** `generate_handler!` list, managed job states.
  `src/menu.rs` (389 LOC), `src/commands/window.rs` (707),
  `src/commands/windows_aux.rs` (808, linked-comp + segment-worker windows),
  `src/window_state.rs` (718), `src/openfiles.rs` (311), `src/paths.rs` (363).
  Backend commands already ported as reference: `media.rs` (5,997),
  `ingest.rs` (3,601), `export_segments.rs` (2,844), `fs.rs` (1,863),
  `export_probe.rs` (2,016), `media_ops.rs` (1,956), `plughost.rs` (2,388),
  `plughost_live.rs` (1,416), `plugins.rs` (1,510), `rigging.rs` (1,710),
  `mcp.rs` (1,590) + `mcp_files.rs` (1,628), `project.rs` (2,360),
  `render_cache.rs` (1,334), `services.rs` (1,083), `cloud.rs` (679),
  `ffmpeg.rs` (764). Per `docs/TAURI_MIGRATION.md` / `docs/TAURI_RELEASE.md`
  (T801/T843 recount at HEAD `5dacf27`; see `docs/TAURI_RELEASE.md` Parity
  status for method and tiers): 210 registered commands (210/210 defined),
  bridge covers 163/163 `window.openreel` names by shape, 154/154
  invoke-matched (154 unique, 162 sites), 0 invoke names with no registered
  backend, 47 JS-uncalled registered commands — **shape presence is not a
  working backend**, and the same warning applies here.
- **Electron shell** (`apps/desktop/src/main/**`, ~110 files: `ipc/` 21,
  `sidecar/` 20, `mcp/` 18, `ingest/` 11, `plughost/` 9, `watch/` 7…)
  remains the behavioural reference for sidecar/plughost/watch semantics.
- **Web renderer still ships inside Tauri** (`frontendDist: ../../web/dist`).
  The native editor replaces that webview; Tauri command *logic* is the
  thing to port, hidden segment-worker *windows* are not (see §5).

### 1.3 Explicit non-goals for M1–M7

- Phone/mobile layouts: `components/editor/mobile/*`, `MobileProjectHome`,
  `hooks/usePhone*`, Capacitor shims in `apps/web/src/native/` — desktop
  native first; revisit only in M8 if scheduled.
- Web workers as windows/threads: each `workers/*.ts` becomes a native
  job (thread pool / sidecar), never a hidden webview.
- Segment-export *worker windows* (`windows_aux::segment_worker_open`,
  `#/export-segment-worker/…` hash): replaced by native segment jobs in M7.

## 2. Sequencing and definition of done, per milestone

Critical path:
`M1 shell → M2/T503 core+project IO → M3 welcome+layout+basic preview
→ M4 timeline editing → M5 inspector/effects → M6 assets/AI/voiceover
→ M7 export/MCP/plughost → M8 polish/parity audit`.
No milestone may be claimed from UI presence alone (see §0 rule).

> **Status refresh T689 (2026-12-14).** This file was written at T507 and
> predates waves T641–T688; the bracketed status labels added by T689 in
> §4 rows (and the inline T689 notes in the §2 M2/M8 rows) supersede the
> T507-era assumptions for those rows only. Rows not annotated by
> T689 were, at that refresh, unannotated and must not be read as
> done (see the T745 refresh below for the current label set).
> Labels mean: DONE = row
> scope landed in the native tree; DONE-core = pure core
> helper/wrapper landed and unit-tested in-tree, but gesture wiring
> and/or `model::Clip` web parity still partial (see row note); PARTIAL
> = landed in part, named gap remains; MISSING = no native
> implementation found. Evidence is module/fn names verified by
> reading/grepping the tree on 2026-12-14 (test existence, not passage
> — no cargo was run here; CI `native-check.yml` remains the verifier,
> §5.6). Counts for T689-annotated §4 rows: DONE 1 (2.5), DONE-core 6
> (3.4.4, 3.4.5, 3.4.6, 3.4.7, 3.4.8, 3.4.9), PARTIAL 14 (2.6, 3.3.1,
> 3.3.3, 3.4.1, 3.4.2, 3.4.3, 3.4.11, 3.4.14, 3.7.1, 3.9.1, 3.10.3,
> 3.10.5, 3.12.1, 3.17.4), MISSING 1 (3.8.4) — 22 rows total. (Row 1.8's
> pre-existing ✅ predates this refresh and is not counted.)
>
> **T745 refresh (2026-12-14).** Bracketed-label recount of §4 rows
> after the T745 edits below: DONE 1 (2.5), DONE-core 7 (2.1,
> 3.4.4–3.4.9), PARTIAL 65, MISSING 67 — 140 labelled rows total
> (superseded by T1278 below; the 22 T689 rows above are included in
> these totals; the only unlabelled §4 rows are M1/M2-only scope:
> 1.1, 1.2, 1.3, 1.6, 1.11).
>
> **T1278 recount (2026-12-14, HEAD `d41b7a7` + dirty; briefed at
> `8892b22`+dirty — tree moved during audit, fn names
> authoritative).** Bracketed-label recount: DONE 1 (2.5), DONE-core
> 7 (2.1, 3.4.4–3.4.9), PARTIAL 70, MISSING 62 — 140 labelled rows.
> Flips vs T745 (all MISSING→PARTIAL): 2.9 onboarding (state machine
> + app wizard, sheets/coach marks missing), 3.3.8 scopes (lib
> compute+paint, no app caller), 3.8.4 whisper (sidecar backend +
> panel attempt, no WAV extraction/model mgmt), 3.10.6 loudnorm/
> mixdown builders + dialog toggle (no app runner, no
> stems/BWF/report), 3.11.3 keychain (keyring core + panel submit,
> not app-hosted, single account). Evidence:
> `ci-logs/MIGRATION-RECOUNT-T1278.md`. Borderline DONE-core calls
> (3.8.4, 3.9.1 cpal, 3.12.1 collab protocol+transport, 3.11.3,
> 3.3.8) kept PARTIAL — see T1278 §3. 3.9.5 flagged: `audio_out.rs`
> deleted in `2b3728b`; parent to restore preview-audio or
> downgrade to MISSING.
> Per-row evidence: `ci-logs/MIGRATION-M3M8-AUDIT.md` §5 (its §6
> summary totals differ by one row — recount above follows the §5
> per-row verdicts). Post-T689 landings now reflected: T716 playback
> pump wiring (`preview.rs` `sync_pump`/`start_pump`/`poll_pump`),
> T709 export app wiring (`app.rs::start_export`), T718 collab loopback
> transport (no `app.rs` hosting yet).
>
> **T1809 recount (2026-12-14, scripted bracketed-label occurrence count
> over this file).** Occurrences: DONE 2, DONE-core 8, PARTIAL 69,
> MISSING 62 — 141 occurrences. One DONE occurrence is the prose
> cross-reference in the §2 M3 definition row, so labelled §4 rows
> total 140 (DONE 1 = row 2.5; DONE-core 8 = rows 2.1, 2.4,
> 3.4.4–3.4.9; PARTIAL 69; MISSING 62). Only flip vs T1278: row 2.4
> PARTIAL→DONE-core (autosave/recovery app-hosted, verification-only
> gap). Rows 3.4.1 and 3.5.13 were evaluated against triage Class A
> and kept PARTIAL on current-tree evidence (see row notes); rows
> 3.5.4, 3.6.1, 3.8.5, 3.9.1, 3.11.3, 3.11.4, 3.12.1 and 3.17.5 keep
> their label with stale sentences corrected. Per-row evidence is the
> file:fn citations in each row note (verified by grep/read against
> the current tree; no cargo run).
>
> **T2181 recount (2026-12-14, scripted bracketed-label occurrence count
> over this file; Native Check GREEN @ `75ef9ec` is the parent-verified
> fact — `ci-logs/watch_t2179.log` records run 49328939817 Native Check
> and run 49328939944 FFmpeg Integration both completed/success; the
> tree has since moved, so fn names below are authoritative and no
> cargo was run here).** Occurrences: DONE 2, DONE-core 11, PARTIAL 66,
> MISSING 62 — 141 occurrences. One DONE occurrence is the prose
> cross-reference in the §2 M3 definition row, so labelled §4 rows
> total 140 (DONE 1 = row 2.5; DONE-core 11 = rows 2.1, 2.4, 3.3.8,
> 3.4.4–3.4.9, 3.8.5, 3.10.5; PARTIAL 66; MISSING 62). Flips vs T1809
> (all PARTIAL→DONE-core): 3.3.8 scopes (app-mounted `paint_scopes` +
> colour-window scopes, known-buffer tests), 3.8.5 auto captions
> (T2179 measured-words write-back app-wired; styles follow-up
> documented in row), 3.10.5 export queue (app persistence T1765 +
> drain T2069 + jobs-list section T2153). Rows 3.4.1, 3.5.4, 3.6.1,
> 3.8.6, 3.11.4, 3.12.1, 3.13.1, 3.17.5, 2.8 and 3.2.3 were re-checked
> against current-tree `app.rs`/lib/test evidence and kept PARTIAL —
> notes corrected where stale (3.11.4's note verified still accurate,
> left unchanged). Per-row evidence is the file:fn citations in each
> row note.
>
> **T2241 recount (2026-12-14, scripted bracketed-label occurrence count
> over this file; per-row evaluation of the P0 verify/flip candidates in
> `ci-logs/PARTIAL-REMAINING-TRIAGE.md` (T2214) §2 against the current
> tree — `app.rs` is dirty from concurrent agents, so fn names are cited
> and the flipped rows' app seams were verified present in HEAD as well
> as in the worktree (no flip relies on uncommitted-only code); no cargo
> was run here).** Occurrences: DONE 2, DONE-core 14, PARTIAL 63,
> MISSING 62 — 141 occurrences. One DONE occurrence is the prose
> cross-reference in the §2 M3 definition row, so labelled §4 rows
> total 140 (DONE 1 = row 2.5; DONE-core 14 = rows 2.1, 2.3, 2.4, 3.3.8,
> 3.4.4–3.4.9, 3.8.5, 3.10.5, 3.11.6, 3.17.4; PARTIAL 63; MISSING 62).
> Flips vs T2181 (all PARTIAL→DONE-core, the three T2214 P0 rows):
> 2.3 new-project form (lib `render_new_project_form` T1815 hosted by
> `show_welcome_with_new_project_form` T2189, sanitized at confirm),
> 3.11.6 render-cache prefs (Settings System section T1655 +
> `apply_render_cache_settings` re-seed T2191, twin-sync both ways),
> 3.17.4 probe backend (HDR colour fields in both parsers T1731 +
> loudness runners T1695/T1970 carried by `apply_media_probe`).
> Row 3.5.5 was also re-checked and kept MISSING with its note
> corrected: stabilization section + persistence bridge + pure vidstab
> builders exist, but no analysis/render runner and no warp/morph-cut
> editing/auto-reframe — stub+persistence scope, not DONE-core honest
> (re-label PARTIAL when that build is scheduled). Per-row evidence is
> the file:fn citations in each row note.
>
> **T2316 recount (2026-12-14, scripted bracketed-label occurrence count
> over this file; per-row evaluation of the candidates landed since
> T2241 against the current tree by grep/read — `app.rs` fn names cited,
> no cargo run).** Occurrences: DONE 2, DONE-core 16, PARTIAL 62,
> MISSING 61 — 141 occurrences. One DONE occurrence is the prose
> cross-reference in the §2 M3 definition row, so labelled §4 rows
> total 140 (DONE 1 = row 2.5; DONE-core 16 = rows 1.9, 2.1, 2.3, 2.4,
> 3.3.8, 3.4.4–3.4.9, 3.8.5, 3.9.5, 3.10.5, 3.11.6, 3.17.4; PARTIAL 62;
> MISSING 61). Flips vs T2241: 1.9 native dialogs PARTIAL→DONE-core
> (every picker kind app-wired incl. the T2303 folder picker), 3.9.5
> audio output device PARTIAL→DONE-core (enumeration backend + T2303
> settings picker + preview routing), 3.5.5 stabilization
> MISSING→PARTIAL (vidstab export stage T2305 now runs; warp/morph-cut/
> auto-reframe still absent). Rows 3.4.10, 3.5.10, 3.6.4, 3.8.6,
> 3.11.4, 3.13.1 and 3.17.5 were re-checked against current-tree
> evidence and kept PARTIAL — notes corrected where stale (3.11.4's
> note verified still accurate: `test_connection_requested` still has
> 0 consumers in `app.rs`, left unchanged). Per-row evidence is the
> file:fn citations in each row note.
>
> **T2402 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row evaluation of the candidates landed since
> T2316 against the current tree by grep/read — `app.rs` fn names cited,
> no cargo run).** Occurrences: DONE 2, DONE-core 21, PARTIAL 57,
> MISSING 61 — 141 occurrences. One DONE occurrence is the prose
> cross-reference in the §2 M3 definition row, so labelled §4 rows
> total 140 (DONE 1 = row 2.5; DONE-core 21 = rows 1.5, 1.9, 2.1, 2.3,
> 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10, 3.8.5, 3.8.6, 3.9.5, 3.10.5,
> 3.11.6, 3.17.4, 3.17.5; PARTIAL 57; MISSING 61). Flips vs T2316 (all
> PARTIAL→DONE-core): 1.5 in-editor menu bar (switcher + topbar
> completeness T2315), 2.8 switcher popover (T2315; lock/routing
> pre-existing), 3.5.10 inspector speed write-back (T2335), 3.8.6
> caption translate worker (T2328) + SEI embed stage gated by the
> export-dialog toggle (T2382), 3.17.5 fonts install app wiring (T2323)
> + watcher poll. Rows 3.4.10, 3.6.4, 3.11.2 and 3.13.1 were re-checked
> against current-tree evidence and kept PARTIAL — notes corrected
> where stale (3.4.10's restretch seam T2325 now landed; 3.11.2's
> channels consumption T2315 now landed but the autosave-interval pref
> is still unconsumed in `app.rs`). Per-row evidence is the file:fn
> citations in each row note.
>
> **T2469 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row evaluation of the candidates landed since
> T2402 against the current tree by grep/read — `app.rs` fn names cited,
> no cargo run).** Occurrences: DONE 2, DONE-core 22, PARTIAL 58,
> MISSING 59 — 141 occurrences. One DONE occurrence is the prose
> cross-reference in the §2 M3 definition row, so labelled §4 rows
> total 140 (DONE 1 = row 2.5; DONE-core 22 = rows 1.5, 1.9, 2.1, 2.3,
> 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10, 3.8.5, 3.8.6, 3.9.5, 3.10.5,
> 3.11.2, 3.11.6, 3.17.4, 3.17.5; PARTIAL 58; MISSING 59). Flips/re-labels
> vs T2402: 3.11.2 general prefs PARTIAL→DONE-core (autosave interval
> consumed T2406; the other named prefs were already consumed at
> T2402, so the remaining gap is verification only), 3.3.9 multicam
> monitor MISSING→PARTIAL (model field + pure ops + app Multicam
> tab/angle switch/number keys landed T2428/T2418/T2444/T2452/T2456;
> multi-tile multiview grid, recording cuts and grid/audio-mode
> controls still absent), 3.5.8 multicam panel MISSING→PARTIAL
> (create/sync/flatten/insert lib ops landed, incl. T2464; 0 app
> callers, no inspector panel or create UI). Rows 3.4.10, 3.5.5,
> 3.6.4 and 3.13.1 were re-checked against current-tree evidence and
> kept PARTIAL — notes corrected where stale (3.6.4: alignment
> persistence + panel radio T2423/T2421, xfade export T2462 and
> inspector write-back T2465 now landed, but preset creation, cards
> and inspector kind/alignment UI are still missing; 3.4.10: panel
> ramp editing T2429 + app integrator T2431 + export segmentation
> T2433 now landed, but time-interpolation editing, ramp-only mirror
> restretch and the phase-1 ramped-xfade-edge reject remain
> functional gaps; 3.5.5: stabilization notices/export stages stand,
> warp still opaque-only; 3.13.1: stdio still snapshot-only with
> startup-only roots/policy seeding, no real-client evidence). Row
> 3.17.5 was verified already DONE-core at T2402 and left unchanged.
> Per-row evidence is the file:fn citations in each row note.
>
> **T2473 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row re-evaluation of the candidates landed since
> T2402 against the current tree by grep/read — `app.rs` fn names cited,
> no cargo run; retry of T2469, whose recount/flips were found already
> committed at HEAD (`23f8bf2b`/`262cad4b`) after a clean-tree check, so
> this pass independently re-verifies those calls against the current
> tree and appends only confirming/correcting detail).** Occurrences
> before: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 — 141
> occurrences; labelled §4 rows 140 (DONE 1 = row 2.5; DONE-core 22 =
> rows 1.5, 1.9, 2.1, 2.3, 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10, 3.8.5,
> 3.8.6, 3.9.5, 3.10.5, 3.11.2, 3.11.6, 3.17.4, 3.17.5; PARTIAL 58;
> MISSING 59). **No label flips:** rows 3.4.10, 3.5.5, 3.6.4, 3.13.1,
> 3.3.9 and 3.5.8 were re-checked against current-tree evidence and
> kept PARTIAL — functional remainders stand (see the appended T2473
> row notes). Rows 1.5, 2.8, 3.8.6, 3.11.2 and 3.17.5 were verified
> still DONE-core and left unchanged (3.11.2's T2406 autosave-interval
> consumption `app.rs:autosave_interval_for_settings` /
> `restart_autosave_worker_if_settings_changed`; 3.17.5's
> `app.rs:pick_and_install_font`; 3.8.6's
> `app.rs:start_captions_translate`). Multicam create UI (T2472)
> landed in the dirty `app.rs` working tree during this audit
> (`app.rs:create_multicam_source_from_selection` + header button,
> uncommitted at audit time — no label relies on uncommitted-only
> code), so the §3.5.8 note is updated to include it while the
> sync/flatten panel UI remains absent. Occurrences after: DONE 2,
> DONE-core 22, PARTIAL 58, MISSING 59 — 141 occurrences (unchanged).
> Per-row evidence is the file:fn citations in each row note.
>
> **T2496 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row re-evaluation of the multicam rows 3.3.9/3.5.8,
> transitions 3.6.4 and speed 3.4.10 against the tree landed since T2473
> by grep/read — fn names cited, no cargo run).** Occurrences before:
> DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 — 141 occurrences;
> labelled §4 rows 140 (DONE 1 = row 2.5; DONE-core 22 = rows 1.5, 1.9,
> 2.1, 2.3, 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10, 3.8.5, 3.8.6, 3.9.5,
> 3.10.5, 3.11.2, 3.11.6, 3.17.4, 3.17.5; PARTIAL 58; MISSING 59).
> **No label flips:** rows 3.3.9, 3.5.8, 3.6.4 and 3.4.10 were re-checked
> and kept PARTIAL — landed since T2473 (multicam audio-rebuild app
> wiring T2487, record-cuts/audio-mode pure ops T2481/T2484, committed
> create-from-selection UI T2472, transition preset-save UI T2491) closes
> named sub-gaps but leaves functional remainders in every row (3.3.9:
> no multiview grid, live-record UI, monitor audio-mode/flatten/place
> controls, analysis worker; the T2495 reconcile pure op landed in the
> dirty `multicam.rs` tree during this audit with 0 app callers and the
> grid monitor still explicitly deferred there; 3.5.8: no inspector panel,
> no sync/flatten/insert panel UI; 3.6.4: inspector section still
> duration-only, no kind picker or alignment radio there, no cards or
> draggable timeline handles; 3.4.10: ramp export T2433 stands with its
> phase-1 ramped-edge reject, time-interpolation editing still absent).
> Occurrences after: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 — 141
> occurrences (unchanged). Per-row evidence is the file:fn citations in
> each row note.
>
> **T2509 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row re-evaluation of the multicam rows 3.3.9/3.5.8
> and transitions 3.6.4 against the tree landed since T2496 by
> grep/read — fn names cited, no cargo run; HEAD `74014288` on
> `04a06f0a` at audit start, tree clean then, with T2508
> delete-source landing in the dirty `app.rs` and T2507 transition
> handles landing in the dirty `timeline.rs` working trees during
> the audit — see the §3.5.8/§3.6.4 notes; no label relies on
> uncommitted-only code).**
> Occurrences before: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 —
> 141 occurrences; labelled §4 rows 140 (DONE 1 = row 2.5; DONE-core
> 22 = rows 1.5, 1.9, 2.1, 2.3, 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10,
> 3.8.5, 3.8.6, 3.9.5, 3.10.5, 3.11.2, 3.11.6, 3.17.4, 3.17.5; PARTIAL
> 58; MISSING 59). **No label flips:** rows 3.3.9, 3.5.8 and 3.6.4
> were re-checked and kept PARTIAL — landed since T2496 (multicam
> multiview grid + selector T2503, live-record UI T2504, tab
> audio-mode/flatten/insert T2499, reconcile wiring T2500, inspector
> Multicam section T2505, inspector transition kind picker +
> alignment radio T2498) closes the named monitor/panel/inspector
> sub-gaps but leaves functional remainders in every row (3.3.9: no
> analysis worker — the web worker is FFT block cross-correlation
> drift analysis, and native has no drift/correlation analyzer at
> all — plus no chosen-source selector and no place-from-empty;
> 3.5.8: no create-source dialog, audio-correlation/drift sync entry
> or angle rename, sync-offset apply refuses while the source is in
> use (web parity), delete-source T2508 dirty-tree only at audit
> time; 3.6.4: no transition-card UI or per-kind custom-param
> controls, and draggable timeline handles T2507 dirty-tree only at
> audit time — widget side landing in `timeline.rs`, app-side apply
> not yet present). Occurrences after:
> DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 — 141 occurrences
> (unchanged). Per-row evidence is the file:fn citations in each row
> note.
>
> **T2532 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row re-evaluation of the multicam rows 3.3.9/3.5.8
> and transitions 3.6.4 against the tree landed since T2509 by
> grep/read — fn names cited, no cargo run; HEAD `60479fd5` at audit
> start, tree clean then except T2531's drift-aware switch/insert
> landing in the dirty `multicam.rs` working tree during the audit —
> see the §3.3.9 note; no label relies on uncommitted-only code).**
> Occurrences before: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 —
> 141 occurrences; labelled §4 rows 140 (DONE 1 = row 2.5; DONE-core
> 22 = rows 1.5, 1.9, 2.1, 2.3, 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10,
> 3.8.5, 3.8.6, 3.9.5, 3.10.5, 3.11.2, 3.11.6, 3.17.4, 3.17.5; PARTIAL
> 58; MISSING 59). **No label flips:** rows 3.3.9, 3.5.8 and 3.6.4
> were re-checked and kept PARTIAL — landed since T2509 (drift
> analysis core T2515 + create-flow audio sync T2521, per-angle drift
> storage + drift-aware pane T2524, create-source dialog T2525,
> source picker + place-from-empty T2516, transition cards + per-kind
> params T2517, handle drags T2507 + app wiring, delete-source T2508)
> closes the named monitor/panel/card sub-gaps but leaves functional
> remainders in every row (3.3.9: drift-aware switch/insert still
> constant-offset in the committed tree with T2531 dirty-tree only,
> and no analysis-worker threading — decode synchronous on the UI
> thread, drift estimator with 0 app callers; 3.5.8: no angle rename,
> dialog sync selector Manual/Audio only with timecode/in-points/
> markers unreachable, no analyze-preview step; 3.6.4: xfade export
> is kind-only and ignores per-kind params — non-left wipe/slide and
> the 36 unmapped kinds reject at extract, presets carry no params).
> Occurrences after: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 —
> 141 occurrences (unchanged). Per-row evidence is the file:fn
> citations in each row note.
>
> **T2556 recount (2026-12-15, scripted bracketed-label occurrence count
> over this file; per-row re-evaluation of the rows landed since
> T2532/T2533 against the current tree by grep/read — fn names cited,
> no cargo run; HEAD `960b501c` at audit end — T2557's `export.rs`
> transition-params work was dirty-tree only at audit start and
> committed during the audit, recorded as-found in the §3.6.4 note;
> no label relies on uncommitted-only code).**
> Occurrences before: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 —
> 141 occurrences; labelled §4 rows 140 (DONE 1 = row 2.5; DONE-core
> 22 = rows 1.5, 1.9, 2.1, 2.3, 2.4, 2.8, 3.3.8, 3.4.4–3.4.9, 3.5.10,
> 3.8.5, 3.8.6, 3.9.5, 3.10.5, 3.11.2, 3.11.6, 3.17.4, 3.17.5; PARTIAL
> 58; MISSING 59). **No label flips:** rows 3.10.7, 3.6.5, 3.3.3,
> 3.5.4, 3.4.14, 3.5.1, 3.4.3, 3.3.9, 3.5.8 and 3.6.4 were re-checked
> and kept PARTIAL — landed since T2532/T2533 (burn-in queue path
> T2534 + app attach, LUT queue carrier/probe + concat runners
> T2548/T2551 + app attach at both sites, crop inspector
> section + seed/apply T2549, WB preview + carrier seed/write-back
> T2542/T2550/T2552, clipboard app wiring T2535, multi-clip
> inspector v1 T2540, linked split T2541/T2545, drift-aware
> switch/insert T2531 committed, drift production at create T2536,
> angle rename T2537 + app apply) closes named sub-slices but
> leaves functional remainders in every row (3.10.7: xfade+burn-in
> named reject in queue, queued re-export dormant,
> Dolby/broadcast/HDR choices absent; 3.6.5: xfade+LUT named
> reject in queue, partial-intensity named reject,
> filter-looks/colour-library/OCIO/camera-input sections absent;
> 3.3.3: preview grab crop still None and export crop reject,
> on-preview handles/corner-pin absent; 3.5.4: grade
> preview/export apply absent, WB export rejected at extract with
> the color_grading carrier, match/comparison/secondary absent;
> 3.4.14: graphic-clip menu and ripple-insert/overwrite paste
> absent, append-at-end non-ripple paste deviation; 3.5.1:
> transition/multicam/crop/speed/effects/colour sections unseeded
> placeholders in multi mode; 3.4.3: J/L split-edit and extend-edit
> absent; 3.3.9: drift analysis synchronous at create only, no
> worker threading; 3.5.8: timecode/in-points/markers sync and
> analyze-preview absent; 3.6.4: xfade params export remainder
> (T2557 directional wipe/slide resolution committed during the
> audit; other deviating params and the 36 unmapped kinds still
> reject) and presets carry no params).
> Occurrences after: DONE 2, DONE-core 22, PARTIAL 58, MISSING 59 —
> 141 occurrences (unchanged). Per-row evidence is the file:fn
> citations in each row note.
>
> Deltas vs `ci-logs/M2-AUDIT-t630.md` (T630): fixture-diff harness
> landed (`tests/project_fixture_diff.rs` — pass-1 typed `Value`
> equality, pass-2 byte-stable fixed point; see §2 M2 note);
> ripple-trim landed (`timeline::ripple_trim_clip`, §3.4.4);
> roll/slip/slide bool wrappers landed in `timeline_ops` (T670,
> §3.4.5–3.4.7 over `timeline::roll_edit`/`slide_clip`/`slip_clip`);
> nudge + rate-stretch landed (`timeline_ops` T649, §3.4.8–3.4.9);
> editor-core path dependency wired (`apps/native-editor/Cargo.toml`;
> `media_pool` probe parsing via
> `editor_core::probe::parse_ffmpeg_probe`, §3.17.4) — zero-DOM stays
> PARTIAL in intent because the project/timeline model+ops still live
> in the egui app crate, not `editor-core`; timeline painting
> (keyframe diamonds, track headers, clip context menu, linked
> selection — `timeline.rs` T602/T615/T616/T617) landed
> (§3.4.1/3.4.11/3.4.14); voiceover P0 logic landed but the capture
> backend is still `NotWiredBackend` (§3.9.1 PARTIAL); templates are
> app-wired (`app.rs` → `templates::apply_template`) but content
> instantiation is still the placeholder stub (§2.6 PARTIAL); preview
> crop + grab timeout landed in the grab path (§3.3.3 PARTIAL).
>
> Still honest gaps (not flipped): web↔native byte equality PARTIAL —
> only typed-`Value` equality + native fixed point proven
> (`tests/project_fixture_diff.rs` header), no web-saved-fixture byte
> diff; playback pump PARTIAL — `playback::FramePump` (T686) is now
> wired into `PreviewPane` (T716: `preview.rs` `sync_pump`/`start_pump`/
> `poll_pump`); still no audio, no timeline compositing, pumped frames
> unpaced vs playhead; paused/seek stills remain per-frame grabs
> (§3.3.1); export execution PARTIAL — File→Export MP4 is wired
> (T709: `app.rs::start_export` → `export_dialog::ExportDialogState::
> confirm_and_start_export`, `sync_from_queue` polling); single-clip
> only, no timeline compositing, no audio (`wav=None`), no
> ffprobe-valid-output evidence linked (§3.10.3/3.10.5); Whisper backend
> MISSING — `transcript.rs` is state-only, no recognizer runs
> (§3.8.4); collab transport PARTIAL inside §3.12.1 — in-process
> loopback transport landed (T718: `collab::CollabTransport`/
> `LoopbackTransport`/`loopback_pair`/`CollabSession`), websocket is
> an honest `NotConfigured` stub, `toggle_connect` still syncs
> nothing, and neither panel nor session is hosted in `app.rs` yet; Android
> native MISSING — no android tree/app and no Android references in
> `native-editor/src` (cf. §1.3 non-goal); native-desktop release/GUI
> smoke PARTIAL — `.github/workflows/native-desktop.yml` builds
> `openeditor-native.exe`, process/title-only smoke-launches it (no
> screenshot/GUI harness) and drafts a release on `native-v*` tags;
> runs #1 `49235252972`, #2 `49236307009`, #3 `49237453873` all
> **failed at smoke** (build green, smoke red in ~3s; only
> `native-smoke-diagnostics` artifact; no exe artifact, no draft
> release) — T745 API check 2026-12-14; no GUI-pass evidence is
> linked here (see §2 M8 note). Tag note:
> brief tags T641/T665/T686 do not appear in `apps/native-editor/src`
> — rows cite the fn names actually present.

| M | Theme | Definition of done (all must hold) |
|---|---|---|
| **M1 Scaffold** | Workspace, windowing, titlebar/menus skeleton, empty editor layout, CI build | Builds on `windows-latest` CI; frameless window drags/min/max/close; unsaved-changes guard prompts; native menu IDs route to the app; window bounds/DPI persist; empty panes render; `cargo test`+`clippy` green; launch screenshot archived. |
| **M2 Core & project IO (T503 gate)** | Project model, timeline model, undo/history, media-probe types extracted from `packages/core` + web stores/services | A web-saved project JSON opens and round-trips byte-stable (modulo ids/timestamps) in fixtures; core timeline ops (split/trim/ripple/roll/slip/slide/stretch/nudge) pass ported unit tests; zero DOM/React types in the core crate; web↔native fixture diff harness in CI. **T689 refresh (2026-12-14): still PARTIAL overall.** Harness clause DONE-core — `tests/project_fixture_diff.rs` (`fixture_deserializes_and_reserializes_byte_stable`): pass-1 typed `serde_json::Value` equality, pass-2 byte-stable fixed point, on the committed `tests/fixtures/minimal-project.json`; it runs via `cargo test` in `native-check.yml`. Byte-stable clause still PARTIAL — no web-saved-fixture byte equality is proven (pass 1 explicitly is not byte equality: key order follows struct field order; `model.rs` still carries 46 "not yet ported" markers by grep). Zero-DOM clause PARTIAL — `editor-core` is serde-only and now a path dependency of native-editor (`Cargo.toml`), but the project/timeline model+ops still live in the egui app crate (`model.rs`/`timeline.rs`, `Color32`, `egui` imports), not in `editor-core` (`lib.rs`: only `audio_probe`/`decode_args`/`export_args`/`probe`). Core-ops clause DONE-core on view `TimelineClip` (§4.4 rows 3.4.4–3.4.9; split §3.4.3 stays PARTIAL), `model::Clip` parity still PARTIAL (T630 cross-cutting finding 1 stands). |
| **M3 Shell-complete + Welcome + basic edit** | Welcome/project home, templates (basic), editor layout, settings shell, basic asset import, single-track preview | Create/open/recent/recover a project from the welcome screen; import a clip into the media pool and onto the timeline; play/scrub it in preview; select/move a clip; save + reopen. Manual GUI pass vs `ci-logs/screenshot-audit/01-welcome…07-preview` captures. **T745 refresh: PARTIAL** — welcome/import/save core present (`welcome::show_welcome_panel`, row 2.5 [DONE]); recover still unwired (`autosave::recovery_decision` has no app caller), play/scrub present (T716 pump/grabs, no audio), and no native GUI pass is linked. |
| **M4 Timeline & preview complete** | All timeline tools, preview transport/scopes/source monitor, history/versions | Blade, trim (ripple/roll/stretch/slip/slide + edit-point + dynamic trim), speed/ramp, keyframes, markers, gain/fades, nested/linked edits all work with linked-selection semantics; undo/redo + history panel match web behaviour on fixtures; GUI pass on a multi-track fixture project. **T745 refresh: PARTIAL** — core timeline ops DONE-core (rows 3.4.4–3.4.9, spot-checked in T745 §3); gesture surface beyond drag/split, history/versions panels, source/trim monitors, and marker/gain automation still missing; no GUI pass linked. |
| **M5 Inspector, effects, transitions, LUTs** | Video/audio/text/caption inspectors, effects/transitions/LUTs, graphics, mixer (basic) | Every inspector section in §4.5–4.8 edits the model and the preview/export reflects it (fixture diff on project JSON + frame-hash spot checks); effects/transitions/LUT previews render; no section is a dead control. **T745 refresh: PARTIAL** — inspector shell hosted (`inspector::render_inspector_panel`); most tab/effects panels are state-only and unwired in `app.rs`, and effects are not fed to preview or export. |
| **M6 Assets full, AI, transcript, voiceover, settings** | Media pool/project panel full, ingest/proxy/render-cache, transcript+captions AI, voiceover/TTS/record, API keys in OS credential store | Import→proxy→transcribe→caption→voiceover→place-on-timeline works end-to-end on a fixture clip; whisper/diarization run as native jobs with golden transcript diffs; API keys never touch plaintext on disk (Credential Manager/DPAPI, fail-closed like Tauri `services.rs`); GUI pass. **T745 refresh: PARTIAL** — end-to-end chain fails at proxy generation, the whisper backend (seam only, row 3.8.4), and voiceover capture (`NotWiredBackend`, row 3.9.1); no OS credential store exists. |
| **M7 Export, MCP, plughost, rigging, watch folders** | Serial + parallel/segment export, MCP/agent host, VST3 plughost, Blender rigging probe/jobs, watch-folder automation | Serial export and parallel segment export both produce playable files whose probe/args match web/Tauri goldens; MCP `listTools`/`callTool` round-trips against a real client; plughost scan+render of a fixture VST3; rigging backend probe honest (present/absent); watch folder triggers a render job. Integration evidence (`I`) required — screenshots alone insufficient. **T745 refresh: PARTIAL** — serial export is app-wired but single-clip only (T709, rows 3.10.3/3.10.5), parallel/segment export missing; MCP is a minimal loopback host whose queued actions are never drained; plughost, rigging, and watch folders absent; no `I`-grade evidence for any M7 row. |
| **M8 Polish & parity audit** | Collab/share/help, onboarding, search, shortcuts, i18n/a11y, perf/soak, packaging | Parity audit table (§4) re-run item by item with evidence links; screenshot set comparable to the web audit (01–20); idle-memory and export-soak budgets recorded (Electron baseline 385 MiB private per `docs/TAURI_RELEASE.md` — measure, don't quote); installer builds (NSIS/MSI or successor) in CI; every remaining gap is listed in Known limitations, not silently missing. **T689 refresh:** native-desktop release pipeline PARTIAL — `.github/workflows/native-desktop.yml` builds `openeditor-native.exe` (release profile in `Cargo.toml`), smoke-launches it process/window-title only (explicitly no screenshot harness), and drafts a GitHub release on `native-v*` tags; GUI/screenshot smoke, installer, and any linked pass evidence for this DoD are still MISSING. **T745:** Runs #1 `49235252972`, #2 `49236307009`, #3 `49237453873` all **failed at smoke** (build green, smoke red in ~3s; only `native-smoke-diagnostics` artifact; no exe artifact, no draft release) — T745 API check 2026-12-14. Installer (NSIS/MSI) still MISSING; exe+SHA256SUMS staging only. |

## 3. Group 1 — Shell / windowing / menus / titlebar

> Exists in the Tauri shell — this group **ports** those behaviours to
> native crates and adds the Windows APIs the webview got for free.
> Web sources: `apps/web/src/desktop/DesktopApp.tsx` (430),
> `desktop/shell/WindowControls.tsx` (134),
> `components/editor/Toolbar.tsx` (417, header is the drag region:
> `WebkitAppRegion:"drag"` + `data-tauri-drag-region`),
> `components/editor/EditorMenuBar.tsx` (529, *in-window* menu bar —
> distinct from the native app menu).
> Tauri references: `src/lib.rs`, `src/menu.rs`, `src/commands/window.rs`,
> `src/commands/windows_aux.rs`, `src/window_state.rs`,
> `src/openfiles.rs`, `src/paths.rs`, `capabilities/default.json`,
> Electron refs `apps/desktop/src/main/app-menu.ts`,
> `window-controls.ts`, `window-bounds.ts`, `lifecycle.ts`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 1.1 | App bootstrap, single-instance, file-association argv → second launch focuses existing window, queues opened files — `src/lib.rs` (single-instance plugin), `src/openfiles.rs`; web `desktop/tauri-bridge.ts` | M1 | — | U+G: launch twice, open `.openreel`-style file arg |
| 1.2 | Frameless main window + custom titlebar: drag region, min/max/close, maximize restore icon, double-click titlebar — `WindowControls.tsx`, `Toolbar.tsx` header; Tauri `commands/window.rs` `win_*` | M1 | — | G (screenshot vs web titlebar) |
| 1.3 | Unsaved-changes close/quit guard; `lifecycle_reply` flush handshake; aux windows close freely — `commands/window.rs` `handle_close_requested`, `is_force_close`, `mark_quitting`; `lib.rs` `on_window_event`/`ExitRequested` | M1 | T503/project-model (dirty flag) | G: dirty project → close → cancel/confirm |
| 1.4 | [PARTIAL] Native application menu (File/Edit/Effects/View/Window/Help) with accelerators, re-emitted as actions; localized label rebuild (`menu_set_labels`) — `src/menu.rs` (`menu://action`), `apps/desktop/src/main/app-menu.ts`; renderer side `DesktopApp.tsx` | M1 skeleton, M8 labels-complete | — | G: every menu id exercised; U: id/accelerator table vs Electron |
| 1.5 | [DONE-core] In-editor menu bar (project switcher, undo/redo, export, collab, save status) — `EditorMenuBar.tsx`, `Toolbar.tsx`, `ProjectSwitcher.tsx` — **T2402 flip PARTIAL→DONE-core:** every element named in this row is present in the one menu/topbar row in `app.rs:editor_ui` — project switcher (`app.rs:switcher_label`/`switcher_rows` menu_button over welcome recents minus the open project, T2315, with `Switch to Welcome screen…` footer), undo/redo (topbar buttons gated on `undo_stack.can_undo()/can_redo()` → `app.rs:do_undo`/`do_redo`), export (File > Export MP4... Ctrl+E → `app.rs:export_open`), collab entry (View > Collaboration Ctrl+J → `collab_open`; collab functionality itself is §3.12.1), and save status (dirty `*` in the switcher label via `switcher_label`/`app.rs:window_title` + the bottom status bar). Tests: `app::switcher_label_trims_and_stars_only_when_dirty`/`switcher_rows_exclude_only_the_current_project`/`window_title_suffixes_star_only_when_dirty`. Remaining gap is verification only — GUI exercise of the menu bar (this row's Verify = G) — hence DONE-core, not DONE. | M3 | T503/project-model | G |
| 1.6 | Window state: bounds, maximized, multi-monitor, DPI (`WM_DPICHANGED`), virtual-desktop restore — `src/window_state.rs`; Electron `window-bounds.ts` | M1 | — | G: move across monitors/DPI change |
| 1.7 | [MISSING] Auxiliary windows: linked-composition windows (1180×780), titles, hub relay — `commands/windows_aux.rs` `linkedcomp_open/close`, `linked_comp_post`; web `components/composition/CompositionWindow.tsx`, `services/linked-comp-*` | M4 (with nested sequences) | T503/linked-comps | G+I: open comp, edit, relay back |
| 1.8 | [MISSING] ✅ Segment-worker *windows* — **do not port as windows**; become native segment jobs (§4.10) — `windows_aux::segment_worker_open`, `aux_destroy_all` | M7 (jobs) | T503/export | I |
| 1.9 | [DONE-core] Native dialogs: open/save/save-as (media, project, export), folder picker — Tauri `dialog` plugin + `commands/fs.rs`; web `services/open-files.ts`, `open-media-import.ts` — **T2316 flip PARTIAL→DONE-core:** every dialog kind in this row has an app caller on desktop — open project (`app.rs` File>Open → `project_io::open_project_dialog`; welcome Browse → seeded `project_io::pick_open_project_with_dir`), save/Save-As project (`app.rs:save_project` force-dialog arm → `project_io::save_project_dialog`, T750), media open (media-pool panel `pick_files` closure in `app.rs`), export save (`export_dialog::save_export_dialog_for_format` from the app-hosted `app.rs:export_window` dialog), folder picker (`project_io::pick_folder` ← `app.rs:import_media_folder` T2303, top-level scan via `app.rs:media_files_in_folder`). Lib helpers (`pick_folder`/`pick_open_project_with_dir`/`pick_save_project_with_dir` over `initial_dir_or_last`) carry tests (`project_io::initial_dir_or_last_keeps_existing_dirs_and_drops_the_rest`, `app::media_files_in_folder_scans_top_level_supported_only`). Remaining gap is verification only — GUI pass over each blocking picker (Android SAF backend is the separate P1 in `project_io.rs`) — hence DONE-core, not DONE. | M1 (project/media), M7 (export paths) | — | G |
| 1.10 | [PARTIAL] Shell integration: reveal in Explorer, open-with, drag-&-drop files onto window/media pool/timeline, clipboard (files + text) — asset protocol scope in `tauri.conf.json`; web drop handling in `AssetsPanel.tsx`, timeline drop tests | M3 basic drop, M6 full | — | G |
| 1.11 | App-data paths, cache/log/temp dirs, crash reporting (local-only, no network) — `src/paths.rs`; web `desktop/crash-reporting.ts`; Tauri `commands/system.rs` | M1 | — | U+G: corrupt-dir and unwritable-dir starts |
| 1.12 | [MISSING] Taskbar/dock: export progress, recent-projects jump list — *new* (webview could not); Electron `window-controls.ts` has no equivalent | M7 (progress), M8 (jump list) | T503/export progress events | G |
| 1.13 | [MISSING] Power management (keep awake during export/render), tray/toast notifications, updater — Electron `main/power.ts`, `updater.ts` (hard-disabled), `desktop/UpdateBanner.tsx`; Tauri `system::updater_*` stubs | M7 power, M8 tray/toast | T503/export | G+I: export > idle timeout stays awake |

### 3.1 Windows APIs needed (port or add — Windows is the primary target)

Already used in the Tauri port — **port these usages, don't re-derive**:
`windows` crate 0.62 (`Devices_Enumeration` only) for WinRT microphone
consent in `commands/services.rs`; `windows::` in `fs.rs`, `plughost.rs`,
`plughost_live.rs`, `rigging.rs`; Win32 in `plugins.rs`; `keyring` with
`windows-native` (Credential Manager/DPAPI, fail-closed, T453) in
`services.rs`. `tauri-plugin-single-instance` behaviour in `lib.rs`.

| API surface | Why the native editor needs it |
|---|---|
| `WM_NCHITTEST`, caption/max-box hit-testing, `SetWindowPos`, `MonitorFromWindow`, `WM_DPICHANGED`, `GetDpiForWindow` | Frameless titlebar drag/buttons, snap, DPI-correct layout (replaces CSS `app-region: drag`) |
| `DwmExtendFrameIntoClientArea`, `DwmSetWindowAttribute` (immersive dark mode, window-corner preference), `DwmFlush` | Borderless window chrome, dark titlebar, rounded-corner control |
| Named mutex + named-pipe IPC (or `WM_COPYDATA`) | Single-instance + second-launch file argv (1.1) |
| `ITaskbarList3` (progress, thumbnail toolbar), `IApplicationDestinations`/jump lists via `IShellLink` | Export progress on taskbar, recent projects (1.12) |
| `SHGetKnownFolderPath` (AppData/LocalAppData/Documents), `SHOpenFolderAndSelectItems`/`ShellExecuteEx` | Paths (1.11), reveal-in-Explorer (1.10) |
| COM `IFileDialog`/`IFileOpenDialog` (STA thread) or native-dialogs equivalent | Open/save/folder pickers (1.9) |
| OLE `IDataObject` drag-drop + `WM_DROPFILES`, clipboard (`CF_UNICODETEXT`, `CF_HDROP`) | Media-pool/timeline drops, copy/paste clips & files (1.10) |
| `ReadDirectoryChangesW` (+ overflow→rescan) | Watch folders (§4.15) |
| `CreateProcess`, Job Objects (kill-on-close), named pipes | ffmpeg/Blender/VST3-helper sidecars, segment jobs, plughost (§4.10/13/14) |
| COM STA apartments, `LoadLibraryEx` | Shell dialogs, DirectWrite, plugin hosting (§4.13) |
| DirectWrite / GDI `EnumFontFamiliesEx`, font-change watch | Font catalog, missing-fonts (§4.5 text, fonts cmd) |
| DXGI adapter/display enumeration; HDR colour space (`DXGI_COLOR_SPACE_*`); Windows.Graphics.Capture | GPU/encoder probe, HDR monitors, screen recorder (§4.4/4.8) |
| WinRT `DeviceAccessInformation` (mic consent, already in `services.rs`), WASAPI/MMDevice enumeration + change notifications | Microphone permission, audio output device (§4.8/4.11) |
| `PowerCreateRequest`/`SetThreadExecutionState` | Keep-awake during export/render (1.13) |
| WinRT toast notifications; Credential Manager/DPAPI via `keyring` | Notifications (1.13); API keys (§4.11) |
| Raw Input / `GetAsyncKeyState`, `SetCapture` | Timeline gestures, shuttle keys, drag capture (§4.3) |

## 4. Groups 2–3 — Welcome, templates, and the editor

## 4.1 Group 2 — Welcome / project home / templates

Web sources: `components/welcome/` (26 files: `WelcomeScreen.tsx` 629,
`TemplateGallery.tsx` 287, `TemplatePreviewModal.tsx` 507,
`TemplatePlaceholderField.tsx` 454, `RecentProjects.tsx` 194,
`RecoveryDialog.tsx` 347), `services/project-templates.ts` (273),
`template-catalog.ts` (146), `template-cloud-service.ts` (179),
`project-manager.ts` (819), `project-creation.ts` (70),
`auto-save.ts` (560); stores `project-manager-store.ts`,
`onboarding-store.ts`. Tauri refs: `commands/project.rs` (2,360),
`commands/onboarding.rs` (612).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 2.1 | [DONE-core] Welcome screen: New blank / New from template / Open / Recent — `WelcomeScreen.tsx`, `App.tsx` routing, `hooks/use-router.ts` | M3 | T503/project-model | G vs screenshot-audit `01-welcome` |
| 2.2 | [PARTIAL] Recent projects list + pin/remove, project thumbnails — `RecentProjects.tsx`; Tauri `project_recent_*` in `project.rs` | M3 | T503/project-model | U+G |
| 2.3 | [DONE-core] New-project dialog: name, dimensions, frame rate, custom sequence — `components/onboarding/pro/CustomSequenceDialog.tsx`, `EmptyProjectStart.tsx`, `services/project-creation.ts` — **T2241 flip PARTIAL→DONE-core:** the custom form is lib + app-hosted end-to-end: `welcome.rs:render_new_project_form` (T1815; "Project name" TextEdit, "Frame rate" combo over `NEW_PROJECT_FPS_PRESETS` = web `EDITING_FRAME_RATE_OPTIONS` values 23.976/24/25/29.97/30/50/59.94/60, Width/Height DragValues clamped 16..=7680, fps re-sanitized on change via `welcome.rs:sanitize_spec`), hosted by `app.rs:show_welcome_with_new_project_form` (T2189, called from the Welcome arm in `update`) whose Create button confirms `welcome::sanitize_spec(self.new_project_spec.clone())`; preset-card clicks merge via `app.rs:apply_preset_to_new_project_spec` (preset dims/fps + typed name) and sanitize in `app.rs:handle_welcome_action`. Tests: `welcome.rs:render_smoke_new_project_form_without_clicks`/`new_project_form_fps_presets_count_and_labels_pinned`/`new_project_form_sanitize_interaction_keeps_29_97_preset`, `app.rs:blank_new_project_spec_defaults_to_untitled_horizontal`/`apply_preset_to_new_project_spec_preserves_typed_name`. Web `CustomSequenceDialog` was re-read: it has no fields beyond name/width/height/fps (+ preset chips). Remaining gap is verification only — GUI pass vs the web dialog (preset-chip presentation, web dimension bounds 64..=8192/default-name fixtures) — hence DONE-core, not DONE. | M3 | T503/project-model | U: defaults per preset; G |
| 2.4 | [DONE-core] Crash recovery / autosave drafts restore — `RecoveryDialog.tsx`, `services/auto-save.ts`, `hooks/useProjectRecovery.ts`, store `project-store.recovery.test` **T1809:** app-hosted end-to-end (T1278 claim superseded): `app.rs:restart_autosave_worker` is the sole `autosave::spawn_autosave_worker` site (closure calls `autosave::write_autosave_value`), `app.rs:refresh_autosave_snapshot` fed by `mark_dirty`, `app.rs:poll_welcome_recovery` primes the banner and the `update()` Welcome arm drains `welcome.rs:WelcomeState::take_recovery_accept`, `app.rs:normalize_recovered_project` repoints the project path, restarts the worker and deletes the consumed autosave (worker/recovery tests in `autosave.rs`/`welcome.rs`/`app.rs`). Remaining gap is verification only — kill-mid-save/corrupt-draft fixtures + GUI banner→recovered-project pass — hence DONE-core, not DONE. | M3 basic, M6 hardening | T503/project-model | F: corrupt/killed-mid-save fixtures; G |
| 2.5 | [DONE] Template gallery + category tabs + cards/heroes — `TemplateGallery.tsx`, `CategoryTabs.tsx`, `TemplateCard.tsx`, `TemplateHero.tsx`, `template-thumbnail.ts` — **T689:** `templates::BUILTIN_TEMPLATES` (9 web-mirrored specs), `templates::show_templates_gallery`/`TemplatesState` (category pills + gradient-thumb cards), hosted in `welcome.rs` (`templates::show_templates_gallery` call). | M3 | T503/templates | G vs `19-templates` capture |
| 2.6 | [PARTIAL] Template preview modal + placeholder customization → project — `TemplatePreviewModal.tsx`, `TemplatePlaceholderField.tsx`, `services/template-customization.ts` — **T689:** app wiring DONE (`app.rs::new_project_from_welcome` → `templates::template_by_id` → `templates::apply_template`) but content instantiation still STUB: `apply_template` ("pure stub") only sets dimensions/duration and lays `placeholder_count` placeholder clips/media on the first video track; web templates' real clips/effects/placeholder-field customization not instantiated. Preview-modal parity also not verified here. **T1278:** apply_template now instantiates media placeholders + text slots with web copy (templates.rs); media content remains placeholder. | M3 basic, M5 full | T503/templates, T503/text | U (digest/placeholder fixtures) + G |
| 2.7 | [MISSING] Save-as-template from editor — `components/editor/SaveTemplateDialog.tsx` (403) | M5 | T503/templates | U+G |
| 2.8 | [DONE-core] Project home/switcher, project lock banner, which-project routing — `ProjectSwitcher.tsx` (370), `ProjectLockBanner.tsx`, `services/project-lock.ts`, `project-replacement.ts` **T2181 re-check (still PARTIAL):** lock banner+gate and routing are app-wired — `app.rs` editor `TopBottomPanel` "project_lock_banner" (T1720) driven by `project_io::ProjectLockGuard` lost/read-only state, save gate `app.rs:save_blocked_by_lock` re-checked in the save path (truth-table + open-acquires-lock tests in `app.rs`/`project_io.rs`), and which-project routing via File > New Project → `welcome::AppScreen::Welcome` + `app.rs:handle_welcome_action`/`welcome::apply_welcome_action`. **T2402 flip PARTIAL→DONE-core (the T2181 "still missing" switcher clause superseded):** the in-editor ProjectSwitcher popover now exists — `app.rs:switcher_label`/`switcher_rows` (T2315) render the topbar `menu_button` over `welcome.ordered_recents()` minus the open project, rows open via `app.rs:open_project_path` (lock handling included) and the footer switches to Welcome exactly like File > New Project (`app.rs:handle_welcome_action`/`welcome::apply_welcome_action`); tests `app::switcher_label_trims_and_stars_only_when_dirty`/`switcher_rows_exclude_only_the_current_project`. The lock banner+gate and routing above are unchanged. Remaining gap is verification only — a linked locked-second-open GUI pass (this row's Verify = G) — hence DONE-core, not DONE. | M3 switcher, M6 lock | T503/project-model | G: locked-project second-open |
| 2.9 | [PARTIAL] Onboarding sheets (agent / AI / learn / pro) + coach marks/lessons — `components/onboarding/**` (69 files), `stores/onboarding-store.ts` — **T1278:** pure state machine (`onboarding.rs::OnboardingState`, 5 steps) persisted via `Settings::onboarding_state`, app-hosted wizard (`app.rs::show_onboarding_panel`, advance/skip saves); agent/AI/learn/pro sheets, coach marks, lessons still MISSING. | M8 (basic shell M3) | — (UI) + §4.12 agent | G vs `17-ai-chat*`, `01-welcome` onboarding tests |
| 2.10 | [MISSING] Practice project for lessons — `services/onboarding/practice-project.ts` | M8 | T503/project-model | U+G |

## 4.2 Editor shell & layout

Web sources: `components/editor/EditorInterface.tsx` (819),
`Toolbar.tsx`, `stores/editor-workspace-store.ts` (181),
`workspace-layout-store.ts` (259), `ui-store.ts` (687),
`editor-responsive.css` / `reference-workspace.css`, lazy-dialog latching
in `Toolbar.tsx` (Settings/Export/AI/Collab/Recorder/Package dialogs).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.2.1 | [PARTIAL] Editor layout: topbar, workspace panels (assets/inspector/preview/timeline/mixer), resizable/dockable panes, persisted layout — `EditorInterface.tsx`, `workspace-layout-store.ts` | M3 skeleton, M5 complete | — | G: resize, hide/show, restart persistence |
| 3.2.2 | [MISSING] Workspace modes (Manual ⇄ AI assist), panel visibility — `Toolbar.tsx` mode toggle, `ui-store.ts` panels | M6 (AI mode) | §4.12 | G |
| 3.2.3 | [PARTIAL] Toasts/notifications, error boundary, loading states — `components/Toast.tsx`, `ErrorBoundary.tsx`, `stores/notification-store.ts`, `ProcessingOverlay.tsx` **T2181 re-check (still PARTIAL):** toasts are app-mounted — `app.rs:editor_ui` calls `crash::render_toasts` every frame, `app.rs:push_toast` queues (export-terminal toasts in `app.rs:poll_export_job`; `app.rs:push_toast_queues_active_toast_drops_blank_and_renders` test) over lib `crash.rs:ToastQueue` (capped/expiring), and panic reporting is installed via `main.rs:main` → `crash::install_crash_hook` (crash log, `catch_unwind`-guarded writer). Still missing: a panel-level error boundary (a render panic still unwinds past the hook — the hook logs, it does not recover the frame) and a ProcessingOverlay-style loading modal (loading today = `status_line`, dialog progress, welcome loading label; 0 overlay hits in `src/`). | M1 skeleton, M3 complete | — | G |

## 4.3 Preview / program monitor

Web sources (decompose first!): `components/editor/Preview.tsx`
(9,205 LOC), `preview/` (59 prod files: `canvas-renderers.ts` 2,294,
`TrimMonitor.tsx`, `DynamicTrimTwoUp.tsx`, `MaskPenOverlay.tsx`,
`MotionPathOverlay.tsx`, `playback-watchdog.ts`, scrub/seek/proxy
helpers), `PreviewTransportControls.tsx`, `PreviewTimecode.tsx`,
`PreviewScrubber.tsx`, `PreviewProxyControls.tsx`, `SourceMonitor.tsx`
(697), `MulticamMonitor.tsx` (365), `scopes/`; bridges
`bridges/playback-bridge.ts` (560), `render-bridge.ts` (1,162),
`media-bridge.ts` (665); stores `engine-store.ts`, `preview-proxy-store.ts`,
`source-monitor-store.ts`, `trim-monitor-store.ts`.
Native decode refs: `services/native-decode.ts`, `native-ffmpeg-backend.ts`
(1,178), Tauri `commands/media.rs`, `aurora.rs` (370).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.3.1 | [PARTIAL] Program monitor: frame decode→composite→present, play/pause, scrub, timecode, loop/range — `Preview.tsx` (decomposed), `bridges/playback-bridge.ts` — **T689:** basic monitor exists (`preview::PreviewPane::ui`/`tick`, `preview::grab_frame_with_crop`, hosted in `app.rs`): one-shot ffmpeg spawn per requested frame, playhead-paced tick, scrub/seek. Playback *engine* still PARTIAL — `playback::FramePump` (T686) is now wired into `PreviewPane` (T716: `preview::PreviewPane` `sync_pump`/`start_pump`/`poll_pump` → `playback::FramePump::start`/`poll_latest`); still no audio, no timeline compositing, pumped frames unpaced vs playhead (T716 header in `preview.rs`), paused/seek stills remain per-frame grabs, no frame-hash goldens linked. **T1278:** pump pacing + vf_chain fingerprint restart landed; J/K/L shuttle ladder in transport.rs (take_shuttle_press). Still no audio (playback -an), no compositing. | M3 basic (single track), M4 full | T503/playback, T503/media-probe | F: frame-hash goldens at timestamps; G vs `07-preview` |
| 3.3.2 | [MISSING] Preview resolution scaling, proxy toggle, dropped-frame indicator/watchdog — `preview/preview-resolution.ts`, `PreviewProxyControls.tsx`, `DroppedFrameIndicator.tsx`, `playback-watchdog.ts` | M4 | T503/proxy | U+G: forced-drop fixture |
| 3.3.3 | [PARTIAL] Transform/crop/corner-pin editing on preview (handles, snapping) — `PreviewTransformControls.tsx`, `CornerPinOverlay.tsx`, `CropModeView.tsx`, `canvas-snapping.ts` — **T689:** preview crop + grab timeout DONE in the grab path (brief T665; no T665 tag in code): `crop::CropRect` (+ `to_model_crop`/`from_model_crop`), `preview::crop_filter_string` (ffmpeg `crop=`), `preview::crop_uv_rect` (pane UV sub-rect), `preview::FFMPEG_GRAB_TIMEOUT` (10s) + `grab_frame_rgba_with_crop_timed` (kill-on-timeout/cancel). On-preview transform handles/corner-pin/snapping editing and panel→project `Transform.crop` wiring still MISSING/PARTIAL (`crop.rs` panel is state-only sliders: "does not touch the project … yet"). **T2556 re-check (still PARTIAL; inspector section + seed/apply T2549 landed since T2532, preview grab wiring still not done):** the inspector crop sub-slice is now closed — section `inspector::render_crop_section`/`show_crop_controls` mounted in `render_inspector`, seed `inspector::crop_props_from_model_clip` in `app.rs:reconcile_inspector`, apply in `app.rs:apply_inspector_to_model_clip` (diff `inspector::crop_props_differ_from_model`, writes `CropProps::to_model_crop_option` into `clip.transform.crop` preserving `extra`, undo-sync + `mark_dirty`). **Not flipped — remaining functional gaps:** (1) preview application absent — verified at the grab site: `preview::PreviewPane::spawn_grab` passes crop `None` to both `grab_frame_rgba_with_crop_timed` and `grab_frame_rgba_with_effects_timed`, `app.rs` has 0 `set_crop` callers, and the `inspector.rs` crop header still concedes "no app caller reads the model crop yet" (STOP-C wiring not landed); (2) export rejects crop — `export::export_specs_from_project_core` named-rejects `transform.crop` at stage 'extract'; (3) on-preview editing still lib-only — `crop::handle_at`/`apply_handle_drag`/`crop_rect_in_picture` have 0 app/preview callers and corner-pin/snapping editing is absent. Functional gaps named in this row — PARTIAL stands. | M5 | T503/transform | G + U (geometry) |
| 3.3.4 | [MISSING] Text in-place editing on preview — `TextInPlaceEditor.tsx`, `text-inplace-edit.ts`, `text-selection-layout.ts` | M5 | T503/text | G |
| 3.3.5 | [MISSING] Mask pen / object-mask / planar-track / motion-path overlays — `MaskPenOverlay.tsx` (474), `ObjectMaskOverlay.tsx`, `PlanarTrackOverlay.tsx`, `MotionPathOverlay.tsx`, `MotionTrackingOverlay.tsx`; workers `object-mask-worker.ts`, `planar-track-worker.ts`, `motion-track-worker.ts` | M5 basic pen/mask, M6 tracking jobs | T503/motion, T503/masks | F: mask fixture frames; G |
| 3.3.6 | [MISSING] Source monitor: source clip play/trim-to-timeline, source transcript — `SourceMonitor.tsx`, `SourceTranscriptPanel.tsx` (333), `services/source-monitor-controller.ts`, `source-transcripts/*` | M4 | T503/playback, T503/captions | U+G |
| 3.3.7 | [MISSING] Trim monitor + dynamic-trim two-up — `preview/TrimMonitor.tsx` (219), `DynamicTrimTwoUp.tsx` (149), `services/trim-monitor.ts` (259) | M4 | T503/timeline-ops | U (trim plans) + G |
| 3.3.8 | [DONE-core] Scopes (waveform/vectorscope/histogram) — `scopes/` (3 prod), `workers/scopes.worker.ts`, `services/color-sampling.ts` — **T2181 flip PARTIAL→DONE-core:** scopes are now app-mounted in two hosts — `app.rs:central_preview_ui` paints `preview::paint_scopes` from `ScopesPanelState` toggles (Histogram/Waveform/Vectorscope checkboxes, T1968) fed by the retained preview frame, and `app.rs:color_window` feeds the same frame to `color::render_color_panel_with_scopes_and_dimensions`; compute+paint in lib (`color.rs:histogram_from_rgba`/`render_histogram_section`, `color.rs:vectorscope_from_rgba`/`render_vectorscope_section`, `waveform.rs:waveform_scope_from_rgba`/`paint_waveform_scope`, `preview.rs:ScopesPanelState`/`paint_scopes`) with known-buffer unit tests in `color.rs`/`preview.rs`/`waveform.rs` and app toggle-state tests. Remaining gap is verification only — linked known-frame goldens + GUI pass vs web captures — hence DONE-core, not DONE. | M5 | T503/color | F: known-frame scope values |
| 3.3.9 | [PARTIAL] Multicam monitor + multiview switching — `MulticamMonitor.tsx`, `inspector/MultiCameraPanel.tsx` (1,906; §4.5), `services/multicam-controller.ts`, `workers/multicam-analysis-worker.ts` — **T2469 re-check (re-labelled MISSING→PARTIAL):** the model/ops/switch/tab sub-slice has landed — typed `model::Project::multicam_sources` (`multicam::MulticamSource`, lenient deserializer; tests `model::project_multicam_sources_typed_field_wins_over_extra` et al.), pure ops in `multicam.rs` (`switch_clip_to_angle`, `multicam_clip_at_time`, `shared_time_at_timeline`/`media_time_at`, `clip_multicam_tag`), and an app-hosted Multicam tab in `app.rs:central_preview_ui` (T2452: canonical-bridged single pane showing the playhead clip's active angle at its media time, enabled by `app.rs:multicam_tab_enabled`; angle row buttons + number keys 1–9 via `app.rs:poll_multicam_angle_key`/`multicam_angle_index_for_key` T2456, both switching through `app.rs:switch_selected_clip_angle` → `multicam::switch_clip_to_angle` span-preserving retarget with mirror/pane follow-through; tests `app::switch_selected_clip_angle_retargets_model_mirror_and_pane`/`switch_selected_clip_angle_refusals_are_honest_and_atomic`/`multicam_angle_index_for_key_table`). Still not DONE-core — judged by this row's "monitor + multiview" text and the web `MulticamMonitor` (multi-tile grid of all angles on a shared clock, grid selector, fixed/follow audio mode, Record live-cut mode): the native pane is single-angle only (no multi-tile multiview grid), and there is no recording-cut mode, grid selector, or monitor audio-mode control (0 such hits in `app.rs` by grep; number keys switch the clip under the playhead, they do not record cuts while playing). Those are functional gaps, not verification-only — hence PARTIAL, not DONE-core. Analysis worker also absent. **T2473 re-check (still PARTIAL):** re-verified in current tree — `app.rs:switch_selected_clip_angle`/`poll_multicam_angle_key`/`multicam_tab_enabled`/`multicam_pane_target` stand, and grep of `app.rs` still finds no multi-tile multiview grid, grid selector, monitor audio-mode control or Record live-cut mode (0 hits); the T2472 create-from-selection button landed in the dirty `app.rs` working tree during this audit (uncommitted at audit time) but adds no multi-tile/record/grid surface. Functional gaps, not verification-only — PARTIAL stands. **T2496 re-check (still PARTIAL; switch/tab/keys/waveform/audio-rebuild landed, multiview/record/grid/audio-mode/flatten UI still absent):** since T2473 the single-angle slice gained its audio tail and the record-cuts core landed as a pure op — `multicam::record_multicam_cuts` (T2481, `multicam.rs:record_multicam_cuts`), `multicam::set_multicam_audio_mode`/`rebuild_multicam_audio` (T2484, `multicam.rs:set_multicam_audio_mode`/`rebuild_multicam_audio`), with app wiring for the rebuild only (T2487: `app.rs:rebuild_multicam_audio_for_source` ← `app.rs:switch_selected_clip_angle` at its stored mode and ← `app.rs:create_multicam_source_from_selection`, over `app.rs:multicam_plain_clips_snapshot`; tests `app::rebuild_multicam_audio_helper_creates_missing_audio_track` et al.). Tab/keys/waveform re-verified: `app.rs:central_preview_ui` Multicam tab + angle row, `app.rs:poll_multicam_angle_key` (its doc: "Native has no live-cut recording yet"), and the T2459 waveform strip via `strip_source_for_tab` Multicam branch in `central_preview_ui`. The T2495 reconcile port landed in the dirty `multicam.rs` working tree during this audit (absent at first grep — only the header deferral — present by final recount, uncommitted at audit time: `multicam::reconcile_multicam_audio`, tests `multicam::reconcile_creates_missing_derived_silences_and_is_idempotent` et al.; 0 app callers in `app.rs`, and the updated header still lists "the grid monitor" under Explicitly NOT here). Judged precisely by this row's "monitor + multiview switching" text against web `MulticamMonitor.tsx` (AngleTile multi-tile grid on a shared clock, grid selector Auto/2×2/3×3, audio-mode selector Follow/Fixed-angle, Place/Record/Flatten toolbar), the native pane is still single-angle only: 0 app callers for `record_multicam_cuts`/`set_multicam_audio_mode` (1 doc hit)/`flatten_multicam_clips`/`insert_multicam_clip`, 0 hits for a grid selector or "Multicam audio" control in `app.rs`, and the analysis worker is still absent. Switch/tab/keys/waveform/audio-rebuild are landed, but multiview grid, live-record UI, monitor audio-mode control and monitor flatten/place are functional gaps, not verification-only — PARTIAL stands, not DONE-core. **T2509 re-check (still PARTIAL; grid/record/audio/flatten/insert/reconcile landed since T2496, analysis worker + chosen-source/place-from-empty still absent):** the Multicam tab now carries the full monitor toolbar — multiview grid (T2503: `MulticamGrid` Auto/1×1/2×2/3×3 ComboBox in the angle row of `central_preview_ui`, `app.rs:multicam_tile_angles`/`multicam_tile_targets` resolving one tile target per angle in source order, non-active tiles driven on per-angle `PreviewPane`s with header + active-colour stroke and click-to-switch; nearest gates retained: linear (non-retimed) row clip, more than one angle, selector resolving to more than one column, else 1×1 keeps the single pane; tests `app::multicam_grid_columns_table`/`multicam_tile_angles_and_targets_resolve_in_order`/`multicam_grid_renders_headless_and_syncs_tile_panes`), live-cut recording (T2504: `app.rs:MulticamRecording`/`record_cut_append`/`multicam_recording_active_angle_id`, `start_multicam_recording`/`record_multicam_cut` — angle-row, tile and number-key presses append preview-only cuts while audio/flatten/place stay refused — /`stop_multicam_recording` committing via `multicam::record_multicam_cuts` as one undo step/`cancel_multicam_recording`, REC count + Stop/Cancel painted in the row; tests `app::multicam_recording_append_is_pure_and_preview_only`/`multicam_recording_stop_commits_cuts_as_one_undo_step`/`multicam_recording_cancel_discards_pass_without_model_change`/`multicam_recording_stop_refusal_keeps_pass_and_model`/`multicam_number_key_while_recording_appends_without_switching_model`), the T2499 tab controls (`app.rs:set_multicam_audio_mode_for_source` Follow/Fixed selector, `app.rs:flatten_multicam_clips_for_source`, per-angle ＋ `app.rs:insert_multicam_clip_at_playhead`; tests `app::set_multicam_audio_mode_fixed_derives_and_follow_restores`/`set_multicam_audio_mode_refusals_are_verbatim_and_atomic`/`flatten_multicam_clips_for_source_strips_tag_and_blocks_switch`/`insert_multicam_clip_at_playhead_places_chosen_angle_and_remirrors`), and T2500 reconcile wiring (`app.rs:reconcile_multicam_audio_after_edit` ← `switch_selected_clip_angle` + undo/redo/history completion over `multicam::reconcile_multicam_audio`; test `app::undo_reconciles_stale_fixed_multicam_derived_audio`). **Shared clock verified:** every tile's media time derives from the single canonical `transport.playhead_sec` (`multicam_tile_angles`: `shared_time_at_timeline` through the active angle's offset, then `media_time_at` per angle) and each tile pane's transport is written that media time per frame under the external-playing sync, so tiles cannot drift from the playhead by construction. **Not flipped — remaining functional gaps:** (1) analysis worker absent — web `workers/multicam-analysis-worker.ts` wraps core `analyzeMulticamDrift` (FFT cross-correlation of audio blocks fitted to a linear drift model; `multicam-workflow.ts:analyzeMulticamSyncInWorker` also takes the model intercept as the audio sync offset), and native `src/` has no drift/correlation analyzer at all (grep: 0 `analyzeMulticamDrift`/`findAudioOffset`/cross-correlation; `multicam::compute_angle_offsets` Audio branch only consumes a precomputed `audio_offset` that nothing produces). (2) No chosen-source state/selector: the tab resolves only the playhead/selected clip's source (the `start_multicam_recording` doc concedes native has no chosen-source state), so a source with no clip under the playhead cannot be monitored, recorded or placed. (3) Place is the per-angle ＋ insert from an existing row clip over that clip's own shared span (`insert_multicam_clip_at_playhead` doc), not web `placeMulticamSource`'s place-from-empty whole-common-range insert on a resolved target track. Functional gaps, not verification-only — PARTIAL stands. **T2532 re-check (still PARTIAL; chosen-source + place-from-empty T2516, drift core T2515/T2521, drift storage + drift-aware pane T2524 landed since T2509, drift-aware switch/insert T2531 dirty-tree only):** landed since T2509 — source picker + place-from-empty (T2516: `app.rs:multicam_chosen_source` header-row picker, `app.rs:resolved_multicam_source_id` resolution recording > chosen > row clip shared by tab/grid/record, `app.rs:place_multicam_clip_at_playhead` whole-common-range insert on the first video track; tests `app::multicam_chosen_source_wins_over_row_clip_and_deleted_chosen_falls_back`/`place_multicam_clip_from_empty_on_first_video_track_whole_range`), drift analysis core (T2515: `multicam::find_audio_offset_with_options` GCC-PHAT + `multicam::analyze_multicam_drift`/`fit_multicam_drift_model`, the pure core behind web `multicam-analysis-worker.ts`), create-flow audio sync (T2521: `app.rs:multicam_audio_sync_attempt` + `app.rs:decode_mono_f32` synchronous decode, `app.rs:audio_sync_offsets_or_fallback` confidence gate ≥ 0.2 with manual fallback), and per-angle drift storage + drift-aware pane (T2524: `multicam::MulticamAngle` wire `driftInterceptSeconds`/`driftSecondsPerSecond`, `multicam::apply_drift_analysis`, `multicam::media_time_at_angle`/`shared_time_at_timeline_with_angle` consumed by `app::multicam_tile_angles` and `app.rs:multicam_pane_target`). Grid/record/audio-mode/flatten/insert/reconcile from T2509 stand. **Not flipped — remaining functional gaps:** (1) drift-aware switch/insert not in the committed tree: `multicam::switch_clip_to_angle` → `switch_angle_media` still retargets on constant `from.offset`/`to.offset` and `multicam::insert_multicam_clip` still derives `in_point = shared_start − angle.offset` over constant-offset `multicam::multicam_common_range` (record inherits via the switch), so a drift-carrying angle's clips retarget on the wrong clock even though the pane mapping is drift-aware; T2531's drift-aware endpoint retarget (`multicam::switch_angle_media_drift_aware`, drift-aware common range/insert) landed in the dirty `multicam.rs` working tree during this audit (uncommitted at final recount — recorded here without any label relying on it). (2) analysis worker threading absent: no `worker.rs`/thread-job equivalent (`lib.rs` has no worker module), app decode + correlation runs synchronously on the caller's UI thread (`app.rs:decode_mono_f32` doc admits the cost vs web's Worker), and `multicam::analyze_multicam_drift`/`apply_drift_analysis` have 0 app callers (tests only in `multicam.rs`), so no app surface ever runs drift analysis or stores its result. Functional gaps named in this row (web `workers/multicam-analysis-worker.ts`) — PARTIAL stands. **T2556 re-check (still PARTIAL; drift-aware switch/insert T2531 committed and drift production at create T2536 landed since T2532 — T2532 gaps (1) and the 0-app-caller half of (2) superseded, worker threading remainder stands):** switch/insert are drift-aware in the committed tree — `multicam::switch_clip_to_angle` → `multicam::switch_angle_media_drift_aware`/`switch_media_endpoints` (record inherits via `multicam::record_multicam_cuts` → `switch_clip_to_angle`), and `multicam::insert_multicam_clip` maps drifted endpoints via `media_time_at_angle` over the drift-aware `multicam::multicam_common_range`. Drift is now produced at create — `app.rs:multicam_audio_sync_attempt` also runs `multicam::analyze_multicam_drift` per angle over the decoded samples and `app.rs:apply_drift_models` (→ `multicam::apply_drift_analysis`) is called from both create flows (`app.rs:create_multicam_source_from_selection`, `app.rs:create_multicam_source_from_dialog`), so the 0-caller remainder is gone at create. **Not flipped — remaining functional gap:** analysis-worker threading still absent — `multicam_audio_sync_attempt` runs synchronously on the caller's thread (`decode_mono_f32` + correlation in the create call, doc-admitted), there is no multicam analysis worker/job equivalent for `workers/multicam-analysis-worker.ts`, and drift runs only at create for an accepted audio sync (no re-analyze surface for existing sources). Functional gap named in this row — PARTIAL stands. | M5 | T503/multicam | U+G (angle-switch sync fixture) |
| 3.3.10 | [MISSING] Sequence colour-space menu, VR monitor overlay — `preview/SequenceColorSpaceMenu.tsx`, `VrMonitorOverlay.tsx`, `stores/vr-view-store.ts` | M5 basic, M8 VR polish | T503/color | G |

## 4.4 Timeline (tools: blade/trim/speed/etc.)

Web sources: `components/editor/Timeline.tsx` (1,879), `timeline/`
(53 prod files: `ClipComponent.tsx`, `TrackHeader.tsx` 469,
`ClipGainLine.tsx` 412, `ClipContextMenu.tsx` 410,
`useTimelineToolGesture.ts` 399, `TransitionHandle.tsx` 338,
`TextClipComponent.tsx`, `Playhead.tsx`, `TimeRuler.tsx`, `Keyframes*`),
stores `timeline-store.ts` (457), `project/timeline-item-slice.ts`,
`track-slice.ts` (396), `history-slice.ts` (510); services
`timeline-tool-nudge.ts`, `edit-point-commands.ts`, `dynamic-trim.ts`
(398), `premiere-edit-commands.ts` (550), `linked-timeline-edit.ts` (454),
`clip-speed-edit.ts`; core logic in `packages/core/src/timeline|editing`
(`prepareTimelineToolEdit`, `prepareEdgeMove`, `prepareMultiRateStretch`).

Tool modes confirmed in `useTimelineToolGesture.ts`:
edge modes `ripple | roll | stretch`, body modes `slip | slide`,
plus `blade` in `ClipComponent.tsx` (cursor + split on click, track-lock aware).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.4.1 | [PARTIAL] Timeline surface: ruler, playhead, tracks/headers, clip rendering (video/audio/text/graphic/shape/adjustment), zoom/scroll, track lock/mute/targeting — `Timeline.tsx`, `timeline/TimeRuler.tsx`, `TrackLane.tsx`, `TrackHeader.tsx`, `ClipComponent.tsx` family — **T689:** painting DONE-core (brief T641; code tags T602/T615/T616/T617): `timeline::timeline_ui`/`timeline_ui_vec` paint ruler+playhead, per-track clip rects (fill/waveform peaks/filmstrip cells), keyframe diamonds (`keyframe_diamond_points`), markers, and track headers (`track_header_rect`/`track_header_button_rect`, `TimelineState::ensure_track_headers`, M/S/Lock/Eye toggles); hosted in `app.rs`. **T2181 re-check (stays PARTIAL):** painting is hosted (`app.rs` editor panel → `timeline::timeline_ui`, `timeline_ui_vec` also in lib), lock gates edits (`timeline.rs:can_edit_track`, T1767), header split-brain is closed (`timeline.rs:toggle_track_header_button` outcome mirrored by `app.rs:sync_track_header_to_model` — Mute/Solo→`Track.muted`/`solo` + mixer row, Lock→`Track.locked`, Eye→`Track.hidden`, `mark_dirty` on change; app tests), and the scroll feed is widget-internal (the app scroll feed is the hosted widget itself: `timeline.rs:timeline_ui_readonly` captures `TimelineState::scroll_x_px` from the `egui::ScrollArea` every frame and consumes `TimelineState::request_scroll_x` pending offsets; zoom keys are app-wired via `timeline_view` zoom_in/zoom_out/reset_zoom copied into `px_per_sec`). NOT flipped: there is still no targeted-track (V1/A1) state (`timeline.rs`/`model.rs` `Track` has no target flag), `timeline.rs:apply_zoom_to_fit`/`zoom_to_fit_px_per_sec` are tested lib helpers with 0 app callers (no zoom-to-fit UI), scroll/zoom are not persisted across restart, and clip-type rendering parity plus the unlinked `06-timeline` GUI pass remain, on top of §3.4.2 editing limits below. | M4 | T503/timeline-model | U (coordinates tests ported) + G vs `06-timeline` |
| 3.4.2 | [PARTIAL] Selection (click/shift/range/linked), drag-move between/within tracks, drop modes, auto-scroll — `ClipComponent.tsx` drag logic, `utils/linked-timeline-selection.ts`, `stores/project/drag-placement.ts`, `timeline/track-hit-test.ts` — **T689:** linked selection DONE-core (`TimelineState::linked_selection` default-on, `TimelineClip::with_group_id`/`group_id`, `linked_indices`, T615; drags/trims/delete still act on the single primary clip per `timeline.rs` docs) and within-track horizontal drag-move with simple snapping exist. Between-track drag, drop modes, shift/range selection, collision handling, and auto-scroll still MISSING/PARTIAL (`timeline.rs`: body drag is horizontal only, no track change). | M4 | T503/timeline-ops | U (drop-mode fixtures) + G |
| 3.4.3 | [PARTIAL] **Blade/split** at click/playhead, split edit (J/L audio offsets) — `ClipComponent.tsx` `tool==="blade"`, `services/split-edit-commands.ts`, `stores/project/clip-slice.ts` (460) — **T689:** `timeline::split_at_playhead` (first clip strictly containing playhead; edge/outside = no-op) + tests exist and the widget reports `split_requested`. Linked A/V split and J/L audio-offset split-edit still MISSING; operates on view `TimelineClip` (whole-clip peaks copied, not re-bucketed), no `model::Clip` split. **T2556 re-check (still PARTIAL; linked A/V split T2541 + app playhead/blade T2545 landed since T2532, J/L split-edit remainder stands — the T689 "linked A/V split still MISSING" clause above is superseded):** linked split is end-to-end — lib `timeline_ops::split_linked_at`/`split_selected_linked` (every straddling group member cut at one time, group kept on both pieces, locked-track gating), app routing in `app.rs:editor_ui` for both requests (`split_requested` playhead branch anchored on the strictly-containing clip and `blade_split_requested` click branch, both via `split_selected_linked` with `timeline.linked_selection` + `app::locked_track_indices`), follow-through `app::apply_split_result` (clip_media clones for right pieces, undo re-sync, `mark_dirty`; tests `app::linked_playhead_split_splits_group_and_aligns_media`/`blade_split_splits_clicked_clip_and_partner_when_linked`). **Not flipped — remaining functional gap:** split-edit is still absent — 0 hits in `src` for web `split-edit-commands.ts` (`makeSplitEdit`/`extendSelectedEdit`/`nudgeSelectedEditSide`): J/L audio leading/trailing cuts, Extend Edit and side-only edit nudges are unported (native J/L remains the transport shuttle ladder, `transport.rs:take_shuttle_press`). The row names split edit (J/L audio offsets), so the gap is functional, not verification-only — PARTIAL stands. | M4 | T503/timeline-ops | U: split fixtures incl. linked A/V; G |
| 3.4.4 | [DONE-core] **Trim — ripple**: edge drag shifts trailing clips — `useTimelineToolGesture.ts`, `services/edit-point-commands.ts`, `ClipSpeedDialog.tsx` ripple flag — **T689:** `timeline::ripple_trim_clip` (set duration, shift same-track followers starting at/after old end by delta; `ripple_trim_clip_shorten_and_lengthen_shift_same_track_followers` tests) flips T630 M2-09 MISSING→core done. Still PARTIAL beyond core: view `TimelineClip` only (no source-window/speed-aware web ripple), no edge-drag gesture/app call site found (grep: def+tests only), sync-track following not modelled. | M4 | T503/timeline-ops | U (ripple plans) + G |
| 3.4.5 | [DONE-core] **Trim — roll**: edit-point drag moves the cut between neighbours (Alt-drag = this track only) — `timeline-tool-nudge.ts`, `store edit-point-store.ts`, `EditPointTrimEntry.tsx` — **T689:** T670 wrappers in `timeline_ops` (`roll_clip`/`roll_selected` → `timeline::roll_edit`, bool surface, non-finite delta rejected) over the T630-tested `roll_edit` geometry. Still PARTIAL beyond core: left-clip-addressed only, no frame-snap/source-handle/rate/reversed/generated clamping, linked/caption/transition/sync-lock caller's concern, no gesture/`app.rs` call site, `TimelineClip` not `model::Clip`. | M4 | T503/timeline-ops | U + G |
| 3.4.6 | [DONE-core] **Trim — slip**: body drag shifts source in/out — `BODY_MODES`, core `prepareTimelineToolEdit` — **T689:** T670 wrappers in `timeline_ops` (`slip_clip`/`slip_selected` → `timeline::slip_clip`/`SlipState`, headroom-clamped offset, stores into caller's `SlipState`) flip the T630 "returned offset only" helper into a named bool op. Still PARTIAL beyond core: by construction mutates no clip (view clip has no source in/out field — caller must apply offset to project `inPoint`/`outPoint`); assumes speed 1, no frame-snap, no image/motion-clip rejection, no gesture wiring. | M4 | T503/timeline-ops | U + G |
| 3.4.7 | [DONE-core] **Trim — slide**: body drag moves clip, neighbours compensate — `BODY_MODES` — **T689:** T670 wrappers in `timeline_ops` (`slide_clip`/`slide_selected` → `timeline::slide_clip`, web slide: subject moves, both neighbours resize, outer ends fixed; plus distinct `slide_with_followers` ripple-style group move) over the T630-tested geometry. Still PARTIAL beyond core: no frame-snap/source-handle/rate/reversed clamping, linked/caption/transition/sync-lock not modelled, no gesture/`app.rs` call site, `TimelineClip` not `model::Clip`. | M4 | T503/timeline-ops | U + G |
| 3.4.8 | [DONE-core] **Rate stretch**: edge drag scales duration/speed, multi-selection + linked audio, Alt = no ripple — `prepareMultiRateStretch`, `ClipSpeedDialog.tsx` (165) — **T689:** flips T630 M2-13 MISSING→core done via `timeline_ops::stretched_duration`/`rate_stretch_clip`/`rate_stretch_selected` (T649: preserve source length, `duration*old_rate/new_rate`, rates clamped 0.1–4.0 via `speed::clamp_rate`). Still PARTIAL beyond core: single-clip, no ripple/collision (caller-owned), multi-selection/linked-audio is caller's loop not built in, Alt=no-ripple and edge-drag gesture not wired, `TimelineClip` not `model::Clip`. | M4 | T503/timeline-ops | U (multi-stretch fixture) + G |
| 3.4.9 | [DONE-core] Nudge (frame/large-frame, edge choice, keyboard) — `timeline-tool-nudge.ts` (113), `useTimelineToolGesture.ts` `chooseNudgeEdge` — **T689:** flips T630 M2-14 MISSING→core done via `timeline_ops::nudge_clip`/`nudge_selected` (T649: shift `start_sec` by delta, clamp ≥0, non-finite delta rejected, zero delta verbatim no-op). Still PARTIAL beyond core: no frame/large-frame step or `chooseNudgeEdge` edge-choice semantics, no keyboard handler/`app.rs` call site found, no snapping/collision/upper bound, `TimelineClip` not `model::Clip`. | M4 | T503/timeline-ops | U + G |
| 3.4.10 | [PARTIAL] **Speed**: constant speed/duration/reverse/pitch dialog, speed ramps, time interpolation — `ClipSpeedDialog.tsx`, `inspector/SpeedRampSection.tsx` (748), `SpeedSection.tsx`, `services/clip-speed-edit.ts`, `time-interpolation-edit.ts`, `utils/format-speed.ts` — **T2316 re-check (still PARTIAL):** the constant-rate dialog is now app-hosted end-to-end (T2244) — `speed::render_speed_panel` in `app.rs:speed_window`, seeded per clip by `speed_state_for_model_clip` (in `reconcile_inspector`) and written back by `app.rs:write_back_speed_if_changed` to `clip.speed`/`reversed`/`pitch_correction` (tests `app::speed_write_back_persists_panel_edit_to_model_clip` + seed/write-back cases in `app.rs`; panel/math tests in `speed.rs`). **T2402 re-check (still PARTIAL; T2316 restretch clause superseded):** the timeline mirror IS now re-stretched on a rate edit and seeded on rebuild (T2325) — `app.rs:write_back_speed_if_changed` captures the canonical old rate, writes the model fields, then re-stretches the selected mirror via `timeline_ops::rate_stretch_clip` before `mark_dirty` (single-clip, no ripple; reverse/pitch-only edits never re-stretch), and `app.rs:rebuild_from_project` seeds each mirror's `speed_rate` from the model clip's `speed` (tests `app::speed_write_back_rate_change_restretches_selected_mirror` et al.). Still not flipped: ramp keys remain preview/model-mapped only (`inspector::speed_keyframes_from_model`/`apply_speed_keyframes_to_model`, `speed::rate_at_time`/`integrate_rate` math) with no key-editing UI in panel or inspector — verified by grep of `speed.rs`: `render_speed_panel` is the constant-rate panel only (single-key curve preview via `paint_speed_curve`) and no add/remove/drag key widgets exist (the T2336 ramp-editing investigation had not landed at this recount) — and easing/time-interpolation editing is not represented (`speed.rs` deliberately does not consult the model `SpeedKeyframe.easing` field; `model::Clip::time_interpolation` has no editing surface). **T2469 re-check (still PARTIAL; the T2402 "no key-editing UI" clause superseded, the easing/time-interpolation clause stands):** ramp-key editing has now landed end-to-end — panel rows in `speed::render_speed_panel` (T2429: per-key time/rate DragValues + Delete via `speed::delete_speed_key`, manual Add-key draft via `speed::add_speed_key`/`next_speed_key_time`; tests `speed::add_speed_key_table_inserts_sorts_clamps_and_dedupes`/`delete_speed_key_table_removes_and_rejects_out_of_range`), app integrator `app.rs:write_back_speed_if_changed` (T2431: whole-state compare now covers keyframes, writes via `app.rs:apply_panel_speed_keyframes_to_model_clip` preserving matched ids/easings/extras; seed via `app.rs:speed_state_for_model_clip` ← `inspector::speed_keyframes_from_model`; tests `app::speed_ramp_only_edit_persists_preserving_matched_ids`/`speed_ramp_empty_edit_clears_model_to_none`), and export segmentation (T2433: `export::export_speed_segments` splits a ramped clip into constant-rate `ExportSpeedSegment`s in the source domain honouring stored key easing, rejecting duration-vs-integral mismatch >1e-3; tests `export::export_specs_speed_ramp_segments_match_web_integral`/`export_specs_speed_ramp_start_key_easing_shapes_integral`/`export_specs_ramped_audio_clip_presplits_with_edge_fades_only`). Not flipped — judged by this row's text ("constant speed/duration/reverse/pitch dialog, speed ramps, **time interpolation**"), the remaining gaps are functional, not verification-only: (1) time-interpolation/easing *editing* is still absent — `model::Clip::time_interpolation` has no editing surface and export rejects it (`export.rs` stage 'extract': "time_interpolation is not supported yet (cuts-only P0)"), `speed::rate_at_time` deliberately does not consult `SpeedKeyframe.easing`, and the panel edits time/rate only (stored easings survive write-back, but cannot be set in the UI); (2) mirror restretch is still base-rate-only — `app.rs:write_back_speed_if_changed` re-stretches via `timeline_ops::rate_stretch_clip` only when `rate_changed`, and the ramp-only test pins "mirror does not stretch (rate unchanged)", so a ramp-only edit changes the integral duration without updating mirror occupancy/`clip.duration` (which the T2433 duration reject then trips on at export); (3) phase-1 export restriction stands — `export.rs` rejects a multi-segment speed-ramped clip at an xfade boundary ("multi-segment ramped edges are not supported yet (phase-1)", test `export::export_specs_xfade_rejects_ramped_multi_segment_edge`). **T2473 re-check (still PARTIAL; T2469 clauses re-verified, no new landing):** panel ramp editing (`speed::add_speed_key`/`delete_speed_key` in `speed::render_speed_panel`), integrator `app.rs:write_back_speed_if_changed` → `apply_panel_speed_keyframes_to_model_clip`, and export segmentation `export::export_speed_segments` all stand in the current tree; remainders unchanged — time-interpolation editing absent and export rejects it (`export.rs` stage 'extract': "time_interpolation is not supported yet"), ramp-only edits do not restretch the mirror (`rate_changed` gate in `app.rs:write_back_speed_if_changed`), and the phase-1 ramped-xfade-edge reject stands (`export.rs`: "multi-segment ramped edges are not supported yet (phase-1)"). Judged by this row's text (incl. time interpolation), the gaps are functional — PARTIAL stands. **T2496 re-check (still PARTIAL; ramp export T2433 re-verified with its phase-1 reject, no new landing since T2473):** constant-rate dialog + ramp-key editing + export segmentation all stand in the current tree — `speed::render_speed_panel` (`speed::add_speed_key`/`delete_speed_key`), integrator `app.rs:write_back_speed_if_changed` → `apply_panel_speed_keyframes_to_model_clip`, and `export::export_speed_segments` splitting a ramped clip into constant-rate segments honouring stored key easing (tests `export::export_specs_speed_ramp_segments_match_web_integral` et al.). The phase-1 restriction is live in code, not just noted: `export.rs` rejects a multi-segment ramped clip at an xfade boundary ("multi-segment ramped edges are not supported yet (phase-1)", test `export::export_specs_xfade_rejects_ramped_multi_segment_edge`). Remainders unchanged and still functional under this row's text (incl. time interpolation): (1) time-interpolation/easing editing absent — export rejects it (`export.rs` stage 'extract': "time_interpolation is not supported yet") and the panel edits time/rate only; (2) ramp-only edits do not restretch the mirror — `app.rs:write_back_speed_if_changed` re-stretches via `timeline_ops::rate_stretch_clip` only under its `rate_changed` gate. PARTIAL stands. | M4 dialog/basic ramp, M5 ramps full | T503/timeline-ops, T503/audio | U + F (duration math) + G |
| 3.4.11 | [PARTIAL] Keyframes: clip + effect keyframes, easing curves, keyframe editor panel — `timeline/Keyframe*.tsx`, `EasingCurve.tsx`, `KeyframeEditorPanel.tsx` (668), `inspector/KeyframesSection.tsx` — **T689:** timeline diamonds DONE-core (`timeline::keyframe_diamond_points`, T602, painted in `timeline_ui*`) and panel prototype exists (`keyframes::KeyframesPanelState`/`KeyframeView` ↔ `model::Keyframe`, add-at-playhead/delete, Linear/Hold interpolation). Still PARTIAL: panel is state-only (does not touch project/selected clip's keyframes per its docs), non-numeric channel values lossy via `as_f64`, easing curves/bezier handles and effect-keyframe editor not ported (`Interpolation::from_model` returns `None` for easings other than linear/hold). **T1278:** panel now app-mounted (keyframes_window); edits selected mirror clip keyframe_secs + dirty; no undo command, easing/effect-keyframe editor still missing. | M5 | T503/animation | U + G |
| 3.4.12 | [PARTIAL] Markers (clip/timeline/beat), clip gain line + fades, track automation lanes — `MarkersPanel.tsx` (456), `ClipMarkersList.tsx`, `BeatMarkerOverlay.tsx`, `ClipGainLine.tsx`, `AudioClipFade.tsx`, `TrackAutomationLanes.tsx`, `services/clip-gain-edit.ts`, `marker-commands.ts` | M4 markers/gain, M5 automation | T503/timeline-model | U + G |
| 3.4.13 | [MISSING] Sequence tabs, nested sequences, linked comps on timeline — `timeline/SequenceTabs.tsx`, §1.7 comp windows, `services/linked-comp-commands.ts` | M4 tabs/nested basic, M5 comps full | T503/linked-comps | U + G |
| 3.4.14 | [PARTIAL] Clip context menus, graphic-clip menus, cut/copy/paste clips, insert/overwrite edits — `ClipContextMenu.tsx` (410), `GraphicsClipContextMenu.tsx`, `services/premiere-edit-commands.ts`, `assembly-commands.ts`, `timeline-item-actions.ts` (282) — **T689:** clip context menu painting DONE-core (`timeline::ClipContextAction::ALL` — 5 items: Split/Delete/Duplicate/Freeze/Properties — `Response::context_menu` in `timeline_ui*`, `apply_clip_context_action` → outcome request flags, T617; secondary-click selects linked-aware first). Still PARTIAL: graphic-clip menu, cut/copy/paste, and insert/overwrite (premiere/assembly commands) not in the 5-item menu as found. **T2556 re-check (still PARTIAL; clipboard app wiring T2535 landed since T2532, graphic/insert-overwrite remainders stand):** cut/copy/paste is now app-wired — `app.rs:copy_selected_clips`/`cut_selected_clips`/`paste_clips`/`clipboard_selection_indices`/`clipboard_can_copy`/`clipboard_can_paste` over lib `timeline::copy_clips_to_clipboard`/`paste_clips_from_clipboard` plus per-clip model/media templates (`app.rs:clipboard_source_for`), Edit-menu items + Ctrl+X/C/V chords, linked-selection expansion, collided-group remint on paste and typed model/text clip minting (tests `app::copy_selected_clips`/`paste_clips`/`cut_selected_clips` atomicity cases). **Deviation verified:** paste preserves each copied clip's original track (`paste_clips_from_clipboard` with `track_override: None`) and inserts atomically via `timeline_ops::insert_clip_at(.., ripple=false)`, which pushes at the end of the mirror slice (appended/stacked above pre-existing clips in slice order) and rejects overlaps/locked tracks whole — non-ripple insert only. **Not flipped — remaining functional gaps:** graphic-clip menu still absent (0 hits in `src`), context menu still the 5-item `timeline::ClipContextAction::ALL`, and the row's insert/overwrite edits are not app-wired (no ripple Paste-Insert chord/item and no paste-overwrite; `timeline_ops::overwrite_clip_at` is lib + tests only with 0 app callers). Functional gaps — PARTIAL stands. | M4 | T503/timeline-ops | U + G |
| 3.4.15 | [PARTIAL] Undo/redo + history/versions panels — `history-slice.ts`, `inspector/HistoryPanel.tsx`, `VersionsPanel.tsx` (232), `services/project-versions.ts`, `version-commands.ts` | M4 basic, M8 versions full | T503/history | U: undo-stack fixtures; G |
| 3.4.16 | [MISSING] Render-status bar (background render state on timeline) — `timeline/RenderStatusBar.tsx` (196), `services/render-cache-service.ts` | M6 | T503/render-cache | G |

## 4.5 Inspector — shell, video, audio, text, captions

Web sources: `components/editor/InspectorPanel.tsx` (1,181) +
`inspector/` (134 prod files, 36,779 prod LOC; `shell/*` controls,
`tabs/*`: Ai/Animate/Audio/Color/Effects/Speed/Style/Transform,
`looks/*`). This is the largest single porting surface after preview —
split by tab below; every section is a separate row in the parity audit.

**Shell**

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.5.1 | [PARTIAL] Inspector shell: tabs, sections, sliders/numeric drafts, multi-clip editing, tab error boundaries — `InspectorPanel.tsx`, `inspector/shell/*`, `inspector/lazy-inspector-panels.tsx`, `stores/inspector-navigation-store.ts` — **T2556 re-check (still PARTIAL; multi-clip v1 T2540 landed since T2532, sections unseeded in multi):** multi-clip editing v1 is app-hosted — seed merge `app.rs:merge_inspector_seed_views` + stored baseline `inspector_multi_seed` in `app.rs:reconcile_inspector`, header `app.rs:inspector_multi_title` ("{n} clips selected"), batch apply `app.rs:apply_inspector_multi` (baseline-diff edited transform/audio/stabilization fields written to every selected model clip, `mark_dirty` once); shell tabs/sections/numeric drafts/error boundaries stand (`inspector::NumericDraft`/`draft_commit`, `catch_unwind` section wrapper in `inspector.rs:render_inspector`). **Not flipped — remaining functional gap:** sections stay unseeded placeholders in multi mode — `merge_inspector_seed_views` clears Transition/Multicam/Crop snapshots and the speed ramp, effects/speed/colour panels seed neutral defaults in `reconcile_inspector` with write-backs guarded off in multi (`app.rs:write_back_effects_if_changed`/`write_back_speed_if_changed`/`write_back_color_grading_if_changed` multi guards), and `apply_inspector_multi` excludes `speed_rate`/start/duration/name and persists no Transition/Multicam/Speed/Effects state. Functional gap, not verification-only — PARTIAL stands. | M5 | T503/project-model | U (numeric-draft) + G vs `08-inspector-video`, `09-inspector-audio`, `10-text-captions` |
| 3.5.2 | [PARTIAL] Clip header / selection summary, linked-comp & nested-sequence sections — `shell/InspectorClipHeader.tsx`, `NestedSequenceSection.tsx`, `AdjustmentLayerSection.tsx` | M5 | T503/timeline-model | G |

**Video**

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.5.3 | [PARTIAL] Transform (position/scale/rotation/anchor), 3D transform, crop, blend mode/opacity, alignment — `PrimaryVideoProperties.tsx` (493), `tabs/TransformTab.tsx`, `Transform3DSection.tsx`, `CropSection.tsx`, `BlendingSection.tsx`, `AlignmentSection.tsx` | M5 | T503/transform | U (transform tests) + G |
| 3.5.4 | [PARTIAL] Colour: correction, wheels, HSL + secondary, curves/Hue curves, white balance, match colour, comparison — `ColorGradingSection.tsx` (522), `ColorWheelsControl.tsx`, `HSLControls.tsx`, `CurvesEditor.tsx`, `looks/WhiteBalancePresets.tsx`, `MatchColorPopover.tsx`, `ComparisonSection.tsx`, `tabs/ColorTab.tsx` **T2181 text fix (still PARTIAL):** `app.rs:central_preview_ui` calls `preview.set_effects(vec![self.effect_state.clone()])` every frame (`preview.rs:PreviewPane::set_effects`, fingerprint-invalidating, tested), so the shared Effects/Color state reaches preview grabs. Remaining gap is application depth, not the preview call: white balance is still not applied (`app.rs:color_window` honest label "White balance is not applied to preview or export yet"; `color.rs:apply_white_balance_to_frame` has 0 app callers, tests only), the wheels/HSL/curves grade section is lib-only (`color.rs:render_color_grade_section`/`ColorGradeState`/`color_grade_filter_chain` — 0 app callers; curves point editing is a labelled summary with reset, no point editor, secondary HSL absent), and match-colour/comparison sections are absent in `color.rs`. **T2556 re-check (still PARTIAL; WB preview T2542 + carrier seed/write-back T2550/T2552 landed since T2532, grade apply/export remainders stand — the T2181 "0 app callers / not applied" clauses above are superseded for WB preview and for grade hosting/seed/write-back):** WB preview applies in `app.rs:central_preview_ui` (guarded `color::apply_white_balance_rgba` on the retained frame before the LUT block, gate `app.rs:white_balance_preview_should_apply`); both panels seed from the typed carrier in `app.rs:reconcile_inspector` (`color::color_panel_state_from_color_grading` / `color::color_grade_state_from_color_grading`, T2550) and persist via `app.rs:write_back_color_grading_if_changed` (T2552, `color::with_white_balance` / `color::with_color_grade_state` into `clip.color_grading`, separate WB/grade gates, multi-clip guard); grade section hosted (`color::render_color_grade_section` in `app.rs:color_window`). **Not flipped — remaining functional gaps:** (1) grade preview apply absent — `color::apply_color_grade`/`color::color_grade_filter_chain` remain lib-only with 0 app callers and the window label reads "Color grade is not applied yet"; (2) WB/grade export absent — `export::export_specs_from_project_core` named-rejects any `clip.color_grading` at stage 'extract', so a WB-only edit cannot export; (3) curves point editing still summary + reset only (`color::render_color_grade_section` shows `CURVE_POINT_EDITING_LABEL` = "Curve point editing coming soon"), secondary HSL and match-colour/comparison sections still absent. Functional gaps — PARTIAL stands. | M5 | T503/color | F: grade fixtures (frame diffs); G vs `08-inspector-video` |
| 3.5.5 | [PARTIAL] Stabilization, warp, morph cut, auto-reframe — `StabilizationSection.tsx`, `BackgroundRemovalSection.tsx`, `MorphCutControls.tsx`, `AutoReframeSection.tsx`; services `warp-stabilizer-service.ts`, `morph-cut-service.ts`, `auto-reframe-subject.ts` — **T2316 re-check (re-labelled MISSING→PARTIAL; T2241 "no runner" claim superseded):** the stabilization sub-slice is now end-to-end — inspector section hosted (`inspector.rs:render_stabilization_section`/`show_stabilization_controls` from `render_inspector`) with the model persistence bridge (`inspector.rs:stabilization_from_model` seeding, `stabilization_to_model` write-back preserving opaque web `warp`/`warpAnalysis` keys; bridge round-trip tests), plus the export prepare stage (T2305): `export.rs:run_stabilization_prepare_stage` runs `run_vidstab_detect_stage` + `run_vidstab_transform_stage` per enabled clip before stage 'video' and fails honestly at stage 'stabilize' (`export.rs:STABILIZE_UNAVAILABLE_ERROR`) when ffmpeg lacks vidstab filters, driven from `export_queue.rs` (tests `export_queue::native_stabilized_plan_fails_at_stabilize_stage_and_preserves_output`/`native_stabilize_stage_selection_and_weights`); preview still does not apply it live (`inspector.rs:STABILIZATION_STUB_NOTICE`). Still absent (0 hits in `apps/native-editor/src`): warp editing (opaque key preservation only), morph-cut editing (`transitions.rs:TransitionKind::MorphCut` is a transition kind, xfade-unmapped), auto-reframe, background removal. Hence PARTIAL for the full row, not DONE-core. **T2469 re-check (still PARTIAL; no stale sentence found beyond the T2316 note above):** the stabilization sub-slice is unchanged end-to-end — inspector notice now reads `inspector::STABILIZATION_STUB_NOTICE` = "Preview doesn't apply stabilization — export does" (T2312 wording; preview still does not apply it live), bridge `inspector::stabilization_from_model`/`stabilization_to_model` round-trips preserving opaque keys, and the export prepare stage `export::run_stabilization_prepare_stage_observed` (`run_vidstab_detect_stage` + `run_vidstab_transform_stage`, honest `STABILIZE_UNAVAILABLE_ERROR`) is driven from `export_queue.rs`. Still absent by grep of `apps/native-editor/src`: warp editing (`warp`/`warpAnalysis` are opaque preserved keys in `inspector.rs` bridge tests only, no view field/editor), morph-cut editing (`transitions::TransitionKind::MorphCut` is a kind only; `transitions::xfade_transition_name(MorphCut) == None` pinned by test, so it does not export as xfade), auto-reframe and background removal (0 hits). Warp is a named sub-scope of this row, so the gap is functional, not verification-only — PARTIAL stands. **T2473 re-check (still PARTIAL):** export stages re-verified — `export_queue.rs` drives `export::run_stabilization_prepare_stage_observed` (`run_vidstab_detect_stage` + `run_vidstab_transform_stage`); warp still opaque-only (`warp`/`warpAnalysis` preserved keys in the `inspector.rs` bridge, no editor/view field), morph-cut still xfade-unmapped (`transitions::xfade_transition_name(MorphCut)` is None, pinned by test), auto-reframe/background removal still absent. Warp is named row scope, so the gap is functional — PARTIAL stands. | M6 (analysis jobs) | T503/motion | F + G |
| 3.5.6 | [MISSING] Green screen / UltraKey, behind-subject, PiP — `GreenScreenSection.tsx`, `UltraKeyControls.tsx`, `BehindSubjectSection.tsx`, `PiPSection.tsx` | M5 | T503/video | F + G |
| 3.5.7 | [MISSING] Masks & tracking (inspector side) — `MaskSection.tsx`, `MaskPenControls.tsx`, `ObjectMaskControls.tsx`, `MotionTrackingSection.tsx`, `PlanarTrackingSection.tsx`, `motion-glyphs.tsx` | M5 controls, M6 track jobs | T503/motion (§3.3.5 overlays) | F + G |
| 3.5.8 | [PARTIAL] Multicam panel (sync, angles, flatten) — `MultiCameraPanel.tsx` (1,906), `multicam-workflow.ts`, `MultiCameraDialog.tsx`, `MulticamSourceDialog.tsx` — **T2469 re-check (re-labelled MISSING→PARTIAL):** the lib/model sub-slice behind this panel has landed — `model::Project::multicam_sources` (typed field, §3.3.9), `multicam::create_multicam_source` (T2464 creation validation/scaffold), `multicam::compute_angle_offsets`/`set_multicam_angle_offsets` (sync), `multicam::flatten_clip`/`flatten_multicam_clips` (flatten), `multicam::insert_multicam_clip`, `multicam::delete_multicam_source`, all unit-tested in `multicam.rs`, plus the app-side angle switch that consumes existing sources (§3.3.9). Still not DONE-core — the panel itself is absent: verified by grep, 0 hits for `multicam` in `inspector.rs` and 0 app callers in `app.rs` for `create_multicam_source`/`flatten_multicam_clips`/`insert_multicam_clip`/`compute_angle_offsets`/`set_multicam_angle_offsets`, so there is no sync/angles/flatten panel, no create-source dialog, and no UI to create a multicam source or insert/flatten a clip from the app (existing projects' sources can be viewed/switched via §3.3.9 only). UI-create/sync/flatten are this row's named scope, so the gap is functional, not verification-only — hence PARTIAL, not DONE-core. **T2473 re-check (still PARTIAL):** the T2472 multicam create UI landed in the dirty `app.rs` working tree during this audit — header button "Create source from selection" → `app.rs:create_multicam_source_from_selection` → `multicam::create_multicam_source`/`compute_angle_offsets`, tagging representative clips (tests `app::create_multicam_source_from_selection_creates_source_and_tags_clips` et al.; uncommitted at audit time, recorded here without any label relying on it) — but still 0 `multicam` hits in `inspector.rs` and 0 app callers for flatten/insert/sync-offset setters, so there is no sync/angles/flatten panel (create-from-selection only, no create-source dialog). Functional gap — PARTIAL stands. **T2496 re-check (still PARTIAL; create-from-selection + audio-rebuild wiring landed since T2473, panel UI still absent):** the T2472 create UI is now committed in-tree (not dirty-tree-only) — header button "Create source from selection" in `app.rs:central_preview_ui` → `app.rs:create_multicam_source_from_selection` → `multicam::create_multicam_source` (T2464) + `multicam::compute_angle_offsets`, tagging representative clips, with its audio tail from T2487 (`app.rs:rebuild_multicam_audio_for_source` on the created source's mode); tests `app::create_multicam_source_from_selection_creates_source_and_tags_clips` et al. Lib additions since T2473 are pure ops only: `multicam::record_multicam_cuts` (T2481), `multicam::set_multicam_audio_mode`/`rebuild_multicam_audio` (T2484), `multicam::insert_multicam_clip` (T2464 core). Still no panel: grep verifies 0 `multicam` hits in `inspector.rs` (no inspector multicam section at all) and 0 app callers in `app.rs` for `flatten_multicam_clips`/`insert_multicam_clip`/`set_multicam_angle_offsets`/`delete_multicam_source`/`record_multicam_cuts`, with `set_multicam_audio_mode` at 1 doc-comment hit only — so there is no sync UI (offset editing/`set_multicam_angle_offsets` unreachable), no angles panel (rename/remove/offset per angle), no flatten/insert panel actions, and no create-source dialog (the header flow is selection-only, manual offsets derived from placement, per `app.rs:create_multicam_source_from_selection` docs). The reconcile pure op (T2495, in flight at briefing) landed in the dirty `multicam.rs` working tree during this audit (uncommitted at final recount: `multicam::reconcile_multicam_audio` + `reconcile_*` tests, 0 app callers) — a lib-only post-action re-derivation with no panel surface, so it does not close this row's panel UI gap. Sync/angles/flatten panel UI is this row's named scope, so the gap is functional, not verification-only — PARTIAL stands. **T2509 re-check (still PARTIAL; inspector Multicam section landed T2505, create dialog/rename/audio-sync still absent, delete-source T2508 dirty-tree only):** the panel sub-slice is now mounted — `inspector::render_multicam_section` (in `render_inspector` after Transition whenever the view carries `ClipPropsView::multicam`: source name, per-angle name/media/active rows with editable sync-offset DragValues, Follow/Fixed audio-mode selector, `MULTICAM_APPLY_NOTE`), seeded resolved at the app boundary (`app.rs:reconcile_inspector` → `inspector::multicam_props_from_clip_and_sources` over `project.multicam_sources`) and applied in `app.rs:apply_inspector_to_model_clip` (diff via `inspector::multicam_props_differ_from_source`; audio via `app.rs:set_multicam_audio_mode_for_source` with derived-audio rebuild, offsets via `multicam::set_multicam_angle_offsets` over `inspector::multicam_offsets`; tests `inspector::multicam_props_from_clip_and_sources_resolves_or_dangles`/`multicam_offsets_map_and_differ_from_source`/`multicam_section_and_inspector_wiring_render_headless`/`multicam_snapshot_is_not_written_to_model_clip_or_changed_fields`). Create still reaches only from-selection manual sync (`app.rs:create_multicam_source_from_selection`: Manual offsets derived from representative placements, stored sync method `"manual"`; its doc concedes "no audio correlation, timecode entry, or offset nudging until a dialog lands"). Delete source landed in the dirty `app.rs` working tree during this audit (T2508, uncommitted at audit time — recorded here without any label relying on it): two-step "Delete source"/"Confirm delete?" in the Multicam tab row → `app.rs:delete_multicam_source_for_source`/`cancel_multicam_delete_armed` → `multicam::delete_multicam_source` (dirty-tree tests `app::delete_multicam_source_refuses_while_clips_use_it`/`delete_multicam_source_after_flatten_removes_source_and_clears_recording`/`cancel_multicam_delete_armed_disarms_without_touching_the_model`). **Not flipped — remaining functional gaps:** (1) no create-source dialog — web `MulticamSourceDialog.tsx` (media picker over the whole pool, source name, sync-by audio/timecode/in-points/markers with `analyzeAudioOffsets` correlation + confidence, fixed-audio choice, place-at-playhead) has no native counterpart, so manual angle entry beyond timeline-selected clips is unreachable; (2) no audio-correlation/drift sync entry — nothing in native produces `AngleSyncInput.audio_offset` for `compute_angle_offsets`' Audio branch and there is no drift analyzer (see §3.3.9), so Sync is manual-offsets only; (3) angle rename absent — inspector rows render angle names as labels only and no app apply writes source angle names (web panel rename/remove per angle unported); (4) sync-offset editing is present but web-parity-blocked in the normal flow — apply goes through `multicam::set_multicam_angle_offsets`, which refuses while clips still use the source ("Flatten or delete the clips that use this source before changing its sync."), which is exactly the tagged clip the section is seeded from, so an in-use source's offset edits surface that refusal verbatim at apply (audio-mode edits still land); (5) delete-source is dirty-tree-only at audit time and likewise refuses while in use — its tab button resolves from a tagged row clip, so the confirm lands on the flatten-first refusal, with the post-flatten success path helper/test-only until a source-list surface adopts it. Functional gaps, not verification-only — PARTIAL stands. **T2532 re-check (still PARTIAL; create-source dialog T2525, create-flow audio sync T2521 and committed delete-source T2508 landed since T2509, rename/timecode-methods/analyze-preview still absent):** the create dialog now exists — `app.rs:multicam_source_window` hosting `app.rs:multicam_create_dialog` (`MulticamCreateDialogState`: name required non-blank, per-angle media ComboBox over pool/library candidates via `app.rs:multicam_dialog_media_candidates`, manual offset DragValues, fixed-audio-by-media checkbox, Add/Remove angle rows), committed by `app.rs:create_multicam_source_from_dialog` (created unplaced; T2516 Place inserts it and the chosen source is set on success) sharing the T2521 tail (`app.rs:multicam_audio_sync_attempt` GCC-PHAT when Audio is selected, confidences stored on the created source via `app::multicam_create_options`, refusal falls back to the manual row offsets with an honest status suffix). Delete-source is committed (T2508: `app.rs:delete_multicam_source_for_source` two-step confirm in the Multicam tab, refuses verbatim while clips use the source). Inspector section, sync-offset editing, audio-mode selector and flatten from T2509 stand. **Not flipped — remaining functional gaps:** (1) angle rename absent — `inspector::show_multicam_controls` renders angle names as `ui.label` only (no TextEdit), no post-creation op writes `MulticamAngle.name`, and the app apply diff (`inspector::multicam_props_differ_from_source`) covers offsets/audio-mode only, so web panel rename (`MultiCameraPanel.tsx` `onRenameAngle`) is unported. (2) timecode/in-points/markers sync methods unreachable — dialog `MulticamCreateSync` is Manual|Audio only (its doc excludes timecode/in-point/marker evidence) while web `MulticamSourceDialog.tsx` METHODS are audio/timecode/in-points/markers with per-angle timecode inputs, Source-monitor in-marks and first-marker-over-clip evidence; the core branches exist (`multicam::compute_angle_offsets` Timecode/InPoints/Markers, unit-tested) but no UI produces their inputs. (3) analyze-preview step absent — web dialog's Analyze-audio button + per-angle confidence table (`multicam-analyze`, `LOW_CONFIDENCE` flags) before create has no native counterpart: native audio runs only at create time (synchronously, §3.3.9) with no preview/re-analyze surface, and the drift estimator/storage likewise have 0 app callers (§3.3.9), so no drift sync entry exists in this panel either. Functional gaps — PARTIAL stands. **T2556 re-check (still PARTIAL; angle rename T2537 + parent app apply landed and drift-at-create T2536 landed since T2532 — T2532 gap (1) superseded, gaps (2)(3) stand):** angle rename is now end-to-end — per-angle `TextEdit` in `inspector::show_multicam_controls` (trimmed on lost focus via `inspector::sanitize_multicam_angle_name`, blank reverts), diff coverage in `inspector::multicam_props_differ_from_source` (names via `inspector::multicam_angle_names`), and the app apply block in `app.rs:apply_inspector_to_model_clip` mutating the stored source's `MulticamAngle.name` for changed ids (the `inspector.rs` header STOP sentence is stale against this landed block). Drift production at create now lands in both create flows (§3.3.9, `app.rs:apply_drift_models`). **Not flipped — remaining functional gaps:** (1) timecode/in-points/markers sync methods still unreachable — dialog sync is `app.rs:MulticamCreateSync` Manual/Audio only and both dialog docs exclude timecode/in-point/marker evidence, while the core branches (`multicam::compute_angle_offsets` Timecode/InPoints/Markers) have no UI producers; (2) analyze-preview step still absent — audio/drift run synchronously at create only (`app.rs:multicam_audio_sync_attempt`), with no Analyze-audio/confidence-preview or re-analyze surface in the dialog or panel for existing sources. Functional gaps — PARTIAL stands. | M5 | T503/multicam | U + G |
| 3.5.9 | [MISSING] RAW source settings, interpretation, VR fill — `RawSourceSection.tsx`, `project-panel/RawSourceSettingsDialog.tsx`, `VrFillSequenceButton.tsx`, `VrPropertiesDialog.tsx`; `services/raw-import.ts` | M6 | T503/raw | F (RAW fixtures) + G |
| 3.5.10 | [DONE-core] Speed tab (inspector entry to §3.4.10) — `tabs/SpeedTab.tsx`, `SpeedRampSection.tsx` — **T2402 flip PARTIAL→DONE-core (T2316 "still PARTIAL" re-check superseded):** the inspector entry is now mounted (T2285) — `inspector::render_speed_ramp_section_with_keys` renders in `render_inspector` for video/audio clips (preset row + curve preview over the clip's seeded `speed_keyframes`/`speed_rate`; headless test `inspector::speed_ramp_and_alignment_rows_render_headless`). **T2335 write-back (closing the T2285 view-only seam):** the base rate is now model-backed end-to-end — `inspector::clip_speed_rate_from_model` seeds `ClipPropsView::speed_rate` from `model::Clip::speed`, preset clicks in `render_speed_ramp_section_with_keys` copy back into that field in `render_inspector`, and `ClipPropsView::apply_to_model_clip` writes `clip.speed` on a sanitized diff (the same canonical compare as the app Speed window, T2244), with `speed_rate` in the `changed_fields`/`has_unsynced_changes` set so the app post-render gate persists it (tests at `inspector.rs` T2335 seed/write-back cases + `speed_ramp_and_alignment_rows_render_headless`). Ramp *keys* stay preview-only in this section (labelled `SPEED_RAMP_SUMMARY_NOTE` in-panel); ramp-key editing/persistence remains §3.4.10's scope, not this inspector-entry row's. Remaining gap is verification only — U+G pass — hence DONE-core, not DONE. | M5 | T503/timeline-ops | U + G |

**Audio**

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.5.11 | [PARTIAL] Primary audio: volume/pan, channels, ducking, essential sound, loudness — `PrimaryAudioProperties.tsx` (564), `AudioChannelsSection.tsx`, `AudioDuckingSection.tsx` (526), `EssentialSoundSection.tsx` (425), `tabs/AudioTab.tsx`, `SurroundPanSection.tsx`; `components/audio-mixer/*` (mixer, bus/channel strips, loudness panel, snapshots, surround panner) **T1278:** mixer_window app-mounted with track+master write-back; editor-core loudnorm builders landed; nothing renders audio yet. | M5 inspector, M6 mixer full | T503/audio | U (loudness/meter fixtures) + G vs `09-inspector-audio` |
| 3.5.12 | [PARTIAL] Audio effects & repair (inspector side) — `AudioEffectsSection.tsx` (535), `RepairSection.tsx`, `NoiseReductionSection.tsx`, `ReduceReverbSection.tsx`, `EnhanceSpeechSection.tsx`, `AutoCutSilenceSection.tsx`; `components/audio-repair/*`, `components/audio-spectral/SpectralEditor.tsx` (1,221) | M6 | T503/audio | F (repair presets) + G; spectral M8 |
| 3.5.13 | [PARTIAL] Audio-text sync — `AudioTextSyncPanel.tsx` (367), `bridges/audio-text-sync-bridge.ts` (441) — **T1809 re-check (stays PARTIAL; triage Class-A claim rejected):** the web panel is Beat Sync (beat analysis → preview/apply retiming of clips on selected tracks), a different feature from transcript playhead sync. Adjacent native piece that does exist: `transcript.rs:cue_index_at_playhead`/`word_index_at_playhead` + `render_transcript_panel_with_playhead` hosted in `app.rs:transcript_window` (active cue/word highlight follows the playhead, `word_seek_target` click-seek; note `TranscriptCueView::is_highlighted` is *search* highlight, not playhead). Beat-sync itself is missing: `markers.rs:render_beat_markers_section` and beat ops exist but have 0 app callers (tests only), and there is no beat-detection engine, sync config/preview-timings, or apply flow. | M6 | T503/captions | U + G |

**Text & graphics**

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.5.14 | [PARTIAL] Text properties, rich text, fonts, scroll — `TextSection.tsx` (1,022), `RichTextSection.tsx`, `PrimaryTextProperties.tsx`, `TextScrollSection.tsx`, `useTextFontEdit.ts`, `font-options.ts`; `services/font-embedding.ts` (463), `font-catalog.ts` | M5 | T503/text, T503/fonts | U (rich-text/font fixtures) + G vs `10-text-captions` |
| 3.5.15 | [PARTIAL] Text animation (phases, emphasis), alignment, shapes, stickers, SVG — `TextAnimationSection.tsx` (780), `EmphasisAnimationSection.tsx`, `ShapeSection.tsx`, `StickerPickerPanel.tsx`, `builtin-stickers.ts`, `SVGSection.tsx` | M5 basic, M8 full animation set | T503/text, T503/animation | G |
| 3.5.16 | [MISSING] Essential graphics / MOGRT-style templates, graphic inspector, template variables — `graphics/EssentialGraphicsPanel.tsx` (672), `GraphicInspector.tsx`, `GraphicParameterControls.tsx`, `TemplatesBrowserPanel.tsx` (522), `TemplateVariablesPanel.tsx` (442), `graphic-templates/` + `graphic-commands.ts`, `mogrt-import.ts` | M5 | T503/graphic-templates | U + G |
| 3.5.17 | [MISSING] Saved styles, presets browser — `SavedStylesSection.tsx`, `tabs/StyleTab.tsx`, `TextPresetPreview.tsx` | M5 | T503/text | G |

**Captions (inspector side; AI generation in §4.7)**

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.5.18 | [PARTIAL] Subtitle inspector, caption editor, style cards, caption batch select — `SubtitleInspector.tsx` (233), `CaptionEditorPanel.tsx` (367), `CaptionStyleCards.tsx`, `reference-caption-style.ts`, `timeline/CaptionBatchSelectButton.tsx`; stores `subtitle-slice.ts` (255) **T1278:** captions_window app-mounted, seeded from subtitles, seek works; edits not written back (apply_to_model TODO in app.rs). | M5 basic, M6 full | T503/captions | U (caption-placement fixtures) + G |
| 3.5.19 | [PARTIAL] AI tab (enhance/relight/generate entry points) — `tabs/AiTab.tsx` (205), `AnimateTab.tsx`, `EffectsTab.tsx` shells | M6 | §4.7 | G |

## 4.6 Effects / transitions / LUTs

Web sources: `panels/EffectsTransitionsPanel.tsx` (1,959),
`inspector/VideoEffectsSection.tsx` (1,394), `EffectPresetsPanel.tsx`,
`ParticleEffectsSection.tsx` (608) + wrapper, `ShaderControls.tsx`,
`NativePluginsSection.tsx` (271, → §4.13), `TransitionInspector.tsx`
(1,465), `ClipTransitionSection.tsx` (477), `timeline/TransitionHandle.tsx`
(338), `panels/effect-previews/*` (20 prod files: engine, renderers,
GPU pool, window-loader), `bridges/effects-bridge.ts` (1,541),
`transition-bridge.ts` (647); services `effect-presets.ts`,
`editor-effect-application.ts`, `global-transition-presets.ts`,
`transition-presets.ts`, `motion-presets.ts` (758);
`packages/core/src/video|effects|motion`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.6.1 | [PARTIAL] Effects panel: browse/apply video+audio effects, presets — `EffectsTransitionsPanel.tsx`, `VideoEffectsSection.tsx`, `AudioEffectsSection.tsx`, `EffectPresetsPanel.tsx`, `FilterPresetsPanel.tsx` **T2181 text fix (still PARTIAL):** per-clip targeting/persistence closed since T1809 — `app.rs` seeds `effect_state` from the selected typed clip via `effects::effect_state_for_clip` (`reconcile_inspector`, T2098) and writes panel edits back via `app.rs:write_back_effects_if_changed` → `effects::model_effects_from_state` into `model::Clip::effects` + `mark_dirty` (T2155; app seed/write-back tests); `app.rs:effects_window` hosts the panel over the shared state, `app.rs:central_preview_ui` feeds `preview.set_effects(vec![self.effect_state.clone()])` every frame so preview consumes the chain, and the legacy (no-typed-project) export grab applies it per-frame via `preview::grab_frame_rgba_with_effects`. Remaining gap: the native-direct export path does not thread it — `app.rs:start_native_export` and `app.rs:drain_next_queued_export` build `export_queue::ExportRunner` with `.with_loudnorm(...)` only, never `.with_effects(vec![self.effect_state.clone()])` (`export_queue.rs:ExportRunner::with_effects` exists, lib-tested) — plus effect frame-diff goldens. | M5 | T503/effects-catalog, T503/video | F: effect fixtures (frame diffs) + G vs `11-effects` |
| 3.6.2 | [PARTIAL] Effect animation/keyframing, entry/exit clip animations — `EffectAnimationControls.tsx`, `services/clip-entry-exit-animation.ts` (791) | M5 | T503/animation | U + G |
| 3.6.3 | [MISSING] Particle effects, shaders/GPU-grade previews — `ParticleEffectsSection.tsx`, `ShaderControls.tsx`, `panels/effect-previews/*`, `components/shaders/ShaderPreviewBrowser.tsx`, `bridges/effects-bridge.gpu-grade` tests | M6 (basic library M5) | T503/effects, GPU probe (§3.1) | F + G; perf `P` |
| 3.6.4 | [PARTIAL] Transitions: panel, inspector (duration/alignment/cards), timeline handles, global presets — `TransitionInspector.tsx`, `ClipTransitionSection.tsx`, `timeline/transition-handles.ts`, `bridges/transition-cards.ts`, `services/transition-presets.ts`, `global-transition-presets.ts` **T2316 re-check (still PARTIAL; T1278 in-memory claim superseded):** the panel is now seeded + written back end-to-end (T2303) — `app.rs:transitions_window` reseeds from the typed track (`transitions::transition_cuts_from_track` + `seed_transitions_state_from_track_cuts`) whenever the panel track changes, and `app.rs:write_back_transition_edits_if_changed` upserts edits via `transitions::apply_transition_cuts_to_track` before `mark_dirty` (tests `app::transitions_writeback_persists_edits_and_skips_materialized_defaults`/`transitions_writeback_without_project_is_honest_noop`; lib round-trips in `transitions.rs`). **T2402 re-check (still PARTIAL; T2316 "still unwired" list mostly superseded, alignment/verdict unchanged):** the inspector section is now mounted (T2331) — `inspector::render_transition_snapshot_section` (called from `render_inspector` for video/audio clips) hosts `transitions::render_transition_section` — and timeline spans are painted (T2329: `timeline::transition_span_rect`/`transition_span_fill_color` in `timeline_ui`, fed app-side from the seeded track's cuts in `app.rs:editor_ui` as centred `[cut − duration/2, cut + duration/2]` spans, test `timeline::timeline_widget_paints_transition_spans_without_panic`), and the panel gained a global-preset row (T2367: `transitions::load_presets` at `transitions::transition_presets_path()` → one button per preset → `app.rs:apply_transition_preset_to_state` → `transitions::apply_preset_to_state`, persisted by the T2303 write-back; tests `app::apply_transition_preset_to_state_targets_indexed_cut`/`transitions_preset_applies_to_cut_and_writes_back`). Not flipped — the remaining gaps are functional, not verification-only: (1) the inspector section is view-only (`TRANSITION_VIEW_ONLY_NOTE`; `ClipPropsView::apply_to_model_clip` takes no track and persists nothing — a duration edit there reaches the model only if re-made in the Transitions window — and the section shows a kind label + duration DragValue only, no kind picker/cards); (2) there is still no alignment control anywhere (0 `transition.*align` hits in `src/`; `model::Transition` has no alignment field and `CutTransition` carries kind+duration only, so spans are hardcoded centred and a non-centred web alignment cannot round-trip); (3) preset *creation* is still lib-only (`transitions::save_presets` has 0 app callers — the T2367 row loads/applies existing per-user presets, it cannot save one). **T2469 re-check (still PARTIAL; T2402 gaps (1-persistence)/(2) superseded, gap (3) and the inspector-UI limits below stand):** alignment is now persisted and selectable — `model::Transition::alignment`/`set_alignment` over `params.alignment` (`model.rs:TransitionAlignment`, tests `transition_alignment_reads_params_and_old_json_defaults_center`/`transition_alignment_enum_wire_spellings_are_closed`), the panel Start/Center/End radio in `transitions::render_transitions_panel` (T2421, `TransitionsState::set_selected_alignment`), write-back via `app.rs:write_back_transition_edits_if_changed` (test `transitions_writeback_persists_start_alignment_and_center_clears_params`, seed test `rebuild_seeds_transitions_state_preserving_start_alignment`), timeline spans fed aligned via `transitions::transition_window_at_cut` in `app.rs:editor_ui`, and xfade export landed (T2462) — `export::export_specs_from_project` emits per-boundary `xfade_joins`, carried by `app.rs:start_native_export`'s tuple into `export_queue::NativeExportPlan::from` and run as `export::run_xfade_stage_observed` when `export::xfade_joins_active` (tests `export_queue::native_plan_carries_xfade_joins_and_stage_selection_unchanged`, `export::export_specs_xfade_crossfade_extends_handles_and_emits_join` et al.). Not flipped — the remaining gaps are functional, not verification-only: (1) inspector *write-back* has landed (T2465, verified in current tree: `app.rs:transition_snapshot_for_model_clip` seeds the snapshot pair from the cut after the selected clip in `reconcile_inspector`, and `app.rs:apply_inspector_to_model_clip` diffs the sanitized view cut and upserts it through `transitions_state` + `write_back_transition_edits_if_changed` — duration *and* alignment round-trip; tests `app::inspector_transition_seeds_from_track_cut_and_unchanged_apply_is_noop`/`inspector_transition_edit_persists_to_track_and_syncs_panel_state`; the in-panel note now reads "duration edits save to the cut after this clip"), but the inspector *UI* is still duration-only (`transitions::render_transition_section` shows kind label + duration DragValue; per its T2465 doc "kind/alignment changes are made in the Transitions window" — no kind picker/cards and no alignment radio in the inspector section itself, alignment editing exists only in the panel); (2) preset *creation* is still lib-only (verified by substring count: `transitions::save_presets` def + one lib test, 0 app callers — the panel row loads/applies existing presets, it cannot save one); (3) no transition-card UI and no draggable timeline transition-handle widget were found (aligned spans are painted, handles are geometry/export clamping only). **T2473 re-check (still PARTIAL; T2469 gaps re-verified):** the alignment duration clamp landed (T2457) — `app.rs:write_back_transition_edits_if_changed` caps changed cuts via `transitions::transition_handles_aligned` (test `app::transitions_writeback_clamps_changed_cut_duration_to_neighbour_handles`); xfade export, alignment persistence/radio and inspector write-back (T2465) stand as noted above, but preset creation is still lib-only (`transitions::save_presets`, 0 app callers — no save-presets UI in `app.rs`), the inspector section still shows kind label + duration only (no kind picker/cards, no alignment radio there), and no draggable timeline transition-handle widget was found. Functional gaps named in this row — PARTIAL stands. **T2496 re-check (still PARTIAL; preset-save UI T2491 landed, inspector kind/alignment UI and cards/handles still absent):** the last T2473 sub-gap that has since closed is preset creation — the Transitions window preset row now saves (`app.rs:transitions_window` name draft + "Save preset" button → `app.rs:save_current_transition_preset`/`save_current_transition_preset_to` → `transitions::save_presets` at `transitions::transition_presets_path()`, upsert-by-name, draft retained on error; tests `app::save_current_transition_preset_to_saves_upserts_and_reports`/`save_current_transition_preset_to_error_is_verbatim_and_retains_draft`), so preset load/apply (T2367) + save (T2491) are both app-wired. Inspector write-back (T2465: `app.rs:transition_snapshot_for_model_clip` seed in `reconcile_inspector`, upsert on apply through `transitions_state` + `write_back_transition_edits_if_changed`; tests `app::inspector_transition_seeds_from_track_cut_and_unchanged_apply_is_noop`/`inspector_transition_edit_persists_to_track_and_syncs_panel_state`), the alignment duration clamp (T2457: `app.rs:write_back_transition_edits_if_changed` via `transitions::transition_handles_aligned`; test `transitions_writeback_clamps_changed_cut_duration_to_neighbour_handles`) and xfade export (T2462: `export::export_specs_from_project` xfade joins carried by `export_queue::NativeExportPlan` into `export::run_xfade_stage_observed`) all stand re-verified. Not flipped — judged by this row's text ("panel, inspector (duration/alignment/cards), timeline handles, global presets"), the inspector remainders are functional: the inspector section is still duration-only (`transitions::render_transition_section` shows a `Kind:` label + duration DragValue only; `inspector.rs:TRANSITION_VIEW_ONLY_NOTE` doc: "The lib section edits duration only, so kind/alignment changes are made in the Transitions window" — verified by read, and grep of `inspector.rs` finds 0 `set_selected_alignment` hits), so there is no inspector kind picker/cards and no alignment radio in the inspector section (the Start/Center/End radio exists only in the Transitions-window panel: `transitions::render_transitions_panel` via `TransitionsState::set_selected_alignment`, T2421). No transition-card UI (web `TRANSITION_CARDS` picker cards) and no draggable timeline transition-handle widget were found — timeline spans are painted aligned (`timeline::transition_span_rect`), handles remain geometry/export clamping only. PARTIAL stands. **T2509 re-check (still PARTIAL; inspector kind picker + alignment radio landed T2498, cards/custom-params still absent, draggable handles T2507 dirty-tree only):** the inspector section is no longer duration-only — `transitions::render_transition_section` now paints a Kind ComboBox over all 46 `TRANSITION_KIND_INFOS` display names (click writes through `TransitionsState::set_selected_kind`, re-clamping duration into the new kind's range) and a Start/Center/End alignment radio (`selectable_label` over `TransitionAlignment::ALL` → `TransitionsState::set_selected_alignment`), both still persisting through the T2465 app-boundary apply (`app.rs:transition_snapshot_for_model_clip` seed + `apply_inspector_to_model_clip` upsert; tests `transitions::transition_section_kind_setter_preserves_in_range_duration_and_alignment`/`transition_section_alignment_setter_preserves_kind_duration_and_center_clears_params`/`render_transition_section_smoke_headless_default_state_unchanged`). Panel seed/write-back, panel alignment radio, preset load (T2367) + save (T2491), aligned span painting and xfade export stand as previously noted. **Not flipped — remaining functional gaps:** (1) no transition-card UI — web `TransitionInspector.tsx` picks kinds from `TRANSITION_CARDS` cards (`bridges/transition-cards.ts`: name + description + hasDirection/hasCustomParams) with per-kind custom-param controls (direction/orientation/corner selectors); native pickers are name-only (inspector ComboBox, Transitions-window 3-column name-button grid) over `TransitionKindInfo` data carrying only display name + duration range, and `CutTransition` carries no per-kind params (existing model `params` survive upserts but cannot be edited — the `transitions.rs` header concedes direction/orientation are not modelled yet); (2) draggable timeline transition handles are dirty-tree only at audit time — T2507 landed in the uncommitted `timeline.rs` working tree during this audit (span-edge grips `timeline::transition_handle_rects`/`transition_handle_hit_test`, alignment-pinned movable edges for Center/Start/End, `timeline::resolve_transition_span`/`transition_duration_at_handle` clamped drag math, `TimelineOutcome::preview_transition_duration`/`transition_duration_changed` intents the caller must apply; no app-side apply present in `app.rs` at final check, and no committed-tree evidence yet — recorded here without any label relying on it), so in the committed tree spans remain paint-only amber overlays (`timeline::transition_span_rect`) and duration/alignment are editable only via panel/inspector (web `timeline/TransitionHandle.tsx`). Functional gaps named in this row — PARTIAL stands. **T2532 re-check (still PARTIAL; transition cards + per-kind params T2517 and handle drags T2507 + app wiring landed since T2509, xfade export still ignores params):** landed — transition cards (T2517: Transitions-window 3-column card grid in `transitions::render_transitions_panel`, one card per kind with painted swatch + display name + web description ported from `bridges/transition-cards.ts` `TRANSITION_CARDS`, click → `TransitionsState::set_selected_kind`), per-kind params (`transitions::param_support` table; segmented Direction/Orientation/Axis/Corner rows via `transitions::render_transition_param_controls` → `TransitionsState::set_selected_param` in both the window panel and the inspector section, writing `params.direction`/`orientation`/`axis`/`corner` onto `CutTransition::params` merged with alignment handling and round-tripped through `to_model`/`from_model`), and draggable handles committed (T2507: `timeline::transition_handle_rects`/`transition_handle_hit_test`/`resolve_transition_span`/`transition_duration_at_handle` grips with `TimelineOutcome::preview_transition_duration`/`transition_duration_changed` intents, applied app-side in `app.rs:editor_ui` through `transitions_state` + `write_back_transition_edits_if_changed` with per-kind clamp). Panel/inspector kind+alignment (T2498), preset load/save, aligned spans and xfade export stand. **Not flipped — remaining functional gap is export consumption of the new params:** (1) the ffmpeg xfade path is kind-only by construction — `transitions::xfade_transition_name`/`build_xfade_args` docs state the builder does not read `CutTransition::params` (wipe/slide hardcode `wipeleft`/`slideleft`), and `export::XfadeJoin` carries only cut/duration/alignment/ffmpeg-name into `export::xfade_join_filter` (`transition=…:duration=…:offset=…`); web has no ffmpeg xfade at all (0 `xfade` hits in `apps/web/src` + `packages/core/src`, verified by grep) — web export renders transitions through its engine, which does read params (`transition-gpu-spec.ts` direction code, `transition-engine.ts` `params.direction`, `transition-masks.ts` orientation/direction/corner). Native extraction is honest but incomplete: `export::validate_track_xfade_transitions` rejects wipe/slide with `params.direction` ≠ left by name at stage extract and rejects the 36 unmapped kinds (incl. the orientation/corner families) as having no xfade equivalent, and accepts-and-ignores `params.holdDuration` — so params now editable/persisted in the UI either refuse export or drop, and no non-left direction or orientation/corner variant can render. (2) global presets still carry kind+duration only (`transitions::TransitionPreset`/`from_cut` drops params and alignment; web presets carry full params incl. alignment, `global-transition-presets.ts`), so applying a preset cannot restore per-kind params. Functional gaps named in this row — PARTIAL stands. **T2556 re-check (still PARTIAL; transition-params export remainder re-verified at audit, T2557 recorded as-found):** at audit start (HEAD `cbeec8e4`) xfade export was kind-only — `transitions::xfade_transition_name`/`build_xfade_args` never read `CutTransition::params`, and `export::validate_track_xfade_transitions` rejected wipe/slide `params.direction` ≠ left and the 36 unmapped kinds by name at stage 'extract', accepted-and-ignored `params.holdDuration`, and did not consult other params (silently dropped for mapped kinds). During the audit T2557 committed (`960b501c`, audit-end HEAD): `export::directional_xfade_transition_name` now resolves wipe/slide `params.direction` to directional ffmpeg names (`wiperight`/`wipeup`/`slidedown` etc. in the extended `XFADE_JOIN_TRANSITIONS` allowlist, landed on the plan's resolved ffmpeg name) and every other deviating segmented `direction`/`orientation`/`axis`/`corner` param rejects by name at extract instead of dropping — verified in the committed tree at final recount. The 36 unmapped kinds still reject by name, `params.holdDuration` is still accepted-and-ignored, and no non-wipe/slide direction or orientation/corner/axis variant can render, so the remainder below stands either way. Presets still carry kind+duration only (`transitions::TransitionPreset` fields name/kind/duration_sec; `TransitionPreset::from_cut` captures kind + clamped duration, dropping params and alignment). Functional gaps — PARTIAL stands. | M5 | T503/transitions, T503/timeline-ops | U (preset fixtures) + G |
| 3.6.5 | [PARTIAL] Looks & LUTs: LUT loader (.cube etc.), filter looks, colour library, OCIO inspection, camera-input picker — `looks/LooksAndLutsSection.tsx` (336), `LUTLoader.tsx` (310), `looks/FilterLooksPanel.tsx`, `ColorLibrarySection.tsx`, `ocio/` (2 files), `services/ocio-inspection.ts`, `color-library.ts`; `scripts/ocio` — **T2556 re-check (still PARTIAL; LUT export landed T2548/T2551 + app attach both sites, xfade/partial/sections remainders stand):** full-strength LUT export is now wired — carrier `export_queue::LutPlan`/`NativeExportPlan::with_lut`, pre-stage resolution + `lut3d` probe gate in `export_queue.rs:execute_native` via `color::lut_export_filter_chain_for_path`, stage 'video' selection of `export::run_concat_stage_observed_with_lut_burnin` (T2551, `lut3d` spliced before `subtitles`), and app attach at both plan sites (`app.rs:start_native_export` and `app.rs:drain_next_queued_export`, `LutPlan::new(selected_path, lut_picker.sanitized_intensity())` when `lut_picker.is_active()`); preview picker/apply stands (`color::render_lut_picker_section`, guarded apply in `central_preview_ui`). **Not flipped — remaining functional gaps:** (1) xfade+LUT named-rejects in the queue (`execute_native`: "LUT export with xfade joins is not supported on the native queue path yet") even though lib `export::build_xfade_export_args_with_lut_burnin`/`run_xfade_stage_observed_with_lut_burnin` exist — the queue arm is concat-only; (2) partial intensity named-rejects (`color::lut_export_filter_chain_for_path` Err "partial LUT intensity requires blend path", surfaced as stage 'video') while preview blends via `LutPickerState::blended_lut`; (3) row scope beyond LUT export still absent — no filter-looks, colour-library, OCIO-inspection or camera-input section in `src` (only unported `model::ocio`/`ocio_input_space` fields). Functional gaps — PARTIAL stands. | M5 | T503/color | F: LUT-application goldens; G |
| 3.6.6 | [MISSING] Motion presets + motion paths (inspector side) — `MotionPresetsPanel.tsx` (540), `MotionPathSection.tsx`, `services/motion-presets.ts`, `motion-preset-application.ts` | M5 | T503/motion, T503/animation | U + G |
| 3.6.7 | [MISSING] Colour-library/shareable looks export — `services/color-library-service.ts`, `stores/color-library-store.ts` | M8 | T503/color | U + G |

## 4.7 Assets / media pool / project panel

Web sources: `AssetsPanel.tsx` (1,686 — grid/list, batches, graphics,
KieAI, relink, tile states), `MediaBrowserPanel.tsx` (387),
`project-panel/*` (11 prod: `ProjectPanelBar.tsx` 507, `MediaGridView`,
`MediaListView`, `BinViews`, `SequencesSection`, `AutomateToSequenceDialog`,
`InterpretFootageDialog`), `StockFootagePanel.tsx` (536),
`WorkspaceStockPanel.tsx`, `MetadataPanel.tsx` (236), `MusicLibraryPanel.tsx`
(865, in inspector), `services/media-browser.ts` (442),
`project-panel-commands.ts` (413), `media-storage.ts`, `media-recovery.ts`;
stores `project-panel-store.ts` (203), `media-browser-store.ts`;
Tauri refs `commands/assets.rs` (170), `media.rs` (5,997 — native
probe/thumbnails/waveforms), `media_ops.rs` (1,956), Electron
`main/media-browser/*`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.7.1 | [PARTIAL] Media pool: import, grid/list, bins/folders, search/filter, multi-select, reveal — `AssetsPanel.tsx`, `project-panel/Media*View.tsx`, `BinViews.tsx`, `services/project-panel-commands.ts` — **T689:** basic pool exists (`media_pool::MediaPool::show_panel`, import + OS drop via `add_dropped_files`, duration probing — now editor-core-parsed, see §3.17.4 — and `add_media_to_timeline`/`MediaPoolAction::AddToTimeline`). Full M6 scope (bins/folders, search/filter, multi-select, reveal, relink tests) not verified as ported here. | M3 basic import/grid, M6 full | T503/media-probe | U (selection/relink tests) + G vs `12-assets` |
| 3.7.2 | [PARTIAL] Thumbnails + waveforms (generated, cached, par-aware) — `bridges/media-bridge.ts`, `services/media-waveform-loader.ts`, `thumbnail-interpretation.ts`, `workers/preview-thumbnails.worker.ts`; Tauri `media.rs` thumbnail/waveform cmds | M3 thumbs basic, M6 full | T503/media-probe | F (thumb/waveform fixtures) + G |
| 3.7.3 | [MISSING] Relink / offline-media recovery, preservation of dropped files — `AssetsPanel.relink/preservation.test`, `utils/media-recovery.ts` (150), `services/restore-project-placeholders.ts` | M6 | T503/media-probe | F: moved-media fixture project; G |
| 3.7.4 | [MISSING] Media browser (filesystem browse → import) — `MediaBrowserPanel.tsx`, `services/media-browser.ts` | M6 | §1.9 dialogs, T503/media-probe | G |
| 3.7.5 | [MISSING] Sequences section + automate-to-sequence — `project-panel/SequencesSection.tsx`, `AutomateToSequenceDialog.tsx`, `services/sequence-commands.ts` | M4 | T503/timeline-model | U + G |
| 3.7.6 | [MISSING] Interpret footage / source settings — `InterpretFootageDialog.tsx`, `RawSourceSettingsDialog.tsx`, `services/footage-interpretation-commands.ts` | M6 | T503/raw | U + G |
| 3.7.7 | [MISSING] Stock footage + music/graphics workspace panels — `StockFootagePanel.tsx`, `WorkspaceStockPanel.tsx`, `WorkspaceGraphicsPanel.tsx`, `WorkspaceTextPanel.tsx` (434), `services/stock-footage.ts` | M6 stock/music basics, M8 full catalogue | T503/media-probe; network for stock | I (mocked API) + G |
| 3.7.8 | [MISSING] Metadata panel + XMP import — `MetadataPanel.tsx`, `services/xmp-import.ts`, Electron `media-browser/xmp-io.ts` | M8 | T503/media-probe | U + G |
| 3.7.9 | [MISSING] Clip recipes / workspace recipes, editing templates — `panels/RecipesTab.tsx`, `WorkspaceRecipesPanel.tsx`, `EditingTemplateControls.tsx`, `stores/clip-recipes-store.ts`, `services/clip-recipes.ts` | M5 | T503/templates | U + G |

## 4.8 Transcript / captions AI (+ text-based editing)

Web sources: `TranscriptPanel.tsx` (1,023), `ScriptViewDialog.tsx` (613,
text-based editing), `SourceTranscriptPanel.tsx` (333),
`CaptionWorkspace.tsx`, `CaptionQcPanel.tsx` (200),
`CaptionTranslateSection.tsx` (160), `inspector/AutoCaptionPanel.tsx`,
`useAutoCaptions.ts` (542); services `transcript-commands.ts` (271),
`source-transcripts/*`, `caption-*.ts`, `caption-translator.ts`,
`diarization.ts` (211), `silence-cut` bridge, `highlight-apply.ts`,
`panels/HighlightExtractorPanel.tsx`; workers `whisper-worker.ts` (177),
`whisper-models.ts`, `whisper-threads.ts`, `diarization-worker.ts`;
core `packages/core/src/captions/*` (24 prod files, 6,503 LOC).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.8.1 | [PARTIAL] Transcript panel: view/edit words, speaker labels, click-to-seek, sync highlight — `TranscriptPanel.tsx`, `services/transcript-commands.ts`, `bridges/audio-text-sync-bridge.ts` **T1278:** transcript_window app-mounted; search/speaker filter/multi-clip search landed; Transcribe attempts via whisper sidecar (see 3.8.4). | M6 | T503/captions, T503/audio | F: golden transcript on fixture audio; G vs `13-transcript` |
| 3.8.2 | [MISSING] Script view (edit timeline by editing text) — `ScriptViewDialog.tsx`, `utils/linked-caption-edit.ts` | M6 | T503/captions, T503/timeline-ops | U (script-edit fixtures) + G |
| 3.8.3 | [PARTIAL] Source transcripts (per-media, hashed, cached) — `SourceTranscriptPanel.tsx`, `services/source-transcripts/storage.ts`, `transcribe.ts`, `media-hash.ts` | M6 | T503/captions | U + F |
| 3.8.4 | [PARTIAL] Whisper transcription as native job (model mgmt, threads) — `workers/whisper-*.ts`, `utils/whisper-audio.ts`, `services/diarization.ts` + worker — **T689:** no native recognizer found: `transcript.rs` is explicitly state-only ("No speech recognition (Whisper or otherwise) runs here and no audio is decoded"); word timings come from `model::Subtitle::words` or are synthesized evenly-spaced (`has_word_timing: false`). Model management/threads/job still MISSING. **T745:** Transcriber seam landed (T688, `transcript.rs`: `Transcriber` trait + `NotWiredTranscriber`); whisper.cpp/rten backend + model management still MISSING. **T1278:** real sidecar backend landed (`whisper_sidecar.rs::WhisperSidecarBackend::transcribe[_with_words]`, `parse_whisper_json[_with_words]`); transcript panel Transcribe button constructs it and attempts honestly (no fabricated cues). Still missing: WAV extraction/picker (panel passes `wav_path=""`), model acquisition/management, threads/cancel/timeout, diarization. | M6 | T503/captions; model download (§4.11 network) | I: fixture clip → transcript diff tolerance; `P` |
| 3.8.5 | [DONE-core] Auto captions (generate → caption clips, styles) — `useAutoCaptions.ts`, `AutoCaptionPanel.tsx`, `CaptionWorkspace.tsx` — **T2181 flip PARTIAL→DONE-core:** generate→caption-clips write-back is end-to-end including measured words (T2179, superseding the T1809 words gap) — the transcribe worker runs `whisper_sidecar::WhisperSidecarBackend::transcribe_with_words`, `app.rs:poll_transcribe` replaces `captions_panel.cues` via `transcript::segments_to_cues` and retains `pending_word_segments` in cue order (`app.rs:word_segments_in_cue_order`), and `app.rs:captions_window` applies them with `captions::apply_captions_to_model` + `transcript::apply_timed_words_to_subtitles` → `mark_dirty` (tests: `app.rs:poll_transcribe_*`, incl. `poll_transcribe_then_captions_writeback_attaches_measured_words_to_model`). Remaining gap is the documented styles follow-up: `captions::apply_pending_style_cards`/`style_card_to_model` are lib-tested but have 0 app callers (see §3.5.18), so generated captions keep the model's existing/default style until that one app call site lands — hence DONE-core, not DONE. | M6 | T503/captions (§3.5.18) | U + G |
| 3.8.6 | [DONE-core] Caption QC, translate, import/export (SRT/VTT/…), SEI embed — `CaptionQcPanel.tsx`, `CaptionTranslateSection.tsx`, `services/caption-file-import.ts`, `caption-sidecar.ts`, `caption-sei.ts`, core `captions/caption-*.ts` **T2181 re-check (still PARTIAL):** QC and clipboard export are app-mounted via the captions panel — `captions::render_captions_panel` (hosted by `app.rs:captions_window`) ends with `captions::render_caption_qc_section` (`captions::run_caption_qc`, 9 web codes, tested) and Copy SRT/VTT/ASS buttons (`captions::build_srt`/`build_vtt`/`build_ass_with_style`); file-IO lib is complete and tested (`captions::cues_from_file`/`parse_srt`/`parse_vtt`/`parse_ass`, `captions::write_cues_file_with_format`/`write_srt_file`/`write_vtt_file`, CEA-608 SEI builders `captions::build_sei_caption_payload`/`insert_sei_into_avcc_sample`). **T2316 update (still PARTIAL; file-dialog half of the T2181 note superseded):** file-dialog import/export is now app-wired (T2250) — `app.rs:pick_and_import_captions` → `app.rs:import_captions_from_path` (`captions::cues_from_file`; replaces panel cues and latches the write-back) and `app.rs:pick_and_export_captions` → `app.rs:export_captions_to_path` (`captions::write_cues_file_with_format` at the extension-adjusted path), hosted from `app.rs:captions_window` (tests `app::import_captions_from_path_replaces_cues_clears_words_and_applies_to_model`/`import_captions_from_path_error_preserves_cues_and_surfaces_verbatim`/`export_captions_to_path_writes_formatted_file_and_reports_errors_verbatim`). **T2402 flip PARTIAL→DONE-core (both T2316 "still missing" clauses superseded):** translate is app-wired end-to-end (T2328) — the captions panel's Translate row (`app.rs:captions_window` ComboBox over `captions::TRANSLATION_LANGUAGES`) latches `app.rs:start_captions_translate`, which fetches the keychain key fresh, builds a real `ai_http::HttpAiBackend::from_settings`, and spawns the single-flight `captions-translate` thread running `app.rs:run_captions_translate_job` (batches of 20 via `captions::build_translation_prompt`/`parse_translation_reply`); `app.rs:poll_captions_translate` applies results via `captions::translated_cues_with_fallback` into the panel cues/model with the usual write-back (tests `app::poll_captions_translate_*`/`run_captions_translate_job_*`/`start_captions_translate_guards_empty_cues_and_in_flight`). SEI embed is in the export path, gated by the dialog toggle (T2382 follow-up to T2330): the `Embed CEA-608 captions (SEI)` checkbox in `export_dialog.rs` (`ExportSettings::sei_embed`, persisted in the settings snapshot) gates schedule-building in both `app.rs:start_native_export` and the queued-drain rebuild (`captions::caption_frame_schedule` from the typed subtitles → `plan.with_sei_schedule`), the queue runner's stage `'sei'` calls `export::embed_sei_into_mp4_file` between mux and finish, and builder errors/empty schedules fail before enqueue with the verbatim message (tests `app::start_native_export_sei_embed_*` on/off/25fps/empty + `export::embed_sei_into_mp4_file_golden_synthetic_two_chunks`; the 29.97/30fps SCC-timing limit is the web builder's own honest error, not a gap). Remaining gap is verification only — caption-file goldens incl. fuzz cases (F) + GUI pass — hence DONE-core, not DONE. | M6 QC/translate, M7 embed (with export) | T503/captions | F: caption-file goldens incl. fuzz cases; G |
| 3.8.7 | [MISSING] Silence-cut + highlight extraction — `bridges/silence-cut-bridge.ts` (191), `panels/HighlightExtractorPanel.tsx`, `services/highlight-service.ts`, `services/scene-detection.ts` (421) + `SceneDetectionDialog.tsx` | M6 | T503/captions, T503/media-probe | F: cut-list fixtures; G |
| 3.8.8 | [MISSING] Scene detection dialog/worker — `SceneDetectionDialog.tsx` (403), `workers/scene-detection.worker.ts` | M6 | T503/media-probe | F + G |

## 4.9 Voiceover / TTS / recording

Web sources: `inspector/VoiceOverPanel.tsx` (377), `VoiceBrowser.tsx`
(275), `TextToSpeechPanel.tsx` (272), `inspector/hooks/useElevenLabsApi.ts`,
`useTtsActions.ts`; services `voiceover/voiceover-recorder.ts` (559),
`voiceover-logic.ts` (289), `enhance-speech.ts` (302), `separate-audio.ts`;
`RecordingControls.tsx`, `RecordingsPanel.tsx`, `ScreenRecorder.tsx` (607);
stores `recorder-store.ts` (225), `tts-store.ts`;
Electron `main/ipc/microphone.ts`, Tauri `system.rs` mic consent.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.9.1 | [PARTIAL] Voiceover recorder: mic input, count-in, punch-in on timeline, replace/add to track — `VoiceOverPanel.tsx`, `services/voiceover/*` — **T1809 text fix (T689/T1278 `backend_wired=false` + `NotWiredBackend` claims superseded; still PARTIAL):** P0 logic (`voiceover::VoiceoverState`/`transition`, `CaptureBackend` trait, `VoiceoverPrefs` count-in/punch/device/mute) is wired to the real cpal backend in the app: `app.rs` holds `voiceover_backend: Option<voiceover::CpalCaptureBackend>`, probes `voiceover::backend_wired()` in `app.rs:voiceover_start_monitor`, and `app.rs:voiceover_stop_flow` stops the backend, imports the take via `media_pool.add_path` and renames it to the take name. Take-placement pure helper has since landed in lib (`voiceover.rs:placement_for_take`/`placement_for_take_with_settings` + `choose_take_track`, table-tested at `voiceover.rs` placement tests — T1753), but it has 0 callers in `app.rs`: `voiceover_stop_flow` never creates the timeline clip (no placement→clip/mirror/model write, no `mark_dirty`), so a recorded take still never lands on the timeline. That app wiring is the remaining gap. | M6 | T503/audio; WinRT mic (§3.1) | I (loopback/fake device) + G |
| 3.9.2 | [MISSING] TTS voices browser + generate (ElevenLabs) — `VoiceBrowser.tsx`, `TextToSpeechPanel.tsx`, `useElevenLabsApi.ts`, `stores/tts-store.ts` | M6 | §4.11 API keys; network | I (mocked API fixtures) + G |
| 3.9.3 | [MISSING] Enhance speech / separate audio (stems) — `EnhanceSpeechSection.tsx`, `services/enhance-speech.ts`, `separate-audio.ts`, `audio-stems.ts` | M6 | T503/audio | F + G |
| 3.9.4 | [MISSING] Screen/webcam recorder — `ScreenRecorder.tsx`, `Recording*.tsx`, `services/screen-recorder.ts` (451) | M7 (Windows.Graphics.Capture, §3.1) | T503/media-probe | I: record fixture capture; G permission denial path |
| 3.9.5 | [DONE-core] Audio output device selection + preview routing — `settings/AudioOutputSelect.tsx` (89), `services/audio-output-service.ts`, `stores/settings-store.ts` `audioOutputDeviceId` — **T2316 flip PARTIAL→DONE-core (T745/T1278 notes superseded):** both halves landed — enumeration backend `audio_preview::enumerate_output_devices` (cpal) with `resolve_output_device_name`/`find_output_device_by_name`, routing through `audio_preview` `*_with_device` loads threaded app-side from Settings by `app.rs:audio_device_for_settings` on both preview paths (programme load + P0 fallback; test `app::audio_device_for_settings_maps_some_and_none`), and the picker in `settings.rs` Audio tab (combo over `enumerate_output_devices()` + system-default, persisted via `Settings::set_audio_output_device`, T2303) hosted by `app.rs:settings_window`. Tests: `audio_preview::resolve_output_device_name_table`/`output_device_summary_table`, `settings::audio_output_device_setter_trims_blank_to_none_and_sanitizes`; device-shape tests are manual-only `#[ignore]` (cpal crashes device-less CI). Remaining gap is verification only — GUI pass incl. unplug-mid-session (this row's Verify) — hence DONE-core, not DONE. | M6 | WASAPI/MMDevice (§3.1) | G: unplug device mid-session |

## 4.10 Export — serial / parallel / segments (+ render cache, compress)

Web sources: `ExportDialog.tsx` (3,347 — decompose), `ExportQueuePanel.tsx`
(426), `EditorExportControl.tsx`, `ExportPresetManager.tsx` (264),
`EncoderPicker.tsx`, `ExportCaptionOptions.tsx`, `ExportBroadcastOptions`,
`ExportBwfSection`, `ExportDolbyOptions`, `ExportStemsSection`,
`ExportStillPanel`, `CompressDialog.tsx` (595), `InterchangeExportDialog`;
services `export-runner.ts` (738), `export-presets.ts` (1,234),
`tauri-export-backend.ts` (1,123), `native-ffmpeg-backend.ts` (1,178),
`export-queue/*` (`export-queue-runner.ts` 331, `parallel-segment-export.ts`
245, `segment-worker.ts`, `stems-job-runner.ts`), `export-source-match.ts`,
`quick-export-presets.ts`, `still-export.ts`, `broadcast-delivery.ts`,
`dolby-delivery.ts`; stores `export-queue-store.ts` (564);
core `packages/core/src/export/*` (39 prod, 10,459 LOC);
Tauri refs `export_args.rs` (938), `export_probe.rs` (2,016),
`export_segments.rs` (2,844), `export_pipe.rs` (513), `ffmpeg.rs` (764),
`segments.rs` (959); Electron refs `apps/desktop/PARALLEL_EXPORT.md`,
`SMART_RENDER.md`, `main/sidecar/*` (20 files), `main/ipc/segment-export.ts`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.10.1 | [PARTIAL] Export dialog: format/codec/resolution/fps/bitrate/HDR/range/sequence choice, source-match + smart-render hints — `ExportDialog.tsx`, `export-preset-estimate.ts`, `services/export-source-match.ts`, `export-hdr-choice.ts` **T1278:** MP4/MKV format selector landed (dialog+queue+editor-core, -f matroska); source-match/smart-render hints still missing. | M7 | T503/export-args | F: arg-builder goldens vs `export_args.rs`; G vs `15-export-desktop` |
| 3.10.2 | [MISSING] Presets + preset manager + quick-export presets — `services/export-presets.ts`, `quick-export-presets.ts`, `ExportPresetManager.tsx`, `pro-delivery-presets.ts`, `broadcast-delivery.ts` | M7 | T503/export | U + G |
| 3.10.3 | [PARTIAL] **Serial export runner** (single ffmpeg job, progress/cancel/retry) — `services/export-runner.ts`, `tauri-export-backend.ts`, `native-ffmpeg-backend.ts`; Tauri `ffmpeg.rs`/`export_pipe.rs` — **T689:** engine exists (`export::build_ffmpeg_args`, `run_export_pipe_frames` writer-thread feeder, `ExportDialogState`/`run_export_png_frames` in `export_dialog.rs`: caller supplies frames, single serial ffmpeg, stderr progress) — **T745:** app wiring DONE (T709) — File→Export MP4 is now wired (`app.rs::start_export` → `export_dialog::ExportDialogState::confirm_and_start_export` with a sync per-frame `preview::grab_frame_rgba_with` provider, `app.rs::poll_export_job`/`sync_from_queue` polling, `export_queue::cancel_export` cancel); limits: single selected/first visual clip only, no timeline compositing/text/transforms/gaps, no audio (`wav=None`), no ffprobe-valid-output evidence linked. `run_export` still closes stdin empty by design (the provider supplies frames). **T1278:** MKV whole-file args land in all three layers; app runner still single-clip, no compositing, wav=None (app.rs::start_export doc). | M7 | T503/export-args; §1.13 power | I: fixture project → ffprobe-valid output; G cancel mid-render |
| 3.10.4 | [MISSING] **Parallel segment export** (split → N workers → join; `min(workers,segments)` labels in Tauri become native jobs) — `services/export-queue/parallel-segment-export.ts`, `segment-worker*.ts`, `tauri-segment-backend.ts` (1,266); Tauri `export_segments.rs`, Electron `PARALLEL_EXPORT.md` | M7 | T503/export, §1.8 (no worker windows) | I: segment count/workers matrix, join integrity (hash probe); `P` speedup vs serial |
| 3.10.5 | [DONE-core] Export queue (add-dialog-to-queue, persistence, busy-line-up) — `stores/export-queue-store.ts`, `services/export-queue/export-queue-storage.ts`, `ExportQueuePanel.tsx` — **T2181 flip PARTIAL→DONE-core:** queue persistence, drain, and jobs list are all app-wired — `app.rs:persist_export_queue`/`load_persisted_export_queue` (T1765: snapshot at `export_queue::default_queue_path`, restored in the production constructors, re-saved on enqueue/cancel/finish, over lib `export_queue::queue_to_json`/`queue_from_json`/`save_queue_to_path`/`load_queue_from_path`), `app.rs:poll_export_job` drains via `app.rs:drain_next_queued_export` (T2069: claims the next queued job through `export_queue::run_next_in_background_native` with a plan rebuilt from the current typed project + the job's settings, or leaves it `Queued` with a "needs re-export" status when no plan can be rebuilt), and `app.rs:export_window` embeds `export_dialog::render_queue_section` (jobs list + per-row Cancel → `app.rs:cancel_export_by_id`, T2153). Tests: `export_queue.rs` persistence round-trips, `app.rs:blank_queue_path_defaults_and_persist_writes_loadable_snapshot`, `app.rs:export_window_*` queue/cancel headless tests. Remaining documented limits: legacy-provider jobs are not drain-started and the drain plan is rebuilt from the current project rather than a retained per-job plan (see `app.rs:drain_next_queued_export` doc) — hence DONE-core, not DONE. | M7 | T503/export | U (queue persistence tests) + G vs `16-export-mobile-queue` (desktop layout) |
| 3.10.6 | [PARTIAL] Audio-only, stems, BWF, loudness report — `ExportStemsSection/BwfSection`, `services/export-queue/stems-job-runner.ts`, `export-bwf-prefs.ts`, `export-loudness-report.ts` — **T1278:** loudnorm builders+runners landed in editor-core (`audio_probe.rs::build_loudnorm_measure_args`/`build_loudnorm_apply_args`/`measure_loudnorm`/`apply_loudnorm`), mixdown builders (`audio_mixdown.rs`, `export.rs::build_mixdown_args`), dialog single-pass loudnorm toggle (`export_dialog.rs`) → queue ctx (`export_queue.rs`, T1374); app export still `wav=None`, stems/BWF/report UI MISSING. | M7 | T503/audio, T503/export | F + I |
| 3.10.7 | [PARTIAL] Captions burn-in/sidecar/SEI, Dolby, broadcast, HDR choices — `ExportCaptionOptions.tsx`, `ExportDolbyOptions.tsx`, `ExportBroadcastOptions.tsx`, `services/caption-sei.ts`, `dolby-delivery.ts` **T1278:** dialog burn-in/loudnorm toggles + queue ctx landed; editor-core honestly rejects MKV+burn-in/sidecar; Dolby/broadcast/HDR choices still missing. **T2556 re-check (still PARTIAL; burn-in queue path T2534 + app attach landed since T2532, xfade/queued/Dolby remainders stand):** burn-in is now end-to-end on the native queue path — carrier `export_queue::BurnInPlan::from_enabled`/`NativeExportPlan::with_burn_in` + `BurnInPlan::write_ass_in`, pre-stage probe gate in `export_queue.rs:execute_native` (`probe_filter_names`/`has_filter` for `subtitles`, beside the dialog gate `export_dialog::burn_in_probe_ok`), stage 'video' selection of `export::run_concat_stage_observed_with_burnin`, and app attach in `app.rs:start_native_export` (cues from `timeline.subtitles` via `CaptionCueView::from_model` + `captions_panel.ass_style`, empty-cue gate before enqueue; tests `app::start_native_export_burn_in_without_subtitles_gates_before_enqueue`/`start_native_export_burn_in_with_subtitles_claims_native_job`). **Not flipped — remaining functional gaps:** (1) xfade+burn-in named-rejects in the queue (`execute_native`: "caption burn-in with xfade joins is not supported on the native queue path yet") — lib `export::build_xfade_export_args_with_burnin`/`run_xfade_stage_with_burnin` exist but there is no observed xfade burn-in runner and the queue arm never selects one; (2) queued re-export dormant — `app.rs:drain_next_queued_export` attaches no burn-in (toggle is dialog-state-only and not persisted in job settings, conceded in that fn's docs); (3) Dolby/broadcast/HDR choices still absent (0 `Dolby` hits in `apps/native-editor/src`; SEI embed stands under §3.8.6 but does not close this row's choices). Functional gaps, not verification-only — PARTIAL stands. | M7 | T503/captions, T503/color, T503/export | F + I (mux probes) |
| 3.10.8 | [MISSING] Still-frame export, interchange (XML/AAF-ish reports) — `ExportStillPanel.tsx`, `InterchangeExportDialog.tsx` + report, `services/still-export.ts`, `timeline-interchange.ts` (247), `docs/interchange.md` | M7 still, M8 interchange full | T503/export, T503/interchange | F + G |
| 3.10.9 | [MISSING] Compress dialog (target-size encode) — `CompressDialog.tsx` | M7 | T503/export | I + G |
| 3.10.10 | [PARTIAL] Render cache: preview renders, disk store, prefs, invalidation — `services/render-cache-service.ts` (777), `render-cache-backends/prefs.ts`, `settings/RenderCachePanel.tsx`, `background-generator.ts`; Tauri `commands/render_cache.rs` (1,334), `docs/render-cache.md` **T1278:** render_cache_window app-mounted; Refresh/Clear act on disk dir for real. | M6 basic, M7 full | T503/render-cache | F (cache-hit fixtures) + `P` (disk budget) + G |
| 3.10.11 | [MISSING] Proxy/full-res export switching — `services/proxy-fullres-export.test`, `PreviewProxyControls.tsx` (§3.3.2) | M7 | T503/proxy | I |

## 4.11 Settings / API keys / secure storage

Web sources: `components/editor/settings/` (11 prod:
`SettingsDialog.tsx`, `GeneralPanel.tsx`, `ApiKeysPanel.tsx` (~500),
`MasterPasswordDialog.tsx`, `AISettingsPanel.tsx`, `AIConnectionPanel.tsx`,
`McpPanel.tsx` (§4.12), `RenderCachePanel.tsx`, `WatchFoldersPanel.tsx`
(§4.15), `AudioOutputSelect.tsx`, `LanguageSection.tsx`);
stores `settings-store.ts` (320, `SERVICE_REGISTRY`: elevenlabs,
openai-compatible, anthropic-compatible, kie-ai, freepik),
`ai-connection-store.ts` (204), `theme-store.ts`;
services `secure-storage.ts` (558), `api-proxy.ts`, `ai-connection-test.ts`,
`ollama-detect.ts`; Tauri refs `commands/services.rs` (1,083 — keychain
fail-closed, language state, mic consent), `cloud.rs` (679, honest stub
where unconfigured), `system.rs`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.11.1 | [PARTIAL] Settings shell + tabs (General / AI Editor / API Keys / MCP / Render cache / Watch folders) — `SettingsDialog.tsx`, `stores/settings-store.ts` | M3 shell, M6 complete | — | G vs `18-settings` |
| 3.11.2 | [DONE-core] General prefs: autosave interval, language (i18n), theme, audio channels default, audio output (§3.9.5) — `GeneralPanel.tsx`, `LanguageSection.tsx`, `theme-store.ts`, `packages/i18n` — **T2402 re-check (still PARTIAL):** language, theme and audio output are consumed end-to-end (Language combo → `app.rs:settings_window` `i18n.set_locale` on save; Theme Auto/Dark → `settings::effective_dark`/`apply_theme` in `update()`; output-device picker in `settings.rs` over `audio_preview::enumerate_output_devices`, routed via `app.rs` §3.9.5), and the audio-channels default is now consumed on import (T2315): `app.rs:channel_preset_for_import` (mono/stereo only, audio-carrying media only, via `settings::normalize_default_audio_channels`) stamps `model::MediaItem.channel_preset` through `app.rs:model_media_item_with_channel_preset` from both import paths, test `app::channel_preset_for_import_mirrors_web_import_rule`. Not flipped: the autosave-interval pref is still not consumed by the app — 0 `autosave_interval` hits in `app.rs`; `app.rs:restart_autosave_worker` spawns the worker at the fixed `autosave::DEFAULT_INTERVAL_SEC`, and the settings-driven `autosave::spawn_autosave_worker_with_interval`/`settings::autosave_interval_duration` have 0 app callers (tests only), so the Settings DragValue persists but does not pace the worker. That is a functional gap in this row's first named pref, not verification-only. **T2469 flip PARTIAL→DONE-core (the T2402 autosave clause superseded):** the interval is now consumed end-to-end (T2406) — `app.rs:autosave_interval_for_settings` delegates to `settings::autosave_interval_duration`, `app.rs:restart_autosave_worker` is the sole `autosave::spawn_autosave_worker_with_interval` site paced by that preference (60..=1800s re-clamp, `autosave_interval_applied` stamped), and `app.rs:restart_autosave_worker_if_settings_changed` is called from the save branch in `app.rs:settings_window` (pre-render capture vs post-save value; unchanged values leave the worker untouched, pending snapshot demand is re-dirtied into the respawned worker) — tests `settings::autosave_interval_sec_clamps_in_setter_clamp_duration_sanitize_and_loaded_json`, `autosave::worker_with_interval_sanitizes_snapshot_and_shuts_down_promptly`/`clamp_autosave_interval_sec_table`, plus the T2402-cited consumers for the other named prefs (`app.rs:channel_preset_for_import_mirrors_web_import_rule`, language `i18n.set_locale` in `app.rs:settings_window`, theme `settings::effective_dark`/`apply_theme`, output device via `app.rs:audio_device_for_settings` §3.9.5). No other functional remainder is named in this row. Remaining gap is verification only — U+G persist-across-restart pass (this row's Verify) — hence DONE-core, not DONE. | M3 | — | U + G (persist across restart) |
| 3.11.3 | [PARTIAL] **API keys vault**: service registry, add/reveal/remove, master-password session (web) → OS credential store (native) — `ApiKeysPanel.tsx`, `services/secure-storage.ts`, `MasterPasswordDialog.tsx`; Tauri `services.rs` `keychain_*` (windows-native, fail-closed) — **T1278:** OS-store core landed (`ai_keychain.rs::OsAiKeychain` via keyring windows-native, `store_ai_key`/`load_ai_key`/`clear_ai_key` fail-closed, no plaintext fallback); `ai_settings.rs` panel submit hand-off present, `AiSettings` holds only `api_key_set`. **T1809 text fix (still PARTIAL):** app hosting has landed — `app.rs:ai_chat_window` hosts `ai_settings::show_ai_settings`, the app holds `ai_keychain: ai_keychain::OsAiKeychain` (`app.rs` field/`new`), and `app.rs:spawn_ai_send_from_draft` fetches a fresh `ai_keychain::load_ai_key` per send (panel submit stores via `ai_keychain::store_ai_key`). Still missing: multi-service registry (single `AI_KEYCHAIN_SERVICE` "OpenEditor" slot in `ai_keychain.rs`), reveal flow, and persistence of non-secret `AiSettings` fields; master-password session correctly absent natively. | M6 | §3.1 keyring/DPAPI; **no plaintext fallback** | U: vault round-trip + locked-store failure case; G |
| 3.11.4 | [PARTIAL] AI connection settings + test-connection, Ollama detection — `AIConnectionPanel/Dialog` (§4.12), `stores/ai-connection-store.ts`, `services/ai-connection-test.ts`, `ai-models.ts`, `ollama-detect.ts` **T1809 text fix (T1278 "app constructs none" superseded; still PARTIAL):** `app.rs:spawn_ai_send_from_draft` constructs `ai_http::HttpAiBackend::from_settings` per send from a fresh `ai_keychain::load_ai_key` fetch and spawns it on the chat worker; the settings panel is hosted in `app.rs:ai_chat_window` (`ai_settings::show_ai_settings`). Remaining gap: test-connection is still not dispatched app-side (`ai_settings.rs:test_connection` is a pure no-I/O helper; `build_test_connection_request`/`parse_test_connection_response` exist but `test_connection_requested` has 0 consumers in `app.rs`), Ollama detection is preset-only (no `/api/tags` probe), and https presets honestly fail pending TLS (§3.11.5). | M6 | §3.11.3 | I (mock endpoints) + G |
| 3.11.5 | [PARTIAL] Cloud proxy (BYOK fetch for elevenlabs/openai/anthropic-compatible) — `services/api-proxy.ts`, `config/api-endpoints.ts` (`CLOUD_URL_CONFIGURED=false` by default); Tauri `cloud.rs` **T1278:** BYOK direct via ai_http (loopback http works; https presets honestly fail pending TLS); no cloud proxy module. | M6 honest-config only, M8 full if endpoint deployed | §3.11.3 | I (local mock server); **never claim configured when it isn't** |
| 3.11.6 | [DONE-core] Render-cache settings tab — `settings/RenderCachePanel.tsx` — **T2241 flip PARTIAL→DONE-core:** prefs live in the Settings System tab (`settings.rs:render_settings_window` Render cache block, T1655: Enable checkbox bound to `render_cache_enabled`, directory TextEdit via `Settings::set_render_cache_dir`, max-size GB DragValue via `settings.rs:render_cache_max_gb`/`set_render_cache_max_gb` over clamped persisted `render_cache_max_bytes`), persisted via the changed→`save()` path in `app.rs:settings_window`; twin-sync runs both ways — `app.rs:apply_render_cache_settings` → `render_cache_panel::sync_from_settings` at startup (`new`/`with_preview_source`) and after every settings save, and `app.rs:render_cache_window` writes panel edits back via `render_cache_panel::settings_values_for_sync` + the Settings setters + `save()`. Literal embedding of the standalone `render_cache_panel()` window into Settings was not chosen (triage T2214 P0) — functionally complete instead. Tests: `settings.rs:render_cache_bounds_mirror_panel_consts_and_defaults`/`render_cache_setters_trim_clamp_and_sanitize_all`/`render_cache_gb_helpers_convert_clamp_and_default_non_finite`, `render_cache_panel.rs:sync_from_settings_sets_trimmed_dir_clamped_limit_and_enabled`, `app.rs:blank_render_cache_sync_applies_settings_to_panel`. Remaining gap is the GUI pass only for this row's enabled/dir/max prefs (idle-render + preview-resolution prefs track under §3.3.2/§3.10.10; directory is a text edit where web uses a folder picker) — hence DONE-core, not DONE. | M7 (with §3.10.10) | T503/render-cache | G |

## 4.12 Collab / share / help (+ history/search/shortcuts)

Web sources: `CollaborationDialog.tsx` (211), `CollaboratorAvatars.tsx`,
`CommentsPanel.tsx` (383), `timeline/RemotePresence.tsx`;
services `collab/collab-host.ts` (121), `collab-session.ts` (301),
`collab-store.ts`, `share-service.ts` (116); `packages/collab/` (10 files);
`pages/SharePage.tsx` (sole page — share landing/download);
`ProjectPackageDialog.tsx` (505, Backup), `assistant` tour
`components/editor/tour/*` (10 prod), `KeyboardShortcutsOverlay.tsx` (335),
`services/keyboard-shortcuts.ts` (1,584), `SearchModal.tsx` (426),
`AboutDialog.tsx`, `docs/collaboration.md`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.12.1 | [PARTIAL] Collaboration dialog + join/host session, presence avatars/playheads — `CollaborationDialog.tsx`, `services/collab/*`, `packages/collab` — **T1809 text fix (T745/T1278 "no CollabSession in app.rs" claims superseded; still PARTIAL):** the session is wired in the app — `app.rs` holds `collab_session: collab::CollabSession`, `app.rs:collab_connect` installs a real `collab::WebSocketTransport::new().with_identity(...)` and connects, `app.rs:poll_collab` pumps it every frame in `update()` and `collab_presence_tick` pushes presence via `sync_from_state_with_playhead`. Remaining gap: remote playheads are still not consumed/rendered — `collab.rs:CollabSession::tick_peer_playheads`/`smoothed_playheads` have 0 callers in `app.rs`, so peer playheads never advance or draw in the timeline. **T2181 re-check:** a non-advancing snapshot helper now exists lib-side (`collab.rs:CollabSession::peer_playheads_snapshot`) but it also has 0 callers in `app.rs` (verified by grep on the current tree), so the gap stands unchanged. | M8 | network/cloud (§3.11.5); T503/project-model | I (two-process loopback) + G vs `20-collab-share-help` |
| 3.12.2 | [MISSING] Comments panel (timecoded threads) — `CommentsPanel.tsx`, `services/review-commands.ts` | M8 | T503/project-model | U + G |
| 3.12.3 | [PARTIAL] Share page / share-link landing (download, expiry, error states) — `pages/SharePage.tsx`, `services/share-service.ts` **T1278:** share upload worker landed in lib (share.rs::spawn_share_upload, http-only); panel Generate still placeholder builder (app.rs TODO). | M8 | §3.12.1 backend | I (mock share server incl. expired/not-found) |
| 3.12.4 | [MISSING] Project package/backup/restore, consolidate — `ProjectPackageDialog.tsx`, `services/project-package.ts` (360), `project-consolidate.ts` | M8 (basic zip M6 if trivial) | T503/project-model | F: package→restore round-trip |
| 3.12.5 | [PARTIAL] Help: tours, about, docs/issues links, keyboard-shortcuts overlay — `tour/*`, `KeyboardShortcutsOverlay.tsx`, `services/keyboard-shortcuts.ts`, `about-links.ts` | M4 shortcuts core, M8 tours/help full | — | U (shortcut map vs web) + G |
| 3.12.6 | [MISSING] Global search (projects/clips/commands) — `SearchModal.tsx`, `services/search` call sites | M8 | T503/search-index over project model | U + G |

## 4.13 MCP / tools / agent chat

Web sources: `services/agent/*` (28 prod files: `mcp-listener.ts` 212,
`live-host.ts` 1,020, `editing-tools.ts`, `export-job-runner.ts` 427,
`transition-tools.ts`, `frame-inspection.ts`, `path-import.ts`,
`host-lock/singleton`), `packages/agent/src` (55 prod, 46,106 LOC),
`desktop/tauri-mcp-handler.ts` (273), `components/editor/chat/*`
(15 prod: `ChatPanel.tsx` 314, `AIConnectionDialog.tsx` 418,
`ToolCallCard.tsx`, `ChangesPanel.tsx`), `settings/McpPanel.tsx` (398),
`AIGenTab.tsx`, `WorkspaceGeneratePanel.tsx` (570), `kieai/*` (9 prod);
Tauri refs `src/mcp.rs` (1,590), `commands/mcp_files.rs` (1,628);
Electron refs `apps/desktop/src/main/mcp/*` (18 files) + `mcp-shim/*`,
`docs/MCP-SETUP.md`, `docs/AGENT-GUIDE.md`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.13.1 | [PARTIAL] MCP server host: stdio/HTTP listen, `listTools`/`callTool`, path guard, policy/confirmations — `services/agent/mcp-listener.ts`, `live-host.ts`; Tauri `mcp.rs`; Electron `main/mcp/{server,dispatcher,policy,path-guard}.ts` **T2181 text fix (still PARTIAL):** transports and lifecycle landed beyond T1278 — HTTP loopback host (`app.rs:start_mcp` → `mcp_server::start_native_mcp`; `app.rs:update_mcp` mirrors state and drains `Seek`/`SelectClip`), stdio binary mode (`main.rs` `--mcp-stdio` → `mcp_server::run_stdio_reader` over a snapshot state, honest `queued: false` for seek/select), lifecycle/status (`mcp_server::stop_native_mcp`/`rotate_mcp_token`/`mcp_server_status`) and `mcp_server::timeline_summary_snapshot`; the settings roots editor is app-hosted (`settings.rs` MCP allowed-roots section inside `app.rs:settings_window`). **T2316 update (still PARTIAL; T2181 "lib state only" claim superseded):** guard + confirmation are now enforced in dispatch (T2239) — `mcp_server::call_tool` runs the path guard pre-dispatch (`path_argument_denial` → `NativeMcpState::guard_path`, `PATH_NOT_ALLOWED`, nothing queued) and the confirmation gate (`mcp_tool_requires_confirmation` under `ConfirmMutations` → `CONFIRMATION_REQUIRED`) before every mutating branch; mutating tools landed (seek/select/delete/trim/split queue onto the live state and drain in `app.rs:update_mcp`); roots are seeded at `app.rs:start_mcp` and live-copied on every settings save by `app.rs:apply_mcp_allowed_roots` (test `app::mcp_allowed_roots_copy_into_live_state_and_live_update`). **T2402 re-check (still PARTIAL; both T2316 blockers above superseded, two remainders stand):** a settings surface now selects `ConfirmMutations` (T2322) — the `Require confirmation for mutating MCP tools` checkbox in `settings.rs` (`Settings::mcp_require_confirmation`, persisted) is seeded into the HTTP host at `app.rs:start_mcp` and live-copied on every settings save by `app.rs:apply_mcp_confirmation_policy` (test `app::mcp_require_confirmation_copy_into_live_state_and_live_update`) — and the stdio process now loads persisted settings at startup (T2321 roots + T2333 policy): `main.rs` McpStdio arm seeds `NativeMcpState::default()` via `main::stdio_roots_from_settings`/`stdio_policy_from_settings` from `Settings::load_from_path_report` before `run_stdio_reader`. Not flipped: (1) stdio remains snapshot-only/distorted — `mcp_server::run_stdio_reader` dispatches with `pending_sink: None` over that borrowed snapshot (an empty default timeline/project, never mirrored from a running GUI), so mutating tools over stdio validate/clamp but report `queued: false`/`applied: false` and nothing ever drains, unlike the HTTP host whose queued actions `app.rs:update_mcp` applies; the startup seed is also launch-only (a GUI toggle/roots edit after launch reaches a running stdio host only on relaunch — documented in `main.rs`, inherent to the separate process but still a divergence from the HTTP host's live twin-sync); (2) no real-client handshake evidence is linked (this row's Verify = I). The first remainder is functional, not verification-only. Editing/export tools remain §3.13.2. **T2469 re-check (still PARTIAL; both T2402 remainders verified still standing, no new landing since):** the HTTP side is unchanged and live-synced (`app.rs:apply_mcp_confirmation_policy`/`apply_mcp_allowed_roots` called from `app.rs:settings_window`'s save branch, seeded at `app.rs:start_mcp`), and the stdio side is still startup-seed-only — `main.rs:stdio_roots_from_settings`/`stdio_policy_from_settings` seed `NativeMcpState::default()` from `Settings::load_from_path_report` in the `--mcp-stdio` arm before `mcp_server::run_stdio_reader`, whose dispatch is still `dispatch_payload(&parsed, state, None)` (no pending sink) over that borrowed snapshot: the stdio process is separate, so the live GUI project is never mirrored into it (empty default timeline/project), mutating tools report `queued: false`/`applied: false` and nothing drains, and a post-launch GUI toggle/roots edit reaches stdio only on relaunch (documented in `main.rs`, inherent to the separate process but still a divergence from the HTTP host). No real-client handshake evidence is linked either (this row's Verify = I). The stdio remainder is functional, not verification-only — PARTIAL stands on the updated evidence above. **T2473 re-check (still PARTIAL):** the stdio remainder re-verified structural — `mcp_server::run_stdio_reader` still dispatches with no pending sink over the startup-seeded snapshot (`main.rs` seeds roots/policy once at launch via `stdio_roots_from_settings`/`stdio_policy_from_settings`; a separate process cannot mirror the live GUI project), while the HTTP host's roots/policy live-copy on settings save (`app.rs:apply_mcp_allowed_roots`/`apply_mcp_confirmation_policy`, seeded at `app.rs:start_mcp`); no real-client I handshake evidence linked. Functional remainder, not verification-only — PARTIAL stands. | M7 | T503/tool-registry (extract tool defs from `packages/agent`) | I: real MCP client handshake + tool calls vs web goldens |
| 3.13.2 | [PARTIAL] Editing tool set (add/remove/trim clips, transitions, export deliver, frame inspect) — `services/agent/editing-tools.ts`, `transition-tools.ts`, `export-*.ts`, `frame-inspection.ts` **T1278:** 10 default tools (get_app_state … select_clip/list_clips/get_clip); seek/select queue+drain honestly report applied:false; editing tools (add/remove/trim/export) still missing. | M7 | T503/timeline-ops, T503/export | U (tool fixtures) + I |
| 3.13.3 | [MISSING] MCP file tools (place output, read project/media safely) — `commands/mcp_files.rs`, `services/agent/path-*.ts`; Electron `mcp/place-output.ts` | M7 | §3.1 path sandbox | I + U (traversal-denial cases) |
| 3.13.4 | [PARTIAL] MCP settings panel + agent-connect onboarding snippets — `settings/McpPanel.tsx`, `components/onboarding/agent/*` (5 prod) | M7 panel, M8 onboarding | §3.13.1 | G |
| 3.13.5 | [PARTIAL] AI chat panel (manual ⇄ AI mode, tool-call cards, undo-checkpoints) — `components/editor/chat/*`, `stores/chat-store.ts` (579), `services/agent/chat-runtime.ts`, `direct-llm-transport.ts` **T1278:** ai_chat_window app-mounted; send records locally only — HttpAiBackend + ChatSendWorker spawn_send exist in lib, app constructs none. | M6 basic chat, M8 full | §3.11.4 connection; T503/history | I (mock LLM) + G vs `17-ai-chat` |
| 3.13.6 | [MISSING] AI generation tabs (KieAI image/video, Freepik, workspace generate) — `AIGenTab.tsx`, `kieai/*`, `WorkspaceGeneratePanel.tsx`, `services/kieai/client.ts` | M6 basic, M8 full | §3.11.3/3.11.5 | I (mocked provider) + G; **degrade honestly when unconfigured** |

## 4.14 Plughost (audio plugin hosting)

Web sources: `inspector/NativePluginsSection.tsx` (271),
`plugins/ManagePluginsDialog.tsx` (224), `audio-mixer/RackPluginsPanel.tsx`
(355), `services/native-plugin-host.ts` (334), `native-plugin-*.ts`,
`plugin-service.ts`, `live-plugin-*.ts`, `desktop/plughost-tauri-live.ts`
(973); Tauri refs `commands/plughost.rs` (2,388), `plughost_live.rs`
(1,416), `plugins.rs` (1,510); Electron refs `main/plughost/*`
(scanner, blocklist, helper-process, live-chain), `shared/plughost-protocol.ts`,
`docs/audio-plugin-hosting.md`, helper binaries under
`resources/vst3host/` in `tauri.conf.json` bundle resources.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.14.1 | [MISSING] Plugin scan (VST3 paths, validation, blocklist) — Tauri `plugins.rs`, Electron `plughost/scanner.ts`+`scan-paths.ts`+`blocklist.ts`; web `ManagePluginsDialog.tsx` | M7 | T503/plugin-protocol; §3.1 COM/LoadLibrary | I: scan fixture plugin dir incl. broken plugin |
| 3.14.2 | [MISSING] Offline render insert (apply plugin to clip/render) — `services/native-plugin-host.ts`, Tauri `plughost.rs` | M7 | T503/audio-graph | F: rendered-audio fixture vs web/Tauri |
| 3.14.3 | [MISSING] Live rack hosting (real-time chain, UI spawn/kill, state save/recall) — `plughost_live.rs`, `desktop/plughost-tauri-live.ts`, `services/live-plugin-inserts.ts` (349), `audio-mixer/RackPluginsPanel.tsx` | M7 basic, M8 full | T503/audio-graph; helper process (§3.1 Job Objects) | I: live insert audible/null-test; G crash-isolation (kill helper, app survives) |
| 3.14.4 | [MISSING] Plugin manager store/UI state — `stores/plugin-manager-store.ts`, `hooks/use-plugin-registry.ts` | M7 | — | U + G |

## 4.15 Rigging (Motion Creator / Blender backend)

Web sources are thin — **no `*rigging*` UI exists in `apps/web/src`**
(verified by filename search). Sources of truth:
`apps/desktop/RIGGING.md`, `resources/rigging/README.md`,
`apps/desktop/src/main/sidecar/rigging-backend.ts`,
Tauri `commands/rigging.rs` (1,710), web-adjacent inspector
`MotionTrackingSection/PlanarTrackingSection` (§3.5.7) and MCP tools
`probe_rigging_backend`, `inspect_3d_model`, `rig_humanoid_model`,
`set_model_animation` (§4.13).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.15.1 | [MISSING] Blender backend probe (env override → bundled `resources/rigging/blender/<platform>-<arch>/` → system installs) — `rigging.rs`, Electron `rigging-backend.ts` | M7 | §4.13 MCP tool surface | I: present + absent Blender cases (honest absent state) |
| 3.15.2 | [MISSING] Headless rigging jobs (import GLB → armature scaffold → weights → retarget/bake → export GLB) — `RIGGING.md` backend contract, `rigging.rs` | M8 (probe M7) | T503/motion; Blender sidecar (§3.1 CreateProcess) | I: fixture GLB → rigged GLB validates; G in Motion Creator |
| 3.15.3 | [MISSING] 3D model inspect/animation MCP tools — `docs/AGENT-CAPABILITIES.md` rigging entries | M7 inspect, M8 animate | §4.13 | I |

## 4.16 Watch folders

Web sources: `settings/WatchFoldersPanel.tsx` (244),
`services/watch-folder-tasks.ts` (84);
Electron refs `apps/desktop/src/main/watch/*` (manager, folder-scanner,
ledger, render, editor-handlers, ipc, paths — 7 files),
`shared/watch-folders.ts`; Tauri: *no dedicated watch command module* —
watch work arrives via MCP `origin:"watch-folders"` (`DesktopApp.tsx`
bridge shape) and `commands/ingest.rs` helpers. Flagged gap: native
watch must implement the `ReadDirectoryChangesW` loop itself (§3.1).

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.16.1 | [MISSING] Watch-folder manager: register folders, scan ledger, debounce/stable-file detection — Electron `watch/manager.ts`, `folder-scanner.ts`, `ledger.ts` | M7 | §3.1 `ReadDirectoryChangesW` | I: drop file → task queued; U: ledger fixtures |
| 3.16.2 | [MISSING] Watch render/editor handlers (auto-render, auto-import to project) — Electron `watch/render.ts`, `editor-handlers.ts`; web `WatchFoldersPanel.tsx` | M7 | T503/export (§3.10), T503/project-model | I: watch → export completes; G settings tab (§3.11.1) |

## 4.17 Ingest / proxy / media services (cross-cutting desktop backend)

Web sources: `services/desktop-ingest.ts` (787), `proxy-ingest.ts` (491),
`ingest-presets-store.ts`, `raw-import.ts` (144), `raw-thumbnails.ts`,
`media-storage.ts`, `import-batch-queue.ts`, `media-browser.ts`,
`background-generator.ts` (520), `processing-manager.ts` (219);
`components/editor/ProxyIngestPanel.tsx` (529), `ProxyPresetsDialog.tsx`,
`CreateProxiesDialog.tsx`; Electron `main/ingest/*` (11 files: copy-ingest
with xxhash64 checksums, proxy-queue/runner/args, relink-scan, probe-media);
Tauri refs `commands/ingest.rs` (3,601), `media_ops.rs` (1,956),
`media.rs` (5,997), `fonts.rs` (100);
docs `apps/desktop/NATIVE_DECODE.md`, `docs/pro-media.md`, `docs/raw.md`.

| ID | Item — web source | M | Depends-on | Verify |
|---|---|---|---|---|
| 3.17.1 | [MISSING] Copy-ingest: import by copy with checksum verification, destination presets — `desktop-ingest.ts`, Electron `ingest/copy-ingest.ts`+`xxhash64.ts`; Tauri `ingest.rs` | M6 | T503/media-probe | F: checksum fixtures (corrupt-copy case); G |
| 3.17.2 | [PARTIAL] Proxy creation queue/presets/background generation — `proxy-ingest.ts`, `ProxyIngestPanel.tsx`, Electron `ingest/proxy-*` | M6 | T503/proxy | I: proxy file probes match preset |
| 3.17.3 | [MISSING] RAW import + thumbnails/develop — `raw-import.ts`, `workers/raw-develop.worker.ts`, `services/raw-worker-client.ts` | M6 basic, M8 full formats | T503/raw | F + G |
| 3.17.4 | [DONE-core] Media probe/ops backend (streams, PAR, HDR fields, loudness, waveforms) — Tauri `media.rs`/`media_ops.rs`, Electron `sidecar/probe-*.ts`, `main/ipc/media.ts`; web `services/media-*.ts` — **T2241 flip PARTIAL→DONE-core (T689 "HDR/loudness absent" text superseded):** HDR fields + loudness are now end-to-end in both parsers and the pool: `editor-core/probe.rs:MediaProbe.color_primaries/color_transfer/color_space` (T1731, filled by the `parse_ffmpeg_probe` stderr leg and the `json_color_tag` ffprobe-JSON leg) and `MediaProbe::loudness` (T1695) with runners `probe_with_loudness`/`probe_with_loudness_strict` (`probe_with_loudness_inner` → `audio_probe::measure_loudnorm_timed`) and labels `loudness_summary_label`/`probe_loudness_label` (T2011); carried onto `MediaItem` by `media_pool.rs:apply_media_probe` (colour tags + loudness, overwrite semantics) and measured on the background probe thread by `media_pool.rs:attach_loudness` (T1970, called in `spawn_probe_thread` before the envelope is sent). Editor-core dependency pre-existing (`apps/native-editor/Cargo.toml`; `media_pool::probe_from_stderr` via `editor_core::probe::parse_ffmpeg_probe`, local duration fallback retained). Tests: `editor-core/probe.rs` SAMPLE assertions (bt2020/smpte2084/bt2020nc present, absent→`None`, loudness-label formats), `media_pool.rs:apply_media_probe_carries_par_fps_codec_hdr_and_loudness`/`apply_media_probe_absent_carried_fields_overwrite_to_none`/`attach_loudness_missing_program_keeps_none_and_probe_intact`/`attach_loudness_failed_measure_preserves_existing_loudness`. Waveforms remain the separate `waveform.rs` peaks path, app-hosted (`app.rs:spawn_waveform`/`poll_waveform`). Remaining gap is verification only — linked ffprobe golden fixtures + GUI/spot pass — hence DONE-core, not DONE. | M2 types (T503), M6 cmds | T503/media-probe | F: probe goldens vs ffprobe on fixture set |
| 3.17.5 | [DONE-core] Fonts backend (list/install-watch for §3.5.14) — Tauri `fonts.rs`, web `services/font-catalog.ts`, `project-fonts.ts` (239) **T1809 text fix (T1278 "app still synchronous" claim superseded; still PARTIAL):** async load is hosted — `app.rs` `new()` spawns `fonts::spawn_font_loader()` into `font_rx` instead of a synchronous startup read, and `app.rs:poll_font` in `update()` registers the bytes via `fonts::register_font` and records failures (`fonts::record_font_load_failed`; covered by the `app.rs` `poll_font_*` test); `fonts::try_load_fonts` remains public API for other callers, not the startup path. **T2181 update (still PARTIAL):** the install helper now exists lib-side (`fonts::install_font_file`/`install_font_file_into`, tested) but has 0 app callers. **T2316 update (still PARTIAL; enumeration/picker half of the T2181 note superseded):** system-font enumeration/catalog and the §3.5.14 picker consumer landed — `fonts::enumerate_fonts`/`enumerate_fonts_in` (scan candidate dirs, filename-derived family/style, dedupe+sort; tests `fonts::enumerate_fonts_in_temp_dirs_dedupes_sorts_and_filters_extensions`/`enumerate_fonts_wrapper_is_sorted_deduped_and_supported_on_disk`) and `inspector::show_font_family_picker` fed lazily by `clip.font_entries = crate::fonts::enumerate_fonts()` on first Text render (T2304). **T2402 flip PARTIAL→DONE-core (both T2316 "still missing" clauses superseded):** install is app-wired (T2323) — the Settings System-tab `Install font…` button (`settings.rs:request_install_font`, folder shown via `fonts::user_fonts_dir`) latches a request consumed same-frame by `app.rs:settings_window` (`settings::take_install_font_requested`) → `app.rs:pick_and_install_font` (rfd picker over `.ttf`/`.otf`/`.ttc`) → `app.rs:install_font_from_path`/`install_font_with`, which pre-validates with `fonts::validate_font_file`, delegates to `fonts::install_font_file`, re-syncs the watcher snapshot and respawns the loader (tests `app::install_font_from_path_rejects_garbage_verbatim_without_reload`/`install_font_with_valid_magic_installs_to_injected_dir_and_requests_reload` + lib `install_font_file_into_*`). The watcher poll is app-hosted (T2323): `app.rs:poll_font_watch` (called at the tail of `poll_font`, throttled to one poll per 2s) diffs the per-user folder via `fonts::poll_user_fonts_changed` against `font_user_snapshot` (seeded in `app.rs:new` from `fonts::snapshot_user_fonts`) and respawns the loader on any non-empty diff (test `app::poll_font_watch_unchanged_no_reload_changed_respawns_loader`); enumeration/list and the async-load path above are unchanged. No other remainder is named in this row's list/install-watch scope. Remaining gap is verification only — U+G pass (install a font in Settings, drop one in the user folder, see both picked up) — hence DONE-core, not DONE. (The stale "no watcher / 0 app callers" sentences in the `fonts.rs` module doc predate the T2323 app wiring and do not describe the current tree.) | M5 | §3.1 DirectWrite | U + G |
| 3.17.6 | [MISSING] Background tasks panel (ingest/transcode/transcribe jobs) — `BackgroundTasksPanel/List`, `services/background-task-sources.ts`, `processing-manager.ts` | M6 | T503/tasks | G: cancel/retry each job kind |
| 3.17.7 | [MISSING] Hardware/encoder probe (GPU, AMF/NVENC/QSV…) for export/preview — Electron `main/ipc/hardware.ts`, `sidecar/encoder-probe.ts`; web `EncoderPicker.tsx` | M7 | §3.1 DXGI | I: probe report sane/no-crash on CI runner; G picker |

## 5. Cross-cutting rules

1. **T503 is the gate, not a suggestion.** Every §4 row naming a
   `T503/…` slice stays blocked until that slice exists natively with
   ported tests. Track T503 slices at the granularity used above
   (timeline-ops, captions, export-args, …) so milestones can complete
   slice-by-slice instead of big-bang.
2. **Decompose god files before porting:** `Preview.tsx` (9,205),
   `project-store.ts` (4,761), `ExportDialog.tsx` (3,347) get an
   explicit split plan in their milestone PRs; a 1:1 line port is a
   review rejection.
3. **Fixture parity over eyeballing.** Where the web has a test
   (264 editor test files; 592 in `packages/core`), port the test.
   Frame/audio/caption goldens beat screenshot comparisons; screenshots
   (`ci-logs/screenshot-audit/01…20`, workspace-level captures) are the
   GUI reference, not the pass criterion.
4. **Honest degraded states.** Cloud (`CLOUD_URL_CONFIGURED=false`),
   keychain-unavailable, Blender-absent, plugin-crash, and
   mic-denied must surface as structured unavailable states — the Tauri
   shell already models this (`invokeOrUnavailable`, fail-closed
   keychain, `system.rs` honest stubs); keep that discipline.
5. **No webview leftovers.** Workers → jobs, segment windows → jobs,
   `window.openreel` bridge → native command/event surface. If a
   feature seems to need a hidden webview, that's a design bug to flag.
6. **Verification evidence.** CI is the verifier (Cargo absent locally
   by design, per `apps/desktop-tauri/README.md`): every milestone DoD
   above needs a CI run, test output, artifact, or archived screenshot
   linked from the parity audit — never a claim without output.
