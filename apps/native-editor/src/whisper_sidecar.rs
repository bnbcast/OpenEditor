//! Whisper sidecar backend (T1045, Phase 1 of the T921 research in
//! `ci-logs/WHISPER-LINKING-RESEARCH.md` §3.2 / §8 P1b): a real
//! [`Transcriber`] implementation that runs the whisper.cpp `whisper-cli`
//! binary as a subprocess — no linking into this crate, no downloads, and
//! no fabricated segments when anything is missing.
//!
//! How a run works (see [`WhisperSidecarBackend::transcribe`]):
//! 1. Resolve + validate the model (`TranscribeRequest::model_path` first,
//!    then the backend's own `model_path`, then the
//!    `$OPENREEL_WHISPER_MODEL`/bundled discovery rungs; a
//!    configured-but-missing model is [`TranscribeError::ModelMissing`]
//!    and never falls through — research §4; see Resolution below).
//! 2. Validate the WAV exists ([`TranscribeError::AudioMissing`]). This
//!    backend consumes a WAV the caller already extracted (16 kHz mono per
//!    research §1.3/§2); ffmpeg extraction is a separate pipeline step.
//! 3. Spawn `whisper-cli` directly (no shell) with a unique temp output
//!    prefix under `std::env::temp_dir()`, so whisper.cpp writes
//!    `<prefix>.json` there instead of `<wav>.json` next to the input.
//! 4. Parse that JSON ([`parse_whisper_json`], or
//!    [`parse_whisper_json_with_words`] in word-timings mode) into
//!    segments, then remove the temp JSON best-effort on every path
//!    after the spawn attempt.
//!
//! Flag sourcing (research §3.2, CLI traps + JSON contract):
//! - `-m <model> -f <wav>`: model and input file.
//! - `-l <lang>`: `req.language` when set, else `-l auto` — required
//!   because whisper-cli *defaults to `en`* (research §3.2 / gap G4); the
//!   language is normalized for the CLI (see `normalized_cli_language`):
//!   trimmed, lowercased, and reduced to its primary BCP-47 subtag
//!   (`en-US` -> `en`, `DE` -> `de`), with a blank/empty primary falling
//!   back to `auto` — whisper-cli only accepts its ISO-639-1 codes
//!   (gap G4) and rejects regional tags as unknown languages.
//! - `-oj`: JSON output; offsets are integer milliseconds in the
//!   `transcription[].offsets` `{from,to}` fields (research §3.2). This
//!   is the default (`word_timings: false`), byte-identical to the
//!   pre-word-timings argv.
//! - `-ojf`: full JSON output with per-token entries (research §3.2:
//!   "`-ojf` adds per-token entries"). Used *instead of* `-oj`, in the
//!   same argv position, only when the backend's `word_timings` is
//!   `true` (see [`WhisperSidecarBackend::with_word_timings`]).
//! - `-t <n>`: thread count (T1685), emitted *only* when the
//!   backend's `threads` is `Some(n)` (see
//!   [`WhisperSidecarBackend::with_threads`]), placed immediately after
//!   `-l <lang|auto>` and before `-oj`/`-ojf`. `None` (the default)
//!   omits `-t` entirely, leaving the argv byte-identical to the
//!   pre-threads form and letting whisper-cli apply its own internal
//!   default (4 threads, per the T1084 audit correction — not the
//!   host core count: see [`default_threads`]). There is no
//!   per-request override: [`TranscribeRequest`] has no threads field,
//!   so this is backend-level configuration only.
//! - `-of <prefix>`: output prefix; whisper-cli appends `.json`.
//! Omitted on purpose (Phase 1): `-pp` progress (stderr progress
//! parsing is Phase-1.5, research §3.2/§7), `-nt` (keep the default so
//! timestamps/offsets are preserved), and `-p` (not in the research arg
//! list; `-t` is the threads flag there).
//!
//! Word timings (T1229, research gap G3): research §3.2 quotes only the
//! `-oj` segment shape and says `-ojf` "adds per-token entries" — it
//! does **not** quote the per-word key names (nor does §7 G3), so
//! [`parse_whisper_json_with_words`] is a documented tolerant parser
//! (per-segment `result` or `words` arrays; see its docs for the exact
//! accepted shapes). [`TranscriptSegment`] carries no `words` field
//! (`transcript.rs`), so the [`Transcriber`] path parses and validates
//! word timings in word mode and then drops them; callers that need
//! them use [`WhisperSidecarBackend::transcribe_with_words`], which
//! returns [`SegmentWithWords`].
//!
//! Resolution (WHISPER-STAGING-DESIGN §1.3/§4, T1347): the program is
//! `$OPENREEL_WHISPER_CLI` > backend-explicit `program` > bundled
//! `<exe_dir>/resources/<whisper-cli[.exe]>` > flat
//! `<exe_dir>/<whisper-cli[.exe]>` > bare `"whisper-cli"` on `PATH`,
//! where `<exe_dir>` is the parent of `std::env::current_exe()` (never
//! the working directory). The model is request `model_path` > backend
//! `model_path` > `$OPENREEL_WHISPER_MODEL` (only when it is an existing
//! file) > bundled `<exe_dir>/resources/models/ggml-tiny.bin` (then the
//! `models/` and flat beside-exe layouts). Supporting both the
//! `resources/` zip tree (§3.3 Option 1) and flat beside-exe co-location
//! (Option 2) means either distribution shape works, regardless of the
//! pending T1249 Decision #1. A configured-but-missing request/backend
//! model, a non-blank env program, and an explicit backend program are
//! honored verbatim and never fall through to a later rung.
//!
//! Honest limits: there is **no timeout and no cancellation** in v1 —
//! `transcribe()` blocks until the child exits (gap G1: the trait has no
//! cancel token, research §7). Callers must run it off the UI thread.
//! A spawn `NotFound` maps to `Failed("whisper-cli not found; set
//! OPENREEL_WHISPER_CLI")` rather than `ModelMissing`: the binary, not
//! the model, is what is missing.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::transcript::{TranscribeError, TranscribeRequest, TranscriptSegment, Transcriber};

/// Environment variable consulted by [`resolve_program`].
pub const WHISPER_CLI_ENV_VAR: &str = "OPENREEL_WHISPER_CLI";

/// Environment variable consulted for the model when neither the request
/// nor the backend names one (see `resolve_model_with`).
pub const WHISPER_MODEL_ENV_VAR: &str = "OPENREEL_WHISPER_MODEL";

/// Default bundled Whisper model file name staged by `native-desktop`
/// under `resources/models/` beside the exe (WHISPER-STAGING-DESIGN
/// §2/§3.2; the bundled resolution rung in `bundled_model_candidates`).
/// Reference this instead of spelling the literal when staging or
/// looking for the bundled model.
pub const DEFAULT_WHISPER_MODEL_FILENAME: &str = "ggml-tiny.bin";

/// Exact `Failed` message for a spawn `NotFound` (see the module docs).
const WHISPER_CLI_NOT_FOUND_MESSAGE: &str = "whisper-cli not found; set OPENREEL_WHISPER_CLI";

/// Maximum explicit thread count accepted for `-t`: larger requests are
/// clamped to this (see [`WhisperSidecarBackend::with_threads`]).
const MAX_WHISPER_THREADS: u32 = 1024;

/// whisper-cli's own internal thread count when `-t` is omitted: 4, per
/// the T1084 audit correction (upstream does *not* default to the host
/// core count). Used only as [`default_threads`]'s fallback when the
/// host parallelism cannot be probed.
const WHISPER_DEFAULT_THREADS: u32 = 4;

/// Host-suggested explicit thread count for `-t` (T1685): the logical
/// core count from [`std::thread::available_parallelism`], clamped to
/// `1..=1024`, falling back to [`WHISPER_DEFAULT_THREADS`] (4) when the
/// host count cannot be probed. Note this is a *suggestion* for callers
/// who want an explicit `-t` (e.g.
/// `backend.with_threads(default_threads())`): the `threads: None`
/// default omits `-t` and whisper-cli itself uses 4 threads regardless
/// of host size (T1084).
pub fn default_threads() -> u32 {
    std::thread::available_parallelism()
        .map(|count| {
            u32::try_from(count.get())
                .unwrap_or(MAX_WHISPER_THREADS)
                .clamp(1, MAX_WHISPER_THREADS)
        })
        .unwrap_or(WHISPER_DEFAULT_THREADS)
}

/// Normalize an optional explicit thread count: `None` stays `None`,
/// `Some(0)` (0 means "use the default") becomes `None`, and any larger
/// value is clamped to `1..=1024`. Applied by
/// [`WhisperSidecarBackend::with_threads`] and by every argv builder, so
/// a struct-literal `threads: Some(0)` / `Some(9999)` can never emit an
/// invalid `-t 0` / absurd `-t` either.
fn normalized_threads(threads: Option<u32>) -> Option<u32> {
    match threads {
        None | Some(0) => None,
        Some(count) => Some(count.min(MAX_WHISPER_THREADS)),
    }
}

/// Per-process counter making temp output prefixes unique within a run
/// (combined with the pid, per the `project_io` temp-naming pattern).
static TEMP_OUTPUT_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Sidecar binary file name beside the app: `whisper-cli.exe` on Windows,
/// bare `whisper-cli` elsewhere (WHISPER-STAGING-DESIGN §3.6/§4.2).
fn sidecar_exe_name() -> &'static str {
    if cfg!(windows) {
        "whisper-cli.exe"
    } else {
        "whisper-cli"
    }
}

/// Directory containing the running executable, if discoverable. Every
/// bundled (`resources/...`) candidate is relative to this base — the
/// staging layouts (design §3.3) place the sidecar tree beside the app
/// exe, never relative to the working directory.
fn current_exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
        .filter(|dir| !dir.as_os_str().is_empty())
}

/// Bundled program candidates under `exe_dir`, in resolution order:
/// `resources/` tree first (zip bundle, design §3.3 Option 1), then flat
/// beside-exe (Option 2 / manual co-location). Supporting both shapes
/// means either distribution layout works regardless of Decision #1.
fn bundled_program_candidates(exe_dir: &Path) -> Vec<PathBuf> {
    let name = sidecar_exe_name();
    vec![exe_dir.join("resources").join(name), exe_dir.join(name)]
}

/// Bundled model candidates under `exe_dir`, in resolution order:
/// `resources/models/ggml-tiny.bin` (zip bundle), then
/// `models/ggml-tiny.bin` (manual layout), then flat `ggml-tiny.bin`
/// beside the exe (Option 2 flat co-location).
fn bundled_model_candidates(exe_dir: &Path) -> Vec<PathBuf> {
    vec![
        exe_dir.join("resources").join("models").join(DEFAULT_WHISPER_MODEL_FILENAME),
        exe_dir.join("models").join(DEFAULT_WHISPER_MODEL_FILENAME),
        exe_dir.join(DEFAULT_WHISPER_MODEL_FILENAME),
    ]
}

fn bundled_program_candidates_for_current_exe() -> Vec<PathBuf> {
    current_exe_dir()
        .map(|dir| bundled_program_candidates(&dir))
        .unwrap_or_default()
}

fn bundled_model_candidates_for_current_exe() -> Vec<PathBuf> {
    current_exe_dir()
        .map(|dir| bundled_model_candidates(&dir))
        .unwrap_or_default()
}

/// Normalize one env-var value to a path: a Unicode value is trimmed and
/// a blank one wins nothing; a non-Unicode value passes through verbatim
/// when non-empty (mirrors the `var_os`-based resolver in `export.rs`).
fn env_path_value(value: Option<OsString>) -> Option<PathBuf> {
    let value = value?;
    if let Some(text) = value.to_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    } else if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

/// Pure program resolver (design §4.2), factored so tests inject the env
/// value, the bundled candidates, and existence — no env mutation and no
/// filesystem probing. Order: non-blank env value verbatim (never falls
/// through, even when unspawnable) > non-empty `explicit` backend program
/// verbatim (a bare `"whisper-cli"` keeps its `PATH` intent and is never
/// overridden by a bundled file) > first existing candidate > bare
/// `"whisper-cli"` (found on `PATH` by the OS).
fn resolve_program_with(
    explicit: Option<&Path>,
    env_val: Option<OsString>,
    candidates: &[PathBuf],
    path_exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    if let Some(program) = env_path_value(env_val) {
        return program;
    }
    if let Some(program) = explicit.filter(|path| !path.as_os_str().is_empty()) {
        return program.to_path_buf();
    }
    for candidate in candidates {
        if path_exists(candidate) {
            return candidate.clone();
        }
    }
    PathBuf::from("whisper-cli")
}

/// Pure model resolver (design §4.2), factored like
/// [`resolve_program_with`]. Order: a non-empty `configured` path (the
/// request-or-backend winner, selected by the caller) verbatim — the
/// caller gates it with `is_file`, so a configured-but-missing model is
/// `ModelMissing` and never falls through — else the env value when it
/// is an existing file, else the first existing bundled candidate, else
/// `None`.
fn resolve_model_with(
    configured: Option<&Path>,
    env_val: Option<OsString>,
    candidates: &[PathBuf],
    path_exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(model) = configured.filter(|path| !path.as_os_str().is_empty()) {
        return Some(model.to_path_buf());
    }
    if let Some(model) = env_path_value(env_val) {
        if path_exists(&model) {
            return Some(model);
        }
    }
    candidates
        .iter()
        .find(|candidate| path_exists(candidate.as_path()))
        .cloned()
}

/// Resolve the `whisper-cli` program with no backend-explicit value:
/// `$OPENREEL_WHISPER_CLI` when set and non-blank, else the first
/// existing beside-exe candidate (`resources/<name>`, then flat
/// `<name>`; see [`bundled_program_candidates`]), else the bare name
/// `"whisper-cli"` (found on `PATH` by the OS).
pub fn resolve_program() -> PathBuf {
    resolve_program_with(
        None,
        std::env::var_os(WHISPER_CLI_ENV_VAR),
        &bundled_program_candidates_for_current_exe(),
        |path| path.is_file(),
    )
}

