//! Onboarding mirror + automation commands: Tauri port of the Electron
//! `apps/desktop/src/main/ipc/onboarding.ts` handlers and the preload
//! `onboarding` / `automation` surfaces (`apps/desktop/src/preload/index.ts`).
//!
//! INTEGRATOR WIRING (do not edit here; `src/lib.rs` owns registration):
//!
//! 1. Declare the module in `src/commands/mod.rs`:
//!    ```text
//!    pub mod onboarding;
//!    ```
//! 2. Add ALL of these to the single `tauri::generate_handler![...]` list in
//!    `crate::run` (`src/lib.rs`):
//!    ```text
//!    commands::onboarding::onboarding_get_state,
//!    commands::onboarding::onboarding_set_state,
//!    commands::onboarding::onboarding_skip,
//!    commands::onboarding::onboarding_complete,
//!    commands::onboarding::onboarding_automation,
//!    commands::onboarding::automation_invoke,
//!    ```
//! 3. No extra capability permission is needed beyond the window already
//!    being listed in a capability (`capabilities/default.json` covers
//!    `main`); these are plain app commands, not plugin commands.
//! 4. Frontend-shim reconciliation: `apps/web/src/desktop/tauri-bridge.ts`
//!    currently assumes `inv("onboarding_get")` /
//!    `inv("onboarding_set", mirror)` (mirror spread as the args object).
//!    This module's contract is `onboarding_get_state` /
//!    `onboarding_set_state` with `{ state }`, so update those two shim
//!    lines to `inv("onboarding_get_state")` and
//!    `inv("onboarding_set_state", { state: mirror })` when wiring up.
//!    (The shim's build-flag `automation` derivation can stay as-is;
//!    `onboarding_automation` is available if it ever goes async.)
//!
//! Commands (frontend `invoke` names are the Rust fn names):
//!
//! - `onboarding_get_state`   -> `Option<OnboardingMirror>`
//!   (preload `onboarding.get()`, channel `openreel:onboarding:get`)
//! - `onboarding_set_state`   -> `()` args `{ state }`
//!   (preload `onboarding.set(mirror)`, channel `openreel:onboarding:set`)
//! - `onboarding_skip`        -> resulting `OnboardingMirror` (or `null`),
//!   args `{ step }` — NO Electron preload equivalent (see below)
//! - `onboarding_complete`    -> resulting `OnboardingMirror`
//!   — NO Electron preload equivalent (see below)
//! - `onboarding_automation`  -> `bool` (preload `window.openreel.automation`,
//!   channel `openreel:onboarding:automation`)
//! - `automation_invoke`      -> `bool` ack, args `{ method, params }`
//!   — NEW Tauri-side bridge, NO Electron preload equivalent (see below)
//!
//! On-disk state: `onboarding.json` directly in Tauri's `app_data_dir()`
//! (the Electron `userData` equivalent), exact Electron filename and shape
//! — `apps/desktop/src/shared/onboarding.ts` `onboardingMirrorSchema`:
//!
//! ```json
//! { "v": 1, "status": "unseen" | "in-progress" | "done" | "skipped",
//!   "skippedBy"?: "user" | "agent" | "automation" | "format",
//!   "persona"?: "pro" | "ai" | "learn" | "agent",
//!   "path"?: "ai" | "learn", "completedAt"?: number }
//! ```
//!
//! Electron never persists anything else in this file: the renderer store's
//! richer `OnboardingState` (`step`, `lessons`, `keymap`, ...) is stripped
//! to this mirror by `toOnboardingMirror`/zod before it reaches main. This
//! port therefore validates and re-serialises through [`OnboardingMirror`]
//! (unknown keys dropped, like zod's default object behaviour) instead of
//! writing the caller's `Value` verbatim.
//!
//! Parity notes — where the Electron surface differs from a naive port:
//!
//! - Read (`readOnboardingMirror`): ANY failure (missing file, invalid
//!   JSON, schema mismatch) answers `null`, never an error. Only an
//!   unavailable app-data dir errors here.
//! - Write (`writeOnboardingMirror`): a mirror with
//!   `skippedBy === "automation"` is silently NOT written (automation
//!   sessions hold an in-memory skip that must never reach disk, or a real
//!   user on the same profile would never see onboarding). The write is
//!   atomic: sibling temp file + rename, parent dir created recursively,
//!   temp file removed on error. Serialised compactly, like Electron's
//!   `JSON.stringify(mirror)`.
//! - `onboarding_skip` / `onboarding_complete` do NOT exist in the Electron
//!   preload. There, skipping/completing are renderer-store actions
//!   (`skip(by)` / `markDone()` in `apps/web/src/stores/onboarding-store.ts`)
//!   that then sync the full mirror through `onboarding.set`. These two
//!   Tauri commands are conveniences that apply the same store transitions
//!   directly to the stored mirror, for callers that have no live store:
//!   skip never downgrades a `done`/`skipped` mirror (store parity), and
//!   `step` is interpreted as the `skippedBy` value when it is one of the
//!   schema enum values, otherwise `"user"` — a step id itself is NOT
//!   persisted, because the mirror schema has no step field (Electron
//!   strips it). Prefer `onboarding_set_state` from the real renderer.
//! - `automation` in Electron is a BOOL computed synchronously in preload
//!   (`ipcRenderer.sendSync`), not a callable. `onboarding_automation`
//!   ports `computeAutomation`/`isAutomationLaunch` exactly; Tauri has no
//!   synchronous invoke, so the shim must await it before first render
//!   instead of reading a pre-populated boolean.
//! - `automation_invoke` has no Electron counterpart at all: no Electron
//!   main-process code evaluates JS in the window to call an automation
//!   hook (the only `executeJavaScript` use is a desktop smoke script, and
//!   `window.__openreelAutomation` does not exist in the renderer today).
//!   It dispatches `window.__openreelAutomation?.invoke(method, params)`
//!   into the `main` webview via `WebviewWindow::eval` and returns an ack
//!   bool. `eval` is fire-and-forget: the ack means "script queued to the
//!   webview", NOT that the hook exists (a missing hook is a silent no-op
//!   via `?.`) and NOT that `invoke`'s result/Promise resolved — wry's
//!   `eval` returns no JS result (unlike Electron's MCP bridge, which does
//!   await a renderer reply). Callers needing a result must have the hook
//!   reply through its own invoke/event channel.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Manager as _;

