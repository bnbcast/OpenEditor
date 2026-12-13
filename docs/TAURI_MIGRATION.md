# Tauri migration — Electron bridge inventory (`window.openreel`)

> Agent T1 inventory. Read-only survey of the current Electron bridge, with a
> proposed Tauri mapping per method. No code was changed to produce this doc;
> `.shims/` was not touched.
>
> Sources read in full:
>
> - `apps/desktop/src/preload/index.ts` (431 lines — the bridge surface, exposed
>   via `contextBridge.exposeInMainWorld("openreel", …)` at line 8)
> - `apps/desktop/src/shared/channels.ts` (164 `CHANNELS.*` entries, lines 2–179)
> - `apps/desktop/src/shared/ipc-contract.ts` (426 lines — zod arg schemas) plus
>   `shared/onboarding.ts`, `shared/mcp.ts`, `shared/apple-silicon.ts`,
>   `shared/watch-folders.ts`, `shared/project-manager.ts`, `shared/render-cache.ts`,
>   `shared/plughost-protocol.ts`
> - Handler registrations in `apps/desktop/src/main/**` (mostly `main/index.ts`
>   via the `handle()` helper in `main/ipc/index.ts:4-16`, plus per-feature
>   `register*Ipc()` functions)
> - Renderer contract mirror `apps/web/src/types/global.d.ts` (1024 lines) and
>   renderer call sites under `apps/web/src/**` (`window.openreel…` grep)
>
> Conventions used below:
>
> - **Transport** is one of: **invoke** (Tauri `invoke()` request/response
>   command in Rust core), **event** (Tauri `emit`/`listen`, incl.
>   bidirectional request/reply patterns built on events), **sidecar spawn**
>   (Rust core spawns an external binary — ffmpeg, the plugin host, the Aurora
>   host, Blender — transport is invoke/event *around* that spawn), or
>   **frontend-only** (no Rust at all; JS shim / constants).
> - **Impl** is the Electron main-process registration site (`file:line`),
>   with the deeper implementation function where it lives in another file.
> - Proposed command names are snake_case, prefixed by namespace where the
>   renderer method name alone would collide (`fs_read_file`, `win_close`, …).
> - Binary payloads (`ArrayBuffer`/`Uint8Array`/`Float32Array[]`) are **not**
>   free over Tauri `invoke` (JSON/serde). Everywhere this matters it is
>   flagged; the default plan is base64 on the wire with rehydration to
>   `Uint8Array`/`ArrayBuffer` inside the JS shim, or a raw `Response` body
>   for one-shot reads. See §4.

## 0. Counts

| Top-level key (`window.openreel.*`) | Kind | Callable methods |
|---|---|---:|
| `fs` | namespace | 17 |
| `export` | namespace | 12 |
| `probeHardware` | top-level function | 1 |
| `mcp` | namespace | 10 |
| `watchFolders` | namespace | 8 |
| `mediaBrowser` | namespace | 9 |
| `ingest` | namespace | 15 |
| `projectManager` | namespace | 4 |
| `win` | namespace | 4 |
| `media` | namespace | 9 |
| `plugins` | namespace | 4 |
| `plughost` | namespace | 14 (+1 internal port event, §1.12) |
| `aurora` | namespace | 7 |
| `cloud` | namespace | 1 |
| `crash` | namespace | 1 |
| `updater` | namespace | 3 |
| `lifecycle` | namespace | 2 |
| `exportSegments` | namespace | 8 |
| `linkedComp` | namespace | 3 |
| `renderCache` | namespace | 13 |
| `rigging` | namespace | 2 |
| `keychain` | namespace | 3 |
| `fonts` | namespace | 1 |
| `samples` | namespace | 2 |
| `language` | namespace | 1 |
| `ollama` | namespace | 1 |
| `microphone` | namespace | 3 |
| `onboarding` | namespace | 2 |
| `automation` | boolean value property | 0 |
| `openFiles` | namespace | 2 |
| `onMenuAction` | top-level function | 1 |
| `appleSiliconDownload` | string value property | 0 |
| `publicOrigin` | string value property | 0 |
| `platform` | string value property (`"desktop"`) | 0 |
| **Total** | **34 top-level keys: 28 object namespaces + 2 top-level functions + 4 value properties** | **163 callable methods** (167 exposed members incl. the 4 values) |

Transport split (primary): ~140 invoke, ~15 event-subscription/bidirectional,
2 preload-only `pathForFile` (frontend-only, no channel), 4 value properties
(frontend-only), and the genuinely hard cases are the two `MessagePort`
hand-offs (`export.start`, `plughost.liveOpen`) plus hidden-window machinery
(`exportSegments`, `linkedComp`), the MCP HTTP server, and sidecar spawns
(ffmpeg everywhere, plugin host, Aurora host, Blender).

Renderer usage (grep of `window.openreel` in `apps/web/src`, non-test):
`platform === "desktop"` gating appears in ~40 files (48 hits) — it is the
universal "are we desktop?" test (`main.tsx:22-23`, `DesktopApp.tsx`,
stores, services). Namespace call sites are heavily aliased
(`const bridge = window.openreel?.fs`, `window.openreel!.exportSegments!`),
so the shim must match the *shape* in `types/global.d.ts` exactly; then no
renderer call site changes.

---

## 1. Per-namespace tables

### 1.1 `fs` — 17 methods (preload:58-85)

| Method | Electron impl (file:line) | Args → Return (summary) | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `showSaveDialog(opts)` | reg `main/index.ts:359` → `main/ipc/fs.ts:108` | `{defaultPath, filters:[{name,extensions}]}` → `string \| null` | `fs_show_save_dialog` — invoke (dialog plugin) | trivial | Dialog plugin `blocking` save dialog; map filter exts. |
| `showOpenDialog(opts)` | reg `main/index.ts:360` → `main/ipc/fs.ts:118` | `{filters}` → `string \| null` | `fs_show_open_dialog` — invoke | trivial | As above. |
| `readFile(p)` | reg `main/index.ts:361` → `main/ipc/fs.ts:127` | `path:string` → `string` (UTF-8 text) | `fs_read_file` — invoke | trivial | Large project files; consider streamed/raw response later. |
| `readFileBytes(p)` | reg `main/index.ts:380` → `main/ipc/fs.ts:131` | `path` → `ArrayBuffer` | `fs_read_file_bytes` — invoke | trivial | Binary: base64 or raw `Response`. |
| `tempFilePath(ext, persist?)` | reg `main/index.ts:381` → `main/ipc/fs.ts:195` | `{ext, persist?}` → `string` (path in OS temp / app temp) | `fs_temp_file_path` — invoke | trivial | Rust `std::env::temp_dir` + app-data dir; keep `openreel-export-*` naming (MCP `placeOutput` depends on it, `shared/onboarding.ts:119`). |
| `releaseTemp(p)` | reg `main/index.ts:382` → `main/ipc/fs.ts:205` | `{path}` → `boolean` | `fs_release_temp` — invoke | trivial |  |
| `lockProject(p)` | reg `main/index.ts:402-408` (+ `ProjectLocks`, `ownerOf` :383-401) | `{path}` → `{status:"acquired"}` / `{status:"held", holder:{pid,host,user,since,heartbeatAt,sameApp,sameHost}}` / `{status:"unsupported",reason}` | `fs_lock_project` — invoke | medium | Owner is `event.sender.id` today → becomes Tauri window label; lock files + heartbeat + release-on-navigation map to window-close/destroy hooks in Rust. |
| `unlockProject(p)` | reg `main/index.ts:409-413` | `{path}` → `boolean` | `fs_unlock_project` — invoke | trivial | Also calls `noteOpenProjectFile(null)` (MCP allowed-roots side effect — keep in Rust). |
| `writeFile(p, data)` | reg `main/index.ts:362` → `main/ipc/fs.ts:136` | `{path, data:string}` → `void` | `fs_write_file` — invoke | trivial |  |
| `openWrite(p)` | reg `main/index.ts:363` → `fileWriters.open` (`ipc/fs.ts`) | `{path}` → `handleId:string` | `fs_open_write` — invoke | medium | Stateful handle map in Rust core keyed by handleId; scope handles to owning window. |
| `writeChunk(handleId, data, position)` | reg `main/index.ts:364-372` | `{handleId, data:ArrayBuffer\|Uint8Array, position}` → `void` | `fs_write_chunk` — invoke | medium | Binary per-chunk; base64 overhead on big exports — candidate for raw-body command. |
| `closeWrite(handleId)` | reg `main/index.ts:373-375` | `{handleId}` → `void` | `fs_close_write` — invoke | trivial |  |
| `abortWrite(handleId)` | reg `main/index.ts:376-378` | `{handleId}` → `void` | `fs_abort_write` — invoke | trivial |  |
| `revealInFolder(p)` | reg `main/index.ts:379` → `main/ipc/fs.ts:191` | `{path}` → `void` | `fs_reveal_in_folder` — invoke (opener plugin `revealItemInDir`) | trivial |  |
| `pickFiles(opts?)` | reg `main/ipc/onboarding.ts:131`, impl `:106` | `{title?, kinds?:[video,audio,image][], multiple?}` → `{canceled:boolean, paths:string[]}` | `fs_pick_files` — invoke (dialog plugin) | trivial | Electron impl lives in the onboarding registrar (quirk; registration line is what counts). |
| `pickProject()` | reg `main/ipc/onboarding.ts:132`, impl `:113` | `()` → `string \| null` | `fs_pick_project` — invoke | trivial | Filter to `.openreel`/`.oreel`. |
| `pathForFile(file)` | preload-only `preload/index.ts:78-84` (`webUtils.getPathForFile`) | `File` → `string` (`""` if not on disk), **synchronous** | — frontend-only shim returning `""` + real paths from Tauri drag-drop/dialog events | **hard** | No Tauri/WebView2 equivalent for an arbitrary `File` object. Workarounds: use Tauri `onDragDropEvent` paths as the source of truth in native-path flows, dialog-returned paths for pickers; keep an `""`-returning stub so callers degrade gracefully. ⚠ biggest fs gap. |

### 1.2 `export` — 12 methods (preload:143-184)