/// Validate that `path` looks like a ggml Whisper model file and return
/// its size in bytes.
///
/// This is a deliberately tiny header check only, **not** a full parse:
/// it confirms `path` is an existing regular file, that the file is
/// non-empty, and that its first four bytes are the ggml magic
/// `b"ggml"`. It does not parse (or validate) the hparams, vocabulary,
/// or weights that follow the magic, so a truncated or otherwise
/// corrupt file carrying the magic still passes here; whisper-cli
/// remains the authority that rejects such files at spawn time.
///
/// Errors name `path` and never panic, including on short reads (a
/// file shorter than four bytes is an `Err` reporting the hex of the
/// bytes that were found):
/// - missing/unreadable path, or a path that is not a regular file:
///   `Err` naming `path`;
/// - zero-length file: `Err` naming `path` and saying it is `empty`;
/// - first four bytes not `b"ggml"` (or fewer bytes available):
///   `Err` naming `path` and the found header bytes as hex.
pub fn validate_whisper_model_file(path: &Path) -> Result<u64, String> {
    use std::io::Read as _;

    let metadata = fs::metadata(path).map_err(|error| {
        format!(
            "Whisper model file not found or unreadable: {}: {error}",
            path.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "Whisper model file is not a regular file: {}",
            path.display()
        ));
    }
    let size = metadata.len();
    if size == 0 {
        return Err(format!(
            "Whisper model file is empty: {}",
            path.display()
        ));
    }

    let mut file = fs::File::open(path).map_err(|error| {
        format!(
            "Whisper model file not found or unreadable: {}: {error}",
            path.display()
        )
    })?;
    // Read up to the 4 magic bytes without panicking on a short read
    // (e.g. a 1-3 byte file, or one truncated after the metadata
    // check): accumulate until 4 bytes, end-of-file, or a real error.
    let mut header = [0u8; 4];
    let mut read = 0usize;
    while read < header.len() {
        match file.read(&mut header[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(format!(
                    "Whisper model file could not be read: {}: {error}",
                    path.display()
                ));
            }
        }
    }
    let found_hex: String = header[..read]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if read < header.len() {
        return Err(format!(
            "Whisper model file {} is too short for the ggml magic: \
             expected 4 bytes (hex 67676d6c, \"ggml\"), found {read} byte(s) (hex: {found_hex})",
            path.display()
        ));
    }
    if header != *b"ggml" {
        return Err(format!(
            "Whisper model file {} does not start with the ggml magic: \
             expected hex 67676d6c (\"ggml\"), found hex: {found_hex}",
            path.display()
        ));
    }
    Ok(size)
}

/// Boolean shortcut for [`validate_whisper_model_file`]: `true` iff
/// `path` passes that (tiny ggml-header) check. See that function for
/// exactly what is — and is not — validated.
pub fn whisper_model_file_ok(path: &Path) -> bool {
    validate_whisper_model_file(path).is_ok()
}

/// Display name for a Whisper model path (T2084): the path's
/// `file_name`, converted lossily (`to_string_lossy`) and trimmed of
/// surrounding whitespace — so `models/ggml-tiny.bin` displays as
/// `ggml-tiny.bin` and a padded `"  ggml-base.bin  "` file name
/// displays without its padding. An empty path, a path with no
/// `file_name` (e.g. a root `/` or `..`), or a `file_name` that trims
/// to empty yields exactly `"No model selected"`. Pure; no filesystem
/// access.
pub fn whisper_model_display_name(model_path: &Path) -> String {
    let Some(file_name) = model_path.file_name() else {
        return "No model selected".to_string();
    };
    let file_name = file_name.to_string_lossy();
    let trimmed = file_name.trim();
    if trimmed.is_empty() {
        "No model selected".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Whether a model path names the bundled tiny model (T2084): `true`
/// iff the same trimmed, lossy `file_name` used by
/// [`whisper_model_display_name`] equals
/// [`DEFAULT_WHISPER_MODEL_FILENAME`] (`"ggml-tiny.bin"`, T1907) —
/// case-sensitive, so `GGML-TINY.BIN` is not tiny. An empty path or a
/// path with no `file_name` is never tiny (its display name is
/// `"No model selected"`). Pure; no filesystem access.
pub fn whisper_model_is_tiny(model_path: &Path) -> bool {
    whisper_model_display_name(model_path) == DEFAULT_WHISPER_MODEL_FILENAME
}

/// Engine label for a configured backend (T2131): exactly
/// `"whisper.cpp · {display}"`, where `{display}` is
/// [`whisper_model_display_name`] applied to `backend.model_path` when
/// it is `Some` — so `models/ggml-tiny.bin` labels as
/// `"whisper.cpp · ggml-tiny.bin"` and a `Some` path with no usable
/// `file_name` (empty, `/`, `..`) labels with that helper's
/// `"No model selected"` fallback verbatim. When `model_path` is
/// `None` the label is exactly `"whisper.cpp · no model"`. Only the
/// backend's own `model_path` field is consulted — no
/// `$OPENREEL_WHISPER_MODEL`/bundled discovery-resolution rung (see
/// `resolve_model`) — and `program`, `word_timings`, and `threads`
/// never appear in the label. Pure; no filesystem access.
pub fn whisper_engine_label(backend: &WhisperSidecarBackend) -> String {
    match backend.model_path.as_deref() {
        Some(model_path) => format!("whisper.cpp · {}", whisper_model_display_name(model_path)),
        None => "whisper.cpp · no model".to_string(),
    }
}

/// Display label for a whisper-cli `-l` language code (T2163): the
/// code is trimmed and matched case-insensitively against the
/// documented offered list — `"auto"` and `""` (blank) label as
/// `"Auto-detect"`, and `en`/`es`/`de`/`fr`/`ja`/`zh`/`ko`/`pt`/`it`/
/// `ru`/`ar`/`hi` label as their standard full names
/// (`"English"`/`"Spanish"`/`"German"`/`"French"`/`"Japanese"`/
/// `"Chinese"`/`"Korean"`/`"Portuguese"`/`"Italian"`/`"Russian"`/
/// `"Arabic"`/`"Hindi"`). This file has no language-code const/preset
/// list, so this documented list is the offered set. Any other
/// (unknown) code echoes the trimmed code unchanged, with its
/// original case preserved. Pure.
pub fn whisper_language_label(code: &str) -> String {
    let trimmed = code.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "" | "auto" => "Auto-detect".to_string(),
        "en" => "English".to_string(),
        "es" => "Spanish".to_string(),
        "de" => "German".to_string(),
        "fr" => "French".to_string(),
        "ja" => "Japanese".to_string(),
        "zh" => "Chinese".to_string(),
        "ko" => "Korean".to_string(),
        "pt" => "Portuguese".to_string(),
        "it" => "Italian".to_string(),
        "ru" => "Russian".to_string(),
        "ar" => "Arabic".to_string(),
        "hi" => "Hindi".to_string(),
        _ => trimmed.to_string(),
    }
}

/// Pre-transcription preflight (T1986): validate `model_path` with
/// [`validate_whisper_model_file`] (T1838) and normalize `threads` with
/// the same `normalized_threads` clamp used by
/// [`WhisperSidecarBackend::with_threads`] and every argv builder
/// (T1685), returning the *effective* thread count.
///
/// The model size reported by the validator is discarded — this is a
/// pass/fail gate, not a size query. Model errors are mapped verbatim
/// behind a `model: ` prefix so callers can classify failures by that
/// prefix while keeping the path/hex detail from the validator:
/// `Err("model: Whisper model file …")` covers a missing/unreadable or
/// non-regular path, an empty file, and a bad/short ggml header. The
/// model is checked first and thread normalization cannot fail, so any
/// `Err` is a model error regardless of `threads`.
///
/// Effective threads follow the `with_threads` default semantics,
/// returned as a bare `u32`: `None` and `Some(0)` both yield `0`, which
/// means *use the default* — pass it back through
/// [`WhisperSidecarBackend::with_threads`] (where `0` stores `None`) or
/// treat `0` as "omit `-t`" and let whisper-cli apply its own internal
/// default (4 threads; see [`default_threads`]). `Some(n)` with
/// `1..=1024` yields `n`; values above 1024 clamp to 1024. A returned
/// `0` is never a literal `-t 0`.
///
/// This performs no spawn, no `whisper-cli` program check, and no model
/// discovery/resolution — `model_path` is taken verbatim, and beyond
/// the validator's ggml-magic header check a corrupt-beyond-the-header
/// file still passes here (whisper-cli remains the spawn-time
/// authority; see [`validate_whisper_model_file`]). Never panics on a
/// bad path.
pub fn transcribe_preflight(model_path: &Path, threads: Option<u32>) -> Result<u32, String> {
    validate_whisper_model_file(model_path).map_err(|error| format!("model: {error}"))?;
    Ok(normalized_threads(threads).unwrap_or(0))
}

/// [`transcribe_preflight`] for a configured [`WhisperSidecarBackend`]
/// (T1986): validate the effective model and return the backend's
/// effective thread count (same `0`-means-default semantics and
/// `model: ` error prefix as [`transcribe_preflight`]).
///
/// The effective model mirrors the request-over-backend order in
/// `resolve_model`: a non-empty explicit `model` wins verbatim; an
/// empty `model` falls back to the backend's `model_path` when it is
/// `Some` and non-empty; with neither, the empty path is validated and
/// fails with the usual `model: ` error. The effective threads are the
/// backend's `threads` field, re-normalized via `normalized_threads`,
/// so even a struct-literal `Some(0)` / `Some(9999)` yields `0` /
/// `1024` instead of leaking an invalid `-t` value. The backend is
/// only borrowed — nothing is mutated, resolved via the
/// env/bundled discovery rungs, or spawned.
pub fn preflight_with_backend(
    backend: &WhisperSidecarBackend,
    model: &Path,
) -> Result<u32, String> {
    let effective_model = if model.as_os_str().is_empty() {
        backend
            .model_path
            .as_ref()
            .filter(|path| !path.as_os_str().is_empty())
            .cloned()
            .unwrap_or_else(|| model.to_path_buf())
    } else {
        model.to_path_buf()
    };
    transcribe_preflight(&effective_model, backend.threads)
}

/// Unique temp *output prefix* for one run: `openreel-whisper-<pid>-<n>`
/// under the OS temp dir (`<n>` is a per-process counter). whisper-cli
/// appends `.json` to the `-of` prefix, so the run reads/removes
/// `<prefix>.json` (see `json_path_for_prefix`).
fn unique_output_prefix() -> PathBuf {
    let n = TEMP_OUTPUT_COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!("openreel-whisper-{}-{n}", std::process::id()))
}

/// JSON output path for a whisper-cli `-of` output prefix (T2112):
/// whisper-cli appends `.json` to the whole `-of` prefix (see the
/// argv builders, which pass the prefix verbatim after `-of`), so the
/// JSON lands beside the prefix as `<prefix>.json`. This is a literal
/// append to the prefix's `file_name`, *not* `set_extension`: a
/// dotted prefix such as `a.b` yields `a.b.json`, whereas
/// `set_extension("json")` would replace `b` and yield `a.json`. A
/// prefix with no `file_name` (e.g. `""`, `/`, or `..`) falls back to
/// `parent.join(".json")` — bare `.json` when there is no parent —
/// as documented in [`append_output_suffix`]. Pure; no filesystem
/// access.
pub fn whisper_output_json_path(output_prefix: &Path) -> PathBuf {
    append_output_suffix(output_prefix, ".json")
}

/// Text output path for a whisper-cli `-of` output prefix (T2112):
/// the `.txt` counterpart of [`whisper_output_json_path`]. The same
/// literal-append rule applies — `a.b` yields `a.b.txt`, never
/// `a.txt` — and a prefix with no `file_name` falls back to
/// `parent.join(".txt")` (bare `.txt` when there is no parent). Pure;
/// no filesystem access.
pub fn whisper_output_text_path(output_prefix: &Path) -> PathBuf {
    append_output_suffix(output_prefix, ".txt")
}

/// Append `suffix` (including its leading `.`) to the whole of
/// `output_prefix`'s `file_name`, keeping it beside the prefix under
/// the same parent. Appending — rather than `set_extension`, which
/// replaces any existing extension — matches whisper-cli's `-of`
/// semantics for dotted prefixes: `a.b` -> `a.b.json`, never
/// `a.json`. A prefix with no `file_name` (empty, a root, or a
/// trailing `..`) cannot be appended to, so it falls back to
/// `parent.join(suffix)` (e.g. `out/..` -> `out/.json`), or to the
/// bare suffix when there is no parent (e.g. `/` -> `.json`).
fn append_output_suffix(output_prefix: &Path, suffix: &str) -> PathBuf {
    match output_prefix.file_name() {
        Some(file_name) => {
            let mut appended = file_name.to_os_string();
            appended.push(suffix);
            output_prefix
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(appended)
        }
        None => output_prefix
            .parent()
            .map(|parent| parent.join(suffix))
            .unwrap_or_else(|| PathBuf::from(suffix)),
    }
}

/// The `.json` path whisper-cli writes for output prefix `prefix`
/// (see [`whisper_output_json_path`]).
fn json_path_for_prefix(prefix: &Path) -> PathBuf {
    whisper_output_json_path(prefix)
}