/// Electron `onboardingMirrorSchema` (`status` enum).
const ONBOARDING_STATUSES: [&str; 4] = ["unseen", "in-progress", "done", "skipped"];
/// Electron `onboardingMirrorSchema` (`skippedBy` enum).
const SKIPPED_BY_VALUES: [&str; 4] = ["user", "agent", "automation", "format"];
/// Electron `onboardingMirrorSchema` (`persona` enum).
const PERSONAS: [&str; 4] = ["pro", "ai", "learn", "agent"];
/// Electron `onboardingMirrorSchema` (`path` enum).
const PATHS: [&str; 2] = ["ai", "learn"];
/// Electron `MIRROR_FILE` in `main/ipc/onboarding.ts`.
const MIRROR_FILE: &str = "onboarding.json";
/// Electron `AUTOMATION_ENV_VARS` in `main/ipc/onboarding.ts`.
const AUTOMATION_ENV_VARS: [&str; 6] = [
    "OPENREEL_PERF",
    "OPENREEL_ELECTRON_TEST",
    "OPENREEL_E2E",
    "CI",
    "OPENREEL_SKIP_ONBOARDING",
    "OPENREEL_MCP_ENDPOINT_FILE",
];
/// Electron `FORCE_ONBOARDING_ENV`: when on, always wins (automation = false),
/// so onboarding itself can be tested under CI.
const FORCE_ONBOARDING_ENV: &str = "OPENREEL_FORCE_ONBOARDING";
/// Electron `NO_ONBOARDING_ARG`.
const NO_ONBOARDING_ARG: &str = "--no-onboarding";
/// Webview label of the editor window (`tauri.conf.json` `app.windows[0]`).
const MAIN_WINDOW_LABEL: &str = "main";

static ONBOARDING_LOCK: Mutex<()> = Mutex::new(());