| Method | Electron impl (file:line) | Args → Return (summary) | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `start(args)` | reg `main/index.ts:489` (`ipcMain.handle`) → `main/ipc/export.ts:404`; port handed over at `export.ts:528` | `OpenReelExportStartArgs` (global.d.ts:12-78: codec/format/size/dialnorm/color/smartRender/captions…) → Promise `{jobId, rawYuv420?}` **plus** a `MessagePort` via one-shot IPC (`openreel:export-port`) → preload `window.postMessage({__openreelExportPort:true, jobId}, [port])` (preload:144-161) | `export_start` — invoke (spawns ffmpeg sidecar in Rust) + frames over `export_write_frame` invoke / Channel | **hard** | The port carries raw RGBA/YUV420 frames renderer→ffmpeg stdin **with credit flow-control** (`export.ts:500-525`). Tauri has no port transfer from core. Plan: Rust spawns ffmpeg, exposes per-job frame sink; shim synthesises a MessagePort-*facade* (`postMessage/start/onmessage`) backed by invoke/Channel so `services/native-ffmpeg-backend.ts:697-701` keeps working, or change that one consumer to a Channel. Throughput/latency is the risk to prototype first. |
| `writeAudioWav(jobId, wav)` | reg `main/index.ts:491-494` → `main/ipc/export.ts:542` | `{jobId, wav:ArrayBuffer}` → `void` (starts the encode) | `export_write_audio_wav` — invoke | medium | Binary; whole-WAV write to temp file in Rust. |
| `writeAudioChunk(jobId, chunk, position)` | reg `main/index.ts:495-503` → `export.ts:553` | `{jobId, chunk:ArrayBuffer, position}` → `void` | `export_write_audio_chunk` — invoke | medium |  |
| `finishAudio(jobId)` | reg `main/index.ts:504` → `export.ts:568` | `{jobId}` → `void` | `export_finish_audio` — invoke | trivial |  |
| `encodeDolbyAudio(args)` | reg `main/index.ts:505` → `main/ipc/dolby-audio.ts:10` | `{wav:ArrayBuffer, codec:ac3/eac3, channels:2/6, bitrateKbps, sampleRate, dialnorm}` → `ArrayBuffer` (raw AC-3/E-AC-3) | `export_encode_dolby_audio` — invoke (ffmpeg sidecar inside core) | medium | Schema: `ipc-contract.ts:61-68`. |
| `cancel(jobId)` | reg `main/index.ts:506` → `export.ts:928` | `{jobId}` → `void` | `export_cancel` — invoke | trivial | Kills sidecar child; also `cancelAllExports` on quit (`main/index.ts:696`). |
| `probeSource(path)` | reg `main/index.ts:518` → `main/sidecar/probe-source.ts:47` | `path` → `{codec, pixelFormat, color{…}} \| null` | `export_probe_source` — invoke (ffprobe sidecar in core) | medium |  |
| `probeGopTypes(path, startTime, frames)` | reg `main/index.ts:519-523` → `probe-source.ts:92` | `{path,startTime,frames}` → `{types:string, firstTime} \| null` | `export_probe_gop_types` — invoke | medium | Smart-render GOP scan. |
| `probeAudioSource(path)` | reg `main/index.ts:524` → `main/sidecar/smart-audio.ts:106` | `path` → `{codec,sampleRate,channels,firstPts,packets,…} \| null` | `export_probe_audio_source` — invoke | medium |  |
| `prepareAudioCopy(jobId, plan)` | reg `main/index.ts:525-556` → `export.ts:792` | `{jobId, plan:{codec:aac/pcm, sampleRate, channels, totalSamples, segments:[encode\|copy…]}}` → `{declined?:string}` | `export_prepare_audio_copy` — invoke | medium | Heavily validated zod schema; mirror with serde + limits. |
| `copyRun(jobId, run)` | reg `main/index.ts:557-570` → `export.ts:819` | `{jobId, sourcePath, sourceStart, outputStartFrame, frames, sourceSize?, …}` → `{frames}` | `export_copy_run` — invoke | medium | Smart-render stream-copy run. |
| `pathForFile(file)` | preload-only `preload/index.ts:177-183` | `File` → `string`, sync | — frontend-only stub `""` (see `fs.pathForFile`) | **hard** | Same WebView limitation. |

### 1.3 `probeHardware` — 1 method (preload:43)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `probeHardware()` | reg `main/index.ts:358` → `main/ipc/hardware.ts:158` (`collectHardwareInfo`) | `()` → `HardwareInfo` (`ipc-contract.ts:16-32`: cpu model/cores, memory, gpus[], encoders[], platform, arch) | `probe_hardware` — invoke | medium | No Tauri builtin: Rust sysinfo-style crate for cpu/mem, platform APIs for GPU names, and the encoders list comes from probing the ffmpeg sidecar (`sidecar/encoder-probe.ts`, warmed at `main/index.ts:305`). Cache it — renderer calls it from 4 sites, tolerates failure. |

### 1.4 `mcp` — 10 methods (preload:316-355)

The bridge methods below are the *control/path* surface. The MCP **server
itself** (HTTP on loopback + token + stdio shim in `src/mcp-shim/`, started at
`main/index.ts:616`) is not a `window.openreel` method but must be re-hosted in
Rust (Phase B, §2) — the stdio shim binary can stay as-is if the endpoint
descriptor file (`shared/mcp.ts:16-20`) and protocol are preserved.

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `onRequest(handler)` | preload:320-344; main send `main/mcp/renderer-bridge.ts:55,73`, ready `:75`, response `:77` | Registers `(req:{callId,kind:listTools/callTool,name?,args?,origin?:"watch-folders"}) => Promise<{ok,result?,error?}>`; returns unsubscribe. Preload sends `mcpReady` on install and replies on `mcpResponse` correlated by `callId` | `mcp_ready` — invoke on install + event `mcp:request` in, `mcp:respond` invoke back (shim wraps as same onRequest API) | medium | Bidirectional over events — the queue-until-listener-exists logic (`renderer-bridge.ts:73`) must be reimplemented in Rust (hold pending requests until the editor window signals ready). Renderer entry: `DesktopApp.tsx:233-236`, `services/agent/mcp-listener.ts:209`. |
| `getStatus()` | reg `main/index.ts:605` → `main/mcp/server.ts:147` | `()` → `{running,url,port,token,shimPath,endpointFile}` | `mcp_get_status` — invoke | medium | Depends on Rust-hosted MCP server state. |
| `rotateToken()` | reg `main/index.ts:606` → `main/mcp/server.ts:158` | `()` → status (above) | `mcp_rotate_token` — invoke | medium | Persisted token store moves to Rust. |
| `testConnection()` | reg `main/index.ts:607` → `main/mcp/server.ts:211` | `()` → `{ok, message?, toolCount?}` | `mcp_test_connection` — invoke | trivial | Loopback self-probe (`MCP_PROBE_HEADER`, `shared/mcp.ts:54`). |
| `getClientStatus()` | reg `main/index.ts:604` → `main/mcp/client-tracker.ts:61` | `()` → `{connected, clients:[{name,version?,connectedAt,lastSeenAt}], initializeCount, startError}` (`shared/onboarding.ts:65-78`) | `mcp_get_client_status` — invoke | trivial | Once the Rust server tracks `initialize` calls. |
| `getPolicy()` | reg `main/ipc/mcp-files.ts:30` → `main/mcp/policy` | `()` → `{allowedRoots:string[], defaultRoots:string[]}` | `mcp_get_policy` — invoke | trivial | Default roots = Movies/Music/Pictures/Documents/Downloads/Desktop (`shared/onboarding.ts:84-88`). |
| `setPolicy(policy)` | reg `main/ipc/mcp-files.ts:31` | `{allowedRoots}` → policy | `mcp_set_policy` — invoke | trivial | Schema `shared/onboarding.ts:80-83`. |
| `resolveFiles(args)` | reg `main/ipc/mcp-files.ts:23` → `main/mcp/path-guard.ts` (`resolveMcpPaths`) | `{paths[1..500], recursive?, mode:read/write}` → `{resolved:[{path,realPath,kind,sizeBytes,exists?}], rejected:[{path,code,message}]}` | `mcp_resolve_files` — invoke | medium | Symlink resolution + allowed-roots enforcement in Rust (`fs::canonicalize`). Error codes: `shared/onboarding.ts:91-99`. |
| `placeOutput(args)` | reg `main/ipc/mcp-files.ts:24-28` → `main/mcp/place-output.ts` | `{from (temp export), to?, overwrite?, move?}` → `{ok:true,path,sizeBytes,sha256}` / `{ok:false,code,message}` | `mcp_place_output` — invoke | medium | Streamed copy + SHA-256 in Rust. |
| `getAppInfo()` | reg `main/ipc/mcp-files.ts:29` → `main/mcp/app-info.ts:22` | `()` → `{appVersion, platform, windowCount, editorWindow, protocolVersion}` | `mcp_get_app_info` — invoke | trivial | Window count from Rust window manager. |

### 1.5 `watchFolders` — 8 methods (preload:302-315)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `list()` | reg `main/watch/ipc.ts:153` | `()` → snapshot `{folders:[{config,status}], items:[…]}` (`shared/watch-folders.ts:98-102`) | `watch_folders_list` — invoke | trivial |  |
| `add(kind)` | reg `main/watch/ipc.ts:156` | `{kind:"ingest"/"export"}` → `{added:boolean, id?}` | `watch_folders_add` — invoke (dialog in core) | trivial | Native folder dialog in Rust core; path never passes through page. |
| `update(id, patch)` | reg `main/watch/ipc.ts:162` | `{id, patch:Partial<config>}` → `void` | `watch_folders_update` — invoke | trivial | Patch schema `shared/watch-folders.ts:41-52`. |
| `pickOutput(id)` | reg `main/watch/ipc.ts:165` | `{id}` → `{changed:boolean}` | `watch_folders_pick_output` — invoke | trivial |  |
| `remove(id)` | reg `main/watch/ipc.ts:171` | `{id}` → `void` | `watch_folders_remove` — invoke | trivial |  |
| `retry(itemId)` | reg `main/watch/ipc.ts:172` | `{itemId}` → `void` | `watch_folders_retry` — invoke | trivial |  |
| `clearFinished()` | reg `main/watch/ipc.ts:173` | `()` → `void` | `watch_folders_clear_finished` — invoke | trivial |  |
| `onChange(cb)` | broadcast `main/watch/ipc.ts:82` (`watchFoldersEvent`) | `(snapshot) => void`, returns unsubscribe | event `watch-folders:changed` — event | trivial | Full-snapshot pushes; Rust watcher (notify crate) replaces Electron `fs.watch` plumbing in `main/watch/`. |