/// Whisper sidecar backend: spawns [`Self::program`] (default:
/// [`resolve_program`]; `$OPENREEL_WHISPER_CLI` still wins over it at
/// spawn time — see `effective_program`) with [`Self::model_path`] as
/// the fallback model when a request does not name one.
#[derive(Debug, Clone, PartialEq)]
pub struct WhisperSidecarBackend {
    /// `whisper-cli` program (path or bare `PATH` name). A non-empty
    /// value is backend-explicit: honored verbatim (second rung, after
    /// the env var) and never overridden by a bundled candidate.
    pub program: PathBuf,
    /// Fallback ggml model file; requests override it via
    /// `TranscribeRequest::model_path`.
    pub model_path: Option<PathBuf>,
    /// Request per-word timings: `false` (default) spawns with `-oj`
    /// exactly as before this field existed; `true` spawns with `-ojf`
    /// in the same argv position and parses word timings (kept only by
    /// [`Self::transcribe_with_words`]; the [`Transcriber`] path drops
    /// them — see the module docs).
    pub word_timings: bool,
    /// Explicit whisper-cli thread count (`-t <n>`, T1685): `None`
    /// (the default) omits `-t` entirely, so whisper-cli applies its
    /// own internal default (4 threads per the T1084 audit correction)
    /// and the spawned argv stays byte-identical to the pre-threads
    /// behavior. `Some(n)` emits `-t n` immediately after `-l <lang>`
    /// and before `-oj`/`-ojf`. Prefer [`Self::with_threads`] to set
    /// it (0 means default → `None`, values clamp to `1..=1024`); the
    /// argv builders re-normalize either way. There is no per-request
    /// override — [`TranscribeRequest`] has no threads field — so this
    /// backend-level setting is the only knob. [`default_threads`]
    /// gives the host core count as an explicit-value suggestion.
    pub threads: Option<u32>,
}

impl WhisperSidecarBackend {
    /// Backend with the resolved default program (see
    /// [`resolve_program`]) and no fallback model. The resolution is
    /// captured at construction (design §4.2 pinning caveat): a
    /// long-lived backend built before a bundled file appears will not
    /// re-probe beside-exe candidates — the transcript panel constructs
    /// a fresh backend per Transcribe click, so users are unaffected.
    pub fn new() -> Self {
        Self {
            program: resolve_program(),
            model_path: None,
            word_timings: false,
            threads: None,
        }
    }

    /// Builder: set the `whisper-cli` program (path or bare `PATH` name).
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Builder: set the fallback model file used when a request does not
    /// name one.
    pub fn with_model(mut self, model_path: impl Into<PathBuf>) -> Self {
        self.model_path = Some(model_path.into());
        self
    }

    /// Builder: toggle word-timings mode. `true` switches the spawned
    /// argv from `-oj` to `-ojf` (same position) and makes
    /// [`Self::transcribe_with_words`] return measured per-word times;
    /// `false` (the default) keeps the plain `-oj` argv byte-identical
    /// to the pre-word-timings behavior. Note the [`Transcriber`]
    /// `transcribe` path always returns plain [`TranscriptSegment`]s
    /// (which carry no words), so in word mode it parses and validates
    /// the word timings and then drops them.
    pub fn with_word_timings(mut self, word_timings: bool) -> Self {
        self.word_timings = word_timings;
        self
    }

    /// Builder: set the explicit `whisper-cli` thread count (`-t <n>`,
    /// T1685). `0` means "use the default" and is stored as `None`, so
    /// no `-t` is emitted and whisper-cli's own default (4 per the
    /// T1084 audit correction) applies; any value above 1024 is
    /// clamped to 1024. `None` (the default until this is called) and
    /// `with_threads(0)` therefore produce byte-identical argv. For a
    /// host-sized explicit value, pass [`default_threads`].
    pub fn with_threads(mut self, threads: u32) -> Self {
        self.threads = normalized_threads(Some(threads));
        self
    }

    /// Host-suggested explicit thread count — see the free
    /// [`default_threads`] function (kept here as a convenience alias).
    pub fn default_threads() -> u32 {
        default_threads()
    }

    /// Effective program to spawn, in design §4.2 order:
    /// `$OPENREEL_WHISPER_CLI` (re-read here, so it beats a
    /// backend-explicit `program`) > `self.program` verbatim (an empty
    /// field, e.g. from a struct literal, counts as no explicit value)
    /// > bundled beside-exe candidates > bare `"whisper-cli"`. No other
    /// re-resolution happens: an explicit bare `"whisper-cli"` keeps its
    /// `PATH` intent instead of being silently overridden by a bundled
    /// file that appeared after construction.
    fn effective_program(&self) -> PathBuf {
        resolve_program_with(
            Some(self.program.as_path()),
            std::env::var_os(WHISPER_CLI_ENV_VAR),
            &bundled_program_candidates_for_current_exe(),
            |path| path.is_file(),
        )
    }

    /// Resolve the model for `req` (already sanitized by the caller):
    /// the request's `model_path` first, else this backend's, else
    /// `$OPENREEL_WHISPER_MODEL` / the bundled ggml-tiny candidates —
    /// the last two rungs are reached only when nothing is configured
    /// and only when the file exists (see `resolve_model_with`). A
    /// configured winner must be an existing file; a
    /// configured-but-missing path is `ModelMissing` naming it and never
    /// falls through to the env/bundled rungs (research §4).
    fn resolve_model(
        &self,
        req: &TranscribeRequest,
    ) -> Result<PathBuf, TranscribeError> {
        let configured = req
            .model_path
            .as_ref()
            .filter(|path| !path.trim().is_empty())
            .map(|path| PathBuf::from(path.as_str()))
            .or_else(|| {
                self.model_path
                    .as_ref()
                    .filter(|path| !path.as_os_str().is_empty())
                    .cloned()
            });
        let candidate = resolve_model_with(
            configured.as_deref(),
            std::env::var_os(WHISPER_MODEL_ENV_VAR),
            &bundled_model_candidates_for_current_exe(),
            |path| path.is_file(),
        );
        let Some(model) = candidate else {
            return Err(TranscribeError::ModelMissing(format!(
                "no Whisper model configured: set model_path on the request or the \
                 backend, set OPENREEL_WHISPER_MODEL, or place {} in \
                 resources/models/ beside the app (expected a ggml Whisper model file)",
                DEFAULT_WHISPER_MODEL_FILENAME
            )));
        };
        if model.is_file() {
            Ok(model)
        } else {
            Err(TranscribeError::ModelMissing(format!(
                "Whisper model file not found: {}",
                model.display()
            )))
        }
    }
}

impl Default for WhisperSidecarBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// Normalize a request language for the whisper-cli `-l` flag
/// (T2371): `TranscribeRequest::language` is a BCP-47 override and
/// the settings/panel layers preserve case verbatim, but whisper-cli
/// only accepts its ISO-639-1 codes (`en`, `de`, …) plus `auto` and
/// rejects anything else (e.g. a regional tag) as an unknown
/// language, failing the whole spawn. So: trim, take the primary
/// subtag before the first `-`/`_` (`en-US` -> `en`, `pt_BR` -> `pt`,
/// `zh-Hans-CN` -> `zh`), and lowercase it (`DE` -> `de`, `AUTO` ->
/// `auto`). `None`, blank, and an empty primary (`-US`) become
/// `"auto"`. Plain codes (`de`, `auto`) pass through unchanged
/// (modulo case). Pure.
fn normalized_cli_language(language: Option<&str>) -> String {
    let Some(language) = language else {
        return "auto".to_string();
    };
    let primary = language
        .trim()
        .split(|c| c == '-' || c == '_')
        .next()
        .unwrap_or("")
        .trim();
    if primary.is_empty() {
        "auto".to_string()
    } else {
        primary.to_ascii_lowercase()
    }
}

/// Shared core of the `build_whisper_args*` builders: `-m <model> -f
/// <wav> -l <lang|auto>` plus an optional `-t <n>` (only when
/// `normalized_threads(threads)` is `Some`, T1685 — immediately after
/// `-l <lang|auto>`, before the JSON-mode flag) plus the JSON-mode
/// flag — `-oj`, or `-ojf` in the *same position* when `word_timings`
/// is set (see the module docs). `None` / `Some(0)` emit no `-t`, so
/// the argv stays byte-identical to the pre-threads form. Pure; `req`
/// is sanitized internally.
fn build_whisper_args_inner(
    req: &TranscribeRequest,
    model: &Path,
    word_timings: bool,
    threads: Option<u32>,
) -> Vec<OsString> {
    let req = req.sanitized();
    let language = normalized_cli_language(req.language.as_deref());
    let mut args = vec![
        OsString::from("-m"),
        model.as_os_str().to_os_string(),
        OsString::from("-f"),
        OsString::from(req.wav_path.as_str()),
        OsString::from("-l"),
        OsString::from(language),
    ];
    if let Some(threads) = normalized_threads(threads) {
        args.push(OsString::from("-t"));
        args.push(OsString::from(threads.to_string()));
    }
    args.push(OsString::from(if word_timings { "-ojf" } else { "-oj" }));
    args
}

/// Build the exact `whisper-cli` argv for `req` + `model` *without* an
/// output prefix: `-m <model> -f <wav> -l <lang|auto> -oj` (see the
/// module docs for each flag). Without `-of`, whisper-cli writes
/// `<wav>.json` next to the input — a side effect spawned runs must
/// avoid, so [`Transcriber::transcribe`] uses
/// [`build_whisper_args_with_output`], which appends
/// `-of <output_prefix>`; prefer that for any real spawn. This is the
/// plain (`-oj`) form; for the word-timings (`-ojf`) form see
/// [`build_whisper_args_with_word_timings`].
pub fn build_whisper_args(req: &TranscribeRequest, model: &Path) -> Vec<OsString> {
    build_whisper_args_inner(req, model, false, None)
}

/// [`build_whisper_args`] with an explicit thread count (T1685):
/// `-t <n>` immediately after `-l <lang|auto>` and before `-oj`, only
/// when `threads` normalizes to `Some(n)` (`Some(0)` → omitted, values
/// >1024 clamped; see `normalized_threads`). `None` is byte-identical
/// to [`build_whisper_args`]. Pure.
pub fn build_whisper_args_with_threads(
    req: &TranscribeRequest,
    model: &Path,
    threads: Option<u32>,
) -> Vec<OsString> {
    build_whisper_args_inner(req, model, false, threads)
}

/// [`build_whisper_args`] with the JSON-mode flag chosen by
/// `word_timings`: `-ojf` instead of `-oj` (same position, immediately
/// after `-l <lang|auto>` — or after `-t <n>` when threads are set, see
/// [`build_whisper_args_with_word_timings_and_threads`]) when set,
/// `-oj` otherwise. Pure.
pub fn build_whisper_args_with_word_timings(
    req: &TranscribeRequest,
    model: &Path,
    word_timings: bool,
) -> Vec<OsString> {
    build_whisper_args_inner(req, model, word_timings, None)
}

/// [`build_whisper_args_with_word_timings`] with an explicit thread
/// count (T1685): `-t <n>` after `-l <lang|auto>`, before `-oj`/`-ojf`,
/// only when `threads` normalizes to `Some(n)`. `None` is byte-identical
/// to [`build_whisper_args_with_word_timings`]. Pure.
pub fn build_whisper_args_with_word_timings_and_threads(
    req: &TranscribeRequest,
    model: &Path,
    word_timings: bool,
    threads: Option<u32>,
) -> Vec<OsString> {
    build_whisper_args_inner(req, model, word_timings, threads)
}

/// [`build_whisper_args`] plus `-of <output_prefix>` (whisper-cli appends
/// `.json` to the prefix) — the full argv [`Transcriber::transcribe`]
/// spawns in plain mode, in this order: `-m <model> -f <wav> -l
/// <lang|auto> -oj -of <prefix>` (research §3.2 arg list; `-l auto`
/// because the CLI defaults to `en`). Pure; `req` is sanitized
/// internally, so padded/blank struct-literal fields behave like
/// constructor-built ones.
pub fn build_whisper_args_with_output(
    req: &TranscribeRequest,
    model: &Path,
    output_prefix: &Path,
) -> Vec<OsString> {
    build_whisper_args_with_output_and_word_timings(req, model, output_prefix, false)
}

/// [`build_whisper_args_with_output`] with an explicit thread count
/// (T1685): `-t <n>` after `-l <lang|auto>`, before `-oj`/`-of`, only
/// when `threads` normalizes to `Some(n)`. `None` is byte-identical to
/// [`build_whisper_args_with_output`]. Pure.
pub fn build_whisper_args_with_output_and_threads(
    req: &TranscribeRequest,
    model: &Path,
    output_prefix: &Path,
    threads: Option<u32>,
) -> Vec<OsString> {
    build_whisper_args_with_output_and_word_timings_and_threads(
        req,
        model,
        output_prefix,
        false,
        threads,
    )
}

/// [`build_whisper_args_with_output`] with the JSON-mode flag chosen by
/// `word_timings` (`-ojf` in place of `-oj`, same position, when set)
/// — the full argv the backend spawns in threads-less mode, including
/// [`WhisperSidecarBackend::transcribe_with_words`] with no explicit
/// threads. Pure.
pub fn build_whisper_args_with_output_and_word_timings(
    req: &TranscribeRequest,
    model: &Path,
    output_prefix: &Path,
    word_timings: bool,
) -> Vec<OsString> {
    build_whisper_args_with_output_and_word_timings_and_threads(
        req,
        model,
        output_prefix,
        word_timings,
        None,
    )
}

/// Full argv builder (T1685): [`build_whisper_args_with_output_and_word_timings`]
/// plus an explicit thread count — `-t <n>` immediately after
/// `-l <lang|auto>` and before `-oj`/`-ojf`, only when `threads`
/// normalizes to `Some(n)` (`Some(0)` → omitted, >1024 clamped). This
/// is the argv the backend actually spawns (with its own `threads`),
/// in this order: `-m <model> -f <wav> -l <lang|auto> [-t <n>] -oj|-ojf
/// -of <prefix>`. `None` is byte-identical to
/// [`build_whisper_args_with_output_and_word_timings`]. Pure.
pub fn build_whisper_args_with_output_and_word_timings_and_threads(
    req: &TranscribeRequest,
    model: &Path,
    output_prefix: &Path,
    word_timings: bool,
    threads: Option<u32>,
) -> Vec<OsString> {
    let mut args = build_whisper_args_inner(req, model, word_timings, threads);
    args.push(OsString::from("-of"));
    args.push(output_prefix.as_os_str().to_os_string());
    args
}

