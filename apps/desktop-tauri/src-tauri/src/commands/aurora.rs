//! Aurora (creation scene3d) renderer parity commands — Tauri port of the
//! Electron fork-host stack (`apps/desktop/src/main/aurora/client.ts`,
//! `apps/desktop/src/aurora-host/{index,native-renderer,render-preview,
//! preview-session,sequence-session}.ts`, preload `aurora` namespace in
//! `apps/desktop/src/preload/index.ts`).
//!
//! Commands (register ALL of these in the single
//! `tauri::generate_handler![...]` list in `crate::run`, `src/lib.rs`, and
//! declare `pub mod aurora;` in `src/commands/mod.rs`; no `.manage(...)`
//! state is needed — no session is ever started here):
//!
//! - `aurora_probe` -> `AuroraProbeResult { available: false, reason }`
//!   (new Tauri-side probe; the Electron preload has no probe because the
//!   forked host is always startable and the CPU fallback lives inside it).
//!   Never errors: an unavailable renderer is a value, not a failure.
//! - `aurora_render_preview` -> `Err(AuroraUnavailable)`
//!   (bridge: `openreel.aurora.renderPreview(args)`, args are the flat
//!   `AuroraRenderPreviewArgs` `{ scene, assets, width, height, background?,
//!   timeSeconds?, quality? }`).
//! - `aurora_start_preview_session` -> `Err(AuroraUnavailable)`
//!   (bridge: `aurora.startPreviewSession(args)`, preview args plus
//!   optional `sessionId`).
//! - `aurora_cancel_preview_session` -> `Err(AuroraUnavailable)`
//!   (bridge: `aurora.cancelPreviewSession(sessionId)` -> `{ sessionId }`).
//! - `aurora_start_sequence_session` -> `Err(AuroraUnavailable)`
//!   (bridge: `aurora.startSequenceSession(args)`, sequence args
//!   `{ scene, assets, width, height, frameRate, durationSeconds,
//!   background?, quality?, sessionId? }`).
//! - `aurora_cancel_sequence_session` -> `Err(AuroraUnavailable)`
//!   (bridge: `aurora.cancelSequenceSession(sessionId)` -> `{ sessionId }`).
//!
//! All payload parameters are accepted as loose `Option<...>` values and
//! ignored: the parameters exist so the flat bridge payloads above bind
//! under Tauri's camelCase<->snake_case argument names (`timeSeconds`,
//! `sessionId`, `frameRate`, `durationSeconds`), and `Option` keeps a
//! missing/mismatched field from pre-empting the structured `Err` below
//! with a generic argument-binding failure.
//!
//! # Why everything except the probe is unavailable (platform parity)
//!
//! Electron's `findNativeAuroraRendererPath()` (`native-renderer.ts:205`)
//! returns a path ONLY on `darwin` + `arm64` (`process.platform !==
//! "darwin" || process.arch !== "arm64"` => `null`), searching exactly:
//! `<process.resourcesPath>/aurora/creation_aurora_renderer` (packaged;
//! `.exe` suffix on win32, unreachable behind the gate), then the
//! `__dirname`-relative dev paths `../../resources/aurora/…` and
//! `../../../../packages/creation-core/build/…`. The fork hardening at
//! `native-renderer.ts:179` deliberately removed the
//! `OPENREEL_AURORA_RENDERER_PATH` env override and cwd-ancestor search —
//! nothing executable-by-local-suggestion is honoured here either: this
//! module spawns nothing and executes nothing.
//!
//! When the native binary is absent, Electron does NOT fail:
//! `renderMeshWithNativeAuroraRenderer` returns `null`
//! (`native-renderer.ts:433`) and the in-host `render-preview.ts:181`
//! falls back to the in-process CPU backend (`loadCreationBackend`,
//! `backend: "cpu"`). That is the everyday Windows behaviour, and it is
//! preserved here in net effect:
//!
//! - `aurora_probe` answers `available: false` with
//!   `reason: "unsupported-platform"` on every non-macOS-aarch64 build
//!   (`cfg(not(all(target_os = "macos", target_arch = "aarch64")))`,
//!   mirroring the darwin/arm64 gate), and
//!   `reason: "native-renderer-not-bundled"` on macOS aarch64 — honest,
//!   because `tauri.conf.json` bundles `resources: []` (targets nsis/msi
//!   today) and ships no `creation_aurora_renderer` under any `aurora/`
//!   resources dir a future macOS bundle could locate.
//! - `aurora_render_preview` rejects, and the webview's only caller of it
//!   already treats rejection as "use the JS path": `renderScene3D`
//!   catches resolver errors and falls back to Three.js
//!   (`packages/core/src/motion/motion-renderer.ts:1252`), exactly the
//!   null-bitmap fallback (`native-aurora-bridge.ts:68`) one level down.
//! - Sequence export consults `aurora_probe` BEFORE selecting the
//!   native-Aurora export candidate (`isNativeAuroraAvailable` in
//!   `apps/web/src/motion/export-motion-frame.ts`, gating
//!   `resolveNativeAuroraExportCandidate`), so an unavailable renderer
//!   never enters that path and the generic in-process export engine is
//!   used instead. The `startSequenceSession` call itself sits inside
//!   that function's try/catch (backend abort + rethrow on failure), and
//!   the Tauri bridge (`tauri-bridge.ts`) normalizes this command's
//!   structured rejection to an `Error` carrying `message`/`code`/
//!   `reason`, matching Electron's `Error(string)` shape so queue
//!   callers surface the unavailable reason instead of a generic
//!   failure. It is deliberately not a resolve-decline: the caller
//!   requires `{ sessionId }` and would hang awaiting sequence events
//!   from a session that never started.
//!
//! # Error shape vs Electron `client.ts`
//!
//! Electron failures reach JS as plain `Error(message)`: the fork host
//! replies `{ ok: false, error: string }` (`aurora-host/index.ts:166`)
//! and `AuroraHostClient` rejects with `new Error(message.error)`
//! (`client.ts:257`), with `new Error("Aurora host exited" | "Aurora host
//! disposed")` on child loss (`client.ts:226,263`). Session *work*
//! failures in Electron arrive later as events
//! (`{ kind: "error", sessionId, done: true, error: string }`,
//! `ipc-contract.ts:207,281`) after the start call itself replies
//! `{ sessionId }`. Tauri has no equivalent per-session event stream
//! here, so starts reject immediately instead; `AuroraUnavailable`
//! carries that same information structurally (`code`, `reason`,
//! `message`, `available: false`) — `message` preserves the
//! `Error(string)` text for shims that stringify rejections.
//!
//! One deliberate divergence: Electron's `cancelPreviewSession` /
//! `cancelSequenceSession` resolve `void` when no forked child is
//! connected (`client.ts:134,197` — nothing to cancel). Here cancels
//! reject `AuroraUnavailable` like every other work command, per the
//! module contract. This is safe for current callers: the only web
//! sequence-cancel call site catches (`export-motion-frame.ts:615`
//! `.catch(() => undefined)`) and preview cancel has no web caller.
//! Flip the two cancel bodies to `Ok(())` if Electron's idempotent
//! no-op is preferred.
//!
//! # Future work (not implemented)
//!
//! Bundle `creation_aurora_renderer` for macOS aarch64 under the Tauri
//! `aurora/` resource dir, then `aurora_probe` can check
//! `app.path().resource_dir()/aurora/…` (the Tauri analogue of
//! `process.resourcesPath/aurora`) and the stdio/`serve` + file
//! `render` protocol from `native-renderer.ts` (ORARQ1/ORARS1 framing,
//! `MAX_RESPONSE_BYTES`) can be driven from Rust. The typed result
//! structs below fix that future success shape; they are never
//! constructed today.