### 1.6 `mediaBrowser` — 9 methods (preload:121-131)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `places()` | reg `main/media-browser/ipc.ts:25` | `()` → `[{name,path,kind:"volume"/"place"}]` | `media_browser_places` — invoke | trivial | Volumes/places enumeration per-OS in Rust. |
| `list(args)` | reg `main/media-browser/ipc.ts:26` | `{path, rawFolders?}` → `{path,parent,card?,entries:[{id,kind:dir/file/clip,name,path,size,mtimeMs,mediaType?,clip?}],error?}` | `media_browser_list` — invoke | medium | Camera-card grouping (XAVC/XDCAM/CF/P2/AVCHD/GoPro, global.d.ts:421-447) is the bulk of the logic to port. |
| `thumbnail(args)` | reg `main/media-browser/ipc.ts:27` | `{path,time?,width?}` → `string\|null` (data URL) | `media_browser_thumbnail` — invoke | medium | ffmpeg sidecar frame-grab in core. |
| `filmstrip(args)` | reg `main/media-browser/ipc.ts:28` | `{clip:{name,kind,segments[]},count?,width?}` → `{duration, frames:(string\|null)[]}` | `media_browser_filmstrip` — invoke | medium |  |
| `preview(args)` | reg `main/media-browser/ipc.ts:30` | `{clip}` → `{data:ArrayBuffer, duration, truncated}` | `media_browser_preview` — invoke | medium | Binary read; base64/raw. |
| `prepareImport(args)` | reg `main/media-browser/ipc.ts:35` | `{clip}` → `{path,name,duration,joined}` | `media_browser_prepare_import` — invoke | medium | Joins spanned clips to a temp/project file in core. |
| `probeClip(args)` | reg `main/media-browser/ipc.ts:29` | `{clip}` → `{duration, segmentDurations[], width?,height?,frameRate?,videoCodec?}` | `media_browser_probe_clip` — invoke | medium | ffprobe sidecar. |
| `readXmp(path)` | reg `main/media-browser/ipc.ts:36` | `path` → `{fields:XmpFields, source:"embedded"/"sidecar", sidecarPath?} \| null` | `media_browser_read_xmp` — invoke | medium | XMP parse/embed logic port. |
| `writeSidecar(args)` | reg `main/media-browser/ipc.ts:37` | `{path, fields}` → `{path}` | `media_browser_write_sidecar` — invoke | medium | Schema `ipc-contract.ts:411-426`. |

### 1.7 `ingest` — 15 methods (preload:86-110)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `resolveFolders(args)` | reg `main/ingest/ipc.ts:120` | `OpenReelIngestProject{projectId,projectPath?,config?}` → `{projectDir,proxyDir,mediaDir,projectSaved}` | `ingest_resolve_folders` — invoke | trivial |  |
| `enqueueProxies(args)` | reg `main/ingest/ipc.ts:122` | project + `items[1..500]{mediaId,name,srcPath,profile,previewTwin}, force?` → `OpenReelProxyJob[]` | `ingest_enqueue_proxies` — invoke | medium | Queue state lives in Rust core (persisted ledger port). |
| `listProxyJobs(projectId)` | reg `main/ingest/ipc.ts:159` | `{projectId}` → `OpenReelProxyJob[]` | `ingest_list_proxy_jobs` — invoke | trivial |  |
| `cancelProxyJobs(ids)` | reg `main/ingest/ipc.ts:160` | `{ids[]}` → `void` | `ingest_cancel_proxy_jobs` — invoke | trivial |  |
| `retryFailedProxyJobs(projectId)` | reg `main/ingest/ipc.ts:161` | `{projectId}` → `OpenReelProxyJob[]` | `ingest_retry_failed_proxy_jobs` — invoke | trivial |  |
| `ackProxyJobs(ids)` | reg `main/ingest/ipc.ts:162` | `{ids[]}` → `void` | `ingest_ack_proxy_jobs` — invoke | trivial |  |
| `setProxyConcurrency(n)` | reg `main/ingest/ipc.ts:163` | `{concurrency:1\|2}` → `void` | `ingest_set_proxy_concurrency` — invoke | trivial |  |
| `onProxyEvent(cb)` | broadcast `main/ingest/ipc.ts:72` | `(event: {type:"update",job} / {type:"removed",id,projectKey}) => void` → unsubscribe | event `ingest:proxy-event` — event | trivial | Shim wraps `listen()` → unsubscribe. |
| `stat(paths)` | reg `main/ingest/ipc.ts:165` | `{paths[≤2000]}` → `Record<path,{exists,size}>` | `ingest_stat` — invoke | trivial |  |
| `readProxy(path)` | reg `main/ingest/ipc.ts:175` | `{path}` → `ArrayBuffer` | `ingest_read_proxy` — invoke | trivial | Binary. Also candidate for asset-protocol serving (§3). |
| `copyToProject(args)` | reg `main/ingest/ipc.ts:177` (progress send `:187`) | project + `{requestId, srcPath, algorithm?}` → `{destPath, sha256, checksum{algorithm,value}, size, alreadyInPlace}` | `ingest_copy_to_project` — invoke | medium | Checksum-verified copy in Rust (sha256/md5/xxhash64 — `ipc-contract.ts:335,384-388`). |
| `enqueueCopies(args)` | reg `main/ingest/ipc.ts:140` | project + `items[1..500]{mediaId,name,srcPath}, algorithm?, thenProxies?` → `OpenReelProxyJob[]` | `ingest_enqueue_copies` — invoke | medium | Background copy jobs + optional proxy follow-up. |
| `onCopyProgress(cb)` | send `main/ingest/ipc.ts:187` | `({requestId, progress}) => void` → unsubscribe | event `ingest:copy-progress` — event | trivial | Correlate by `requestId` in shim. |
| `pickFolder(args?)` | reg `main/ingest/ipc.ts:195` | `{title?,defaultPath?}` → `string\|null` | `ingest_pick_folder` — invoke | trivial |  |
| `scanFolder(args)` | reg `main/ingest/ipc.ts:202` | `{root, names[1..5000], mode:"media"/"proxy", proxyPattern?}` → `{candidates:[{path,name,size?,duration?,…}], visited, truncated}` | `ingest_scan_folder` — invoke | medium | Recursive scan + proxy-name matching port. |

Overall ingest difficulty is in the queue/runner machinery under these
handlers (`main/ingest/proxy-queue.ts`, `copy-ingest.ts`, …), not the IPC
surface itself.

### 1.8 `projectManager` — 4 methods (preload:111-120)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `estimate(args)` | reg `main/project-manager/ipc.ts:29` | `{projectJson:string, options, destParent?}` → `ProjectManagerEstimate` (sizes per item, warnings; `shared/project-manager.ts:35-44`) | `project_manager_estimate` — invoke | medium | Options schema `shared/project-manager.ts:3-14`; 512 MB `projectJson` cap — invoke-payload sizing matters. |
| `start(args)` | reg `main/project-manager/ipc.ts:55` | `{projectJson, options, destParent, projectName?}` → `{jobId}` | `project_manager_start` — invoke | medium | Job runner (collect/consolidate, transcode via ffmpeg sidecar) in Rust core; `cancelProjectManagerJobs` on quit (`main/index.ts:698`). |
| `cancel(jobId)` | reg `main/project-manager/ipc.ts:67` | `{jobId}` → `boolean` | `project_manager_cancel` — invoke | trivial |  |
| `onEvent(cb)` | broadcast `main/project-manager/ipc.ts:19` | `ProjectManagerEvent{jobId,phase,fraction,label,itemIndex,itemCount,…}` → unsubscribe | event `project-manager:event` — event | trivial |  |

### 1.9 `win` — 4 methods (preload:218-223)

One channel (`windowControl`) carries three of them.

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `minimize()` | reg `main/index.ts:572-575` → `main/window-controls.ts:13-15` | `()` → `void` | `win_minimize` — invoke (or frontend-only via Tauri window API) | trivial | Window is `BrowserWindow.fromWebContents(e.sender)` → current Tauri window. |
| `toggleMaximize()` | reg `main/index.ts:572-575` → `window-controls.ts:21-25` | `()` → `void` | `win_toggle_maximize` — invoke / frontend-only | trivial |  |
| `close()` | reg `main/index.ts:572-575` → `window-controls.ts:17-19` | `()` → `void` (goes through the unsaved-changes guard, §1.17) | `win_close` — invoke | trivial | Must preserve close-guard semantics in Rust (prevent-close + lifecycle query). |
| `isMaximized()` | reg `main/index.ts:576-578` → `window-controls.ts:28-30` | `()` → `boolean` | `win_is_maximized` — invoke / frontend-only | trivial | Renderer: `desktop/shell/WindowControls.tsx:10`. |