/// Build the `whisper-cli` argv for `backend` + `input` + `language`
/// (T2068): `-m <model> -f <input> -l <lang|auto> [-t <n>] -oj|-ojf`,
/// with no `-of` output prefix (see
/// [`build_whisper_args_with_output_and_word_timings_and_threads`] for
/// the form a real spawn appends `-of <prefix>` to). Pure: no spawn
/// and no filesystem/existence check on `input` or the model.
///
/// Model resolution is deliberately only the backend field: a `Some`
/// `backend.model_path` is used verbatim as `-m <model>`, while `None`
/// yields exactly `Err("whisper model not configured")`. This helper
/// does **not** resolve defaults — the `$OPENREEL_WHISPER_MODEL` /
/// bundled discovery rungs behind `resolve_model` (used by
/// `transcribe_with_words`) and `resolve_model_with` are a separate
/// step; a caller wanting them resolves there first and stores the
/// winner in `backend.model_path`.
///
/// The backend's `word_timings` selects the canonical builder: `true`
/// delegates to [`build_whisper_args_with_word_timings_and_threads`]
/// (`-ojf`), `false` to [`build_whisper_args_with_threads`] (`-oj`),
/// in the same argv position. `backend.threads` is passed through and
/// normalized by the builder (T1685: `None`/`Some(0)` omit `-t`,
/// values above 1024 clamp).
///
/// `language` is trimmed by [`TranscribeRequest::new`] sanitization,
/// with a blank value becoming `-l auto` in the builder. `input` is
/// converted with `to_string_lossy` because the builders consume the
/// WAV path as the `String` inside [`TranscribeRequest`] (the model,
/// by contrast, is passed to the builders as `&Path`); the builders'
/// `OsString` tokens are likewise returned lossily as `String`s.
pub fn transcribe_args_for_backend(
    backend: &WhisperSidecarBackend,
    input: &Path,
    language: &str,
) -> Result<Vec<String>, String> {
    let Some(model) = backend.model_path.as_deref() else {
        return Err("whisper model not configured".to_string());
    };
    let req = TranscribeRequest::new(
        input.to_string_lossy().into_owned(),
        Some(language.to_string()),
        None,
    );
    let args = if backend.word_timings {
        build_whisper_args_with_word_timings_and_threads(
            &req,
            model,
            backend.word_timings,
            backend.threads,
        )
    } else {
        build_whisper_args_with_threads(&req, model, backend.threads)
    };
    Ok(args
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<String>>())
}

/// One parsed whisper-cli segment together with its measured word
/// timings (word-timings mode, T1229): the segment itself plus one
/// `(text, start_sec, end_sec)` tuple per surviving word, in output
/// order. This shape exists because [`TranscriptSegment`] carries no
/// `words` field (`transcript.rs`; research gap G3), so this is how
/// `-ojf` word timings leave this module — see
/// [`WhisperSidecarBackend::transcribe_with_words`]. Segment
/// times/text are already sanitized by [`TranscriptSegment::new`];
/// word text is trimmed and word times are in seconds (converted from
/// the JSON shapes documented on [`parse_whisper_json_with_words`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentWithWords {
    /// The segment this entry's words belong to.
    pub segment: TranscriptSegment,
    /// `(text, start_sec, end_sec)` per surviving word, in output
    /// order.
    pub words: Vec<(String, f64, f64)>,
}

impl SegmentWithWords {
    /// Faithful constructor: fields are stored as given.
    pub fn new(segment: TranscriptSegment, words: Vec<(String, f64, f64)>) -> Self {
        Self { segment, words }
    }
}

fn invalid_whisper_json(detail: impl Into<String>) -> TranscribeError {
    TranscribeError::Failed(format!("invalid whisper-cli JSON: {}", detail.into()))
}

/// Same sanitize rule as `transcript.rs::sanitize_sec` (private
/// there): non-finite or non-positive times become `0.0`.
fn sanitize_word_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Word times, in seconds, for one word entry: `offsets: {from, to}`
/// in milliseconds (preferred, `/ 1000.0`), else numeric `start`/`end`
/// already in seconds. Missing/non-numeric times are
/// `Err(Failed(..))`.
fn word_times_sec(word: &serde_json::Value, key: &str) -> Result<(f64, f64), TranscribeError> {
    if let Some(offsets) = word.get("offsets") {
        let offsets = offsets.as_object().ok_or_else(|| {
            invalid_whisper_json(format!(
                "transcription entry {key} word offsets is not an object"
            ))
        })?;
        let from_ms = offsets
            .get("from")
            .and_then(serde_json::Value::as_f64)
            .filter(|ms| ms.is_finite())
            .ok_or_else(|| {
                invalid_whisper_json(format!(
                    "transcription entry {key} word offsets.from is missing or not a number"
                ))
            })?;
        let to_ms = offsets
            .get("to")
            .and_then(serde_json::Value::as_f64)
            .filter(|ms| ms.is_finite())
            .ok_or_else(|| {
                invalid_whisper_json(format!(
                    "transcription entry {key} word offsets.to is missing or not a number"
                ))
            })?;
        return Ok((from_ms / 1000.0, to_ms / 1000.0));
    }
    if word.get("start").is_some() || word.get("end").is_some() {
        let start = word
            .get("start")
            .and_then(serde_json::Value::as_f64)
            .filter(|sec| sec.is_finite())
            .ok_or_else(|| {
                invalid_whisper_json(format!(
                    "transcription entry {key} word start is missing or not a number"
                ))
            })?;
        let end = word
            .get("end")
            .and_then(serde_json::Value::as_f64)
            .filter(|sec| sec.is_finite())
            .ok_or_else(|| {
                invalid_whisper_json(format!(
                    "transcription entry {key} word end is missing or not a number"
                ))
            })?;
        return Ok((start, end));
    }
    Err(invalid_whisper_json(format!(
        "transcription entry {key} word is missing offsets"
    )))
}

/// Parse one transcription entry's word timings. The research does
/// not quote the `-ojf` word shape (see the module docs), so this is
/// deliberately tolerant:
///
/// - container: the entry's `result` array when the key is present,
///   else its `words` array; neither key yields an empty vec (so
///   plain `-oj` output parses). A present-but-non-array container is
///   `Err(Failed(..))`. Only the per-segment containers are read —
///   the top-level `result` object (`{"language": …}`) is untouched.
/// - word text: `word` when present, else `text`; missing or
///   non-string is `Err(Failed(..))`. Text is trimmed; blank words
///   are skipped.
/// - word times: see [`word_times_sec`]. Times go through the
///   `sanitize_word_sec` rule; words whose sanitized end is not after
///   their start are skipped.
fn parse_segment_words(
    entry: &serde_json::Value,
) -> Result<Vec<(String, f64, f64)>, TranscribeError> {
    let (key, raw) = if let Some(raw) = entry.get("result") {
        ("result", raw)
    } else if let Some(raw) = entry.get("words") {
        ("words", raw)
    } else {
        return Ok(Vec::new());
    };
    let words = raw.as_array().ok_or_else(|| {
        invalid_whisper_json(format!("transcription entry {key} is not an array"))
    })?;
    let mut parsed = Vec::new();
    for word in words {
        let text = word
            .get("word")
            .or_else(|| word.get("text"))
            .ok_or_else(|| {
                invalid_whisper_json(format!(
                    "transcription entry {key} word is missing word/text"
                ))
            })?
            .as_str()
            .ok_or_else(|| {
                invalid_whisper_json(format!(
                    "transcription entry {key} word text is not a string"
                ))
            })?;
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let (start_sec, end_sec) = word_times_sec(word, key)?;
        let start_sec = sanitize_word_sec(start_sec);
        let end_sec = sanitize_word_sec(end_sec);
        if end_sec <= start_sec {
            continue;
        }
        parsed.push((text.to_string(), start_sec, end_sec));
    }
    Ok(parsed)
}

/// Parse whisper-cli JSON into segments with their word timings.
///
/// Segment shape and errors are exactly [`parse_whisper_json`]'s
/// (research §3.2): an object with a `transcription` array whose
/// entries carry `offsets: {from, to}` in integer milliseconds plus a
/// `text` string; times convert as `ms / 1000.0`, text is trimmed,
/// `speaker` is always `None`, and blank-text / end<=start entries
/// are dropped via [`TranscriptSegment::new`] (their words drop with
/// them). Word timings follow the tolerant rules on
/// `parse_segment_words` — research §3.2 only says `-ojf` "adds
/// per-token entries" without quoting key names, so both the
/// per-segment `result` and `words` containers (and `word`/`text`
/// word-text keys, and `offsets` or `start`/`end` word times) are
/// accepted. Plain `-oj` JSON (no word containers) parses with empty
/// word lists. Every other shape violation is `Err(Failed(..))`; an
/// empty `transcription` array is `Ok(vec![])`. Pure.
pub fn parse_whisper_json_with_words(
    json: &str,
) -> Result<Vec<SegmentWithWords>, TranscribeError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|error| invalid_whisper_json(error.to_string()))?;
    let entries = value
        .get("transcription")
        .ok_or_else(|| invalid_whisper_json("missing transcription array"))?
        .as_array()
        .ok_or_else(|| invalid_whisper_json("transcription is not an array"))?;
    let mut segments = Vec::new();
    for entry in entries {
        let text = entry
            .get("text")
            .ok_or_else(|| invalid_whisper_json("transcription entry is missing text"))?
            .as_str()
            .ok_or_else(|| invalid_whisper_json("transcription entry text is not a string"))?;
        let offsets = entry
            .get("offsets")
            .ok_or_else(|| invalid_whisper_json("transcription entry is missing offsets"))?
            .as_object()
            .ok_or_else(|| {
                invalid_whisper_json("transcription entry offsets is not an object")
            })?;
        let from_ms = offsets
            .get("from")
            .and_then(serde_json::Value::as_f64)
            .filter(|ms| ms.is_finite())
            .ok_or_else(|| {
                invalid_whisper_json("transcription offsets.from is missing or not a number")
            })?;
        let to_ms = offsets
            .get("to")
            .and_then(serde_json::Value::as_f64)
            .filter(|ms| ms.is_finite())
            .ok_or_else(|| {
                invalid_whisper_json("transcription offsets.to is missing or not a number")
            })?;
        // Word shape errors fail the parse even for a segment that
        // `new` would drop, mirroring the offsets handling above.
        let words = parse_segment_words(entry)?;
        // `new` trims the text and drops blank / end<=start segments.
        if let Some(segment) = TranscriptSegment::new(from_ms / 1000.0, to_ms / 1000.0, text, None)
        {
            segments.push(SegmentWithWords { segment, words });
        }
    }
    Ok(segments)
}

/// Parse whisper-cli `-oj` JSON into segments.
///
/// Expected shape (research §3.2): an object with a `transcription`
/// array whose entries carry `offsets: {from, to}` in integer
/// milliseconds plus a `text` string; other fields (`timestamps`, …)
/// are ignored. Times convert as `ms / 1000.0`, text is trimmed, and
/// `speaker` is always `None` (the sidecar path does no
/// diarization). Blank-text entries and entries whose sanitized end is
/// not after their start are skipped via [`TranscriptSegment::new`];
/// every other shape violation (malformed JSON, missing/non-array
/// `transcription`, missing/non-string `text`, missing/non-numeric
/// `offsets.from`/`offsets.to`) is `Err(Failed(..))`. An empty
/// `transcription` array is `Ok(vec![])`. Pure.
///
/// Implemented via [`parse_whisper_json_with_words`] with the word
/// timings dropped, so `-ojf`-shaped input parses here too (a
/// malformed word array then fails the parse) and callers that need
/// the words should use that function (or
/// [`WhisperSidecarBackend::transcribe_with_words`]) directly.
pub fn parse_whisper_json(json: &str) -> Result<Vec<TranscriptSegment>, TranscribeError> {
    Ok(parse_whisper_json_with_words(json)?
        .into_iter()
        .map(|segment| segment.segment)
        .collect())
}

/// Merged transcript text (T2026): each segment's `text` trimmed,
/// blank segments dropped, and the survivors joined with a single
/// space. Only the ends of each segment are trimmed — internal
/// spacing (multiple spaces, tabs, newlines inside a segment) is
/// preserved verbatim. An empty slice, or one whose segments are all
/// blank, yields `""`. Pure.
pub fn merged_transcript_text(segments: &[TranscriptSegment]) -> String {
    segment_texts(segments).join(" ")
}

/// Trimmed, non-blank segment texts (T2026): one owned `String` per
/// segment whose `text` is non-blank after trimming, in order, with
/// only the ends trimmed (internal spacing preserved; see
/// [`merged_transcript_text`]). Empty/all-blank input yields an empty
/// vec. Pure.
pub fn segment_texts(segments: &[TranscriptSegment]) -> Vec<String> {
    segments
        .iter()
        .map(|segment| segment.text.trim())
        .filter(|text| !text.is_empty())
        .map(|text| text.to_string())
        .collect()
}

/// Speaker-only display label for a segment (T2063): delegates to
/// [`crate::transcript::segment_speaker_label`] (T1929), including its
/// [`crate::transcript::FALLBACK_SPEAKER_LABEL`] fallback when
/// `segment.speaker` is `None` or blank. Pure.
pub fn whisper_segment_speaker_label(segment: &TranscriptSegment) -> String {
    crate::transcript::segment_speaker_label(segment)
}

/// Format integer milliseconds as an SRT timestamp `HH:MM:SS,mmm`.
/// Negative input clamps to `00:00:00,000`. Hours are a minimum of two
/// digits and unbounded (values of 100+ hours expand past two digits).
pub fn format_srt_timestamp(ms: i64) -> String {
    let ms = ms.max(0);
    let h = ms / 3_600_000;
    let m = (ms / 60_000) % 60;
    let s = (ms / 1_000) % 60;
    let millis = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02},{millis:03}")
}