use serde::Serialize;
use serde_json::Value;

/// Machine-readable code carried by every unavailable rejection.
pub const UNAVAILABLE_CODE: &str = "aurora_unavailable";

/// Why Aurora is unavailable on this build. Mirrors the Electron gate in
/// `findNativeAuroraRendererPath()`: only darwin/arm64 can ever run the
/// native renderer (`target_arch = "aarch64"` is Rust's `arm64`).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub const UNAVAILABLE_REASON: &str = "native-renderer-not-bundled";

/// See above: every other platform (incl. Windows, Linux, macOS x86_64).
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub const UNAVAILABLE_REASON: &str = "unsupported-platform";

/// Success shape of `aurora_probe`. Always `available: false` in the
/// Tauri bundle today (see module docs); never an `Err`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuroraProbeResult {
    pub available: bool,
    pub reason: &'static str,
}

/// Structured rejection for every Aurora work command. Serialises as a
/// plain object so the webview rejection carries `code`/`reason`/
/// `message` in addition to being stringifiable via `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuroraUnavailable {
    pub available: bool,
    pub code: &'static str,
    pub reason: &'static str,
    pub message: String,
}

impl std::fmt::Display for AuroraUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AuroraUnavailable {}

/// The `aurora_probe` answer for this build.
fn probe_result() -> AuroraProbeResult {
    AuroraProbeResult {
        available: false,
        reason: UNAVAILABLE_REASON,
    }
}

/// The structured unavailable error for this build.
fn unavailable_error() -> AuroraUnavailable {
    AuroraUnavailable {
        available: false,
        code: UNAVAILABLE_CODE,
        reason: UNAVAILABLE_REASON,
        message: format!(
            "Aurora native renderer unavailable ({UNAVAILABLE_REASON}): \
             the Tauri bundle does not ship it; use the JavaScript fallback renderer"
        ),
    }
}

/// One rendered preview frame. Mirrors Electron
/// `AuroraRenderPreviewResult` (`shared/ipc-contract.ts:180`,
/// `apps/web/src/types/global.d.ts:116`) field-for-field.
/// Never constructed while the renderer is unavailable.
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuroraRenderPreviewResult {
    /// `"native" | "cpu"` in Electron.
    pub backend: String,
    pub png_base64: String,
    pub data_uri: String,
    pub width: u64,
    pub height: u64,
    pub covered_pixels: u64,
    pub shadowed_pixels: u64,
    pub render_ms: f64,
}