### 1.10 `media` — 9 methods (preload:224-234)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `generateProxy(args)` | reg `main/index.ts:421` → `main/ipc/media.ts:21` | `{srcPath, preset:"low"/"medium"/"high"}` → `{outPath}` | `media_generate_proxy` — invoke (ffmpeg sidecar in core) | medium | Legacy one-shot counterpart to `ingest` queue. |
| `transcode(args)` | reg `main/index.ts:422` → `main/ipc/media.ts:34` | `{srcPath, container?, videoBitrateKbps?, audioBitrateKbps?}` → `{outPath}` | `media_transcode` — invoke | medium |  |
| `extractAudioWav(args)` | reg `main/index.ts:423` → `main/ipc/media.ts:54` | `{srcPath, streamIndex?, channels?}` → `{outPath}` | `media_extract_audio_wav` — invoke | medium |  |
| `probeAudioStreams(args)` | reg `main/index.ts:424` → `main/ipc/media.ts:64` (delegates `sidecar/probe-streams.ts:49`) | `{srcPath}` → `{streams:[{index,codec,channels,sampleRate,language?}]}` | `media_probe_audio_streams` — invoke | medium |  |
| `developRawStill(args)` | reg `main/index.ts:425` → `main/ipc/media.ts:85` | `{srcPath}` → `{outPath,width,height}` | `media_develop_raw_still` — invoke | medium | RAW still developing (external helper inside core impl). Renderer gate: `services/raw-import.ts:48`. |
| `fetchUrl(args)` | reg `main/index.ts:426` → `main/ipc/fetch-url.ts:35` | `{url, maxBytes?}` → `{ok,status,statusText,contentType,body:ArrayBuffer,error?}` | `media_fetch_url` — invoke | trivial | Unauthenticated URL fetch in core (CORS bypass by construction; currently also used for motion assets, `motion/motion-asset-resolver.ts:74`, and agent imports `services/agent/live-host.ts:480`). Note `cloud.fetch` (§1.14) is the authenticated sibling. |
| `nativeProbe(args)` | reg `main/index.ts:427` → `main/decode/native-decode.ts` (`nativeDecodeService().probe`) | `{path}` → `OpenReelNativeSourceProbe\|null` (codec/size/codec details, global.d.ts:267-289) | `media_native_probe` — invoke (ffmpeg/ffprobe sidecar in core) | medium | Native-decode service is stateful (stream cache/stats); port the service, not just the handler. |
| `nativeFrame(args)` | reg `main/index.ts:428-430` → `native-decode.ts` (`getFrame`) | `{path,time,width?,quality?,bitDepth?:8/16}` → `{width,height,frameIndex,timestamp,duration,rgba:Uint8Array,bitDepth?}\|null` | `media_native_frame` — invoke | medium | Binary frame payload per call (base64 or raw). |
| `nativeStats()` | reg `main/index.ts:431` → `native-decode.ts` (`getStats`) | `()` → `{cacheHits,cacheMisses,streamsStarted,streamsLive,framesDecoded,…}` | `media_native_stats` — invoke | trivial |  |

### 1.11 `plugins` — 4 methods (preload:132-137)

Effect-plugin *packages* (JS effect folders), not the audio-plugin host (§1.12).

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `list()` | reg `main/index.ts:476` → `getPluginFolderStore()` (`main/ipc/plugins.ts`, imported :49) | `()` → `Array<Record<fileName,string>>` | `plugins_list` — invoke | trivial | User-data plugins folder; app-data dir via Tauri `appDataDir`. |
| `put(id, files)` | reg `main/index.ts:477-481` | `{id, files:Record<string,string>}` → `void` | `plugins_put` — invoke | trivial |  |
| `remove(id)` | reg `main/index.ts:482` | `{id}` → `void` | `plugins_remove` — invoke | trivial |  |
| `revealFolder()` | reg `main/index.ts:483-487` | `()` → `void` | `plugins_reveal_folder` — invoke | trivial | `shell.openPath` → opener plugin. Renderer: `services/plugin-service.ts:29,54`. |

### 1.12 `plughost` — 14 methods + 1 internal event (preload:258-285, 428-431)

Hosted audio plugins (AU/VST3) in an out-of-process helper
(`main/plughost/`, managed from `main/ipc/plughost.ts`).

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `scan(force?)` | reg `main/ipc/plughost.ts:92` (progress broadcast `:93`) | `{force?}` → `{plugins:[{id,format:"au"/"vst3",name,vendor,…,status}], helperAvailable, helperError?, searchedVst3[], auSearchPaths[]}` | `plughost_scan` — invoke (sidecar spawn) | **hard** | Helper is a macOS Audio Unit host today; Tauri `externalBin` sidecar must cover AU (mac) + VST3 (all platforms). Scan progress via event (below). |
| `unblock(id)` | reg `plughost.ts:96` | `{id}` → `unknown` | `plughost_unblock` — invoke | trivial |  |
| `render(args)` | reg `plughost.ts:97-110` (progress `:105`) | `{jobId,pluginId,state?,values,automation,channels:Float32Array[],sampleRate}` → `{ok,kind?,message?,result?{channels:Float32Array[],latencySamples}}` | `plughost_render` — invoke (sidecar) | **hard** | Offline render through the helper; progress event keyed by `jobId`. Float32 channels over invoke need a binary encoding decision (base64 of f32le). |
| `cancel(jobId)` | reg `plughost.ts:111` | `{jobId}` → `boolean` | `plughost_cancel` — invoke | trivial |  |
| `describe(pluginId, state?)` | reg `plughost.ts:112-118` | `{pluginId,state?}` → `{ok:true,latencySamples,tailSeconds,state,parameters:[…]}` / `{ok:false,message}` | `plughost_describe` — invoke (sidecar) | medium |  |
| `openUi(args)` | reg `plughost.ts:119-126` (event broadcast `:121`) | `{pluginId,title,state?,values?}` → `{ok:true,sessionId}` / `{ok:false,message}` | `plughost_open_ui` — invoke (sidecar) + event `plughost:ui-event` | **hard** | Custom plugin UI window from the helper process; in Tauri this is a child `WebviewWindow`/native view hosted beside the sidecar — the most platform-sensitive piece (AU/VST3 bridging). Windows: `services/native-plugin-host.ts:49-59`, `native-plugin-backend.ts:15`. |
| `closeUi(sessionId)` | reg `plughost.ts:127` | `{sessionId}` → `boolean` | `plughost_close_ui` — invoke | trivial |  |
| `liveOpen(args)` | reg `plughost.ts:129-149`; port delivery `:145` (`event.sender.postMessage(plughostLivePort,[port])`); preload re-posts as `window.postMessage({type:"openreel:plughost-live-port",sessionId},[port])` (preload:428-431) | `{sessionId, steps:[{pluginId,effectId,state?,values,automation}], sampleRate, blockFrames:128/256/512}` → `{ok:true,sessionId,pluginLatencyFrames,perPluginLatencyFrames[],prefillBlocks,blockFrames,roundTripMs{…}}` / `{ok:false,kind,message}` **plus** a realtime `MessagePort` (consumer `services/live-plugin-inserts.ts:63,108`) | `plughost_live_open` — invoke + Channel/event stream for audio blocks | **hard** | Realtime block streaming over a port cannot be ported 1:1; per-block invoke/event round-trips risk latency/jitter. Prototype options: Tauri `Channel` with binary payloads, or keep a local loopback WebSocket/socket between webview and helper. Decide before Phase C. |
| `liveSet(sessionId, effectId, values?, automation?)` | reg `plughost.ts:150` | `{sessionId,effectId,values?,automation?}` → `boolean` | `plughost_live_set` — invoke | trivial |  |
| `liveClose(sessionId)` | reg `plughost.ts:151-156` | `{sessionId}` → `boolean` | `plughost_live_close` — invoke | trivial | Sessions keyed by `sender.id:sessionId` (`:88`) → window label in Rust. |
| `liveStats(sessionId)` | reg `plughost.ts:157` | `{sessionId}` → `{blocksIn,blocksOut,dropped,staleDropped,roundTripMs,pids[],failed}\|null` | `plughost_live_stats` — invoke | trivial |  |
| `onProgress(cb)` | broadcast `plughost.ts:105` | `({jobId,fraction}) => void` → unsubscribe | event `plughost:progress` — event | trivial |  |
| `onScanProgress(cb)` | broadcast `plughost.ts:93` | `({done,total}) => void` → unsubscribe | event `plughost:scan-progress` — event | trivial |  |
| `onUiEvent(cb)` | broadcast `plughost.ts:121` | `(event:{type:"opened"/"paramChanged"/"state"/"closed"/"error",sessionId,…}) => void` → unsubscribe | event `plughost:ui-event` — event | trivial | (Transport trivial; producing the events is the hard part — see `openUi`.) |
| *(internal)* live port | preload:428-431; main `plughost.ts:145` | `window` message `openreel:plughost-live-port` + transferred port | synthesised by shim from `plughost_live_open` result + Channel-backed facade | **hard** | Not a `window.openreel` method; listed because the renderer (`live-plugin-inserts.ts:63`) depends on it. Shim must keep emitting this window message for Phase-C parity, or that one consumer changes. |

### 1.13 `aurora` — 7 methods (preload:185-205)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `renderPreview(args)` | reg `main/index.ts:432-436` → `main/ipc/aurora.ts:50` | `AuroraRenderPreviewArgs{scene,assets,width,height,background?,timeSeconds?,quality?}` → `{backend:"native"/"cpu",pngBase64,dataUri,width,height,coveredPixels,shadowedPixels,renderMs}` (`ipc-contract.ts:180-190`) | `aurora_render_preview` — invoke (Aurora host sidecar in core) | medium | Host process management moves to Rust; CPU fallback stays. |
| `startPreviewSession(args)` | reg `main/index.ts:437-446` → `main/ipc/aurora.ts:56` | args + `sessionId?` → `{sessionId}` | `aurora_start_preview_session` — invoke | medium | Session state in core keyed by (window, sessionId). |
| `cancelPreviewSession(sessionId)` | reg `main/index.ts:447-450` → `aurora.ts:77` | `{sessionId}` → `void` | `aurora_cancel_preview_session` — invoke | trivial |  |
| `onPreviewEvent(cb)` | send `main/ipc/aurora.ts:67` | `(AuroraPreviewSessionEvent: update{stage,progress,done,result} / error) => void` → unsubscribe (`ipc-contract.ts:196-216`) | event `aurora:preview-event` — event | trivial | Filter by `sessionId` in shim or core. |
| `startSequenceSession(args)` | reg `main/index.ts:451-460` → `main/ipc/aurora.ts:87` | args + `frameRate,durationSeconds` → `{sessionId}` | `aurora_start_sequence_session` — invoke | medium |  |
| `cancelSequenceSession(sessionId)` | reg `main/index.ts:461-464` → `aurora.ts:108` | `{sessionId}` → `void` | `aurora_cancel_sequence_session` — invoke | trivial |  |
| `onSequenceEvent(cb)` | send `main/ipc/aurora.ts:98` | `(AuroraSequenceSessionEvent: frame{frameIndex,totalFrames,progress,done,result{rgba:Uint8Array,…}} / error) => void` → unsubscribe (`ipc-contract.ts:270-290`) | event `aurora:sequence-event` — event | medium | Per-frame `rgba` over events = binary payloads at frame rate; base64 or Channel. Renderer: `motion/export-motion-frame.ts:301`. |