/// The persisted onboarding mirror. Field-for-field the Electron
/// `onboardingMirrorSchema`; serialises in schema order
/// (`v, status, skippedBy, persona, path, completedAt`) with absent
/// optionals omitted, exactly as Electron's `JSON.stringify(mirror)` did
/// for the zod-parsed object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingMirror {
    /// Schema version; the `z.literal(1)` of `onboardingMirrorSchema`.
    pub v: u32,
    /// One of `ONBOARDING_STATUSES` (validated, not serde-enum, so a bad
    /// value on read degrades to `null` and on write to an error, matching
    /// zod's `safeParse` both ways).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Kept as a JSON number (not `f64`) so an integer stamp serialises as
    /// `5`, matching JS `JSON.stringify` — `f64` would emit `5.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<serde_json::Number>,
}

impl OnboardingMirror {
    fn blank_unseen() -> Self {
        Self {
            v: 1,
            status: "unseen".to_string(),
            skipped_by: None,
            persona: None,
            path: None,
            completed_at: None,
        }
    }

    /// Schema check equivalent to `onboardingMirrorSchema.safeParse`:
    /// `v` is the literal `1`, enums must be in their allowed sets, and
    /// `completedAt` (zod `z.number()`) must be finite.
    fn is_valid(&self) -> bool {
        self.v == 1
            && ONBOARDING_STATUSES.contains(&self.status.as_str())
            && self
                .skipped_by
                .as_deref()
                .is_none_or(|s| SKIPPED_BY_VALUES.contains(&s))
            && self.persona.as_deref().is_none_or(|p| PERSONAS.contains(&p))
            && self.path.as_deref().is_none_or(|p| PATHS.contains(&p))
            && self
                .completed_at
                .as_ref()
                .is_none_or(|n| n.as_f64().is_some_and(|f| f.is_finite()))
    }
}

fn app_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|e| format!("app data dir unavailable: {e}"))
}

fn mirror_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join(MIRROR_FILE))
}

/// Electron `readOnboardingMirror`: parsed+validated mirror, or `null` on
/// any failure (missing file, bad JSON, schema mismatch). Never errors.
fn read_mirror_file(path: &Path) -> Option<OnboardingMirror> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mirror: OnboardingMirror = serde_json::from_str(&raw).ok()?;
    mirror.is_valid().then_some(mirror)
}