/// Format integer milliseconds as a WebVTT timestamp `HH:MM:SS.mmm`:
/// [`format_srt_timestamp`] with the comma separator replaced by a dot.
/// Negative input clamps to `00:00:00.000` (see that function).
pub fn format_vtt_timestamp(ms: i64) -> String {
    format_srt_timestamp(ms).replace(',', ".")
}

/// Parse an SRT (`HH:MM:SS,mmm`) or WebVTT (`HH:MM:SS.mmm`) timestamp
/// back into integer milliseconds; the inverse of
/// [`format_srt_timestamp`]/[`format_vtt_timestamp`]. Surrounding
/// whitespace is trimmed and either separator (comma or dot) is
/// accepted. The parse is strict: hours need at least two digits,
/// minutes/seconds exactly two digits and below 60, and the
/// millisecond field exactly three digits. Anything malformed —
/// including `""`, `"abc"`, `"1:2:3"`, or a value that overflows
/// `i64` milliseconds — yields `None`.
pub fn parse_srt_timestamp(text: &str) -> Option<i64> {
    fn digits(value: &str) -> Option<i64> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.parse().ok()
    }

    let text = text.trim();
    let separator = text.find(|c| c == ',' || c == '.')?;
    let (hms, millis_part) = text.split_at(separator);
    let millis_str = &millis_part[1..];
    if millis_str.len() != 3 {
        return None;
    }
    let millis = digits(millis_str)?;
    let mut parts = hms.split(':');
    let hours_str = parts.next()?;
    let minutes_str = parts.next()?;
    let seconds_str = parts.next()?;
    if parts.next().is_some() || hours_str.len() < 2 {
        return None;
    }
    if minutes_str.len() != 2 || seconds_str.len() != 2 {
        return None;
    }
    let hours = digits(hours_str)?;
    let minutes = digits(minutes_str)?;
    let seconds = digits(seconds_str)?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    hours
        .checked_mul(3_600_000)?
        .checked_add(minutes.checked_mul(60_000)?)?
        .checked_add(seconds.checked_mul(1_000)?)?
        .checked_add(millis)
}

impl WhisperSidecarBackend {
    /// Transcribe `req.wav_path` by spawning `whisper-cli` (see the
    /// module docs for the full flow) and keep the measured word
    /// timings. The spawned argv follows this backend's
    /// `word_timings` flag ([`Self::with_word_timings`]): `false`
    /// (default) spawns with `-oj` and every returned word list is
    /// empty; `true` spawns with `-ojf` in the same argv position and
    /// parses per-word times via [`parse_whisper_json_with_words`].
    /// When this backend's `threads` is `Some(n)` the argv also carries
    /// `-t <n>` between `-l <lang|auto>` and `-oj`/`-ojf` (T1685);
    /// `None` (the default) spawns the byte-identical threads-less argv.
    /// Failure mapping, checked in order: no/unusable model ->
    /// `ModelMissing` (before any spawn); no/unusable WAV ->
    /// `AudioMissing`; spawn `NotFound` ->
    /// `Failed("whisper-cli not found; set OPENREEL_WHISPER_CLI")`;
    /// other spawn errors / unreadable output JSON / malformed JSON ->
    /// `Failed` naming the cause; nonzero exit ->
    /// `Failed("whisper-cli exited <code>: <stderr tail>")` with the tail
    /// from `editor_core::ffmpeg::stderr_tail(.., 1600)`. The temp JSON
    /// is removed best-effort on every path after the spawn attempt —
    /// including parse failure. No timeout/cancellation in v1 (gap G1):
    /// this blocks until the child exits, so callers must not run it on
    /// the UI thread.
    pub fn transcribe_with_words(
        &self,
        req: &TranscribeRequest,
    ) -> Result<Vec<SegmentWithWords>, TranscribeError> {
        let req = req.sanitized();
        let model = self.resolve_model(&req)?;
        if req.wav_path.is_empty() {
            return Err(TranscribeError::AudioMissing(
                "no WAV file configured for transcription".to_string(),
            ));
        }
        if !Path::new(&req.wav_path).is_file() {
            return Err(TranscribeError::AudioMissing(format!(
                "audio file not found: {}",
                req.wav_path
            )));
        }

        let program = self.effective_program();
        let output_prefix = unique_output_prefix();
        let json_path = json_path_for_prefix(&output_prefix);
        let args = build_whisper_args_with_output_and_word_timings_and_threads(
            &req,
            &model,
            &output_prefix,
            self.word_timings,
            self.threads,
        );

        let mut command = Command::new(&program);
        command.args(&args).stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW, like the rest of the shell's spawns
            // (waveform.rs): a console-less GUI process must not flash
            // a terminal.
            command.creation_flags(0x0800_0000);
        }

        let result = match command.output() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(TranscribeError::Failed(
                    WHISPER_CLI_NOT_FOUND_MESSAGE.to_string(),
                ))
            }
            Err(error) => Err(TranscribeError::Failed(format!(
                "failed to run whisper-cli {}: {error}",
                program.display()
            ))),
            Ok(output) if !output.status.success() => {
                let code = output
                    .status
                    .code()
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                let tail =
                    editor_core::ffmpeg::stderr_tail(&String::from_utf8_lossy(&output.stderr), 1600);
                Err(TranscribeError::Failed(if tail.is_empty() {
                    format!("whisper-cli exited {code}")
                } else {
                    format!("whisper-cli exited {code}: {tail}")
                }))
            }
            Ok(_) => match fs::read_to_string(&json_path) {
                Ok(text) if self.word_timings => parse_whisper_json_with_words(&text),
                Ok(text) => parse_whisper_json(&text).map(|segments| {
                    segments
                        .into_iter()
                        .map(|segment| SegmentWithWords {
                            segment,
                            words: Vec::new(),
                        })
                        .collect()
                }),
                Err(error) => Err(TranscribeError::Failed(format!(
                    "whisper-cli succeeded but its JSON output was not readable at {}: {error}",
                    json_path.display()
                ))),
            },
        };

        // Best-effort temp cleanup on every post-spawn path (success,
        // parse failure, nonzero exit, unreadable output alike).
        let _ = fs::remove_file(&json_path);
        result
    }
}

impl Transcriber for WhisperSidecarBackend {
    fn name(&self) -> &str {
        "whisper-cli (sidecar)"
    }