### 1.14 `cloud` — 1 method (preload:206-217)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `fetch(service, path, options?)` | reg `main/index.ts:488` → `main/ipc/cloud.ts:129` | `(service:"elevenlabs"/"openai"/"anthropic"/"openai-compatible"/"anthropic-compatible", path, {method?,headers?,body?:string,baseUrl?})` → `{status,statusText,headers:Record,body:ArrayBuffer}` | `cloud_fetch` — invoke | medium | The point of the hop is main-side API-key injection (renderer-supplied key is ignored); in Rust, read keys from the OS keychain (§1.21) and proxy. Schema `ipc-contract.ts:130-143`. Renderer: `services/api-proxy.ts:94-95`. |

### 1.15 `crash` — 1 method (preload:252-257)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `report(payload)` | reg `main/index.ts:579-595` (`ipcMain.on`, fire-and-forget) → `main/crash-reporter.ts` `reportError` | `{message, stack?, type?, context?}` → `void` (not a promise) | `crash_report` — invoke (fire-and-forget from shim) | trivial | Main attaches app version/platform and forwards to the cloud collector; replicate in Rust (or keep a tiny HTTP POST from core). Renderer install: `desktop/crash-reporting.ts`, wired in `DesktopApp.tsx:205,281-288`. |

### 1.16 `updater` — 3 methods (preload:240-251)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `onStatus(cb)` | broadcast `main/updater.ts:15-22`, replay-to-new-window `:113-119` | `(status:{state:"checking"/"available"/"none"/"downloading"/"downloaded"/"error",…}) => void` → unsubscribe | event `updater:status` — event | trivial | Status union: `updater.ts:5-11` / global.d.ts:349-355. Keep last-status replay for late mounters. |
| `download()` | reg `main/updater.ts:79-88` | `()` → `void` | `updater_download` — invoke (Tauri updater plugin) | medium | ⚠ Currently **disabled**: `updatesEnabled = false` (`updater.ts:47-48`) with a comment to re-enable only against a self-owned feed. Tauri updater needs its own endpoint/signature config — do not wire it to the upstream feed. |
| `install()` | reg `main/updater.ts:89-91` (`app.quit()` — relies on `autoInstallOnAppQuit`) | `()` → `void` | `updater_install` — invoke | medium | Tauri updater install ≠ quit-to-install semantics; must still pass through the unsaved-changes guard (§1.17). Renderer: `desktop/UpdateBanner.tsx:18,49,85`. |

### 1.17 `lifecycle` — 2 methods (preload:386-420)

Bidirectional request/response between core and renderer. This is the
*inverse* of everything else: core asks, renderer answers.

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `onQueryUnsaved(handler)` | preload:389-403 (replies `lifecycleUnsavedReply`); main query `main/lifecycle.ts:62-70` (1500 ms timeout, fail-safe dirty) | Registers `() => boolean`; core prompts Save/Don't Save/Cancel if `true` | event `lifecycle:unsaved-query` in + `lifecycle_reply_unsaved` invoke back (shim) | medium | Tauri `on_window_event(CloseRequested)` + `prevent_close()` replaces the Electron `close` guard (`lifecycle.ts:141-149`). Timeout/fail-safe semantics must be preserved exactly. Consumer: `DesktopApp.tsx:242-256`. |
| `onFlush(handler)` | preload:407-419 (replies `lifecycleFlushed` true/false); main `lifecycle.ts:111-120` (8000 ms) | Registers `() => Promise<void>`; close proceeds only on `true` | event `lifecycle:flush` in + `lifecycle_reply_flushed` invoke back (shim) | medium | Same correlation-by-window pattern as MCP (§1.4). |

### 1.18 `exportSegments` — 8 methods (preload:362-376)

Parallel segment export: the editor starts a session; **hidden worker
windows** (`main/ipc/segment-export.ts`) render segments. Renderer entry
points gate on `segmentWorkerFromHash` (`main.tsx:103-108`,
`services/export-queue/segment-worker.ts:49`).

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `start(args)` | reg `main/index.ts:507` → `startSegmentExport` (`main/ipc/segment-export.ts`) | `unknown` (session/encoder plan) → `{sessionId, encoder}` | `export_segments_start` — invoke; core creates hidden `WebviewWindow`s | **hard** | Hidden-window creation + routing is the work; hash-routed worker pages (`#/segment-worker/…`) must work in Tauri webviews (single-page app served for every window). |
| `cancel(sessionId)` | reg `main/index.ts:508` | `{sessionId}` → `void` | `export_segments_cancel` — invoke | trivial | Close worker windows + kill encoder sidecars. |
| `init(sessionId)` | reg `main/index.ts:509` → `segmentWorkerInit` | `{sessionId}` → session/segment plan (`unknown`) | `export_segments_init` — invoke | medium | Called by worker windows; window-label → session binding in core. |
| `next(sessionId)` | reg `main/index.ts:510` → `segmentWorkerNext` | `{sessionId}` → next segment assignment (`unknown`) | `export_segments_next` — invoke | medium | Work-stealing pull model. |
| `writeAudioChunk(sessionId, chunk, position)` | reg `main/index.ts:511-515` → `segmentAudioChunk` | `{sessionId, chunk:ArrayBuffer, position}` → `void` | `export_segments_write_audio_chunk` — invoke | medium | Binary chunks. |
| `finishAudio(sessionId)` | reg `main/index.ts:516` → `segmentAudioFinish` | `{sessionId}` → `void` | `export_segments_finish_audio` — invoke | trivial |  |
| `fail(sessionId, message)` | reg `main/index.ts:517` → `segmentWorkerFail` | `{sessionId, message}` → `void` | `export_segments_fail` — invoke | trivial |  |
| `onEvent(cb)` | broadcast `main/ipc/segment-export.ts:61` | `(event:unknown) => void` → unsubscribe | event `export-segments:event` — event | trivial | Editor window only. |

### 1.19 `linkedComp` — 3 methods (preload:377-385)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `open(compositionId)` | reg `main/linked-comp-windows.ts:94-98`, impl `:50-90` | `{compositionId}` → `{ok:boolean, message?}` | `linked_comp_open` — invoke (creates/focuses a `WebviewWindow`) | medium | Window-per-composition, focus-or-replace semantics, editor-host binding (`linked-comp-hub.ts`). |
| `post(message)` | reg `main/linked-comp-windows.ts:99-101` (`ipcRenderer.send`, fire-and-forget) → hub relay `main/linked-comp-hub.ts:83,90` | `message: LinkedCompMessage` (`ipc-contract.ts:299-318`: hello/closed/gone/edit/state; 16 MB cap `:321`) → `void` | `linked_comp_post` — invoke (fire-and-forget) or event emit from shim | medium | Core validates envelope + size, relays editor↔composition window. Renderer: `services/linked-comp-bridge.ts:79`; route detection `main.tsx:110-115`. |
| `onMessage(cb)` | relay send `linked-comp-hub.ts:83,90`; close notice `linked-comp-windows.ts:80` | `(message:unknown) => void` → unsubscribe | event `linked-comp:message` — event | trivial | Shim filters by window role. |

### 1.20 `renderCache` — 13 methods (preload:286-301)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `getSettings()` | reg `main/render-cache/ipc.ts:104` | `()` → `{scratchDir,isDefault,capBytes,freeBytes}` (`shared/render-cache.ts:28-37`) | `render_cache_get_settings` — invoke | trivial |  |
| `pickScratch()` | reg `main/render-cache/ipc.ts:105` | `()` → `{changed,error,settings}` | `render_cache_pick_scratch` — invoke | trivial | Native folder dialog in core. |
| `resetScratch()` | reg `main/render-cache/ipc.ts:125` | `()` → settings | `render_cache_reset_scratch` — invoke | trivial |  |
| `setCap(capBytes)` | reg `main/render-cache/ipc.ts:131` | `{capBytes}` (512 MB…2 TB, `shared/render-cache.ts:11-13`) → settings | `render_cache_set_cap` — invoke | trivial |  |
| `open(project)` | reg `main/render-cache/ipc.ts:137` | `{project:key}` → `boolean` | `render_cache_open` — invoke | trivial | Key regexes `shared/render-cache.ts:15-16` — keep server-side validation. |
| `put(project, key, data)` | reg `main/render-cache/ipc.ts:146` | `{project,key,data:Uint8Array}` → `boolean` | `render_cache_put` — invoke | medium | Binary frame blobs; LRU/cap eviction in core. |
| `get(project, key)` | reg `main/render-cache/ipc.ts:151` | `{project,key}` → `Uint8Array \| undefined` | `render_cache_get` — invoke | medium | Binary return. |
| `delete(project, keys)` | reg `main/render-cache/ipc.ts:152` | `{project,keys[]}` → `boolean` | `render_cache_delete` — invoke | trivial |  |
| `list(project)` | reg `main/render-cache/ipc.ts:156` | `{project}` → `[{key,bytes}]` | `render_cache_list` — invoke | trivial |  |
| `clearProject(project)` | reg `main/render-cache/ipc.ts:157` | `{project}` → `boolean` | `render_cache_clear_project` — invoke | trivial |  |
| `clearAll()` | reg `main/render-cache/ipc.ts:161` | `()` → `boolean` | `render_cache_clear_all` — invoke | trivial |  |
| `usage()` | reg `main/render-cache/ipc.ts:178` | `()` → `{bytes, projects:[{key,bytes,files,touchedAt}]}` | `render_cache_usage` — invoke | trivial |  |
| `stat(paths)` | reg `main/render-cache/ipc.ts:166` | `{paths[≤5000]}` → `({size,mtimeMs}\|null)[]` | `render_cache_stat` — invoke | trivial | Renderer: `services/render-cache-backends.ts:37`. |

### 1.21 `rigging` — 2 methods (preload:235-239)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `probeBackend()` | reg `main/index.ts:465-467` → `main/sidecar/rigging-backend.ts` (`probeRiggingBackend`, imported :104) | `()` → `{available, provider:"blender", mode?:"configured"/"bundled"/"system", path?, version?, error?}` (`ipc-contract.ts:88-96`) | `rigging_probe_backend` — invoke (locates Blender in core) | medium | Mode resolution (configured/bundled/system paths) port; bundled-Blender packaging decision is a release-engineering question. |
| `rigHumanoidModel(args)` | reg `main/index.ts:468-470` → `rigging-backend.ts` (`rigHumanoidModel`) | `{modelUrl, outputPath?, name?, heightMeters?, overwriteExisting?}` → `{ok, provider:"blender", inputUrl, outputUrl?, outputPath?, armatureName?, createdArmature, skinnedMeshCount, meshCount, boneCount, warnings[], error?}` (`ipc-contract.ts:113-128`) | `rigging_rig_humanoid_model` — invoke (Blender sidecar spawn in core) | **hard** | Runs Blender headless with a rigging script; reuse the script, spawn from Rust, stream stdout/stderr for errors. Renderer: `services/agent/live-host.ts:707,727`. |