/// Session-start acknowledgement. Mirrors both
/// `AuroraPreviewSessionStartResult` and
/// `AuroraSequenceSessionStartResult` (`{ sessionId }`,
/// `ipc-contract.ts:173,249`), which have identical shapes.
/// Never constructed while sessions cannot start.
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuroraSessionStartResult {
    pub session_id: String,
}

/// Probe Aurora availability. Always `{ available: false, reason }` —
/// `"unsupported-platform"` off macOS aarch64,
/// `"native-renderer-not-bundled"` on it. Never errors.
#[tauri::command]
pub fn aurora_probe() -> AuroraProbeResult {
    probe_result()
}

/// Render one Aurora preview frame. Always rejects `AuroraUnavailable`;
/// the webview falls back to its in-process JS/Three.js renderer, as
/// Electron does via the in-host CPU backend when no native binary
/// exists. See module docs for field parity of the accepted args.
#[tauri::command]
pub fn aurora_render_preview(
    scene: Option<Value>,
    assets: Option<Value>,
    width: Option<f64>,
    height: Option<f64>,
    background: Option<String>,
    time_seconds: Option<f64>,
    quality: Option<String>,
) -> Result<AuroraRenderPreviewResult, AuroraUnavailable> {
    let _ = (
        &scene,
        &assets,
        width,
        height,
        &background,
        time_seconds,
        &quality,
    );
    Err(unavailable_error())
}

/// Start a preview (draft/refine/final `update` events) session.
/// Always rejects `AuroraUnavailable`; no session exists to emit on
/// `openreel:aurora:previewEvent`.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat IPC payload mirrors the shim shape; grouping would break invoke keys (stub: always rejects)
pub fn aurora_start_preview_session(
    scene: Option<Value>,
    assets: Option<Value>,
    width: Option<f64>,
    height: Option<f64>,
    background: Option<String>,
    time_seconds: Option<f64>,
    quality: Option<String>,
    session_id: Option<String>,
) -> Result<AuroraSessionStartResult, AuroraUnavailable> {
    let _ = (
        &scene,
        &assets,
        width,
        height,
        &background,
        time_seconds,
        &quality,
        &session_id,
    );
    Err(unavailable_error())
}

/// Cancel a preview session. Always rejects `AuroraUnavailable` (see
/// the cancel divergence note in the module docs).
#[tauri::command]
pub fn aurora_cancel_preview_session(
    session_id: Option<String>,
) -> Result<(), AuroraUnavailable> {
    let _ = &session_id;
    Err(unavailable_error())
}

/// Start a sequence (per-frame `frame` events) session. Always rejects
/// `AuroraUnavailable`; no session exists to emit on
/// `openreel:aurora:sequenceEvent`. Gate native sequence export on
/// `aurora_probe` (module docs) so the generic export path is used.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat IPC payload mirrors the shim shape; grouping would break invoke keys (stub: always rejects)
pub fn aurora_start_sequence_session(
    scene: Option<Value>,
    assets: Option<Value>,
    width: Option<f64>,
    height: Option<f64>,
    background: Option<String>,
    quality: Option<String>,
    session_id: Option<String>,
    frame_rate: Option<f64>,
    duration_seconds: Option<f64>,
) -> Result<AuroraSessionStartResult, AuroraUnavailable> {
    let _ = (
        &scene,
        &assets,
        width,
        height,
        &background,
        &quality,
        &session_id,
        frame_rate,
        duration_seconds,
    );
    Err(unavailable_error())
}

/// Cancel a sequence session. Always rejects `AuroraUnavailable` (see
/// the cancel divergence note in the module docs).
#[tauri::command]
pub fn aurora_cancel_sequence_session(
    session_id: Option<String>,
) -> Result<(), AuroraUnavailable> {
    let _ = &session_id;
    Err(unavailable_error())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_is_never_available() {
        let probe = probe_result();
        assert!(!probe.available);
        assert_eq!(probe.reason, UNAVAILABLE_REASON);
        // Serialises to exactly the contracted `{available, reason}` pair.
        let value = serde_json::to_value(&probe).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["reason"], UNAVAILABLE_REASON);
    }

    #[test]
    fn probe_reason_matches_platform_gate() {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(UNAVAILABLE_REASON, "native-renderer-not-bundled");
        } else {
            assert_eq!(UNAVAILABLE_REASON, "unsupported-platform");
        }
    }

    #[test]
    fn unavailable_error_is_structured_and_matches_probe() {
        let error = unavailable_error();
        assert!(!error.available);
        assert_eq!(error.code, "aurora_unavailable");
        assert_eq!(error.reason, probe_result().reason);
        assert!(error.message.contains(error.reason));
        let value = serde_json::to_value(&error).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["code"], "aurora_unavailable");
        assert_eq!(value["reason"], UNAVAILABLE_REASON);
        assert!(value["message"].as_str().unwrap().contains(UNAVAILABLE_REASON));
    }
}