    /// Transcribe via [`WhisperSidecarBackend::transcribe_with_words`],
    /// dropping the word timings: [`TranscriptSegment`] carries no
    /// `words` field, so in word-timings mode the words are parsed and
    /// validated (a malformed word array still fails the call) and
    /// then discarded. Callers that need the measured word times —
    /// e.g. a future panel wiring — should call
    /// [`WhisperSidecarBackend::transcribe_with_words`] on the
    /// concrete backend instead of going through this trait. In the
    /// default (`word_timings: false`) mode this is exactly the
    /// pre-word-timings behavior, argv included.
    fn transcribe(
        &self,
        req: &TranscribeRequest,
    ) -> Result<Vec<TranscriptSegment>, TranscribeError> {
        Ok(self
            .transcribe_with_words(req)?
            .into_iter()
            .map(|segment| segment.segment)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_args(parts: &[&str]) -> Vec<OsString> {
        parts.iter().map(OsString::from).collect()
    }

    fn string_args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// A real (tiny) file standing in for a ggml model: resolution only
    /// checks `is_file`, so the contents never reach a parser.
    fn temp_model_file() -> PathBuf {
        let mut path = unique_output_prefix();
        path.set_extension("bin");
        fs::write(&path, b"existence-check-only model placeholder").unwrap();
        path
    }

    /// A `.wav` path guaranteed not to exist (same unique naming).
    fn missing_wav_path() -> PathBuf {
        let mut path = unique_output_prefix();
        path.set_extension("wav");
        let _ = fs::remove_file(&path);
        path
    }

    #[test]
    fn builders_set_program_and_model_and_chain() {
        let backend = WhisperSidecarBackend::new()
            .with_program("custom-whisper-cli")
            .with_model("ggml-base.bin");
        assert_eq!(backend.program, PathBuf::from("custom-whisper-cli"));
        assert_eq!(backend.model_path, Some(PathBuf::from("ggml-base.bin")));

        let reversed = WhisperSidecarBackend::new()
            .with_model("ggml-tiny.bin")
            .with_program("/opt/whisper-cli");
        assert_eq!(reversed.program, PathBuf::from("/opt/whisper-cli"));
        assert_eq!(reversed.model_path, Some(PathBuf::from("ggml-tiny.bin")));

        // `new()` defaults to the env-resolved program with no model;
        // no test here mutates the environment, so this is stable.
        let fresh = WhisperSidecarBackend::new();
        assert_eq!(fresh.program, resolve_program());
        assert_eq!(fresh.model_path, None);
        assert!(!fresh.word_timings);
        // T1685: no explicit threads by default (whisper's own default).
        assert_eq!(fresh.threads, None);
        assert_eq!(WhisperSidecarBackend::default(), fresh);
    }

    #[test]
    fn word_timings_builder_defaults_false_and_toggles() {
        assert!(!WhisperSidecarBackend::new().word_timings);
        assert!(WhisperSidecarBackend::new().with_word_timings(true).word_timings);
        // Toggling back off restores the plain mode.
        assert!(!WhisperSidecarBackend::new()
            .with_word_timings(true)
            .with_word_timings(false)
            .word_timings);
    }

    #[test]
    fn threads_builder_defaults_none_zero_means_default_and_clamps() {
        // Default: no explicit threads (whisper applies its own default).
        assert_eq!(WhisperSidecarBackend::new().threads, None);
        // 0 means "use the default" -> None, never Some(0).
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(0).threads,
            None
        );
        // Switching back to 0 restores the default after a set value.
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(8).with_threads(0).threads,
            None
        );
        // In-range values pass through; boundaries are kept verbatim.
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(1).threads,
            Some(1)
        );
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(4).threads,
            Some(4)
        );
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(1024).threads,
            Some(1024)
        );
        // Above the cap clamps to 1024.
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(1025).threads,
            Some(1024)
        );
        assert_eq!(
            WhisperSidecarBackend::new().with_threads(u32::MAX).threads,
            Some(1024)
        );
        // Chaining composes with the other builders in any order...
        let backend = WhisperSidecarBackend::new()
            .with_threads(6)
            .with_word_timings(true)
            .with_model("ggml-base.bin");
        assert_eq!(backend.threads, Some(6));
        assert!(backend.word_timings);
        assert_eq!(backend.model_path, Some(PathBuf::from("ggml-base.bin")));
        // ...and `with_threads` does not disturb the default program.
        assert_eq!(backend.program, resolve_program());
    }

    #[test]
    fn default_threads_is_available_parallelism_clamped_in_range() {
        let expected = std::thread::available_parallelism()
            .map(|count| {
                u32::try_from(count.get())
                    .unwrap_or(1024)
                    .clamp(1, 1024)
            })
            .unwrap_or(4);
        assert_eq!(default_threads(), expected);
        assert_eq!(WhisperSidecarBackend::default_threads(), expected);
        assert!((1..=1024).contains(&default_threads()));
    }

    #[test]
    fn build_args_threads_golden_with_and_without() {
        let req = TranscribeRequest::new("clip.wav", Some("de".to_string()), None);
        // Without threads (None / pre-T1685 builders): byte-identical
        // to the existing goldens, `-t` absent everywhere.
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                None
            ),
            os_args(&["-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-oj"])
        );
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                None
            ),
            build_whisper_args(&req, Path::new("ggml-base.bin"))
        );
        assert_eq!(
            build_whisper_args_with_word_timings_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                true,
                None,
            ),
            os_args(&["-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-ojf"])
        );
        assert_eq!(
            build_whisper_args_with_output_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                None,
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-oj", "-of",
                "out-prefix"
            ])
        );
        assert_eq!(
            build_whisper_args_with_output_and_word_timings_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                true,
                None,
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-ojf", "-of",
                "out-prefix"
            ])
        );
        // With threads: `-t <n>` immediately after `-l <lang>`, before
        // `-oj`/`-ojf` (existing order `-m -f -l -oj -of` preserved).
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                Some(4)
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "4", "-oj"
            ])
        );
        assert_eq!(
            build_whisper_args_with_word_timings_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                true,
                Some(8),
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "8", "-ojf"
            ])
        );
        assert_eq!(
            build_whisper_args_with_output_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                Some(2),
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "2", "-oj",
                "-of", "out-prefix"
            ])
        );
        assert_eq!(
            build_whisper_args_with_output_and_word_timings_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                true,
                Some(8),
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "8", "-ojf",
                "-of", "out-prefix"
            ])
        );
    }

    #[test]
    fn build_args_threads_zero_omits_and_over_max_clamps() {
        let req = TranscribeRequest::new("clip.wav", Some("de".to_string()), None);
        // Some(0) means default: no `-t` at all, in every builder shape.
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                Some(0)
            ),
            build_whisper_args(&req, Path::new("ggml-base.bin"))
        );
        assert_eq!(
            build_whisper_args_with_output_and_word_timings_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                false,
                Some(0),
            ),
            build_whisper_args_with_output(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
            )
        );
        // Over-max values clamp to 1024 in argv; 1 stays 1.
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                Some(1025)
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "1024",
                "-oj"
            ])
        );
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                Some(u32::MAX)
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "1024",
                "-oj"
            ])
        );
        assert_eq!(
            build_whisper_args_with_threads(
                &req,
                Path::new("ggml-base.bin"),
                Some(1)
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "1", "-oj"
            ])
        );
    }

    #[test]
    fn resolve_program_prefers_non_blank_env_value() {
        // Pure-resolver form (T1347): the env value is injected, so no
        // test mutates the process environment (matching this file's
        // existing no-env-mutation pattern).
        let candidates = bundled_program_candidates(Path::new("exe-dir"));
        // Env wins verbatim (trimmed) over explicit and bundled alike.
        let custom = resolve_program_with(
            Some(Path::new("explicit-cli")),
            Some(OsString::from("  /opt/whisper-cli  ")),
            &candidates,
            |_| true,
        );
        assert_eq!(custom, PathBuf::from("/opt/whisper-cli"));

        // Blank/empty/unset env falls through to the explicit program,
        // and with no explicit program and no existing candidate, to
        // the bare `PATH` name.
        for env_val in [
            Some(OsString::from("   ")),
            Some(OsString::from("")),
            None,
        ] {
            assert_eq!(
                resolve_program_with(
                    Some(Path::new("explicit-cli")),
                    env_val.clone(),
                    &candidates,
                    |_| true,
                ),
                PathBuf::from("explicit-cli")
            );
            assert_eq!(
                resolve_program_with(None, env_val, &candidates, |_| false),
                PathBuf::from("whisper-cli")
            );
        }
    }

    #[test]
    fn resolve_program_order_explicit_then_resources_then_flat_then_path() {
        let candidates = bundled_program_candidates(Path::new("exe-dir"));
        // Explicit beats existing bundled files — even a bare name,
        // which keeps its `PATH` intent.
        assert_eq!(
            resolve_program_with(
                Some(Path::new("whisper-cli")),
                None,
                &candidates,
                |_| true,
            ),
            PathBuf::from("whisper-cli")
        );
        // An empty explicit counts as no explicit value.
        assert_eq!(
            resolve_program_with(Some(Path::new("")), None, &candidates, |_| true),
            candidates[0]
        );
        // Bundled `resources/` beats flat beside-exe; flat wins when
        // only it exists.
        assert_eq!(
            resolve_program_with(None, None, &candidates, |path| {
                candidates
                    .iter()
                    .any(|candidate| candidate.as_path() == path)
                    && path != candidates[0].as_path()
            }),
            candidates[1]
        );
        // Nothing exists anywhere -> bare `PATH` name.
        assert_eq!(
            resolve_program_with(None, None, &candidates, |_| false),
            PathBuf::from("whisper-cli")
        );
    }

    #[test]
    fn bundled_candidates_follow_design_layouts_beside_exe_dir() {
        let dir = Path::new("exe-dir");
        assert_eq!(
            bundled_program_candidates(dir),
            vec![
                dir.join("resources").join(sidecar_exe_name()),
                dir.join(sidecar_exe_name()),
            ]
        );
        assert_eq!(
            bundled_model_candidates(dir),
            vec![
                dir.join("resources").join("models").join("ggml-tiny.bin"),
                dir.join("models").join("ggml-tiny.bin"),
                dir.join("ggml-tiny.bin"),
            ]
        );
        assert_eq!(WHISPER_CLI_ENV_VAR, "OPENREEL_WHISPER_CLI");
        assert_eq!(WHISPER_MODEL_ENV_VAR, "OPENREEL_WHISPER_MODEL");
    }

    #[test]
    fn default_whisper_model_filename_is_ggml_tiny_bin() {
        // T1907: pin the public default; the resolution test above pins
        // the staged paths independently with the literal name.
        assert_eq!(DEFAULT_WHISPER_MODEL_FILENAME, "ggml-tiny.bin");
    }

    #[test]
    fn whisper_model_display_name_and_is_tiny_paths_table() {
        // T2084: (path, expected display name, expected is_tiny). The
        // display name is the trimmed, lossy `file_name`, or exactly
        // "No model selected" when there is none / it trims to empty;
        // is_tiny compares that same name to
        // DEFAULT_WHISPER_MODEL_FILENAME (case-sensitive).
        let cases: &[(&str, &str, bool)] = &[
            ("", "No model selected", false),
            ("   ", "No model selected", false),
            ("/", "No model selected", false),
            ("..", "No model selected", false),
            ("ggml-tiny.bin", "ggml-tiny.bin", true),
            ("models/ggml-tiny.bin", "ggml-tiny.bin", true),
            ("resources/models/ggml-tiny.bin", "ggml-tiny.bin", true),
            ("  ggml-tiny.bin  ", "ggml-tiny.bin", true),
            ("ggml-base.bin", "ggml-base.bin", false),
            ("models/ggml-small.en.bin", "ggml-small.en.bin", false),
            ("  ggml-base.bin  ", "ggml-base.bin", false),
            ("ggml-tiny.bin.bak", "ggml-tiny.bin.bak", false),
            ("GGML-TINY.BIN", "GGML-TINY.BIN", false),
            ("models/", "models", false),
        ];
        for (path, expected_display, expected_is_tiny) in cases {
            let path = Path::new(path);
            assert_eq!(
                whisper_model_display_name(path),
                *expected_display,
                "path: {path:?}"
            );
            assert_eq!(
                whisper_model_is_tiny(path),
                *expected_is_tiny,
                "path: {path:?}"
            );
        }
        // The tiny expectation is tied to the T1907 const itself.
        assert!(whisper_model_is_tiny(Path::new(DEFAULT_WHISPER_MODEL_FILENAME)));
    }

    #[test]
    fn whisper_engine_label_uses_model_display_name_or_no_model() {
        // T2131: all fields are `pub`, so fixtures are struct literals.
        // `Some` model: the label is `whisper.cpp · <display name>`,
        // with the display name taken from `whisper_model_display_name`
        // (T2084) — directory components dropped, padding trimmed.
        let backend = WhisperSidecarBackend {
            program: PathBuf::from("whisper-cli"),
            model_path: Some(PathBuf::from("models/ggml-tiny.bin")),
            word_timings: false,
            threads: None,
        };
        assert_eq!(whisper_engine_label(&backend), "whisper.cpp · ggml-tiny.bin");
        let backend = WhisperSidecarBackend {
            model_path: Some(PathBuf::from("resources/models/ggml-small.en.bin")),
            word_timings: true,
            threads: Some(4),
            ..backend
        };
        assert_eq!(
            whisper_engine_label(&backend),
            "whisper.cpp · ggml-small.en.bin"
        );
        // `program` / `word_timings` / `threads` never leak into the
        // label: only `model_path` is consulted.
        let padded = WhisperSidecarBackend {
            program: PathBuf::from("/opt/elsewhere/whisper-cli"),
            model_path: Some(PathBuf::from("  ggml-base.bin  ")),
            word_timings: true,
            threads: Some(9999),
        };
        assert_eq!(whisper_engine_label(&padded), "whisper.cpp · ggml-base.bin");
        // `Some` path with no usable file name: the display helper's
        // fallback is used verbatim.
        let backend = WhisperSidecarBackend {
            model_path: Some(PathBuf::new()),
            ..backend
        };
        assert_eq!(
            whisper_engine_label(&backend),
            "whisper.cpp · No model selected"
        );
        // `None` model: exactly the documented no-model label, with no
        // env/bundled discovery attempted.
        let backend = WhisperSidecarBackend {
            model_path: None,
            ..backend
        };
        assert_eq!(whisper_engine_label(&backend), "whisper.cpp · no model");
    }

    #[test]
    fn whisper_language_label_offered_unknown_and_blank_codes() {
        // T2163: every documented offered code labels with its
        // standard full name; matching trims and lowercases.
        for (code, expected) in [
            ("en", "English"),
            ("es", "Spanish"),
            ("de", "German"),
            ("fr", "French"),
            ("ja", "Japanese"),
            ("zh", "Chinese"),
            ("ko", "Korean"),
            ("pt", "Portuguese"),
            ("it", "Italian"),
            ("ru", "Russian"),
            ("ar", "Arabic"),
            ("hi", "Hindi"),
            (" EN ", "English"),
            ("Es", "Spanish"),
        ] {
            assert_eq!(whisper_language_label(code), expected, "code: {code:?}");
        }
        // Blank and `auto` (trimmed/case-insensitive) are auto-detect.
        for code in ["", "   ", "auto", " AUTO "] {
            assert_eq!(
                whisper_language_label(code),
                "Auto-detect",
                "code: {code:?}"
            );
        }
        // Unknown codes echo the trimmed code unchanged.
        assert_eq!(whisper_language_label(" tl "), "tl");
        assert_eq!(whisper_language_label("xx-YY"), "xx-YY");
    }

    #[test]
    fn resolve_model_order_configured_then_env_then_bundled() {
        let candidates = bundled_model_candidates(Path::new("exe-dir"));
        // Configured (request/backend winner) beats env and bundled...
        assert_eq!(
            resolve_model_with(
                Some(Path::new("configured.bin")),
                Some(OsString::from("env.bin")),
                &candidates,
                |_| true,
            ),
            Some(PathBuf::from("configured.bin"))
        );
        // ...and is returned verbatim even when it does not exist (the
        // caller then raises `ModelMissing`), never falling through.
        assert_eq!(
            resolve_model_with(
                Some(Path::new("missing.bin")),
                Some(OsString::from("env.bin")),
                &candidates,
                |_| false,
            ),
            Some(PathBuf::from("missing.bin"))
        );
        // An empty configured path counts as nothing configured.
        assert_eq!(
            resolve_model_with(Some(Path::new("")), None, &candidates, |_| true),
            Some(candidates[0].clone())
        );
        // Env (trimmed, existing file) beats bundled when nothing is
        // configured.
        assert_eq!(
            resolve_model_with(
                None,
                Some(OsString::from("  env.bin ")),
                &candidates,
                |_| true,
            ),
            Some(PathBuf::from("env.bin"))
        );
        // Env naming a non-file falls through to bundled `resources/`.
        assert_eq!(
            resolve_model_with(
                None,
                Some(OsString::from("env-missing.bin")),
                &candidates,
                |path| {
                    candidates
                        .iter()
                        .any(|candidate| candidate.as_path() == path)
                },
            ),
            Some(candidates[0].clone())
        );
        // Blank env + only the flat candidate exists -> flat beside-exe.
        assert_eq!(
            resolve_model_with(
                None,
                Some(OsString::from("   ")),
                &candidates,
                |path| path == candidates[2].as_path(),
            ),
            Some(candidates[2].clone())
        );
        // Nothing anywhere -> `None` (the caller raises `ModelMissing`).
        assert_eq!(
            resolve_model_with(None, None, &candidates, |_| false),
            None
        );
    }

    #[test]
    fn build_args_with_output_is_exact() {
        let req = TranscribeRequest::new("clip.wav", Some("de".to_string()), None);
        let args = build_whisper_args_with_output(
            &req,
            Path::new("ggml-base.bin"),
            Path::new("out-prefix"),
        );
        assert_eq!(
            args,
            os_args(&["-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-oj", "-of", "out-prefix"])
        );
    }

    #[test]
    fn build_args_word_timings_toggle_swaps_oj_for_ojf_same_position() {
        let req = TranscribeRequest::new("clip.wav", Some("de".to_string()), None);
        // Off: `-oj`, identical to the pre-word-timings argv.
        assert_eq!(
            build_whisper_args_with_word_timings(&req, Path::new("ggml-base.bin"), false),
            os_args(&["-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-oj"])
        );
        // On: `-ojf` replaces `-oj` immediately after `-l <lang>`.
        assert_eq!(
            build_whisper_args_with_word_timings(&req, Path::new("ggml-base.bin"), true),
            os_args(&["-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-ojf"])
        );
        // With an output prefix the flag stays in the same position,
        // before `-of`.
        assert_eq!(
            build_whisper_args_with_output_and_word_timings(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                true,
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-ojf", "-of",
                "out-prefix"
            ])
        );
        assert_eq!(
            build_whisper_args_with_output_and_word_timings(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                false,
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-oj", "-of",
                "out-prefix"
            ])
        );
    }

    #[test]
    fn build_args_without_language_uses_auto() {
        // `None` must become `-l auto`: whisper-cli defaults to `en`.
        let req = TranscribeRequest::new("clip.wav", None, None);
        let args = build_whisper_args(&req, Path::new("ggml-tiny.bin"));
        assert_eq!(
            args,
            os_args(&["-m", "ggml-tiny.bin", "-f", "clip.wav", "-l", "auto", "-oj"])
        );

        // A blank language in a struct literal sanitizes to `auto` too.
        let blank = TranscribeRequest {
            wav_path: "clip.wav".to_string(),
            language: Some("   ".to_string()),
            model_path: None,
        };
        let args = build_whisper_args(&blank, Path::new("ggml-tiny.bin"));
        assert_eq!(
            args,
            os_args(&["-m", "ggml-tiny.bin", "-f", "clip.wav", "-l", "auto", "-oj"])
        );
    }

    #[test]
    fn build_args_language_bcp47_and_case_normalize_for_cli() {
        // T2371: `TranscribeRequest.language` is BCP-47 and the
        // settings/panel layers preserve case verbatim, but
        // whisper-cli only accepts its lowercase ISO-639-1 codes (plus
        // `auto`) and rejects regional tags as unknown languages. The
        // shared builder core emits the lowercased primary subtag in
        // every builder shape; a blank/empty primary is `auto`.
        for (language, expected) in [
            ("en-US", "en"),
            ("pt-BR", "pt"),
            ("zh-Hans-CN", "zh"),
            ("DE", "de"),
            ("AUTO", "auto"),
            ("  fr-FR  ", "fr"),
            ("-US", "auto"),
        ] {
            let req = TranscribeRequest::new("clip.wav", Some(language.to_string()), None);
            assert_eq!(
                build_whisper_args_with_output(
                    &req,
                    Path::new("ggml-base.bin"),
                    Path::new("out-prefix"),
                ),
                os_args(&[
                    "-m", "ggml-base.bin", "-f", "clip.wav", "-l", expected, "-oj", "-of",
                    "out-prefix"
                ]),
                "language: {language:?}"
            );
        }

        // A padded struct-literal BCP-47 value normalizes the same
        // way in the full spawn shape (`-t`/`-ojf` unaffected).
        let req = TranscribeRequest {
            wav_path: "clip.wav".to_string(),
            language: Some(" ES-es ".to_string()),
            model_path: None,
        };
        assert_eq!(
            build_whisper_args_with_output_and_word_timings_and_threads(
                &req,
                Path::new("ggml-base.bin"),
                Path::new("out-prefix"),
                true,
                Some(2),
            ),
            os_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "es", "-t", "2", "-ojf", "-of",
                "out-prefix"
            ])
        );
    }

    #[test]
    fn transcribe_args_for_backend_uses_model_input_language_and_threads() {
        // Backend model + input + language land in `-m`/`-f`/`-l`, and
        // the backend's threads emit `-t` (after `-l`, before `-oj`).
        let backend = WhisperSidecarBackend::new()
            .with_model("ggml-base.bin")
            .with_threads(4);
        assert_eq!(
            transcribe_args_for_backend(&backend, Path::new("clip.wav"), "de").unwrap(),
            string_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "4", "-oj"
            ])
        );
        // No backend threads: `-t` is absent; a blank language is
        // sanitized by the delegated builder to `-l auto`.
        let backend = WhisperSidecarBackend::new().with_model("ggml-base.bin");
        assert_eq!(
            transcribe_args_for_backend(&backend, Path::new("clip.wav"), "  ").unwrap(),
            string_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "auto", "-oj"
            ])
        );
        // Threads are normalized by the builder (T1685), so even a
        // struct-literal over-max count clamps instead of leaking.
        let mut backend = WhisperSidecarBackend::new().with_model("ggml-base.bin");
        backend.threads = Some(9999);
        let args = transcribe_args_for_backend(&backend, Path::new("clip.wav"), "de").unwrap();
        assert!(args.contains(&"-t".to_string()), "{args:?}");
        assert!(args.contains(&"1024".to_string()), "{args:?}");
    }

    #[test]
    fn transcribe_args_for_backend_no_model_is_exact_err() {
        // `None` model_path: the exact documented error, with no
        // env/bundled default resolution attempted here.
        let backend = WhisperSidecarBackend::new();
        assert_eq!(
            transcribe_args_for_backend(&backend, Path::new("clip.wav"), "en").unwrap_err(),
            "whisper model not configured".to_string()
        );
        // Word timings / threads do not rescue a missing model.
        let backend = WhisperSidecarBackend::new()
            .with_word_timings(true)
            .with_threads(4);
        assert_eq!(
            transcribe_args_for_backend(&backend, Path::new("clip.wav"), "en").unwrap_err(),
            "whisper model not configured".to_string()
        );
    }

    #[test]
    fn transcribe_args_for_backend_word_timings_flips_ojf_token() {
        // Plain backend: `-oj`, and no `-ojf` token anywhere.
        let plain = WhisperSidecarBackend::new()
            .with_model("ggml-base.bin")
            .with_threads(2);
        let plain_args =
            transcribe_args_for_backend(&plain, Path::new("clip.wav"), "de").unwrap();
        assert!(plain_args.contains(&"-oj".to_string()), "{plain_args:?}");
        assert!(!plain_args.contains(&"-ojf".to_string()), "{plain_args:?}");
        // Word-timings backend: `-ojf` replaces `-oj` (same position,
        // after `-t <n>`), verified token-for-token against the
        // delegated canonical builder's output shape.
        let words = WhisperSidecarBackend::new()
            .with_model("ggml-base.bin")
            .with_threads(2)
            .with_word_timings(true);
        let word_args =
            transcribe_args_for_backend(&words, Path::new("clip.wav"), "de").unwrap();
        assert_eq!(
            word_args,
            string_args(&[
                "-m", "ggml-base.bin", "-f", "clip.wav", "-l", "de", "-t", "2", "-ojf"
            ])
        );
        assert!(!word_args.contains(&"-oj".to_string()), "{word_args:?}");
    }

    #[test]
    fn parse_valid_json_converts_ms_offsets_and_trims_text() {
        // Shape per research §3.2; `result`/`timestamps` are ignored.
        let json = r#"{
            "result": {"language": "de"},
            "transcription": [
                {
                    "timestamps": {"from": "00:00:00.000", "to": "00:00:01.500"},
                    "offsets": {"from": 0, "to": 1500},
                    "text": " Hello world "
                },
                {
                    "timestamps": {"from": "00:00:01.500", "to": "00:00:02.750"},
                    "offsets": {"from": 1500, "to": 2750},
                    "text": "second segment"
                }
            ]
        }"#;
        let segments = parse_whisper_json(json).unwrap();
        assert_eq!(
            segments,
            vec![
                TranscriptSegment::new(0.0, 1.5, "Hello world", None).unwrap(),
                TranscriptSegment::new(1.5, 2.75, "second segment", None).unwrap(),
            ]
        );
        assert!(segments.iter().all(|segment| segment.speaker.is_none()));
    }

    #[test]
    fn parse_skips_blank_text_segments() {
        let json = r#"{"transcription": [
            {"offsets": {"from": 0, "to": 1000}, "text": "   "},
            {"offsets": {"from": 1000, "to": 2000}, "text": "kept"}
        ]}"#;
        let segments = parse_whisper_json(json).unwrap();
        assert_eq!(
            segments,
            vec![TranscriptSegment::new(1.0, 2.0, "kept", None).unwrap()]
        );
    }

    #[test]
    fn parse_empty_transcription_is_ok() {
        assert_eq!(
            parse_whisper_json(r#"{"transcription": []}"#).unwrap(),
            Vec::<TranscriptSegment>::new()
        );
    }

    #[test]
    fn parse_ojf_fixture_reads_exact_word_times_and_text() {
        // `-ojf` shape per the tolerant contract in
        // `parse_whisper_json_with_words` docs (research §3.2 quotes
        // only the `-oj` segment shape and notes `-ojf` "adds
        // per-token entries"): segment 1 carries words under
        // `result` with `word` keys, segment 2 under `words` with a
        // `text` key — both containers/keys must parse. All times are
        // binary-exact fractions so the comparisons are exact.
        let json = r#"{
            "result": {"language": "en"},
            "transcription": [
                {
                    "timestamps": {"from": "00:00:00.000", "to": "00:00:01.500"},
                    "offsets": {"from": 0, "to": 1500},
                    "text": " Hello world ",
                    "result": [
                        {"word": " Hello", "offsets": {"from": 0, "to": 500}},
                        {"word": "world", "offsets": {"from": 500, "to": 1500}}
                    ]
                },
                {
                    "timestamps": {"from": "00:00:01.500", "to": "00:00:03.000"},
                    "offsets": {"from": 1500, "to": 3000},
                    "text": "second segment",
                    "words": [
                        {"text": " second", "offsets": {"from": 1500, "to": 2000}},
                        {"word": "segment", "offsets": {"from": 2000, "to": 3000}}
                    ]
                }
            ]
        }"#;
        let parsed = parse_whisper_json_with_words(json).unwrap();
        assert_eq!(
            parsed,
            vec![
                SegmentWithWords {
                    segment: TranscriptSegment::new(0.0, 1.5, "Hello world", None).unwrap(),
                    words: vec![
                        ("Hello".to_string(), 0.0, 0.5),
                        ("world".to_string(), 0.5, 1.5),
                    ],
                },
                SegmentWithWords {
                    segment: TranscriptSegment::new(1.5, 3.0, "second segment", None).unwrap(),
                    words: vec![
                        ("second".to_string(), 1.5, 2.0),
                        ("segment".to_string(), 2.0, 3.0),
                    ],
                },
            ]
        );
        // The plain `-oj` parser still works on the same `-ojf`
        // fixture, returning just the segments (words dropped).
        assert_eq!(
            parse_whisper_json(json).unwrap(),
            vec![
                TranscriptSegment::new(0.0, 1.5, "Hello world", None).unwrap(),
                TranscriptSegment::new(1.5, 3.0, "second segment", None).unwrap(),
            ]
        );
    }

    #[test]
    fn parse_with_words_plain_oj_yields_empty_word_lists() {
        // Plain `-oj` output (no per-segment word containers) parses
        // through the word parser with an empty word list per segment.
        let json = r#"{
            "result": {"language": "en"},
            "transcription": [
                {"offsets": {"from": 0, "to": 1500}, "text": " Hello world "}
            ]
        }"#;
        let parsed = parse_whisper_json_with_words(json).unwrap();
        assert_eq!(
            parsed,
            vec![SegmentWithWords {
                segment: TranscriptSegment::new(0.0, 1.5, "Hello world", None).unwrap(),
                words: Vec::new(),
            }]
        );
    }

    #[test]
    fn parse_with_words_accepts_start_end_seconds_fallback() {
        // Tolerant fallback: word entries with numeric `start`/`end`
        // (already seconds) and no `offsets`.
        let json = r#"{"transcription": [
            {
                "offsets": {"from": 0, "to": 1000},
                "text": "fallback",
                "words": [{"word": "fallback", "start": 0.25, "end": 0.75}]
            }
        ]}"#;
        let parsed = parse_whisper_json_with_words(json).unwrap();
        assert_eq!(
            parsed,
            vec![SegmentWithWords {
                segment: TranscriptSegment::new(0.0, 1.0, "fallback", None).unwrap(),
                words: vec![("fallback".to_string(), 0.25, 0.75)],
            }]
        );
    }

    #[test]
    fn parse_with_words_malformed_word_entries_are_failed() {
        // A word carrying no times at all is a shape violation.
        let json = r#"{"transcription": [
            {"offsets": {"from": 0, "to": 1000}, "text": "hi",
             "result": [{"word": "hi"}]}
        ]}"#;
        let error = parse_whisper_json_with_words(json).unwrap_err();
        assert!(matches!(error, TranscribeError::Failed(_)));
        assert!(error.message().contains("result"));

        // A present-but-non-array word container is a shape violation.
        let json = r#"{"transcription": [
            {"offsets": {"from": 0, "to": 1000}, "text": "hi",
             "words": {"word": "hi", "offsets": {"from": 0, "to": 1000}}}
        ]}"#;
        let error = parse_whisper_json_with_words(json).unwrap_err();
        assert!(matches!(error, TranscribeError::Failed(_)));
        assert!(error.message().contains("words"));
    }

    #[test]
    fn parse_malformed_json_is_failed() {
        let error = parse_whisper_json("{not json").unwrap_err();
        assert!(matches!(error, TranscribeError::Failed(_)));
        assert_eq!(error.code(), "failed");
    }

    #[test]
    fn parse_missing_transcription_is_failed() {
        let error = parse_whisper_json(r#"{"result": {"language": "en"}}"#).unwrap_err();
        assert!(matches!(error, TranscribeError::Failed(_)));
    }

    #[test]
    fn parse_missing_offsets_is_failed() {
        let json = r#"{"transcription": [
            {"timestamps": {"from": "00:00:00.000", "to": "00:00:01.000"}, "text": "hi"}
        ]}"#;
        let error = parse_whisper_json(json).unwrap_err();
        assert!(matches!(error, TranscribeError::Failed(_)));
        assert!(error.message().contains("offsets"));
    }

    #[test]
    fn missing_model_fails_before_spawn() {
        // No model anywhere (and the WAV does not exist either): the
        // model check runs first, so this is ModelMissing, proving no
        // spawn was attempted against a missing model.
        let backend = WhisperSidecarBackend::new();
        let req = TranscribeRequest::new(missing_wav_path().display().to_string(), None, None);
        let error = backend.transcribe(&req).unwrap_err();
        assert!(matches!(error, TranscribeError::ModelMissing(_)));
        assert_eq!(error.code(), "model-missing");
    }

    #[test]
    fn transcribe_with_words_missing_model_fails_before_spawn() {
        // Word mode shares the trait path's pre-spawn validation: no
        // model anywhere (and no WAV either) is ModelMissing first.
        let backend = WhisperSidecarBackend::new().with_word_timings(true);
        let req = TranscribeRequest::new(missing_wav_path().display().to_string(), None, None);
        let error = backend.transcribe_with_words(&req).unwrap_err();
        assert!(matches!(error, TranscribeError::ModelMissing(_)));
        assert_eq!(error.code(), "model-missing");
    }

    #[test]
    fn configured_but_missing_request_model_does_not_fall_through() {
        // A request-named model that does not exist is ModelMissing even
        // when the backend has a usable fallback (research §4).
        let model = temp_model_file();
        let backend = WhisperSidecarBackend::new().with_model(model.clone());
        let req = TranscribeRequest::new(
            missing_wav_path().display().to_string(),
            None,
            Some(missing_wav_path().display().to_string()),
        );
        let error = backend.transcribe(&req).unwrap_err();
        assert!(matches!(error, TranscribeError::ModelMissing(_)));
        let _ = fs::remove_file(&model);
    }

    #[test]
    fn configured_but_missing_backend_model_does_not_fall_through() {
        // A backend-configured model that does not exist is
        // `ModelMissing` naming it — the env/bundled discovery rungs
        // are not tried (design §4.2 contract notes, research §4).
        let missing = missing_wav_path();
        let backend = WhisperSidecarBackend::new().with_model(missing.clone());
        let req = TranscribeRequest::new(missing_wav_path().display().to_string(), None, None);
        let error = backend.transcribe(&req).unwrap_err();
        assert!(matches!(error, TranscribeError::ModelMissing(_)));
        assert!(error.message().contains(&missing.display().to_string()));
    }

    #[test]
    fn missing_wav_fails_with_audio_missing() {
        let model = temp_model_file();
        let backend = WhisperSidecarBackend::new().with_model(model.clone());
        let req = TranscribeRequest::new(missing_wav_path().display().to_string(), None, None);
        let error = backend.transcribe(&req).unwrap_err();
        assert!(matches!(error, TranscribeError::AudioMissing(_)));
        assert_eq!(error.code(), "audio-missing");
        let _ = fs::remove_file(&model);
    }

    #[test]
    fn backend_is_object_safe_and_named() {
        let backend: Box<dyn Transcriber> = Box::new(WhisperSidecarBackend::new());
        assert_eq!(backend.name(), "whisper-cli (sidecar)");
    }

    #[test]
    fn temp_output_prefixes_are_unique_per_call() {
        let first = unique_output_prefix();
        let second = unique_output_prefix();
        assert_ne!(first, second);
        let name = first.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("openreel-whisper-"), "prefix: {name}");
        assert_eq!(
            json_path_for_prefix(&first).extension().unwrap(),
            std::ffi::OsStr::new("json")
        );
    }

    #[test]
    fn whisper_output_paths_append_suffix_without_replacing_dots() {
        // T2112: whisper-cli appends `.json`/`.txt` to the whole `-of`
        // prefix, so a dotted prefix keeps its dots (`a.b` ->
        // `a.b.json`); `set_extension` would wrongly yield `a.json`.
        let json_cases: &[(&str, &str)] = &[
            ("out", "out.json"),
            ("a.b", "a.b.json"),
            ("out/a.b.c", "out/a.b.c.json"),
            ("out/openreel-whisper-123-4", "out/openreel-whisper-123-4.json"),
            (".hidden", ".hidden.json"),
        ];
        for (prefix, expected) in json_cases {
            assert_eq!(
                whisper_output_json_path(Path::new(prefix)),
                PathBuf::from(expected),
                "prefix: {prefix:?}"
            );
        }
        // The retained private helper delegates to the same rule.
        assert_eq!(
            json_path_for_prefix(Path::new("a.b")),
            PathBuf::from("a.b.json")
        );

        let text_cases: &[(&str, &str)] = &[
            ("out", "out.txt"),
            ("a.b", "a.b.txt"),
            ("out/a.b.c", "out/a.b.c.txt"),
        ];
        for (prefix, expected) in text_cases {
            assert_eq!(
                whisper_output_text_path(Path::new(prefix)),
                PathBuf::from(expected),
                "prefix: {prefix:?}"
            );
        }
    }

    #[test]
    fn whisper_output_paths_without_file_name_fall_back_to_parent_suffix() {
        // T2112 edge: no `file_name` -> `parent.join(".json"/".txt")`,
        // or the bare suffix when there is no parent at all.
        let json_cases: &[(&str, &str)] = &[
            ("", ".json"),
            ("/", ".json"),
            ("..", ".json"),
            ("out/..", "out/.json"),
        ];
        for (prefix, expected) in json_cases {
            assert_eq!(
                whisper_output_json_path(Path::new(prefix)),
                PathBuf::from(expected),
                "prefix: {prefix:?}"
            );
        }
        let text_cases: &[(&str, &str)] = &[
            ("", ".txt"),
            ("/", ".txt"),
            ("out/..", "out/.txt"),
        ];
        for (prefix, expected) in text_cases {
            assert_eq!(
                whisper_output_text_path(Path::new(prefix)),
                PathBuf::from(expected),
                "prefix: {prefix:?}"
            );
        }
    }

    #[test]
    fn srt_and_vtt_timestamps_format_milliseconds() {
        assert_eq!(format_srt_timestamp(0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(999), "00:00:00,999");
        assert_eq!(format_srt_timestamp(61_001), "00:01:01,001");
        assert_eq!(format_srt_timestamp(3_661_001), "01:01:01,001");
        // Hours are unbounded past two digits.
        assert_eq!(format_srt_timestamp(360_000_000), "100:00:00,000");
        assert_eq!(format_vtt_timestamp(0), "00:00:00.000");
        assert_eq!(format_vtt_timestamp(999), "00:00:00.999");
        assert_eq!(format_vtt_timestamp(61_001), "00:01:01.001");
        assert_eq!(format_vtt_timestamp(3_661_001), "01:01:01.001");
        assert_eq!(format_vtt_timestamp(360_000_000), "100:00:00.000");
    }

    #[test]
    fn srt_and_vtt_timestamps_clamp_negative_to_zero() {
        assert_eq!(format_srt_timestamp(-1), "00:00:00,000");
        assert_eq!(format_srt_timestamp(-61_001), "00:00:00,000");
        assert_eq!(format_vtt_timestamp(-1), "00:00:00.000");
        assert_eq!(format_vtt_timestamp(-61_001), "00:00:00.000");
    }

    #[test]
    fn parse_srt_timestamp_roundtrips_formatted_values() {
        for ms in [0, 999, 61_001, 3_661_001, 360_000_000] {
            assert_eq!(parse_srt_timestamp(&format_srt_timestamp(ms)), Some(ms));
            assert_eq!(parse_srt_timestamp(&format_vtt_timestamp(ms)), Some(ms));
        }
        // Dot separator and surrounding whitespace are accepted.
        assert_eq!(parse_srt_timestamp("00:01:01.001"), Some(61_001));
        assert_eq!(parse_srt_timestamp("  01:01:01,001  "), Some(3_661_001));
        // A clamped negative formats as zero, so it parses back to zero.
        assert_eq!(parse_srt_timestamp(&format_srt_timestamp(-5)), Some(0));
    }

    #[test]
    fn parse_srt_timestamp_rejects_malformed_input() {
        assert_eq!(parse_srt_timestamp("1:2:3"), None);
        assert_eq!(parse_srt_timestamp("abc"), None);
        assert_eq!(parse_srt_timestamp(""), None);
        assert_eq!(parse_srt_timestamp("   "), None);
        assert_eq!(parse_srt_timestamp("00:00:00"), None);
        assert_eq!(parse_srt_timestamp("00:00:00,00"), None);
        assert_eq!(parse_srt_timestamp("00:60:00,000"), None);
        assert_eq!(parse_srt_timestamp("00:00:60,000"), None);
    }

    /// Temp file with exactly `bytes` as its contents (same unique
    /// temp naming as `temp_model_file`).
    fn temp_file_with_contents(bytes: &[u8]) -> PathBuf {
        let mut path = unique_output_prefix();
        path.set_extension("bin");
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn validate_whisper_model_file_accepts_ggml_magic_and_payload() {
        let contents = b"ggmlpayload-bytes";
        let path = temp_file_with_contents(contents);
        assert_eq!(
            validate_whisper_model_file(&path),
            Ok(contents.len() as u64)
        );
        assert!(whisper_model_file_ok(&path));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn validate_whisper_model_file_rejects_wrong_magic_naming_path_and_hex() {
        let path = temp_file_with_contents(b"NOPEpayload");
        let error = validate_whisper_model_file(&path).unwrap_err();
        assert!(error.contains(&path.display().to_string()), "{error}");
        // "NOPE" as lowercase hex.
        assert!(error.contains("4e4f5045"), "{error}");
        assert!(!whisper_model_file_ok(&path));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn validate_whisper_model_file_rejects_empty_file() {
        let path = temp_file_with_contents(b"");
        let error = validate_whisper_model_file(&path).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert!(!whisper_model_file_ok(&path));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn validate_whisper_model_file_rejects_missing_file() {
        let path = missing_wav_path();
        let error = validate_whisper_model_file(&path).unwrap_err();
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert!(!whisper_model_file_ok(&path));
    }

    #[test]
    fn validate_whisper_model_file_rejects_directory() {
        let path = std::env::temp_dir();
        let error = validate_whisper_model_file(&path).unwrap_err();
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert!(!whisper_model_file_ok(&path));
    }

    #[test]
    fn validate_whisper_model_file_rejects_two_byte_file_without_panicking() {
        let path = temp_file_with_contents(b"gg");
        let error = validate_whisper_model_file(&path).unwrap_err();
        assert!(error.contains(&path.display().to_string()), "{error}");
        // "gg" as lowercase hex.
        assert!(error.contains("6767"), "{error}");
        assert!(!whisper_model_file_ok(&path));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn transcribe_preflight_valid_ggml_model_ok() {
        let path = temp_file_with_contents(b"ggmlpayload-bytes");
        // Valid ggml file: Ok, with `None`/`Some(0)` meaning default (0)
        // and an in-range count passed through.
        assert_eq!(transcribe_preflight(&path, None), Ok(0));
        assert_eq!(transcribe_preflight(&path, Some(0)), Ok(0));
        assert_eq!(transcribe_preflight(&path, Some(4)), Ok(4));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn transcribe_preflight_bad_magic_err_has_model_prefix() {
        let path = temp_file_with_contents(b"NOPEpayload");
        let error = transcribe_preflight(&path, Some(4)).unwrap_err();
        assert!(error.starts_with("model: "), "{error}");
        assert!(error.contains(&path.display().to_string()), "{error}");
        // "NOPE" as lowercase hex, preserved behind the prefix.
        assert!(error.contains("4e4f5045"), "{error}");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn transcribe_preflight_missing_model_err_has_model_prefix() {
        let path = missing_wav_path();
        let error = transcribe_preflight(&path, Some(4)).unwrap_err();
        assert!(error.starts_with("model: "), "{error}");
        assert!(error.contains(&path.display().to_string()), "{error}");
    }

    #[test]
    fn transcribe_preflight_threads_clamp_passthrough() {
        let path = temp_file_with_contents(b"ggmlpayload-bytes");
        for (input, expected) in [
            (None, 0),
            (Some(0), 0),
            (Some(1), 1),
            (Some(4), 4),
            (Some(1024), 1024),
            (Some(1025), 1024),
            (Some(u32::MAX), 1024),
        ] {
            assert_eq!(
                transcribe_preflight(&path, input),
                Ok(expected),
                "threads: {input:?}"
            );
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn preflight_with_backend_uses_backend_threads_and_model_fallback() {
        let valid = temp_file_with_contents(b"ggmlpayload-bytes");
        let bad = temp_file_with_contents(b"NOPEpayload");
        let backend = WhisperSidecarBackend::new()
            .with_threads(8)
            .with_model(valid.clone());
        // Explicit valid model + backend threads: passthrough.
        assert_eq!(preflight_with_backend(&backend, &valid), Ok(8));
        // Empty explicit model falls back to the backend's model_path.
        assert_eq!(preflight_with_backend(&backend, Path::new("")), Ok(8));
        // A non-empty explicit model wins over the backend's valid one:
        // a bad-magic explicit model is an Err behind the `model: ` prefix.
        let error = preflight_with_backend(&backend, &bad).unwrap_err();
        assert!(error.starts_with("model: "), "{error}");
        // Default backend (no threads, no model) + explicit valid model:
        // the explicit model suffices and threads mean default (0).
        assert_eq!(
            preflight_with_backend(&WhisperSidecarBackend::new(), &valid),
            Ok(0)
        );
        // Struct-literal-style field bypasses are re-normalized:
        // Some(9999) clamps, Some(0)/None mean default.
        let mut backend = WhisperSidecarBackend::new();
        backend.threads = Some(9999);
        assert_eq!(preflight_with_backend(&backend, &valid), Ok(1024));
        backend.threads = Some(0);
        assert_eq!(preflight_with_backend(&backend, &valid), Ok(0));
        backend.threads = None;
        assert_eq!(preflight_with_backend(&backend, &valid), Ok(0));
        // Neither an explicit model nor a backend model: still the
        // `model: `-prefixed validator error, never a panic.
        let error = preflight_with_backend(&backend, Path::new("")).unwrap_err();
        assert!(error.starts_with("model: "), "{error}");
        let _ = fs::remove_file(&valid);
        let _ = fs::remove_file(&bad);
    }

    /// Struct-literal segment (bypassing `TranscriptSegment::new`, which
    /// would itself trim/drop blanks) so the T2026 helpers' own
    /// trim/drop-blank behavior is what is under test.
    fn segment_with_text(text: &str) -> TranscriptSegment {
        TranscriptSegment {
            start_sec: 0.0,
            end_sec: 1.0,
            text: text.to_string(),
            speaker: None,
        }
    }

    #[test]
    fn segment_texts_trims_drops_blanks_and_preserves_internal_spacing() {
        let segments = vec![
            segment_with_text("  hello   world  "),
            segment_with_text(""),
            segment_with_text("   "),
            segment_with_text("\tsecond\tline\n"),
            segment_with_text("third"),
        ];
        // Ends trimmed, blanks dropped, in order; internal runs of
        // spaces/tabs inside a segment are preserved verbatim.
        assert_eq!(
            segment_texts(&segments),
            vec![
                "hello   world".to_string(),
                "second\tline".to_string(),
                "third".to_string(),
            ]
        );
    }

    #[test]
    fn merged_transcript_text_joins_trimmed_nonblank_with_single_space() {
        let segments = vec![
            segment_with_text("  hello   world  "),
            segment_with_text("   "),
            segment_with_text("\tsecond\tline\n"),
            segment_with_text(""),
            segment_with_text("third"),
        ];
        // Exactly one space between surviving segments (regardless of
        // their original padding); internal spacing preserved.
        assert_eq!(
            merged_transcript_text(&segments),
            "hello   world second\tline third"
        );
        // A single surviving segment carries no added spaces.
        assert_eq!(
            merged_transcript_text(&[segment_with_text("  only  ")]),
            "only"
        );
    }

    #[test]
    fn merged_and_segment_texts_empty_and_all_blank_are_empty() {
        assert_eq!(segment_texts(&[]), Vec::<String>::new());
        assert_eq!(merged_transcript_text(&[]), "");
        let blanks = vec![
            segment_with_text(""),
            segment_with_text("  \t\n  "),
            segment_with_text(" "),
        ];
        assert_eq!(segment_texts(&blanks), Vec::<String>::new());
        assert_eq!(merged_transcript_text(&blanks), "");
    }

    #[test]
    fn whisper_segment_speaker_label_none_speaker_matches_delegate_fallback() {
        // `None` speaker: the delegate (T1929) yields its fallback
        // label; assert via delegate equality, not a literal.
        let segment = segment_with_text("hi");
        assert_eq!(
            whisper_segment_speaker_label(&segment),
            crate::transcript::segment_speaker_label(&segment)
        );
        // Present speaker: delegation passes the sanitized name through.
        let mut named = segment_with_text("hi");
        named.speaker = Some("Ada".to_string());
        assert_eq!(
            whisper_segment_speaker_label(&named),
            crate::transcript::segment_speaker_label(&named)
        );
    }
}