### 1.22 `keychain` — 3 methods (preload:138-142)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `get(id)` | reg `main/index.ts:471` → `main/ipc/keychain.ts` (`getKeyStore().get`) | `{id}` → `string\|null` | `keychain_get` — invoke | medium | OS keychain crate (keyring) in Rust; Electron `safeStorage` entries will **not** carry over — existing users' stored API keys need a one-time migration or re-entry. |
| `set(id, value)` | reg `main/index.ts:472-474` | `{id,value}` → `void` | `keychain_set` — invoke | medium | Also feeds `cloud.fetch` key injection (§1.14). Renderer: `services/secure-storage.ts:44`. |
| `delete(id)` | reg `main/index.ts:475` | `{id}` → `void` | `keychain_delete` — invoke | trivial |  |

### 1.23 `fonts` — 1 method (preload:40-42)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `brotliDecompress(data)` | reg `main/ipc/fonts.ts:29-33`, impl `:19-26` | `{data:Uint8Array ≤64 MB}` → `Uint8Array \| null` | `fonts_brotli_decompress` — invoke | trivial | Exists because Chromium lacks `DecompressionStream("brotli")` for WOFF2 licence checks. Rust brotli crate; 64 MB cap preserved. Renderer: `services/font-embedding.ts:140`. (WebView2/Chromium in Tauri has the same gap — keep the method.) |

### 1.24 `samples` — 2 methods (preload:36-39)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `list()` | reg `main/ipc/samples.ts:95` | `()` → `SampleClipInfo[]` (`shared/onboarding.ts:34-44`) | `samples_list` — invoke | trivial | Bundled sample clips; in Tauri ship as resources and enumerate from core (or frontend-only manifest + asset protocol — core is simpler parity). |
| `get(id)` | reg `main/ipc/samples.ts:96-100` | `{id}` → `SampleClipData{id,name,mimeType,bytes:ArrayBuffer}\|null` | `samples_get` — invoke | trivial | Binary return. Renderer: `services/onboarding/practice-project.ts:26`, onboarding learn flows. |

### 1.25 `language` — 1 method (preload:24-27)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `set(payload)` | reg `main/index.ts:644-656` → `main/language-state.ts` | `{preference:"system"/locale, locale}` → `{ok:true}` | `language_set` — invoke | medium | Side effects today: load dictionary, `setCurrentLocale`, **rebuild the native app menu** (`installApplicationMenu`, `main/index.ts:642,649`), persist `language.json` in userData. Tauri menu rebuild is supported but must be re-wired; initial-locale read at startup (`main/index.ts:341-343`) also moves to Rust setup. Renderer: `i18n/init.ts:5` (called during `initWebI18n()` — see §3 ordering). |

### 1.26 `ollama` — 1 method (preload:28-30)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `probe()` | reg `main/ipc/ollama.ts:9` → `main/ipc/ollama-probe.ts:34` (`probeOllama`) | `()` → `{reachable, models:[{name,sizeBytes?}], error?}` (`shared/onboarding.ts:23-32`) | `ollama_probe` — invoke | trivial | Plain HTTP probe of localhost Ollama from Rust (reqwest). Renderer: `services/ollama-detect.ts:17`. |

### 1.27 `microphone` — 3 methods (preload:31-35)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `status()` | reg `main/ipc/microphone.ts:172`, impl `:76` | `()` → `"not-determined"/"granted"/"denied"/"restricted"` | `microphone_status` — invoke | medium | Per-OS permission APIs in Rust (macOS AVFoundation via objc, Windows privacy consent store, Linux portal-ish). Electron also installs session permission handlers (`installMediaPermissionHandlers`, `main/index.ts:599`) — Tauri equivalent is webview permission config; verify `getUserMedia` behaviour per platform. |
| `request()` | reg `main/ipc/microphone.ts:173`, impl `:108` | `()` → same status union | `microphone_request` — invoke | medium |  |
| `openSettings()` | reg `main/ipc/microphone.ts:174` | `()` → `boolean` | `microphone_open_settings` — invoke | trivial | Opens the OS privacy-settings pane (per-OS URL/command in Rust). Renderer: `services/voiceover/voiceover-recorder.ts:202`. |

### 1.28 `onboarding` — 2 methods (preload:20-23)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `get()` | reg `main/ipc/onboarding.ts:129` | `(undefined)` → `OnboardingMirror\|null` (`shared/onboarding.ts:13-21`, persisted as `userData/onboarding.json`) | `onboarding_get` — invoke | trivial | Keep the on-disk mirror file format so a cleared webview profile doesn't re-onboard. |
| `set(mirror)` | reg `main/ipc/onboarding.ts:130` | `mirror:OnboardingMirror` (zod `:13-20`) → `void` | `onboarding_set` — invoke | trivial | Renderer: `components/onboarding/shell/onboarding-sync.ts:24`, `stores/onboarding-store.ts:147,289`. |

### 1.29 `automation` — value property (preload:12-19)

| Member | Electron impl (file:line) | Shape | Proposed Tauri equivalent | Difficulty | Notes |
|---|---|---|---|---|---|
| `automation` | preload:13-19 — **synchronous** `ipcRenderer.sendSync(CHANNELS.onboardingAutomation)`; main replies at `main/ipc/onboarding.ts:126` | `boolean` (anything but literal `true` → `false`) | frontend-only: injected by Rust at webview creation (init script setting `window.openreel.automation` before page JS, or a launch-arg/env read in the shim) | medium | ⚠ Tauri `invoke` is async-only — there is no sync IPC. The value must be known **before first render** (`stores/onboarding-store.ts:147` reads it synchronously). Cheapest correct route: Rust parses its own argv/env at startup and the page-init script stamps the flag. Renderer must not `await` it. |

### 1.30 `openFiles` — 2 methods (preload:44-52)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `take()` | reg `main/index.ts:603` (`openFilesTake`) → `OpenFileRouter.takePending` (`main/open-files.ts`, constructed `main/index.ts:212-229`) | `()` → `Array<{kind:"project"/"captions", path}>` (files that arrived before the page loaded) | `open_files_take` — invoke | medium | Rust parses argv at launch (and, via single-instance plugin, argv of subsequent launches — replaces `second-instance` handler `main/index.ts:663-668`); macOS `open-file` events have no direct Tauri equivalent — use the single-instance/deep-link plugins + argv scan. |
| `onOpen(cb)` | send `main/index.ts:216` (`openFilesEvent`) | `(items) => void` → unsubscribe | event `open-files:opened` — event | trivial | Renderer: `DesktopApp.tsx:170-182` (subscribes, then `take()`s the backlog). |

### 1.31 `onMenuAction` — 1 method (preload:53-57)

| Method | Electron impl (file:line) | Args → Return | Proposed Tauri command + transport | Difficulty | Notes |
|---|---|---|---|---|---|
| `onMenuAction(cb)` | preload:53-57 on literal channel `"openreel:menu:action"` (not in `CHANNELS`); main send `main/app-menu.ts:122`, dispatcher `main/index.ts:623-640`, menu installed `:642` | `(id:string) => void` → unsubscribe. IDs incl. `undo/redo/selectAll/newProject/showWelcomeSetup/openLessons/connectAgent/open/export/settings/collaborate/projectManager/managePlugins/openLicenses` | event `menu:action` — event (+ Tauri menu with the same ids) | medium | Tauri menu event routing + the focused-window/window-level logic (`main/index.ts:327,631-639`) must be recreated. Renderer handler is one big switch in `DesktopApp.tsx:91-166`. Note `openLicenses` is handled main-side today (`main/index.ts:624-630` opens the LICENSES folder) — keep that in Rust. |

### 1.32 `appleSiliconDownload` — value property (preload:10)

| Member | Electron impl (file:line) | Shape | Proposed Tauri equivalent | Difficulty | Notes |
|---|---|---|---|---|---|
| `appleSiliconDownload` | preload:10 ← `appleSiliconDownload(process.argv)` (`shared/apple-silicon.ts:9-13`); arg injected at `main/index.ts:279` via `macDownloadArgs` (`shared/apple-silicon.ts:5-7`) when running translated under Rosetta | `string \| undefined` (arm64 DMG URL when the Intel build runs under Rosetta) | frontend-only: compute in Rust from `std::env::args` (same `--openreel-rosetta-version=` arg) + `sysctl`/arch-translation check, inject via init script; or shim-invoke once at bridge install (renderer reads it lazily — `WelcomeScreen.tsx:360` — so async-at-install is acceptable) | trivial | Renderer only *offers* the download; URL construction is pure. If Tauri ships a native arm64 build this becomes permanently `undefined` — keep the property for shape parity. |

### 1.33 `publicOrigin` — value property (preload:11)

| Member | Electron impl (file:line) | Shape | Proposed Tauri equivalent | Difficulty | Notes |
|---|---|---|---|---|---|
| `publicOrigin` | preload:11 (hard-coded constant) | `"https://openreel-3pq.pages.dev"` | frontend-only constant in the shim | trivial | Keep identical string; template/collab links depend on it (`config/api-endpoints.ts:13` comment). |

### 1.34 `platform` — value property (preload:9)

| Member | Electron impl (file:line) | Shape | Proposed Tauri equivalent | Difficulty | Notes |
|---|---|---|---|---|---|
| `platform` | preload:9 | `"desktop"` (literal) | frontend-only: shim sets `"desktop"` verbatim | trivial | ⚠ Keep the literal string. ~40 renderer files test `window.openreel?.platform === "desktop"` (e.g. `main.tsx:22-23`, `hooks/usePhoneEditor.ts:26` even tests `!== "desktop"`). Renaming it would be a 40-file churn for zero gain; add a separate `tauri: true` marker for Tauri-specific branches instead (§3). |

### 1.35 Channels with no `window.openreel` method (completeness)