/// Electron `writeOnboardingMirror`: refuses automation skips, then writes
/// compact JSON atomically (sibling temp + rename, like Electron's
/// `${file}.${randomUUID()}.tmp` + `rename`). On error the temp file is
/// removed and the error propagated.
fn write_mirror_file(path: &Path, mirror: &OnboardingMirror) -> Result<(), String> {
    // Automation sessions hold an in-memory "skipped" that must never reach disk.
    if mirror.skipped_by.as_deref() == Some("automation") {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let json = serde_json::to_string(mirror)
        .map_err(|e| format!("cannot serialize {}: {e}", path.display()))?;
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = PathBuf::from(format!("{}.{}.{}.tmp", path.display(), std::process::id(), n));
    let write = (|| -> Result<(), String> {
        std::fs::write(&tmp, &json).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        if std::fs::rename(&tmp, path).is_err() {
            // Windows rename can refuse to replace an existing destination in
            // some configurations; fall back to remove-then-rename (tiny
            // race, single-user app) — same fallback as `commands::services`.
            let _ = std::fs::remove_file(path);
            std::fs::rename(&tmp, path)
                .map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
        }
        Ok(())
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write
}

/// Validate a caller-supplied mirror value (Electron's zod `handle`
/// wrapper rejects invalid payloads with an error). Unknown keys are
/// dropped by the typed round-trip, like zod's default object parsing.
fn mirror_from_value(state: &Value) -> Result<OnboardingMirror, String> {
    let mirror: OnboardingMirror = serde_json::from_value(state.clone())
        .map_err(|e| format!("invalid onboarding mirror: {e}"))?;
    if !mirror.is_valid() {
        return Err("invalid onboarding mirror: schema mismatch".to_string());
    }
    Ok(mirror)
}

/// Store `skip(by)` transition (renderer `onboarding-store.ts`): sets
/// `skipped`/`skippedBy`, preserving persona/path/completedAt, and is a
/// status no-op once `done` or `skipped` (a later skip never downgrades).
fn apply_skip(current: Option<OnboardingMirror>, skipped_by: String) -> OnboardingMirror {
    let mut mirror = current.unwrap_or_else(OnboardingMirror::blank_unseen);
    if mirror.status == "done" || mirror.status == "skipped" {
        return mirror;
    }
    mirror.status = "skipped".to_string();
    mirror.skipped_by = Some(skipped_by);
    mirror
}

/// Store `markDone()` transition: `done`, clears `skippedBy`, stamps
/// `completedAt` (epoch ms, as JS `Date.now()`), preserving persona/path.
fn apply_complete(current: Option<OnboardingMirror>, completed_at_ms: u64) -> OnboardingMirror {
    let mut mirror = current.unwrap_or_else(OnboardingMirror::blank_unseen);
    mirror.status = "done".to_string();
    mirror.skipped_by = None;
    mirror.completed_at = Some(serde_json::Number::from(completed_at_ms));
    mirror
}

fn now_ms() -> u64 {
    // JS `Date.now()` epoch milliseconds.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Renderer mirror read. Mirrors preload `onboarding.get(): Promise<OnboardingMirror | null>`
/// (channel `openreel:onboarding:get`); `null` when the file is missing or
/// invalid, exactly like Electron `readOnboardingMirror`.
#[tauri::command]
pub fn onboarding_get_state(app: tauri::AppHandle) -> Result<Option<OnboardingMirror>, String> {
    Ok(read_mirror_file(&mirror_path(&app)?))
}

/// Persist a mirror. Mirrors preload `onboarding.set(mirror): Promise<void>`
/// (channel `openreel:onboarding:set`): schema-invalid payloads error
/// (Electron's `handle` threw), unknown keys are stripped, an
/// `skippedBy: "automation"` mirror is validated but NOT written
/// (Electron `writeOnboardingMirror` early-return), and the write is
/// atomic. Arg name is `state` in the Tauri port (preload calls it
/// `mirror`); the frontend shim passes `{ state: mirror }`.
#[tauri::command]
pub fn onboarding_set_state(app: tauri::AppHandle, state: Value) -> Result<(), String> {
    let mirror = mirror_from_value(&state)?;
    let _guard = ONBOARDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_mirror_file(&mirror_path(&app)?, &mirror)
}

/// Convenience transition with NO Electron preload equivalent — see the
/// module docs. Applies the renderer store's `skip(by)` to the stored
/// mirror and returns what is on disk afterwards (`null` if nothing is
/// persisted, e.g. `step` resolved to `"automation"`, which the write
/// guard refuses). `step` doubles as the `skippedBy` value when it matches
/// the schema enum (`"user" | "agent" | "automation" | "format"`); any
/// other step id falls back to `"user"` and is not stored (the mirror
/// schema has no step field). Never downgrades `done`/`skipped`.
#[tauri::command]
pub fn onboarding_skip(
    app: tauri::AppHandle,
    step: String,
) -> Result<Option<OnboardingMirror>, String> {
    let skipped_by = if SKIPPED_BY_VALUES.contains(&step.as_str()) {
        step
    } else {
        "user".to_string()
    };
    let _guard = ONBOARDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = mirror_path(&app)?;
    let next = apply_skip(read_mirror_file(&path), skipped_by);
    write_mirror_file(&path, &next)?;
    Ok(read_mirror_file(&path))
}

/// Convenience transition with NO Electron preload equivalent — see the
/// module docs. Applies the renderer store's `markDone()` to the stored
/// mirror (status `done`, `skippedBy` cleared, `completedAt` = now in
/// epoch ms, persona/path preserved) and returns the written mirror.
#[tauri::command]
pub fn onboarding_complete(app: tauri::AppHandle) -> Result<OnboardingMirror, String> {
    let _guard = ONBOARDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = mirror_path(&app)?;
    let next = apply_complete(read_mirror_file(&path), now_ms());
    write_mirror_file(&path, &next)?;
    Ok(next)
}

// ---------------------------------------------------------------------------
// Automation detection — Electron `computeAutomation` / `isAutomationLaunch`
// (`main/ipc/onboarding.ts`), surfaced to the renderer as the preload
// boolean `window.openreel.automation`.
// ---------------------------------------------------------------------------

fn env_on(value: Option<&str>) -> bool {
    // Electron `envOn`: set and not ""/"0"/"false" (trimmed, case-insensitive).
    value.is_some_and(|v| {
        let v = v.trim().to_ascii_lowercase();
        !v.is_empty() && v != "0" && v != "false"
    })
}

/// Pure port of Electron `computeAutomation`: `OPENREEL_FORCE_ONBOARDING`
/// on always wins (false); otherwise `--no-onboarding` argv or any
/// automation env var being on means true.
fn compute_automation(env: &dyn Fn(&str) -> Option<String>, argv: &[String]) -> bool {
    if env_on(env(FORCE_ONBOARDING_ENV).as_deref()) {
        return false;
    }
    if argv.iter().any(|a| a == NO_ONBOARDING_ARG) {
        return true;
    }
    AUTOMATION_ENV_VARS
        .iter()
        .any(|name| env_on(env(name).as_deref()))
}

/// Is this launch an automation run (perf/e2e/CI/agent)? Mirrors preload
/// `window.openreel.automation`. Electron answered this SYNCHRONOUSLY in
/// preload (`sendSync`, before first render) and cached it; Tauri cannot
/// answer synchronously from JS, so the shim must await this invoke before
/// first render. Env/argv are process-constant, so recomputing per call is
/// equivalent to Electron's cache.
#[tauri::command]
pub fn onboarding_automation() -> bool {
    compute_automation(
        &|name| std::env::var(name).ok(),
        &std::env::args().collect::<Vec<_>>(),
    )
}

/// Dispatch `window.__openreelAutomation?.invoke(method, params)` into the
/// `main` webview via `WebviewWindow::eval` and return an ack bool:
/// `true` = the script was queued to the webview, `false` = no `main`
/// window or the eval dispatch failed. Fire-and-forget — see the module
/// docs: the ack does NOT mean the `__openreelAutomation` hook exists in
/// the renderer (it does not today; a missing hook no-ops silently) nor
/// that its return value/Promise settled. `params` is required by the
/// Tauri arg contract; pass `null` or `{}` for no params. `async` so the
/// (main-loop-posting) eval never runs on a synchronous command thread.
#[tauri::command]
pub async fn automation_invoke(
    app: tauri::AppHandle,
    method: String,
    params: Value,
) -> bool {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return false;
    };
    // JSON string literals are valid JS expressions; serialising both
    // operands this way keeps quotes/backslashes in caller data inert.
    let method_json = serde_json::to_string(&method).unwrap_or_else(|_| "\"\"".to_string());
    let params_json = serde_json::to_string(&params).unwrap_or_else(|_| "null".to_string());
    let script = format!("window.__openreelAutomation?.invoke({method_json}, {params_json})");
    window.eval(script).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            owned
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    // compute_automation — mirrors apps/desktop/test/onboarding-main.test.ts.
    #[test]
    fn automation_is_false_on_plain_launch() {
        let argv = vec!["openeditor".to_string(), ".".to_string()];
        assert!(!compute_automation(&env_of(&[]), &argv));
    }

    #[test]
    fn automation_is_true_for_each_env_var() {
        for name in AUTOMATION_ENV_VARS {
            assert!(
                compute_automation(&env_of(&[(name, "1")]), &[]),
                "{name} should mark automation"
            );
        }
    }

    #[test]
    fn automation_ignores_empty_zero_and_false_values() {
        let env = env_of(&[("CI", ""), ("OPENREEL_PERF", "0"), ("OPENREEL_E2E", "false")]);
        assert!(!compute_automation(&env, &[]));
    }

    #[test]
    fn automation_honours_no_onboarding_arg() {
        let argv = vec!["x".to_string(), "--no-onboarding".to_string()];
        assert!(compute_automation(&env_of(&[]), &argv));
    }

    #[test]
    fn force_onboarding_overrides_every_signal() {
        let env = env_of(&[
            ("CI", "true"),
            ("OPENREEL_PERF", "1"),
            ("OPENREEL_FORCE_ONBOARDING", "1"),
        ]);
        let argv = vec!["--no-onboarding".to_string()];
        assert!(!compute_automation(&env, &argv));
    }

    fn temp_mirror_path(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "openreel-onb-mirror-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join(MIRROR_FILE)
    }

    // Mirror file — mirrors the round-trip/null/automation cases in
    // apps/desktop/test/onboarding-main.test.ts.
    #[test]
    fn mirror_round_trips_and_reads_null_when_missing_or_corrupt() {
        let file = temp_mirror_path("roundtrip");
        let dir = file.parent().unwrap().to_path_buf();
        assert_eq!(read_mirror_file(&file), None);

        let mirror = OnboardingMirror {
            v: 1,
            status: "done".to_string(),
            skipped_by: None,
            persona: Some("pro".to_string()),
            path: None,
            completed_at: Some(serde_json::Number::from(5)),
        };
        write_mirror_file(&file, &mirror).expect("write mirror");
        assert_eq!(read_mirror_file(&file), Some(mirror));
        // Compact single-line JSON, like Electron JSON.stringify.
        let raw = std::fs::read_to_string(&file).expect("read raw");
        assert_eq!(raw, r#"{"v":1,"status":"done","persona":"pro","completedAt":5}"#);

        std::fs::write(&file, "{not json").expect("corrupt file");
        assert_eq!(read_mirror_file(&file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mirror_never_persists_automation_skip() {
        let file = temp_mirror_path("automation-skip");
        let dir = file.parent().unwrap().to_path_buf();
        let mirror = OnboardingMirror {
            v: 1,
            status: "skipped".to_string(),
            skipped_by: Some("automation".to_string()),
            persona: None,
            path: None,
            completed_at: None,
        };
        write_mirror_file(&file, &mirror).expect("automation write is a no-op");
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mirror_from_value_validates_and_strips_unknown_keys() {
        let ok = mirror_from_value(&json!({
            "v": 1, "status": "in-progress", "persona": "ai", "path": "ai",
            "step": "pick-format", "lessons": {}
        }))
        .expect("valid mirror");
        assert_eq!(ok.status, "in-progress");
        // Unknown keys (renderer-only fields) are stripped, like zod.
        assert_eq!(
            serde_json::to_value(&ok).expect("serialize"),
            json!({"v": 1, "status": "in-progress", "persona": "ai", "path": "ai"})
        );

        for bad in [
            json!({"v": 2, "status": "done"}),
            json!({"status": "done"}),
            json!({"v": 1, "status": "bogus"}),
            json!({"v": 1, "status": "done", "skippedBy": "nobody"}),
            json!({"v": 1, "status": "done", "persona": "wizard"}),
            json!({"v": 1, "status": "done", "path": "pro"}),
            json!(null),
            json!("done"),
        ] {
            assert!(mirror_from_value(&bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn skip_never_downgrades_done_or_skipped() {
        let done = OnboardingMirror {
            v: 1,
            status: "done".to_string(),
            skipped_by: None,
            persona: Some("pro".to_string()),
            path: None,
            completed_at: Some(serde_json::Number::from(7)),
        };
        assert_eq!(apply_skip(Some(done.clone()), "user".into()), done);

        let fresh = apply_skip(None, "agent".into());
        assert_eq!(fresh.status, "skipped");
        assert_eq!(fresh.skipped_by.as_deref(), Some("agent"));
        assert_eq!(fresh.v, 1);
    }

    #[test]
    fn complete_preserves_persona_and_path_and_stamps_time() {
        let current = OnboardingMirror {
            v: 1,
            status: "in-progress".to_string(),
            skipped_by: Some("user".to_string()),
            persona: Some("ai".to_string()),
            path: Some("learn".to_string()),
            completed_at: None,
        };
        let done = apply_complete(Some(current), 42);
        assert_eq!(done.status, "done");
        assert_eq!(done.skipped_by, None);
        assert_eq!(done.completed_at, Some(serde_json::Number::from(42)));
        assert_eq!(done.persona.as_deref(), Some("ai"));
        assert_eq!(done.path.as_deref(), Some("learn"));
        // Sanity: the wall-clock helper returns plausible epoch ms.
        let now = now_ms();
        assert!(now > 0 && now < 4_102_444_800_000, "now={now}");
    }
}