These exist in `CHANNELS`/preload plumbing and must not be lost in the port,
even though they are not callable bridge methods:

| Channel / mechanism | Where | Tauri disposition |
|---|---|---|
| `openreel:export-port` (one-shot `MessagePort` transfer) | main `main/ipc/export.ts:528`; preload `preload/index.ts:144-161` | Replaced by the `export_start` design in §1.2 (Channel-backed facade or consumer rewrite). **Hard.** |
| `plughostLivePort` (`openreel:plughost:livePort`) | main `main/ipc/plughost.ts:145`; preload re-post :428-431 | Same treatment (§1.12). **Hard.** |
| `openreel:menu:action` (literal, not in `CHANNELS`) | preload:55; main `main/app-menu.ts:122` | Tauri menu event (§1.31). |
| `mcpReady` / `mcpResponse` / `mcpRequest` | `CHANNELS:111-114`; `main/mcp/renderer-bridge.ts:55,73,75,77` | Event + invoke pair (§1.4). |
| `lifecycleUnsavedQuery/Reply`, `lifecycleFlush/Flushed` | `CHANNELS:103-106`; `main/lifecycle.ts:24-50` | Event/invoke pairs (§1.17). |
| Audio-warm frame (`installAudioWarmFrame`, preload:424; `AUDIO_WARM_ARGUMENT` in `additionalArguments`) | `preload/audio-warm-frame.ts`; scheme in `main/protocol.ts` (referenced `main/index.ts:350`) | Electron-specific throwaway-frame warm-up. Tauri has no equivalent need/hook — **drop deliberately**, note startup-cost regression to measure. |

---

## 2. Phased parity plan

Ordering principle: Phase A proves the shell (windows, dialogs, files,
export) end-to-end; Phase B ports the *services that move files around*;
Phase C takes the process/window-heavy features. Namespaces not named in a
phase are assigned explicitly so nothing is left floating.

### Phase A — core shell (fs, win, probeHardware, export spawn, lifecycle, openFiles, language)

Goal: app launches in Tauri, welcome screen works, a project can be
created/opened/saved, and a **real ffmpeg export completes**.

| Work item | Namespaces/methods | Exit criterion |
|---|---|---|
| Tauri scaffold: single-instance lock, window creation with the current bounds/titlebar behaviour (`main/index.ts:251-323`, `window-bounds.ts`), `app://`-equivalent asset serving for the built web bundle | `win.*` | Welcome screen renders; `win_minimize/toggle_maximize/close/is_maximized` work. |
| JS bridge shim installed pre-render (§3) with `platform:"desktop"`, `publicOrigin`, `automation` injection | value props, `onboarding.get/set` stubs or real (trivial port — do it here) | `window.openreel?.platform === "desktop"` true from the first line of `main.tsx`; onboarding gate behaves. |
| File layer: dialogs, read/write, chunked writes, temp files, reveal, project lock, `pickFiles/pickProject` | `fs.*` except `pathForFile` (stub `""`, track as known gap) | Project open/save round-trips (`services/project-manager.ts` flows); lock excludes a second window. |
| Native menu + language: menu with same ids, `language_set` rebuilds it, persists preference; initial locale from Rust setup | `language.set`, `onMenuAction`, menu plumbing | Menu actions drive the editor (undo/open/export…); language switch persists across restarts. |
| OS-opened files: argv scan at launch + single-instance forwarding, backlog `take()` + live event | `openFiles.take/onOpen` | Double-click/Open-With a `.openreel` file opens it; second launch with a file delivers to the running instance. |
| Unsaved-changes guard: prevent-close + query/flush event pairs with the same timeouts/fail-safes | `lifecycle.onQueryUnsaved/onFlush` | Close with unsaved changes prompts; Cancel aborts quit; flush failure keeps window open. |
| Hardware probe: cpu/mem/gpu via Rust crates + encoders via ffmpeg sidecar probe (cached) | `probeHardware` | Export dialog shows encoders; callers' `.catch(() => null)` paths unused in practice. |
| **Export spawn**: Rust owns ffmpeg sidecar lifecycle; `export_start` returns `{jobId, rawYuv420?}`; frames via invoke/Channel (prototype the MessagePort facade here); audio wav/chunk/finish; cancel; Dolby encode; source/GOP/audio probes; smart-render copyRun/prepareAudioCopy | `export.*` (all 12) | A 1080p export with audio renders through `NativeFFmpegBackend` unchanged (or with only its port-listener adapted); cancel kills ffmpeg; quit mid-export leaves no orphans (cf. `main/index.ts:685-703`). |
| Quick ports (trivial, do alongside): `fonts.brotliDecompress`, `samples.list/get`, `ollama.probe`, `crash.report`, `onboarding.get/set` | §1.23, §1.24, §1.26, §1.15, §1.28 | Onboarding samples + font embedding licence check work; renderer crashes reach the collector. |

Phase A explicit non-goals: `pathForFile` parity (stub + drag-drop paths),
updater, MCP server, plugin host, segment/linked-comp windows.

### Phase B — media services (mediaBrowser, ingest, watch, mcp, projectManager)

Goal: everything that discovers, copies, proxies, watches, or is driven
remotely works at parity.

| Work item | Namespaces/methods | Exit criterion |
|---|---|---|
| Media browser: places/list (card grouping), thumbnails/filmstrips/preview/prepareImport via ffprobe/ffmpeg in core, XMP read/write | `mediaBrowser.*` (9) | Browser lists a camera card as clips, previews play, import joins spanned segments. |
| Ingest: folder resolution, proxy queue + copy jobs (persisted ledger, concurrency, resume-on-launch), stat/readProxy, scanFolder, pickFolder | `ingest.*` (15) | Proxies build in background with progress events; a killed app resumes queued jobs (`main/index.ts:608-613` behaviour); copies verify checksums. |
| Watch folders: config CRUD + dialog-driven add, notify-crate watcher, ingest/export pipelines incl. editor-driven tool calls | `watchFolders.*` (8) | Dropping a file in an ingest folder imports it; export folder renders to output; `onChange` snapshots flow. Note watch-ingest calls editor MCP tools with `origin:"watch-folders"` (§1.4) — needs the MCP bridge below. |
| Project Manager: estimate/start/cancel/events, collect/consolidate runner in core | `projectManager.*` (4) | Collect produces a self-contained folder; consolidate transcodes per preset. |
| MCP: Rust-hosted loopback HTTP server + token/endpoint file (keep `~/.openreel/mcp-endpoint.json`, `shared/mcp.ts:16-20`) so the existing stdio shim works unchanged; client tracking; policy + path tools; renderer bridge with ready-queue | `mcp.*` (10) | External MCP client lists tools and calls one against the live editor; token rotation invalidates old clients; policy rejects out-of-root paths; `getAppInfo` reports window counts. |
| Adjacent ports: one-shot `media.*` ffmpeg helpers (proxy/transcode/extract/probe/raw/fetchUrl/native decode trio), `cloud.fetch` (keychain-backed), `microphone.*`, `keychain.*` | §1.10, §1.14, §1.27, §1.22 | Native decode thumbnails + proxy preference flows work; AI-service calls succeed with stored keys; voiceover permission flow works. Keychain migration note (§1.22) communicated. |

### Phase C — heavy processes & windows (plughost spawn, segment windows, aurora, linkedComp, renderCache, plugins, rigging)

Goal: the features that need extra processes or extra windows reach parity;
accept that some renderer-side adaptation (port consumers) may land here.

| Work item | Namespaces/methods | Exit criterion |
|---|---|---|
| Plugin host sidecar: package the AU/VST3 helper as Tauri `externalBin`; scan (progress), describe, unblock, offline render; custom-UI hosting; live inserts with a Channel/socket block stream replacing the MessagePort | `plughost.*` (14 + internal port) | Scan finds system plugins; offline render matches current output; a live insert processes audio with acceptable round-trip (measure vs today's `roundTripMs` stats); plugin UI opens and reports param changes. |
| Segment export windows: hidden `WebviewWindow`s routed by hash, session registry in core, worker pull model (`init/next`), audio chunk sink | `exportSegments.*` (8) | Parallel export renders segments across worker windows and assembles one file; cancel tears down all workers. |
| Aurora host sidecar: preview stills + draft/refine/final preview sessions + sequence frame sessions, events with binary frames | `aurora.*` (7) | Motion-graphic preview updates progressively; sequence export frames stream without stalling the editor. |
| Linked compositions: window-per-composition with hub relay in core (envelope validation + size cap), focus/replace semantics | `linkedComp.*` (3) | Editing in a composition window updates the editor timeline live; closing it notifies the editor (`closed`). |
| Render cache: scratch-dir settings/dialogs, put/get/list/delete/clear/usage/stat with cap eviction; restore-bundled-cache on project lock (§1.1) | `renderCache.*` (13) | Render-cache prefs panel works; cached frames survive restart; cap evicts oldest projects. |
| Effect-plugin folders: list/put/remove/reveal under app-data | `plugins.*` (4) | Manage Plugins installs/uninstalls; project plugin report (`services/native-plugin-report.ts`, started `main.tsx:77`) resolves. |
| Rigging: Blender location (configured/bundled/system), probe, headless rig run | `rigging.*` (2) | Probe finds (or honestly reports missing) Blender; a humanoid model rigs with armature + warnings. |
| Updater (only with a self-owned feed): check/download/install via Tauri updater, status events + replay, install still passes the unsaved guard | `updater.*` (3) | Update banner flows as today (`UpdateBanner.tsx`). Until a feed exists, ship the methods as inert stubs returning the current disabled behaviour (§1.16). |

### Cross-phase notes

- **ffmpeg/ffprobe sidecar versioning** is on the critical path for all
  three phases (export probes in A; media/ingest in B). Bundle one pinned
  build via Tauri `externalBin` from day one; `encoder-probe` results were
  only trustworthy because main and sidecar agreed.
- **Hidden windows** (segment workers) and **auxiliary windows** (linked
  comps) in Tauri are real `WebviewWindow`s: budget memory per worker and
  verify background throttling does not starve them (Electron needed
  `backgroundThrottling:false` for the MCP hidden window, `main/index.ts:281`).

---

## 3. Renderer changes needed

The renderer (`apps/web/src`) currently consumes the bridge exactly as
Electron preload injected it. The migration strategy is **shape parity**:
a Tauri-backed shim that installs a `window.openreel` object identical to
`apps/web/src/types/global.d.ts`, so the ~100+ call sites (direct + aliased
`const bridge = window.openreel?.fs` style) need no edits. Required changes:

### 3.1 Bridge install point — before anything reads `window.openreel`

Today preload runs before any page script. In Tauri, nothing runs before
`main.tsx` unless the shim is imported first. Current first-reads:

| Where | What it reads | Line |
|---|---|---|
| `apps/web/src/main.tsx` | `window.openreel?.platform === "desktop"` → `isDesktop` gates mobile-blocker, native decode/export chunk, segment/linked-comp routing, `DesktopApp` | 22-23 (used 26-27, 54, 77, 103, 110, 122) |
| `apps/web/src/main.tsx` | `initWebI18n()` reads `window.openreel?.language` | 19 → `i18n/init.ts:5` |
| `apps/web/src/main.tsx` | `desktopNativeReady` dynamic imports gated on `isDesktop` | 54-74 |
| `apps/web/src/stores/onboarding-store.ts` | `window.openreel?.automation === true` synchronously | 147 |
| `apps/web/src/desktop/DesktopApp.tsx` | `openreel` (whole), `.openFiles`, `.mcp.onRequest`, `.lifecycle` | 92, 171, 233, 242 |

**Change:** add `apps/web/src/desktop/tauri-bridge.ts` (name is indicative)
and import it as the **first import** in `main.tsx` (before `./i18n/init`
side effects run — note `main.tsx:15-20` imports `initWebI18n` and calls it
at line 19; ES imports hoist, so the bridge module must be imported ahead of
`./i18n/init` *and* the install must happen at module evaluation of the
bridge module itself). Requirements for the installer:

1. **Synchronous surface first:** set `window.openreel = { platform:
   "desktop", publicOrigin, automation, appleSiliconDownload, … }`
   synchronously at install time, with every namespace present (real
   implementations where Phase-A-ready, shape-correct stubs that reject
   with a clear "not yet ported" error where not). Call sites use
   `window.openreel?.fs` optional chaining and `Boolean(window.openreel.ingest)`
   feature checks (`services/desktop-ingest.ts:38`) — stubbing with an
   *absent* namespace flips those features off (acceptable degradation);
   stubbing with throwing functions fails loudly. Prefer absent-until-ported
   for Phase-C namespaces, present for Phase-A ones.
2. **`automation` and `appleSiliconDownload` cannot be awaited** (§1.29,
   §1.32): either stamp them from a Tauri init script (Rust-side, runs
   before page JS) or have the bridge installer read them from a global the
   init script sets (`window.__OPENREEL_AUTOMATION__`). Do not make
   `main.tsx` async for this.
3. **subscriptions** (`on*` methods): wrap Tauri `listen()` and return its
   `unlisten` so existing `const off = api.onOpen(…); return off` cleanup
   (`DesktopApp.tsx:179-181`, `project-consolidate.ts:60`) works unchanged.
4. **binary rehydration:** invoke results that are base64/`number[]` on the
   wire are converted back to `Uint8Array`/`ArrayBuffer`/`Float32Array`
   inside the shim so global.d.ts shapes hold (exports audio, render-cache
   frames, samples, aurora rgba, plughost channels, font decompression).
5. **MessagePort facades** (Phase A/C): the shim re-emits the two legacy
   `window` messages — `{__openreelExportPort:true, jobId}` with a
   transferred port, and `{type:"openreel:plughost-live-port", sessionId}`
   with a port — or, more pragmatically, hands the consumers
   (`services/native-ffmpeg-backend.ts:697-701`,
   `services/live-plugin-inserts.ts:63`) a port-*like* object
   (`postMessage/start/onmessage`) backed by a Tauri `Channel`. Either way
   those two consumers are the only renderer files expected to change.

### 3.2 Env / runtime detection

- **Keep `platform: "desktop"`** (§1.34). Detection stays
  `window.openreel?.platform === "desktop"` everywhere (~40 files) — zero
  churn, and the mobile-blocker logic at `main.tsx:26-27` keeps Tauri out of
  the browser/mobile paths.
- Add an **additional** marker for Tauri-specific branches:
  `window.openreel.tauri === true` (set only by the shim; Electron preload
  has no such key, so the type must gain it as optional in
  `types/global.d.ts`). Use it where behaviour genuinely differs:
  - skip `registerServiceWorker()` (`main.tsx:35`, `services/service-worker.ts:301`
    already special-cases desktop; Tauri should not register one);
  - `pathForFile` fallbacks (drag-drop paths instead of `File` objects);
  - asset-protocol URLs (below).
- **Tauri presence check** in the shim itself: detect
  `window.__TAURI_INTERNALS__` (injected by Tauri before page scripts) and
  only install the bridge then; in plain-browser/Electron runs the installer
  is a no-op (Electron preload already provided `window.openreel`). Verify
  the exact injected global against the pinned Tauri version at
  implementation time.
- **Workers unchanged:** `workers/whisper-threads.ts:3-5` already assumes
  workers cannot see `window.openreel`; the shim must not try to change that
  (no `SharedWorker`/worker bridge).

### 3.3 Paths, assets, and URLs

- **Absolute local paths in `<video>`/`<img>`/`fetch`:** the editor loads
  media by path through native decode (`services/native-decode.ts`,
  `native-path*`), but browser-side previews (media browser, thumbnails as
  data URLs already) and any direct `src=file://…` usage need Tauri's asset
  protocol with an allowlisted scope, or `convertFileSrc` rewrites in the
  shimmed call sites. Audit `services/media-browser.ts:32,255-257,335-337`
  and `motion/motion-asset-resolver.ts:74` first — these mix `ingest.stat` +
  `fs.readFileBytes` today, which ports cleanly to invoke; anything setting
  element `src` to a filesystem path does not.
- **`__openreelExportPath`** (a plain `window` global set by export flows,
  read via the `NativeFFmpegBackend` factory at `main.tsx:63-70`) is
  frontend state, not bridge state — it keeps working untouched if
  `export.start` keeps its signature.
- **Hash routing for auxiliary windows** must keep working in Tauri
  webviews: `#/composition/<id>` (linked comps, `main.tsx:110`) and the
  segment-worker hash (`main.tsx:103`, `segmentWorkerFromHash`) rely on the
  same document being served for every window — serve the SPA shell for all
  routes, as the Electron `app://` handler does (`main/protocol.ts`).

### 3.4 Types

- `apps/web/src/types/global.d.ts` remains the renderer contract; the shim
  must satisfy it exactly (including optional namespaces). Add only the
  optional `tauri?: true` marker.
- The desktop-side zod schemas (`shared/ipc-contract.ts`, `shared/onboarding.ts`,
  …) become Rust serde structs/enums. The codebase already lives with
  hand-mirrored types in two packages ("Keep the two in sync" comments,
  `shared/onboarding.ts:4-6`, `shared/mcp.ts:24-28`); Tauri adds a third
  mirror (Rust). Budget for contract tests: golden arg/return fixtures per
  namespace run against both the shim and the Rust commands.

---

## 4. Cross-cutting risks (read before estimating)

1. **Two MessagePort hand-offs** (`export.start` frame pipe with credits,
   `plughost.liveOpen` realtime blocks) have no Tauri equivalent. These are
   the schedule risks in Phases A and C respectively; prototype both before
   committing to dates. Everything else is mechanical.
2. **`pathForFile` (×2)** — synchronous `File → path` is Electron-only.
   Mitigations (drag-drop path events, dialog paths) cover the *flows*, not
   the API; `services/native-path.ts:7` and smart-render source staging
   (`services/native-source-staging.ts:50,73`) are the flows to rework.
3. **Synchronous `automation`** — solved by init-script stamping (§3.1.2),
   but it forces the Rust side to finalise launch-mode parsing before
   webview creation.
4. **Binary over invoke** — frames, audio chunks, render-cache blobs,
   samples, aurora rgba, plugin channels. Decide *one* encoding strategy
   (base64-in-JSON vs raw `Response` vs `Channel`) in Phase A and apply it
   uniformly; export frame throughput will tell you if the choice is wrong.
5. **Sidecar packaging** — ffmpeg/ffprobe (all phases), plugin host
   (AU on macOS is the odd one out), Aurora host, Blender (configured vs
   bundled). Tauri `externalBin` is per-target-triple; CI must produce all
   sidecars per platform.
6. **MCP server re-hosting** — loopback HTTP + token auth + endpoint file +
   stdio shim compatibility + watch-folder origin privilege. The TS shim
   (`src/mcp-shim/`) can stay byte-identical if the endpoint contract holds;
   the server behind it cannot.
7. **Keychain discontinuity** — Electron `safeStorage`-backed secrets do not
   decrypt under an OS-keychain-backed Rust store (§1.22). Plan a re-entry
   prompt / migration import, especially because `cloud.fetch` keys ride on it.
8. **Single instance + OS file-open** — Electron's `requestSingleInstanceLock`
   + `second-instance` argv + macOS `open-file` (`main/index.ts:202-229,663-668`)
   map to Tauri's single-instance plugin + argv handling; macOS `open-file`
   delivery is the fiddly part.
9. **Disabled updater** — `updater.ts:47` ships with updates off. Port the
   *shape* now, the *feed* only when a self-owned release channel exists (§1.16).
10. **Audio-warm frame** — dropped with Electron (§1.35); measure cold-start
    audio latency after the port and only rebuild if it regresses.

## 5. Method

Inventory derived from: preload surface (`preload/index.ts`), channel table
(`shared/channels.ts`, 164 entries incl. the two literal channels noted in
§1.35), arg/return schemas (`shared/ipc-contract.ts` + sibling `shared/*`
schema files) cross-checked against the renderer mirror
(`apps/web/src/types/global.d.ts`), handler registrations in
`apps/desktop/src/main/**` (line numbers above), and renderer call sites via
`window.openreel` grep over `apps/web/src`. Where an Electron impl's deep
function lives elsewhere (e.g. export probes in `main/sidecar/*`), both the
registration line and the function line are cited. Proposed Tauri names are
new proposals, not existing code; Tauri-version-specific APIs (init-script
globals, updater/dialog plugin shapes) should be re-verified against the
pinned Tauri version when implementation starts.
