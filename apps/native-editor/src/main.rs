//! Thin eframe shell for the native editor.
//!
//! The app itself (`NativeEditorApp`, layout, run helpers) lives in the
//! library (`main::app`); this binary only adapts the
//! command line:
//!
//! ```text
//! cargo run -p openreel-native-editor -- [--version | --help] [--project <path> | <project-path.oreel>]
//! cargo run -p openreel-native-editor -- --mcp-stdio  (MCP stdio transport, no GUI)
//! cargo run -p openreel-native-editor -- <media-path> <width> <height> [duration-sec] [fps]
//! cargo run -p openreel-native-editor -- --preview <media-path> --width <n> --height <n> [--duration <s>] [--fps <f>]
//! ```
//!
//! CLI seam (T797/T1234): `CliArgs` / `parse_cli_args` /
//! `parse_cli_args_os` / `cli_args_from_env` below parse
//! `--version`/`-V`, `--help`/`-h`, the `--` separator, and the
//! first positional argument. `--version` and `--help` exit before
//! any GUI launches. `take_project_arg` then extracts an explicit
//! `--project <path>` (or `--project=<path>`) value, else a first
//! positional ending in `.oreel`, suppressing preview-shaped and
//! `--version`/`--help` invocations; `validated_project_arg`
//! additionally requires the candidate to exist and be a file
//! (a missing/non-file candidate warns on stderr and falls back
//! to the welcome screen -- never a panic or nonzero exit). The
//! validated path is logged and passed to the app launch
//! (`run_native_with_fallback` in `app.rs`); in `main` it is
//! hoisted above the launch `match` so the `Preview` arm's early
//! return leaves the move to the editor launch intact.
//!
//! The classifier (T896: `is_preview_invocation` /
//! `classify_launch_mode` / `effective_project_path`) then
//! disambiguates the documented forms above, whose first
//! positional coincides: it is a preview media path only when a
//! valid `<width> <height>` tail follows in the raw argv, and a
//! project path otherwise. T1009 adds the explicit long-flag
//! preview form (`parse_preview_flags`): a `--preview` token
//! anywhere after argv0 (and before a `--` separator) claims the
//! launch first -- a valid flag form beats any positional form,
//! while a missing/invalid flag form falls through to the
//! untouched positional classifier (so a pure flag attempt lands
//! in `Editor` mode, with a usage hint from `main`).
//!
//! T1760 adds `--mcp-stdio`: an exact `--mcp-stdio` token anywhere
//! after argv0 (before a `--` separator) selects
//! `CliLaunchMode::McpStdio`, which wins over both GUI modes
//! (`Preview`/`Editor`, including any project or preview
//! positional). `--version`/`--help` keep their existing higher
//! precedence: they exit in `main` before the mode is consulted
//! (the classifier reports them as inert `Editor { None }`). In
//! `McpStdio` mode `main` serves JSON-RPC lines from stdin to
//! stdout via `mcp_server::run_stdio_reader` and never launches
//! the GUI. T2963: that reader runs on a spawned
//! `mcp-stdio-reader` thread fed the real stdin/stdout handles
//! (the spawn wiring `run_stdio_reader` documents as its
//! follow-up), joined by `main` so the exclusive no-GUI
//! semantics above are unchanged.
//!
//! T2321: the stdio host seeds its path guard once at startup
//! from the persisted settings (`settings.mcp_allowed_roots`,
//! mapped by [`stdio_roots_from_settings`]) — the same roots the
//! HTTP host seeds in `start_mcp` (`app.rs`). This is
//! startup-only: the stdio process is separate from the GUI
//! process, so the GUI's live `apply_mcp_allowed_roots` re-copy
//! on settings save cannot reach it; edits take effect on the
//! next stdio launch. A corrupt settings file recovers to
//! defaults (deny-all roots) with a note on stderr (stdout
//! carries only JSON-RPC in this mode).
//!
//! T2333 (follow-up to T2321/T2322): the stdio host likewise
//! seeds its confirmation policy once at startup from
//! `settings.mcp_require_confirmation` (mapped by
//! [`stdio_policy_from_settings`]: `true` ->
//! `McpConfirmationPolicy::ConfirmMutations`, `false` ->
//! `McpConfirmationPolicy::AllowAll`) — the same policy the HTTP
//! host seeds in `start_mcp` (`app.rs`, T2322). Startup-only for
//! the same reason as the roots: the stdio process is separate
//! from the GUI process, so a GUI settings toggle (whose live
//! `apply_mcp_confirmation_policy` re-copy reaches only the
//! HTTP host's in-process state) cannot reach it; the new
//! policy takes effect on the next stdio launch. A corrupt
//! settings file recovers to defaults, i.e. `false` ->
//! `AllowAll` here (deny-all roots as above).
//!
//! With no (valid) preview-spike arguments the full editor starts on
//! the welcome screen via the wgpu->glow fallback in `app.rs`.
//! ffmpeg is looked up via `OPENREEL_FFMPEG` (see `preview::ffmpeg_path`).

use main::app::{
    run_native_with_app, run_native_with_fallback, NativeEditorApp,
};
use main::mcp_server::{run_stdio_reader, McpConfirmationPolicy, NativeMcpState};
use main::mcp_shim::{format_doctor_report, native_doctor_report};
use main::settings::{settings_path, Settings};
use std::env;
use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Command-line arguments parsed from `argv` (T797 seam; see the
/// module docs). Pure data: `main` decides what each field does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    /// First positional argument (the project path), kept byte-exact
    /// as a `PathBuf` from the original `OsString`. `None` when no
    /// positional was given. Additional positionals are ignored
    /// (first wins). This alone does NOT distinguish a project from
    /// a preview media path: use [`effective_project_path`] /
    /// [`classify_launch_mode`], which consult the raw argv tail.
    pub project_path: Option<PathBuf>,
    /// `--version` or `-V` was given.
    pub print_version: bool,
    /// `--help` or `-h` was given.
    pub show_help: bool,
    /// `--mcp-stdio` was given (exact token; see
    /// [`classify_launch_mode`] for its precedence).
    pub mcp_stdio: bool,
}

/// Core CLI parser over `OsString` arguments (argv0 included).
///
/// Semantics:
/// - The first item (argv0) is always skipped, whatever it contains;
///   an empty iterator yields all defaults.
/// - `--version` / `-V` set `print_version`; `--help` / `-h` set
///   `show_help`; `--mcp-stdio` sets `mcp_stdio`. Matching is exact
///   (no bundling like `-hV`, no `--version=x` / `--mcp-stdio=x`
///   forms) and is done on a lossy view of the token, so non-UTF-8
///   tokens can never match a flag. Flags are recognised anywhere
///   after argv0 (including after a positional), until `--`.
/// - `--` stops flag parsing: every later token is positional, even
///   `--version` (a second `--` is itself a positional).
/// - Unknown flags (tokens starting with `-`, longer than one byte)
///   are ignored and do NOT consume the following token. A lone `-`
///   is a positional.
/// - The first positional wins as `project_path`, preserved exactly
///   (no lossy conversion); further positionals are ignored. Flags
///   after a positional are still parsed (unless after `--`).
///
/// The parser only records flags: when both `--version` and `--help`
/// are given both fields are set, and `main` applies its precedence
/// (version first, then help, then `--mcp-stdio`).
pub fn parse_cli_args_os<I: IntoIterator<Item = OsString>>(args: I) -> CliArgs {
    #[derive(Clone, Copy)]
    enum ArgKind {
        Separator,
        Version,
        Help,
        McpStdio,
        UnknownFlag,
        Positional,
    }

    let argv: Vec<OsString> = args.into_iter().collect();
    let mut cli = CliArgs {
        project_path: None,
        print_version: false,
        show_help: false,
        mcp_stdio: false,
    };
    let mut flags_ended = false;
    for arg in argv.into_iter().skip(1) {
        if !flags_ended {
            // Classify on a lossy view in an inner scope so the borrow
            // ends before `arg` is moved into `project_path` below.
            let kind = {
                let lossy = arg.to_string_lossy();
                match &*lossy {
                    "--" => ArgKind::Separator,
                    "--version" | "-V" => ArgKind::Version,
                    "--help" | "-h" => ArgKind::Help,
                    "--mcp-stdio" => ArgKind::McpStdio,
                    text if text.len() > 1 && text.starts_with('-') => ArgKind::UnknownFlag,
                    _ => ArgKind::Positional,
                }
            };
            match kind {
                ArgKind::Separator => flags_ended = true,
                ArgKind::Version => cli.print_version = true,
                ArgKind::Help => cli.show_help = true,
                ArgKind::McpStdio => cli.mcp_stdio = true,
                ArgKind::UnknownFlag => {}
                ArgKind::Positional => {
                    if cli.project_path.is_none() {
                        cli.project_path = Some(PathBuf::from(arg));
                    }
                }
            }
            continue;
        }
        if cli.project_path.is_none() {
            cli.project_path = Some(PathBuf::from(arg));
        }
    }
    cli
}

/// Convenience wrapper over [`parse_cli_args_os`] for `String`
/// arguments: converts each item to `OsString` (exact for valid
/// UTF-8) and delegates, so both entry points share one semantics.
#[allow(dead_code)] // used by the parser tests; the env path uses the OsString core
pub fn parse_cli_args<I: Iterator<Item = String>>(args: I) -> CliArgs {
    parse_cli_args_os(args.map(|arg| OsString::from(arg)))
}

/// Parse the process arguments via `std::env::args_os`, keeping any
/// non-UTF-8 positional path byte-exact (never panics, unlike
/// `std::env::args`).
pub fn cli_args_from_env() -> CliArgs {
    parse_cli_args_os(env::args_os())
}

/// Version string printed by `--version`.
///
/// Exactly `openeditor-native {CARGO_PKG_VERSION}`: the prefix is
/// the pre-existing `--version` handler output in `main` (also the
/// program name used by the help text and the `openeditor-native:`
/// diagnostics in this file), preserved byte-identically when this
/// helper centralised that output.
pub fn version_string() -> String {
    format!("openeditor-native {}", env!("CARGO_PKG_VERSION"))
}

/// Launch mode resolved from the raw argv (T896): the first
/// positional is a preview media path only when followed by a valid
/// preview tail, otherwise it (if any) is the editor project path.
/// T1760: an exact `--mcp-stdio` flag instead selects
/// [`CliLaunchMode::McpStdio`] (see [`classify_launch_mode`] for the
/// full precedence).
#[derive(Debug, Clone, PartialEq)]
pub enum CliLaunchMode {
    /// Preview-spike launch: `<media-path> <width> <height>
    /// [duration-sec] [fps]` exactly as parsed by the original
    /// preview branch in `main` (`width`/`height` are the `f64`
    /// parses truncated via `as u32`; missing/invalid
    /// `duration`/`fps` default to `0.0`). The T1009 long-flag
    /// form (`--preview <media> --width <n> --height <n> ...`)
    /// constructs this same variant with the same semantics.
    Preview {
        path: String,
        width: u32,
        height: u32,
        duration: f64,
        fps: f64,
    },
    /// MCP stdio launch (T1760): serve JSON-RPC over stdin/stdout
    /// (`mcp_server::run_stdio_reader`), no GUI. Selected by an
    /// exact `--mcp-stdio` token anywhere after argv0 (before any
    /// `--` separator); wins over the `Preview`/`Editor` GUI
    /// modes, but not over `--version`/`--help` (see
    /// [`classify_launch_mode`]).
    McpStdio,
    /// Full-editor launch. `project_path` is `None` for no
    /// positional and whenever `--version`/`--help` was given (see
    /// [`classify_launch_mode`]).
    Editor {
        project_path: Option<PathBuf>,
    },
}

/// Extract a preview launch from `args` (argv0 included), if the
/// raw tail is a preview invocation. This is the original
/// preview-branch tail-parse, moved verbatim onto a slice (only the
/// argv source changed from `env::args_os()` to `args`): argv0 is
/// skipped, the next token is the media path whatever it contains,
/// and the following two tokens are parsed as `f64` (missing or
/// unparsable -> `0.0`) and truncated with `as u32`; both must be
/// `> 0`. `duration`/`fps` are then parsed the same way. No
/// trimming, flag handling, or positional re-interpretation is
/// added.
fn preview_launch_mode(args: &[OsString]) -> Option<CliLaunchMode> {
    let mut args = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    if let Some(path) = args.next() {
        let parse = |slot: Option<String>| slot.and_then(|s| s.parse::<f64>().ok());
        let width = parse(args.next()).unwrap_or(0.0) as u32;
        let height = parse(args.next()).unwrap_or(0.0) as u32;
        if width > 0 && height > 0 {
            let duration = parse(args.next()).unwrap_or(0.0);
            let fps = parse(args.next()).unwrap_or(0.0);
            return Some(CliLaunchMode::Preview {
                path,
                width,
                height,
                duration,
                fps,
            });
        }
    }
    None
}

/// Index of the first `--preview` flag token in `args` (argv0
/// skipped), stopping the search at a `--` separator (which ends
/// flag parsing, mirroring `parse_cli_args_os`). `None` when no
/// such token precedes any separator.
fn preview_flag_index(args: &[OsString]) -> Option<usize> {
    for (index, arg) in args.iter().enumerate().skip(1) {
        let lossy = arg.to_string_lossy();
        if lossy == "--" {
            return None;
        }
        if lossy == "--preview" {
            return Some(index);
        }
    }
    None
}

/// Whether `args` (argv0 included) carries an exact `--mcp-stdio`
/// token anywhere after argv0, stopping the search at a `--`
/// separator (which ends flag parsing, mirroring
/// `parse_cli_args_os` / [`preview_flag_index`], so a
/// `--mcp-stdio` after `--` is a positional, not the flag). Pure:
/// no I/O, no panics; matching is on a lossy view, so non-UTF-8
/// tokens can never match.
fn has_mcp_stdio_flag(args: &[OsString]) -> bool {
    for arg in args.iter().skip(1) {
        let lossy = arg.to_string_lossy();
        if lossy == "--" {
            return false;
        }
        if lossy == "--mcp-stdio" {
            return true;
        }
    }
    false
}

/// Whether `args` (argv0 included) carries an exact `--doctor` token
/// anywhere after argv0, stopping at a `--` separator like
/// [`has_mcp_stdio_flag`]. `main` only consults this inside the
/// `--mcp-stdio` branch (T3135): there it selects the native shim
/// self-check instead of serving stdio. Pure: no I/O, no panics;
/// matching is on a lossy view so non-UTF-8 tokens never match.
fn has_mcp_doctor_flag(args: &[OsString]) -> bool {
    for arg in args.iter().skip(1) {
        let lossy = arg.to_string_lossy();
        if lossy == "--" {
            return false;
        }
        if lossy == "--doctor" {
            return true;
        }
    }
    false
}

/// Parse the explicit long-flag preview form (T1009) from `args`
/// (argv0 included), returning the same `CliLaunchMode::Preview`
/// variant the positional form builds. Pure: no I/O, no panics.
///
/// Form: `--preview <media> --width <n> --height <n>
/// [--duration <s>] [--fps <f>]`. A `--preview` token anywhere
/// after argv0 (before any `--` separator) triggers the parse,
/// even after a positional; `--width`/`--height`/`--duration`/
/// `--fps` may follow in any order, interleaved with the media
/// token (the first non-flag, non-value token after `--preview`
/// is the media path; later such tokens are ignored). Known
/// flags consume the next token as their value unconditionally;
/// unknown flag tokens (leading `-`, longer than one byte,
/// including `--flag=value` spellings, which are NOT supported)
/// are ignored without consuming the next token, and `--` ends
/// the scan. A repeated flag's last occurrence wins.
///
/// Dimension values mirror the positional tail-parse exactly:
/// parsed as `f64`, truncated with `as u32`, and both must be
/// `> 0`; a missing, unparsable, zero, or negative dimension
/// (including a missing final value) yields `None`.
/// `duration`/`fps` are optional and likewise mirror the
/// positional form: missing or unparsable values default to
/// `0.0` without invalidating the launch. A missing media token
/// also yields `None`.
pub fn parse_preview_flags(args: &[OsString]) -> Option<CliLaunchMode> {
    let mut index = preview_flag_index(args)? + 1;
    let mut path: Option<String> = None;
    let mut width: Option<String> = None;
    let mut height: Option<String> = None;
    let mut duration: Option<String> = None;
    let mut fps: Option<String> = None;
    while index < args.len() {
        let token = args[index].to_string_lossy().into_owned();
        match token.as_str() {
            "--" => break,
            "--width" | "--height" | "--duration" | "--fps" => {
                let value = args
                    .get(index + 1)
                    .map(|arg| arg.to_string_lossy().into_owned());
                match token.as_str() {
                    "--width" => width = value,
                    "--height" => height = value,
                    "--duration" => duration = value,
                    _ => fps = value,
                }
                index += 2;
            }
            text if text.len() > 1 && text.starts_with('-') => {
                // Unknown flag (incl. a repeated `--preview`):
                // ignored, does not consume the next token.
                index += 1;
            }
            _ => {
                if path.is_none() {
                    path = Some(token);
                }
                index += 1;
            }
        }
    }
    let parse_dim = |slot: &Option<String>| {
        slot.as_ref()
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0) as u32
    };
    let width = parse_dim(&width);
    let height = parse_dim(&height);
    if width == 0 || height == 0 {
        return None;
    }
    let parse_optional = |slot: &Option<String>| {
        slot.as_ref()
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    Some(CliLaunchMode::Preview {
        path: path?,
        width,
        height,
        duration: parse_optional(&duration),
        fps: parse_optional(&fps),
    })
}

/// Whether `args` (argv0 included) is a preview-spike invocation:
/// either the original positional preview-branch predicate (see
/// `preview_launch_mode`) or a valid long-flag form (see
/// `parse_preview_flags`, T1009). In particular the media path's
/// contents and any trailing tokens beyond `[fps]` do not affect
/// the positional result, and a lone project path (no valid
/// dimensions after it) is not a preview invocation.
pub fn is_preview_invocation(args: &[OsString]) -> bool {
    preview_launch_mode(args).is_some() || parse_preview_flags(args).is_some()
}

/// The project path to actually open for parsed `cli` + raw
/// `args` (argv0 included): `cli.project_path`, except `None`
/// when the invocation is a preview invocation in either form
/// (positional tail or valid `--preview` flags; its first
/// positional is a media path, not a project), when
/// `--version`/`--help` was given (those exit before any launch),
/// or when `--mcp-stdio` was given (T1760; that mode exits before
/// any launch too, and no project is opened over stdio).
pub fn effective_project_path(cli: &CliArgs, args: &[OsString]) -> Option<PathBuf> {
    if cli.print_version
        || cli.show_help
        || cli.mcp_stdio
        || has_mcp_stdio_flag(args)
        || is_preview_invocation(args)
    {
        None
    } else {
        cli.project_path.clone()
    }
}

/// Resolve the launch mode for parsed `cli` + raw `args` (argv0
/// included) in the same precedence `main` has always applied:
/// `--version`/`--help` first (reported as inert `Editor { None }`
/// -- the enum has no exit variants, and `main` returns on those
/// flags before consulting the mode), then `--mcp-stdio` (T1760;
/// an exact token anywhere after argv0, before `--`, so it wins
/// over every GUI mode -- a project path, a positional preview
/// tail, or a valid `--preview` flag form, wherever they sit),
/// then a valid `--preview` long-flag form (T1009;
/// `parse_preview_flags` -- a `--preview` token anywhere after
/// argv0, before `--`, triggers it, so a valid flag form wins
/// even over an earlier positional), then a valid positional
/// preview tail (`Preview`), otherwise the full editor with
/// [`effective_project_path`] as its project.
///
/// A `--preview` form with missing/invalid dimensions parses to
/// `None` and falls through to the untouched positional logic
/// below: a pure flag attempt therefore lands in `Editor` mode
/// (and `main` prints a flag usage hint), while an argv carrying
/// both an invalid flag attempt and a valid positional tail
/// still launches the positional preview.
pub fn classify_launch_mode(cli: &CliArgs, args: &[OsString]) -> CliLaunchMode {
    if cli.print_version || cli.show_help {
        return CliLaunchMode::Editor {
            project_path: None,
        };
    }
    if cli.mcp_stdio || has_mcp_stdio_flag(args) {
        return CliLaunchMode::McpStdio;
    }
    if let Some(mode) = parse_preview_flags(args) {
        return mode;
    }
    match preview_launch_mode(args) {
        Some(mode) => mode,
        None => CliLaunchMode::Editor {
            project_path: effective_project_path(cli, args),
        },
    }
}

/// Whether `path` ends in `.oreel` (ASCII case-insensitive, so
/// `PROJ.OREEL` counts; a bare `.oreel` file name also counts).
fn has_oreel_extension(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".oreel")
}

/// First explicit `--project` value in `args` (argv0 skipped),
/// stopping at a `--` separator. Supports `--project <path>` (the
/// next token is consumed as the value, byte-exact, unless it is
/// the `--` terminator or missing, in which case there is no
/// explicit value) and `--project=<path>` (an empty value is
/// ignored and scanning continues). The first explicit value
/// wins. Pure: no I/O, no panics.
fn explicit_project_arg(args: &[OsString]) -> Option<PathBuf> {
    for (index, arg) in args.iter().enumerate().skip(1) {
        let lossy = arg.to_string_lossy();
        if lossy == "--" {
            return None;
        }
        if lossy == "--project" {
            return match args.get(index + 1) {
                Some(next) if next.to_string_lossy() != "--" => {
                    Some(PathBuf::from(next.clone()))
                }
                _ => None,
            };
        }
        if let Some(value) = lossy.strip_prefix("--project=") {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
    }
    None
}

/// Extract the project-path candidate from `args` (argv0
/// included), if any (T1234). Pure: no filesystem access, no
/// panics; existence is [`validated_project_arg`]'s job.
///
/// Precedence: an explicit `--project <path>` / `--project=<path>`
/// value (see `explicit_project_arg`; any extension, the user
/// named it explicitly) wins over a positional; otherwise the
/// first positional counts only when it ends in `.oreel`
/// (case-insensitive). Unknown flags are ignored without
/// consuming the next token, and `--` ends flag parsing (so a
/// `--project` after `--` is an ordinary positional).
///
/// Returns `None` for preview invocations in either form (see
/// [`is_preview_invocation`] -- e.g. `<media> 640 480`, even when
/// the media is named `*.oreel`), for `--version`/`--help`
/// invocations (those exit in `main` before any launch), for
/// `--mcp-stdio` invocations (T1760; that mode also exits in
/// `main` before any launch), for a missing `--project` value,
/// and when no candidate token exists.
pub fn take_project_arg(args: &[OsString]) -> Option<PathBuf> {
    let cli = parse_cli_args_os(args.iter().cloned());
    if cli.print_version
        || cli.show_help
        || cli.mcp_stdio
        || has_mcp_stdio_flag(args)
        || is_preview_invocation(args)
    {
        return None;
    }
    if let Some(path) = explicit_project_arg(args) {
        return Some(path);
    }
    cli.project_path.filter(|path| has_oreel_extension(path))
}

/// Validate a syntactic project candidate: `Some(path)` only when
/// `path` exists and is a file (symlinks followed). A candidate
/// that is missing or not a file logs a warning on stderr and
/// yields `None`, so the caller launches the welcome screen
/// normally -- never a panic or a nonzero exit from this check.
fn validated_existing_project_file(path: PathBuf) -> Option<PathBuf> {
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => Some(path),
        Ok(_) => {
            eprintln!(
                "openeditor-native: project path {} is not a file; \
                 starting with the welcome screen",
                path.display()
            );
            None
        }
        Err(_) => {
            eprintln!(
                "openeditor-native: project file {} not found; \
                 starting with the welcome screen",
                path.display()
            );
            None
        }
    }
}

/// [`take_project_arg`] plus existence validation (T1234):
/// `Some` only for a candidate that exists and is a file. A
/// syntactically present but missing/non-file candidate warns on
/// stderr and yields `None` (welcome-screen fallback); no
/// candidate at all yields `None` silently. Never panics.
///
/// `main` logs the result and passes it to
/// `run_native_with_fallback` in `app.rs` (which opens it for
/// the editor launch).
pub fn validated_project_arg(args: &[OsString]) -> Option<PathBuf> {
    take_project_arg(args).and_then(validated_existing_project_file)
}

/// MCP allowed roots for the stdio host (T2321): the persisted
/// `settings.mcp_allowed_roots` as `PathBuf`s, verbatim and in
/// order — the exact mapping the HTTP host applies in
/// `start_mcp` / `apply_mcp_allowed_roots` (`app.rs`), without
/// re-sanitizing (loading via `Settings::load_from_path_report`
/// already sanitized; the GUI setters do the same).
///
/// Empty settings roots yield an empty vec, which
/// `NativeMcpState::set_allowed_roots` installs as the deny-all
/// guard (the `NativeMcpState::default()` behavior, pinned by
/// the tests below). Pure: no I/O, no panics.
pub fn stdio_roots_from_settings(settings: &Settings) -> Vec<PathBuf> {
    settings
        .mcp_allowed_roots
        .iter()
        .map(|root| PathBuf::from(root.as_str()))
        .collect()
}

/// MCP confirmation policy for the stdio host (T2333):
/// `settings.mcp_require_confirmation` mapped to
/// [`McpConfirmationPolicy::ConfirmMutations`] when `true` and
/// [`McpConfirmationPolicy::AllowAll`] when `false` — the exact
/// mapping the HTTP host applies in `start_mcp` (`app.rs`,
/// T2322). `Settings::default()` has the flag `false`, so a
/// first-run or corrupt-recovered stdio host gets `AllowAll`
/// (the pre-existing behavior).
///
/// Startup-only, like [`stdio_roots_from_settings`]: the stdio
/// process is separate from the GUI process, so a GUI settings
/// toggle cannot reach a running stdio host (its live
/// `apply_mcp_confirmation_policy` re-copy reaches only the
/// HTTP host's in-process state); the new policy takes effect
/// on the next stdio launch. Pure: no I/O, no panics.
pub fn stdio_policy_from_settings(settings: &Settings) -> McpConfirmationPolicy {
    if settings.mcp_require_confirmation {
        McpConfirmationPolicy::ConfirmMutations
    } else {
        McpConfirmationPolicy::AllowAll
    }
}

/// Spawn the MCP stdio reader on a named worker thread (T2963):
/// `run_stdio_reader`'s documented follow-up wiring is a thread
/// feeding it real stdin/stdout, so `main`'s `--mcp-stdio`
/// branch spawns this thread and joins it (see
/// [`join_stdio_reader`]) — the process serves stdio exclusively
/// and never launches the GUI in this mode (the T1760 precedence
/// is unchanged; a GUI-concurrent stdio thread would need an
/// `Arc<Mutex<NativeMcpState>>` reader API, which
/// `run_stdio_reader`'s borrowed-snapshot signature does not
/// offer). Generic over the reader/writer so tests drive it
/// with in-memory cursors; production passes
/// `BufReader<Stdin>` / `Stdout`, the owned handle forms that
/// can move into the thread (the `StdinLock` / `StdoutLock`
/// guards borrow locals and cannot cross that boundary). A
/// spawn failure is returned as `Err` (the caller reports it on
/// stderr and exits nonzero, as for a reader I/O error).
fn spawn_stdio_reader<R, W>(
    reader: R,
    writer: W,
    state: NativeMcpState,
) -> std::io::Result<std::thread::JoinHandle<std::io::Result<usize>>>
where
    R: BufRead + Send + 'static,
    W: Write + Send + 'static,
{
    std::thread::Builder::new()
        .name("mcp-stdio-reader".to_string())
        .spawn(move || {
            let mut writer = writer;
            run_stdio_reader(reader, &mut writer, &state)
        })
}

/// Join a thread from [`spawn_stdio_reader`]: a clean join
/// surfaces the reader's own `io::Result`; a panicked reader
/// thread surfaces as an `Err` (instead of a second panic on
/// the joining thread), so `main` reports it on stderr and
/// exits nonzero like any other stdio failure in this mode.
fn join_stdio_reader(
    handle: std::thread::JoinHandle<std::io::Result<usize>>,
) -> std::io::Result<usize> {
    match handle.join() {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::other(
            "mcp-stdio reader thread panicked",
        )),
    }
}

fn main() -> eframe::Result<()> {
    main::crash::install_crash_hook();

    let cli = cli_args_from_env();
    // `--version` takes precedence over `--help` when both are given
    // (the parser records both; `main` decides). Both exit before
    // any GUI launch, with the `Result` return type unchanged.
    if cli.print_version {
        println!("{}", version_string());
        return Ok(());
    }
    if cli.show_help {
        println!("Usage: openeditor-native [OPTIONS] [PROJECT_PATH]");
        println!("       openeditor-native <media-path> <width> <height> [duration-sec] [fps]  (preview spike)");
        println!("       openeditor-native --preview <media-path> --width <n> --height <n> [--duration <s>] [--fps <f>]  (preview spike, long-flag form)");
        println!();
        println!("Options:");
        println!("  -h, --help       Print help and exit");
        println!("  -V, --version    Print version and exit");
        println!("      --mcp-stdio    MCP stdio transport: JSON-RPC over stdin/stdout, no GUI (wins over preview/editor; --version/--help still exit first)");
        println!("      --doctor       With --mcp-stdio: run the MCP shim self-check (endpoint file, token, initialize, tools/list), print a report and exit 0/1 (no GUI)");
        println!("      --project <path>  Project file to open at startup (also --project=<path>)");
        println!("  --preview <media>  Preview spike launch; <media> follows --preview (requires --width and --height)");
        println!("      --width <n>    Preview width, > 0 (required with --preview)");
        println!("      --height <n>   Preview height, > 0 (required with --preview)");
        println!("      --duration <s> Preview duration in seconds (default 0)");
        println!("      --fps <f>      Preview frame rate (default 0)");
        println!();
        println!("Arguments:");
        println!("  [PROJECT_PATH]   Project file to open at startup (positional *.oreel, or --project <path>)");
        return Ok(());
    }

    // Resolve the launch mode once from the raw argv (T896). The
    // preview predicate inside the classifier is the original
    // preview-branch tail-parse moved verbatim (see
    // `preview_launch_mode`), so a valid preview launch below is
    // unchanged; what changes is that the first positional is now
    // only ever treated as a project in `Editor` mode. T1009: a
    // valid `--preview` flag form is checked before that
    // positional predicate (see `classify_launch_mode`).
    let raw_args: Vec<OsString> = env::args_os().collect();
    let mode = classify_launch_mode(&cli, &raw_args);
    // T1760: MCP stdio mode, handled here before any GUI init and
    // before `validated_project_arg` below (so no project-file
    // check or warning runs on this path). `--version`/`--help`
    // already exited above, so they keep precedence over
    // `--mcp-stdio`; `--mcp-stdio` in turn wins over both GUI
    // modes (`Preview`/`Editor`). Exit 0 when the reader finishes
    // cleanly; on an I/O error report it on stderr and exit 1
    // (stdout carries only JSON-RPC lines in this mode).
    if matches!(mode, CliLaunchMode::McpStdio) {
        // T3135: `--mcp-stdio --doctor` runs the native shim self-check
        // (web `mcp-shim/index.ts --doctor`) instead of serving stdio:
        // prints the report on stdout and exits 0 when every link is
        // healthy, 1 otherwise. No GUI and no state setup on this path.
        if has_mcp_doctor_flag(&raw_args) {
            let report = native_doctor_report();
            print!("{}", format_doctor_report(&report));
            let _ = std::io::stdout().flush();
            std::process::exit(if report.ok { 0 } else { 1 });
        }
        // T2321: seed the path guard from the persisted settings
        // roots before serving, mirroring the HTTP host's
        // `start_mcp` seed (`app.rs`). Startup-only by necessity:
        // a running GUI's later settings edits (its live
        // `apply_mcp_allowed_roots` re-copy) cannot reach this
        // separate stdio process; the new roots apply on the next
        // stdio launch. `Settings::load` is infallible
        // (missing/corrupt -> defaults), so use its reporting
        // twin at the default path to stay honest: only an
        // existing-but-corrupt file is a load failure worth a
        // stderr note, and it falls back to deny-all roots (the
        // report's `settings` are the defaults then). stdout
        // carries only JSON-RPC in this mode, hence `eprintln!`.
        // T2333: seed the confirmation policy the same way from
        // the same report (`mcp_require_confirmation`, T2322) —
        // also startup-only: a GUI toggle after this launch is
        // not seen by this separate stdio process until it is
        // relaunched (same limitation as the roots above). On
        // corrupt recovery the defaults map to `AllowAll`.
        let mut state = NativeMcpState::default();
        let persisted_path = settings_path();
        let report = Settings::load_from_path_report(&persisted_path);
        if report.recovered_from_corrupt {
            match &report.backup_path {
                Some(backup) => eprintln!(
                    "mcp-stdio: could not load settings from {}; \
                     backing up the corrupt file to {} and using \
                     default deny-all MCP allowed roots",
                    persisted_path.display(),
                    backup.display()
                ),
                None => eprintln!(
                    "mcp-stdio: could not load settings from {}; \
                     using default deny-all MCP allowed roots",
                    persisted_path.display()
                ),
            }
        }
        state.set_allowed_roots(stdio_roots_from_settings(&report.settings));
        state.set_confirmation_policy(stdio_policy_from_settings(&report.settings));
        // T2963: serve on a spawned reader thread fed the real
        // stdin/stdout handles and join it here, so this process
        // stays exclusively in stdio mode (no GUI launch below)
        // while matching `run_stdio_reader`'s documented
        // follow-up wiring (spawn a thread feeding it real
        // stdin/stdout). Owned handles move into the thread; the
        // previous main-thread `stdin().lock()` / `stdout().lock()`
        // guards borrow locals and cannot move across it.
        let served = spawn_stdio_reader(
            std::io::BufReader::new(std::io::stdin()),
            std::io::stdout(),
            state,
        )
        .and_then(join_stdio_reader);
        match served {
            Ok(_) => return Ok(()),
            Err(e) => {
                eprintln!("mcp-stdio: {e}");
                std::process::exit(1);
            }
        }
    }
    // Hoisted above the launch `match` (T1405): computed once here
    // so the `Editor` arm below can borrow it for its log line and
    // the final call can move it. The `Preview` arm returns early,
    // so it never moves `validated`; preview invocations already
    // yield `None` inside `validated_project_arg` (preview
    // suppression in `take_project_arg`), so hoisting adds no
    // filesystem check or warning on that path.
    let validated = validated_project_arg(&raw_args);
    match mode {
        CliLaunchMode::McpStdio => {
            // Handled (and returned/exited) above, before
            // `validated` was computed; unreachable in practice.
            // A harmless success exit (not a panic) keeps the
            // `match` exhaustive.
            return Ok(());
        }
        CliLaunchMode::Preview {
            path,
            width,
            height,
            duration,
            fps,
        } => {
            return run_native_with_app(NativeEditorApp::with_preview_source(
                path, width, height, duration, fps,
            ));
        }
        CliLaunchMode::Editor { project_path } => {
            // Fall-through warning preserved from the original
            // preview branch: it fired for any first raw token
            // whose following width/height did not both parse
            // `> 0` (including a lone project path), then fell
            // through to the full editor. In `Editor` mode that
            // condition is exactly "a first raw token exists".
            // T1009: an attempted `--preview` flag form that did
            // not parse (missing/invalid dimensions or media)
            // gets the flag-form hint instead; a pure flag
            // attempt always lands here in `Editor` mode.
            if preview_flag_index(&raw_args).is_some() {
                eprintln!(
                    "preview spike: usage: --preview <media-path> --width <n> --height <n> \
                     [--duration <s>] [--fps <f>] \
                     (probe dimensions are required; starting the full editor)"
                );
            } else if raw_args.get(1).is_some() {
                eprintln!(
                    "preview spike: usage: <media-path> <width> <height> [duration-sec] [fps] \
                     (probe dimensions are required; starting the full editor)"
                );
            }
            // Logged on the full-editor path only, and only for an
            // `Editor` project: a preview launch returned above, and
            // its first positional is a media path, not a project.
            //
            // T1234/T1405: `take_project_arg` extracts a `.oreel`
            // positional / `--project <path>` candidate and the
            // hoisted `validated_project_arg` requires
            // exists+is_file; a missing/non-file candidate has
            // already warned on stderr inside the validator and
            // simply falls through to the welcome screen below (no
            // panic, no nonzero exit). `validated` is borrowed
            // here (moved only by the final launch call) and is
            // passed to the app, never raw `cli.project_path` (the
            // preview-spike form's first positional is a media
            // path). The classifier's `project_path` log below is
            // kept only for the legacy any-first-positional case
            // with no T1234 candidate (e.g. an invalid preview
            // tail), preserving the pre-existing log line.
            let candidate = take_project_arg(&raw_args);
            if let Some(path) = &validated {
                eprintln!("openeditor-native: opening {}", path.display());
            } else if candidate.is_none() {
                if let Some(path) = &project_path {
                    eprintln!("openeditor-native: opening {}", path.display());
                }
            }
        }
    }
    run_native_with_fallback(validated)
}

/// Android entrypoint (PR-A): the cdylib's `android_main` symbol, called
/// by the NativeActivity glue with the `AndroidApp` handle that
/// `app::run_native_android` threads into eframe's `event_loop_builder`
/// hook (`with_android_app`) before winit builds the event loop.
///
/// NOTE: exact symbol/ABI form must be confirmed against
/// android-activity 0.6.1 at first CI (source unverified locally);
/// `#[unsafe(no_mangle)]` shown as in android-activity examples. The
/// crash hook is installed here too, mirroring desktop `fn main` —
/// Android never reaches the argv `main`, so without this call
/// crashes on Android would go unlogged.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    main::crash::install_crash_hook();
    let _ = main::app::run_native_android(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> CliArgs {
        parse_cli_args(args.iter().map(|arg| arg.to_string()))
    }

    fn os_args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(|arg| OsString::from(*arg)).collect()
    }

    fn classify_strs(args: &[&str]) -> CliLaunchMode {
        let raw = os_args(args);
        let cli = parse_cli_args_os(raw.iter().cloned());
        classify_launch_mode(&cli, &raw)
    }

    fn defaults() -> CliArgs {
        CliArgs {
            project_path: None,
            print_version: false,
            show_help: false,
            mcp_stdio: false,
        }
    }

    #[test]
    fn empty_and_argv0_only_are_defaults() {
        assert_eq!(parse_cli_args(std::iter::empty::<String>()), defaults());
        assert_eq!(parse_strs(&["openeditor-native"]), defaults());
        // argv0 is skipped even when it looks like a flag.
        assert_eq!(parse_strs(&["--version"]), defaults());
    }

    #[test]
    fn version_flags() {
        for flag in ["--version", "-V"] {
            let cli = parse_strs(&["openeditor-native", flag]);
            assert!(cli.print_version, "{flag} should set print_version");
            assert!(!cli.show_help);
            assert_eq!(cli.project_path, None);
        }
        // The parser records a following positional too; `main`'s
        // version-first precedence is what discards it.
        let cli = parse_strs(&["openeditor-native", "--version", "proj.oreel"]);
        assert!(cli.print_version);
        assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
    }

    #[test]
    fn version_string_embeds_package_version() {
        // Prefix is the pre-existing `--version` output prefix
        // (`openeditor-native`, as in the help/error strings), so
        // `--version` output stays byte-identical after
        // centralising it in `version_string`.
        let version = version_string();
        assert!(version.contains(env!("CARGO_PKG_VERSION")), "{version}");
        assert!(version.starts_with("openeditor-native "), "{version}");
        assert_eq!(
            version,
            format!("openeditor-native {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn help_flags() {
        for flag in ["--help", "-h"] {
            let cli = parse_strs(&["openeditor-native", flag]);
            assert!(cli.show_help, "{flag} should set show_help");
            assert!(!cli.print_version);
            assert_eq!(cli.project_path, None);
        }
    }

    #[test]
    fn both_flags_are_recorded() {
        let cli = parse_strs(&["openeditor-native", "-h", "-V"]);
        assert!(cli.show_help);
        assert!(cli.print_version);
    }

    #[test]
    fn first_positional_wins() {
        let cli = parse_strs(&["openeditor-native", "first.oreel", "second.oreel"]);
        assert_eq!(cli.project_path, Some(PathBuf::from("first.oreel")));
        assert!(!cli.print_version && !cli.show_help);
    }

    #[test]
    fn flags_after_positional_are_still_parsed() {
        let cli = parse_strs(&["openeditor-native", "proj.oreel", "--version"]);
        assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
        assert!(cli.print_version);
    }

    #[test]
    fn unknown_flags_are_ignored_and_do_not_consume_next() {
        // Exact-match only: neither bundling nor `--flag=value` forms
        // are recognised, and the following token stays positional.
        for args in [
            ["openeditor-native", "--bogus", "proj.oreel"],
            ["openeditor-native", "-hV", "proj.oreel"],
            ["openeditor-native", "--version=x", "proj.oreel"],
        ] {
            let cli = parse_strs(&args);
            assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
            assert!(!cli.print_version && !cli.show_help);
        }
        assert_eq!(parse_strs(&["openeditor-native", "--bogus"]), defaults());
    }

    #[test]
    fn double_dash_stops_flag_parsing() {
        let cli = parse_strs(&["openeditor-native", "--", "--version"]);
        assert_eq!(cli.project_path, Some(PathBuf::from("--version")));
        assert!(!cli.print_version);

        let cli = parse_strs(&["openeditor-native", "--", "-h", "later.oreel"]);
        assert_eq!(cli.project_path, Some(PathBuf::from("-h")));
        assert!(!cli.show_help);
    }

    #[test]
    fn double_dash_after_positional() {
        let cli = parse_strs(&["openeditor-native", "proj.oreel", "--", "--help"]);
        assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
        assert!(!cli.show_help);
    }

    #[test]
    fn single_dash_is_positional() {
        let cli = parse_strs(&["openeditor-native", "-"]);
        assert_eq!(cli.project_path, Some(PathBuf::from("-")));
        assert!(!cli.print_version && !cli.show_help);
    }

    #[test]
    fn string_and_os_parsers_agree() {
        let from_strings = parse_strs(&["openeditor-native", "--help", "proj.oreel"]);
        let from_os = parse_cli_args_os(vec![
            OsString::from("openeditor-native"),
            OsString::from("--help"),
            OsString::from("proj.oreel"),
        ]);
        assert_eq!(from_strings, from_os);
    }

    #[test]
    fn is_preview_invocation_matches_original_tail_parse() {
        let cases: &[(&[&str], bool)] = &[
            (&[], false),
            (&["openeditor-native"], false),
            (&["openeditor-native", "media.mp4"], false),
            (&["openeditor-native", "media.mp4", "640"], false),
            (&["openeditor-native", "media.mp4", "640", "480"], true),
            (&["openeditor-native", "media.mp4", "640", "480", "1.5", "30"], true),
            // Trailing tokens beyond [fps] are ignored.
            (
                &["openeditor-native", "media.mp4", "640", "480", "1.5", "30", "extra"],
                true,
            ),
            // Missing/unparsable/zero dimensions are not preview.
            (&["openeditor-native", "media.mp4", "0", "480"], false),
            (&["openeditor-native", "media.mp4", "640", "0"], false),
            (&["openeditor-native", "media.mp4", "abc", "480"], false),
            (&["openeditor-native", "media.mp4", "640", "xyz"], false),
            // The f64 -> u32 truncation is part of the predicate.
            (&["openeditor-native", "media.mp4", "640.9", "480.9"], true),
            (&["openeditor-native", "media.mp4", "0.9", "480"], false),
            (&["openeditor-native", "media.mp4", "-640", "480"], false),
            // argv0 is always skipped, whatever it contains.
            (&["--version", "media.mp4", "640", "480"], true),
            (&["openeditor-native", "proj.oreel"], false),
        ];
        for &(args, expected) in cases {
            assert_eq!(is_preview_invocation(&os_args(args)), expected, "{args:?}");
        }
    }

    #[test]
    fn classify_launch_mode_table() {
        // Documented preview form, with and without the optional tail;
        // missing/invalid duration/fps default to 0.0 as before.
        assert_eq!(
            classify_strs(&["openeditor-native", "media.mp4", "640", "480"]),
            CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 0.0,
            }
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "media.mp4", "640", "480", "1.5", "30"]),
            CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 1.5,
                fps: 30.0,
            }
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "media.mp4", "640.9", "480.9", "abc", "xyz"]),
            CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 0.0,
            }
        );
        // Documented editor forms.
        assert_eq!(
            classify_strs(&["openeditor-native", "proj.oreel"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "--", "proj.oreel"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
        assert_eq!(
            classify_strs(&["openeditor-native"]),
            CliLaunchMode::Editor { project_path: None }
        );
        assert_eq!(
            classify_strs(&[]),
            CliLaunchMode::Editor { project_path: None }
        );
        // Ambiguous overlap of the documented forms: a project-shaped
        // first token followed by valid dimensions IS a preview
        // invocation (its first token is the media path), not a project.
        assert_eq!(
            classify_strs(&["openeditor-native", "proj.oreel", "640", "480"]),
            CliLaunchMode::Preview {
                path: "proj.oreel".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 0.0,
            }
        );
        // First token with missing/invalid dimensions falls back to
        // the editor with that token as project, as before.
        assert_eq!(
            classify_strs(&["openeditor-native", "proj.oreel", "640"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "media.mp4", "0", "480"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("media.mp4")),
            }
        );
        // Version/help precedence (main exits on them before the mode
        // is consulted): inert Editor(None), even for a preview tail.
        assert_eq!(
            classify_strs(&["openeditor-native", "--version", "proj.oreel"]),
            CliLaunchMode::Editor { project_path: None }
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "--help"]),
            CliLaunchMode::Editor { project_path: None }
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "media.mp4", "640", "480", "--version"]),
            CliLaunchMode::Editor { project_path: None }
        );
    }

    #[test]
    fn effective_project_path_suppresses_preview_and_flags() {
        let effective = |args: &[&str]| {
            let raw = os_args(args);
            let cli = parse_cli_args_os(raw.iter().cloned());
            effective_project_path(&cli, &raw)
        };
        // Editor project passes through; no positional stays None.
        assert_eq!(
            effective(&["openeditor-native", "proj.oreel"]),
            Some(PathBuf::from("proj.oreel"))
        );
        assert_eq!(effective(&["openeditor-native"]), None);
        assert_eq!(effective(&[]), None);
        // Invalid preview tail: first positional is a project, as before.
        assert_eq!(
            effective(&["openeditor-native", "proj.oreel", "640"]),
            Some(PathBuf::from("proj.oreel"))
        );
        // Preview-shaped tail: CliArgs still records the first
        // positional, but effectively it is a media path, never a project.
        let raw = os_args(&["openeditor-native", "proj.oreel", "640", "480"]);
        let cli = parse_cli_args_os(raw.iter().cloned());
        assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
        assert_eq!(effective_project_path(&cli, &raw), None);
        // Version/help suppress the project too.
        assert_eq!(
            effective(&["openeditor-native", "--version", "proj.oreel"]),
            None
        );
        assert_eq!(
            effective(&["openeditor-native", "--help", "proj.oreel"]),
            None
        );
        assert_eq!(
            effective(&["openeditor-native", "media.mp4", "640", "480", "--version"]),
            None
        );
    }

    // ---- T1009: explicit `--preview` long-flag form ----

    #[test]
    fn parse_preview_flags_full_and_any_order() {
        let expected = CliLaunchMode::Preview {
            path: "media.mp4".to_string(),
            width: 640,
            height: 480,
            duration: 1.5,
            fps: 30.0,
        };
        // Canonical order.
        assert_eq!(
            parse_preview_flags(&os_args(&[
                "openeditor-native",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
                "--duration",
                "1.5",
                "--fps",
                "30",
            ])),
            Some(expected.clone())
        );
        // Any order: flags (and the media token) interleaved.
        assert_eq!(
            parse_preview_flags(&os_args(&[
                "openeditor-native",
                "--preview",
                "--fps",
                "30",
                "--height",
                "480",
                "media.mp4",
                "--width",
                "640",
                "--duration",
                "1.5",
            ])),
            Some(expected)
        );
    }

    #[test]
    fn parse_preview_flags_partial_and_optional_defaults() {
        // Only the required flags: optionals default to 0.0.
        assert_eq!(
            parse_preview_flags(&os_args(&[
                "openeditor-native",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
            ])),
            Some(CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 0.0,
            })
        );
        // One optional present.
        assert_eq!(
            parse_preview_flags(&os_args(&[
                "openeditor-native",
                "--preview",
                "media.mp4",
                "--height",
                "480",
                "--width",
                "640",
                "--fps",
                "24",
            ])),
            Some(CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 24.0,
            })
        );
        // Missing/unparsable optionals mirror the positional form:
        // they default to 0.0 without invalidating the launch.
        for tail in [
            &["--duration", "abc", "--fps", "xyz"][..],
            &["--duration"][..],
        ] {
            let mut args = vec!["openeditor-native", "--preview", "media.mp4", "--width", "640", "--height", "480"];
            args.extend_from_slice(tail);
            assert_eq!(
                parse_preview_flags(&os_args(&args)),
                Some(CliLaunchMode::Preview {
                    path: "media.mp4".to_string(),
                    width: 640,
                    height: 480,
                    duration: 0.0,
                    fps: 0.0,
                }),
                "{args:?}"
            );
        }
    }

    #[test]
    fn parse_preview_flags_missing_or_invalid_dims() {
        let cases: &[&[&str]] = &[
            &[],
            &["openeditor-native"],
            // No `--preview` token: the pure flag parser never
            // accepts the positional form.
            &["openeditor-native", "media.mp4", "640", "480"],
            // argv0 is skipped: a `--preview` argv0 does not count.
            &["--preview", "media.mp4", "--width", "640", "--height", "480"],
            &["openeditor-native", "--preview"],
            &["openeditor-native", "--preview", "media.mp4"],
            // Missing media (both values are consumed as flag values).
            &["openeditor-native", "--preview", "--width", "640", "--height", "480"],
            // Missing one dimension.
            &["openeditor-native", "--preview", "media.mp4", "--height", "480"],
            &["openeditor-native", "--preview", "media.mp4", "--width", "640"],
            // Unparsable / zero / negative dimensions.
            &["openeditor-native", "--preview", "media.mp4", "--width", "abc", "--height", "480"],
            &["openeditor-native", "--preview", "media.mp4", "--width", "640", "--height", "xyz"],
            &["openeditor-native", "--preview", "media.mp4", "--width", "0", "--height", "480"],
            &["openeditor-native", "--preview", "media.mp4", "--width", "640", "--height", "0"],
            &["openeditor-native", "--preview", "media.mp4", "--width", "0.9", "--height", "480"],
            &["openeditor-native", "--preview", "media.mp4", "--width", "-640", "--height", "480"],
            // Flag with no following value.
            &["openeditor-native", "--preview", "media.mp4", "--height", "480", "--width"],
            // `--flag=value` spellings are not supported.
            &["openeditor-native", "--preview", "media.mp4", "--width=640", "--height=480"],
            // Dimensions after a `--` separator do not count.
            &["openeditor-native", "--preview", "media.mp4", "--", "--width", "640", "--height", "480"],
        ];
        for args in cases {
            assert_eq!(parse_preview_flags(&os_args(args)), None, "{args:?}");
        }
    }

    #[test]
    fn parse_preview_flags_truncates_dims_like_positional() {
        // The f64 -> u32 truncation matches `preview_launch_mode`.
        assert_eq!(
            parse_preview_flags(&os_args(&[
                "openeditor-native",
                "--preview",
                "media.mp4",
                "--width",
                "640.9",
                "--height",
                "480.9",
            ])),
            Some(CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 0.0,
            })
        );
    }

    #[test]
    fn classify_preview_flag_precedence() {
        // Defined precedence (T1009): a `--preview` token anywhere
        // after argv0 (before `--`) triggers the flag parse, and a
        // VALID flag form wins over any positional -- including a
        // positional that precedes it (flags after a positional
        // are not ignored by the classifier, whatever `CliArgs`
        // recorded as the first positional).
        assert_eq!(
            classify_strs(&[
                "openeditor-native",
                "proj.oreel",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
                "--duration",
                "1.5",
                "--fps",
                "30",
            ]),
            CliLaunchMode::Preview {
                path: "media.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 1.5,
                fps: 30.0,
            }
        );
        // Valid flag form also beats a valid positional preview.
        assert_eq!(
            classify_strs(&[
                "openeditor-native",
                "positional.mp4",
                "111",
                "222",
                "--preview",
                "flag.mp4",
                "--width",
                "640",
                "--height",
                "480",
            ]),
            CliLaunchMode::Preview {
                path: "flag.mp4".to_string(),
                width: 640,
                height: 480,
                duration: 0.0,
                fps: 0.0,
            }
        );
        // An INVALID flag attempt falls through to the untouched
        // positional logic: a separately valid positional tail
        // still launches its preview (duration/fps slots read the
        // `--preview`/`flag.mp4` tokens and default to 0.0).
        assert_eq!(
            classify_strs(&[
                "openeditor-native",
                "positional.mp4",
                "111",
                "222",
                "--preview",
                "flag.mp4",
                "--width",
                "0",
                "--height",
                "480",
            ]),
            CliLaunchMode::Preview {
                path: "positional.mp4".to_string(),
                width: 111,
                height: 222,
                duration: 0.0,
                fps: 0.0,
            }
        );
        // `--preview` after a `--` separator is a positional, not
        // a flag: editor mode with that token as the project.
        assert_eq!(
            classify_strs(&[
                "openeditor-native",
                "--",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
            ]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("--preview")),
            }
        );
        // Version/help keep their existing top precedence over
        // both preview forms.
        for args in [
            &[
                "openeditor-native",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
                "--help",
            ][..],
            &[
                "openeditor-native",
                "--version",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
            ][..],
        ] {
            assert_eq!(
                classify_strs(args),
                CliLaunchMode::Editor { project_path: None },
                "{args:?}"
            );
        }
    }

    #[test]
    fn classify_preview_flag_invalid_falls_back_to_editor() {
        // Pure flag attempts with missing/invalid dimensions land
        // in Editor mode via the positional classifier (`main`
        // prints the flag usage hint there), with the first
        // positional as the would-be project, exactly like an
        // invalid positional preview tail.
        for args in [
            &["openeditor-native", "--preview", "media.mp4", "--width", "640"][..],
            &["openeditor-native", "--preview", "media.mp4", "--width", "abc", "--height", "480"][..],
            &["openeditor-native", "--preview", "media.mp4", "--width", "0", "--height", "480"][..],
            &["openeditor-native", "--preview", "media.mp4"][..],
        ] {
            assert_eq!(
                classify_strs(args),
                CliLaunchMode::Editor {
                    project_path: Some(PathBuf::from("media.mp4")),
                },
                "{args:?}"
            );
        }
        // Bare `--preview`: editor with no project.
        assert_eq!(
            classify_strs(&["openeditor-native", "--preview"]),
            CliLaunchMode::Editor { project_path: None }
        );
        // An invalid flag attempt after a project positional
        // keeps that project.
        assert_eq!(
            classify_strs(&[
                "openeditor-native",
                "proj.oreel",
                "--preview",
                "media.mp4",
                "--width",
                "0",
                "--height",
                "480",
            ]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
    }

    #[test]
    fn preview_flag_form_suppresses_effective_project() {
        let valid = &[
            "openeditor-native",
            "--preview",
            "media.mp4",
            "--width",
            "640",
            "--height",
            "480",
        ][..];
        assert!(is_preview_invocation(&os_args(valid)));
        assert!(!is_preview_invocation(&os_args(&[
            "openeditor-native",
            "--preview",
            "media.mp4",
            "--width",
            "0",
            "--height",
            "480",
        ])));
        // `CliArgs` alone records the media as the first
        // positional, but effectively it is a media path, never
        // a project; an invalid flag attempt leaves it a project.
        let raw = os_args(valid);
        let cli = parse_cli_args_os(raw.iter().cloned());
        assert_eq!(cli.project_path, Some(PathBuf::from("media.mp4")));
        assert_eq!(effective_project_path(&cli, &raw), None);
        let raw = os_args(&[
            "openeditor-native",
            "--preview",
            "media.mp4",
            "--width",
            "0",
            "--height",
            "480",
        ]);
        let cli = parse_cli_args_os(raw.iter().cloned());
        assert_eq!(
            effective_project_path(&cli, &raw),
            Some(PathBuf::from("media.mp4"))
        );
    }

    // ---- T1234: `.oreel` positional / `--project` extraction ----

    #[test]
    fn take_project_arg_table() {
        let cases: &[(&[&str], Option<&str>)] = &[
            (&[], None),
            (&["openeditor-native"], None),
            // argv0 is always skipped, whatever it contains.
            (&["proj.oreel"], None),
            (&["openeditor-native", "proj.oreel"], Some("proj.oreel")),
            (&["openeditor-native", "PROJ.OREEL"], Some("PROJ.OREEL")),
            (
                &["openeditor-native", "some/dir/proj.oreel"],
                Some("some/dir/proj.oreel"),
            ),
            (&["openeditor-native", ".oreel"], Some(".oreel")),
            // First positional wins.
            (
                &["openeditor-native", "first.oreel", "second.oreel"],
                Some("first.oreel"),
            ),
            // Non-.oreel positional is not a project candidate.
            (&["openeditor-native", "media.mp4"], None),
            (&["openeditor-native", "proj.oreel.bak"], None),
            (&["openeditor-native", "-"], None),
            // Explicit --project, space and `=` forms, any extension.
            (
                &["openeditor-native", "--project", "proj.oreel"],
                Some("proj.oreel"),
            ),
            (
                &["openeditor-native", "--project", "custom.bin"],
                Some("custom.bin"),
            ),
            (
                &["openeditor-native", "--project=proj.oreel"],
                Some("proj.oreel"),
            ),
            (&["openeditor-native", "--project="], None),
            // Missing --project value.
            (&["openeditor-native", "--project"], None),
            // First explicit wins; explicit beats positional.
            (
                &[
                    "openeditor-native",
                    "--project",
                    "first.oreel",
                    "--project",
                    "second.oreel",
                ],
                Some("first.oreel"),
            ),
            (
                &["openeditor-native", "other.oreel", "--project", "explicit.oreel"],
                Some("explicit.oreel"),
            ),
            // Unknown flags are ignored and do not consume the next token.
            (
                &["openeditor-native", "--bogus", "proj.oreel"],
                Some("proj.oreel"),
            ),
            (
                &["openeditor-native", "--bogus=1", "proj.oreel"],
                Some("proj.oreel"),
            ),
            (&["openeditor-native", "--bogus"], None),
            // `--` terminator: a positional still counts, the
            // `--project` spelling after it does not.
            (&["openeditor-native", "--", "proj.oreel"], Some("proj.oreel")),
            (&["openeditor-native", "--", "--project", "proj.oreel"], None),
            (&["openeditor-native", "--", "--project"], None),
            // `--project` followed by `--`: no explicit value, but
            // the positional after the terminator still counts.
            (
                &["openeditor-native", "--project", "--", "proj.oreel"],
                Some("proj.oreel"),
            ),
            // Version/help suppression (main exits on them first).
            (&["openeditor-native", "--help", "proj.oreel"], None),
            (&["openeditor-native", "-h", "proj.oreel"], None),
            (&["openeditor-native", "--version", "proj.oreel"], None),
            (&["openeditor-native", "--", "--help"], None),
            // Preview suppression, positional and flag forms.
            (&["openeditor-native", "media.mp4", "640", "480"], None),
            (&["openeditor-native", "proj.oreel", "640", "480"], None),
            (
                &[
                    "openeditor-native",
                    "--preview",
                    "media.mp4",
                    "--width",
                    "640",
                    "--height",
                    "480",
                ],
                None,
            ),
            (
                &[
                    "openeditor-native",
                    "--preview",
                    "proj.oreel",
                    "--width",
                    "640",
                    "--height",
                    "480",
                ],
                None,
            ),
        ];
        for &(args, expected) in cases {
            assert_eq!(
                take_project_arg(&os_args(args)),
                expected.map(PathBuf::from),
                "{args:?}"
            );
        }
    }

    #[test]
    fn validated_project_arg_missing_file_and_directory() {
        fn temp_path(label: &str, extension: &str) -> PathBuf {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            std::env::temp_dir().join(format!(
                "openreel-t1234-{label}-{}-{nanos}.{extension}",
                std::process::id()
            ))
        }
        fn argv(tokens: &[OsString]) -> Vec<OsString> {
            let mut args = vec![OsString::from("openeditor-native")];
            args.extend(tokens.iter().cloned());
            args
        }

        // Missing file: the syntactic parse succeeds, validation
        // drops it (welcome-screen fallback, no panic), for both
        // the positional and the explicit form.
        let missing = temp_path("missing", "oreel");
        let _ = std::fs::remove_file(&missing);
        let positional = argv(&[missing.clone().into_os_string()]);
        assert_eq!(take_project_arg(&positional), Some(missing.clone()));
        assert_eq!(validated_project_arg(&positional), None);
        let explicit = argv(&[
            OsString::from("--project"),
            missing.clone().into_os_string(),
        ]);
        assert_eq!(take_project_arg(&explicit), Some(missing.clone()));
        assert_eq!(validated_project_arg(&explicit), None);

        // An existing file passes validation.
        let existing = temp_path("existing", "oreel");
        std::fs::write(&existing, b"{}").expect("create temp project file");
        let existing_args = argv(&[existing.clone().into_os_string()]);
        assert_eq!(
            validated_project_arg(&existing_args),
            Some(existing.clone())
        );
        let _ = std::fs::remove_file(&existing);

        // A directory named *.oreel exists but is not a file.
        let dir = temp_path("dir", "oreel");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).expect("create temp project dir");
        let dir_args = argv(&[dir.clone().into_os_string()]);
        assert_eq!(take_project_arg(&dir_args), Some(dir.clone()));
        assert_eq!(validated_project_arg(&dir_args), None);
        let _ = std::fs::remove_dir_all(&dir);

        // No candidate at all stays None.
        assert_eq!(
            validated_project_arg(&os_args(&["openeditor-native"])),
            None
        );
        assert_eq!(
            validated_project_arg(&os_args(&["openeditor-native", "media.mp4"])),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_positional_is_preserved_exactly() {
        use std::os::unix::ffi::OsStringExt;

        let raw = OsString::from_vec(vec![0xff, b'p']);
        let cli = parse_cli_args_os(vec![OsString::from("openeditor-native"), raw.clone()]);
        assert_eq!(
            cli.project_path.map(|path| path.into_os_string()),
            Some(raw)
        );
        assert!(!cli.print_version && !cli.show_help);
    }

    // ---- T1760: `--mcp-stdio` mode ----

    #[test]
    fn mcp_stdio_flag_is_parsed_exactly_anywhere() {
        // Alone, before/after a positional, and after an unknown
        // flag (ignored, does not consume the next token). The
        // parser still records a following positional as
        // `project_path`; `classify_launch_mode`/`main` are what
        // discard it in this mode.
        for args in [
            &["openeditor-native", "--mcp-stdio"][..],
            &["openeditor-native", "--mcp-stdio", "proj.oreel"][..],
            &["openeditor-native", "proj.oreel", "--mcp-stdio"][..],
            &["openeditor-native", "--bogus", "--mcp-stdio", "proj.oreel"][..],
        ] {
            let cli = parse_strs(args);
            assert!(cli.mcp_stdio, "{args:?} should set mcp_stdio");
            assert!(!cli.print_version && !cli.show_help, "{args:?}");
        }
        assert_eq!(
            parse_strs(&["openeditor-native", "--mcp-stdio"]).project_path,
            None
        );
        assert_eq!(
            parse_strs(&["openeditor-native", "--mcp-stdio", "proj.oreel"]).project_path,
            Some(PathBuf::from("proj.oreel"))
        );
        // Exact match only: `--flag=value` spellings, suffixes, and
        // other cases are unknown flags (ignored, next token stays
        // positional), exactly like `--version=x`.
        for flag in ["--mcp-stdio=x", "--mcp-stdiox", "--MCP-STDIO", "-m"] {
            let cli = parse_strs(&["openeditor-native", flag, "proj.oreel"]);
            assert!(!cli.mcp_stdio, "{flag} must not set mcp_stdio");
            assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
        }
        // `--` ends flag parsing: the token becomes a positional.
        let cli = parse_strs(&["openeditor-native", "--", "--mcp-stdio"]);
        assert!(!cli.mcp_stdio);
        assert_eq!(cli.project_path, Some(PathBuf::from("--mcp-stdio")));
        // argv0 is always skipped, whatever it contains.
        assert_eq!(parse_strs(&["--mcp-stdio"]), defaults());
        // The parser records flags without deciding precedence:
        // `--help` alongside `--mcp-stdio` sets both fields; `main`
        // (and the classifier) let help/version win.
        let cli = parse_strs(&["openeditor-native", "--mcp-stdio", "--help"]);
        assert!(cli.mcp_stdio && cli.show_help);
    }

    #[test]
    fn mcp_doctor_flag_is_exact_and_keeps_stdio_classification() {
        // T3135: `--doctor` is recognised exactly after argv0 and before
        // a `--` separator; `--mcp-stdio --doctor` still classifies as
        // McpStdio (main checks the doctor flag inside that branch).
        assert!(has_mcp_doctor_flag(&os_args(&[
            "openeditor-native",
            "--mcp-stdio",
            "--doctor"
        ])));
        assert!(has_mcp_doctor_flag(&os_args(&[
            "openeditor-native",
            "--doctor",
            "--mcp-stdio"
        ])));
        assert!(!has_mcp_doctor_flag(&os_args(&["openeditor-native", "--mcp-stdio"])));
        assert!(!has_mcp_doctor_flag(&os_args(&["--doctor", "--mcp-stdio"])));
        assert!(!has_mcp_doctor_flag(&os_args(&[
            "openeditor-native",
            "--mcp-stdio",
            "--",
            "--doctor"
        ])));
        for flag in ["--doctor=1", "--doctors", "--DOCTOR"] {
            assert!(
                !has_mcp_doctor_flag(&os_args(&["openeditor-native", "--mcp-stdio", flag])),
                "{flag} must not match --doctor"
            );
        }
        let cli = parse_strs(&["openeditor-native", "--mcp-stdio", "--doctor"]);
        assert!(cli.mcp_stdio);
        assert_eq!(cli.project_path, None);
        assert_eq!(
            classify_strs(&["openeditor-native", "--mcp-stdio", "--doctor"]),
            CliLaunchMode::McpStdio
        );
        // The parser treats the unknown `--doctor` flag as inert (the
        // next token is not consumed): a trailing project path still
        // parses normally when `--mcp-stdio` is absent.
        let cli = parse_strs(&["openeditor-native", "--doctor", "proj.oreel"]);
        assert!(!cli.mcp_stdio);
        assert_eq!(cli.project_path, Some(PathBuf::from("proj.oreel")));
    }

    #[test]
    fn classify_mcp_stdio_wins_over_gui_modes() {
        // Bare flag.
        assert_eq!(
            classify_strs(&["openeditor-native", "--mcp-stdio"]),
            CliLaunchMode::McpStdio
        );
        // Precedence over a project path, on either side of it.
        for args in [
            &["openeditor-native", "--mcp-stdio", "proj.oreel"][..],
            &["openeditor-native", "proj.oreel", "--mcp-stdio"][..],
        ] {
            assert_eq!(classify_strs(args), CliLaunchMode::McpStdio, "{args:?}");
        }
        // Precedence over a positional preview tail.
        assert_eq!(
            classify_strs(&["openeditor-native", "media.mp4", "640", "480", "--mcp-stdio"]),
            CliLaunchMode::McpStdio
        );
        assert_eq!(
            classify_strs(&["openeditor-native", "--mcp-stdio", "media.mp4", "640", "480"]),
            CliLaunchMode::McpStdio
        );
        // Precedence over a valid `--preview` flag form, on either
        // side of it.
        for args in [
            &[
                "openeditor-native",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
                "--mcp-stdio",
            ][..],
            &[
                "openeditor-native",
                "--mcp-stdio",
                "--preview",
                "media.mp4",
                "--width",
                "640",
                "--height",
                "480",
            ][..],
        ] {
            assert_eq!(classify_strs(args), CliLaunchMode::McpStdio, "{args:?}");
        }
    }

    #[test]
    fn classify_version_help_keep_precedence_over_mcp_stdio() {
        // Existing early-exit order is preserved: `--version` /
        // `--help` exit in `main` before the mode is consulted, so
        // the classifier reports them as inert `Editor { None }`
        // even with `--mcp-stdio` present (on either side).
        for args in [
            &["openeditor-native", "--mcp-stdio", "--version"][..],
            &["openeditor-native", "--version", "--mcp-stdio"][..],
            &["openeditor-native", "--mcp-stdio", "--help"][..],
            &["openeditor-native", "--help", "--mcp-stdio"][..],
            &["openeditor-native", "--mcp-stdio", "-h"][..],
            &["openeditor-native", "--mcp-stdio", "-V"][..],
        ] {
            assert_eq!(
                classify_strs(args),
                CliLaunchMode::Editor { project_path: None },
                "{args:?}"
            );
        }
        // After `--` the token is a positional, not the flag:
        // editor mode with that token as the project.
        assert_eq!(
            classify_strs(&["openeditor-native", "--", "--mcp-stdio"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("--mcp-stdio")),
            }
        );
        // argv0 is skipped: a `--mcp-stdio` argv0 does not count.
        assert_eq!(
            classify_strs(&["--mcp-stdio", "proj.oreel"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
        // Near-miss spellings are unknown flags: editor mode, with
        // the following positional as the project (unchanged).
        assert_eq!(
            classify_strs(&["openeditor-native", "--mcp-stdio=x", "proj.oreel"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
    }

    #[test]
    fn mcp_stdio_suppresses_project_unknown_flags_unchanged() {
        let effective = |args: &[&str]| {
            let raw = os_args(args);
            let cli = parse_cli_args_os(raw.iter().cloned());
            effective_project_path(&cli, &raw)
        };
        // `--mcp-stdio` suppresses any project, on either side.
        for args in [
            &["openeditor-native", "--mcp-stdio", "proj.oreel"][..],
            &["openeditor-native", "proj.oreel", "--mcp-stdio"][..],
        ] {
            assert_eq!(effective(args), None, "{args:?}");
            assert_eq!(take_project_arg(&os_args(args)), None, "{args:?}");
        }
        // Unknown flags are unchanged: ignored without consuming
        // the next token, and no `mcp_stdio` is set.
        let cli = parse_strs(&["openeditor-native", "--bogus"]);
        assert_eq!(cli, defaults());
        assert_eq!(
            classify_strs(&["openeditor-native", "--bogus", "proj.oreel"]),
            CliLaunchMode::Editor {
                project_path: Some(PathBuf::from("proj.oreel")),
            }
        );
        assert_eq!(
            take_project_arg(&os_args(&["openeditor-native", "--bogus", "proj.oreel"])),
            Some(PathBuf::from("proj.oreel"))
        );
    }

    // ---- T2321: stdio roots seeded from persisted settings ----

    #[test]
    fn stdio_roots_from_settings_table() {
        // Empty settings roots -> empty vec: the deny-all pin.
        // `set_allowed_roots(vec![])` installs the same guard as
        // `NativeMcpState::default()`, so a first-run stdio host
        // (or one whose settings failed to load, yielding
        // `Settings::default()`) denies every path argument.
        // Non-empty roots map verbatim, in order.
        let cases: &[(&[&str], &[&str])] = &[
            (&[], &[]),
            (&["/tmp/foo"], &["/tmp/foo"]),
            (
                &["/tmp/foo", "/tmp/bar", "media"],
                &["/tmp/foo", "/tmp/bar", "media"],
            ),
        ];
        for &(roots, expected) in cases {
            let mut settings = Settings::default();
            settings.set_mcp_allowed_roots(
                roots.iter().map(|root| root.to_string()).collect(),
            );
            assert_eq!(
                stdio_roots_from_settings(&settings),
                expected
                    .iter()
                    .map(|root| PathBuf::from(*root))
                    .collect::<Vec<_>>(),
                "{roots:?}"
            );
        }
        assert_eq!(
            stdio_roots_from_settings(&Settings::default()),
            Vec::<PathBuf>::new()
        );
        // End-to-end pin for the branch in `main`: seeding a
        // default state with the mapped roots installs exactly
        // those roots in its path guard.
        let mut settings = Settings::default();
        settings.set_mcp_allowed_roots(vec!["/tmp/foo".to_string(), "/tmp/bar".to_string()]);
        let mut state = NativeMcpState::default();
        state.set_allowed_roots(stdio_roots_from_settings(&settings));
        assert_eq!(
            state.path_guard.allowed_roots,
            vec![PathBuf::from("/tmp/foo"), PathBuf::from("/tmp/bar")]
        );
        let mut denied = NativeMcpState::default();
        denied.set_allowed_roots(stdio_roots_from_settings(&Settings::default()));
        assert!(denied.path_guard.allowed_roots.is_empty());
    }

    // ---- T2333: stdio confirmation policy seeded from settings ----

    #[test]
    fn stdio_policy_from_settings_table() {
        // `true` (T2322 opt-in) -> ConfirmMutations; `false`
        // (the default, and the missing-field value for older
        // settings JSON) -> AllowAll, the pre-existing behavior.
        // This is the exact mapping the HTTP host applies in
        // `start_mcp` (`app.rs`).
        let cases: &[(bool, McpConfirmationPolicy)] = &[
            (true, McpConfirmationPolicy::ConfirmMutations),
            (false, McpConfirmationPolicy::AllowAll),
        ];
        for &(require_confirmation, expected) in cases {
            let mut settings = Settings::default();
            settings.set_mcp_require_confirmation(require_confirmation);
            assert_eq!(
                stdio_policy_from_settings(&settings),
                expected,
                "{require_confirmation}"
            );
        }
        // Default settings (first run, or corrupt-recovered
        // defaults in the `--mcp-stdio` branch) stay AllowAll.
        assert_eq!(
            stdio_policy_from_settings(&Settings::default()),
            McpConfirmationPolicy::AllowAll
        );
        // End-to-end pin for the branch in `main`: seeding a
        // default state with the mapped policy installs exactly
        // that policy (mirrors the roots pin above).
        let mut settings = Settings::default();
        settings.set_mcp_require_confirmation(true);
        let mut state = NativeMcpState::default();
        state.set_confirmation_policy(stdio_policy_from_settings(&settings));
        assert_eq!(
            state.confirmation_policy,
            McpConfirmationPolicy::ConfirmMutations
        );
        let mut allowed = NativeMcpState::default();
        allowed.set_confirmation_policy(stdio_policy_from_settings(&Settings::default()));
        assert_eq!(
            allowed.confirmation_policy,
            McpConfirmationPolicy::AllowAll
        );
    }

    // ---- T2963: stdio reader runs on a spawned, joined thread ----

    #[test]
    fn spawn_stdio_reader_runs_to_eof_on_worker_thread() {
        // The production branch spawns this helper with the real
        // stdin/stdout handles and joins it; here in-memory
        // cursors pin the same spawn -> drain-to-EOF -> join
        // shape (two non-empty lines processed: one ping, one
        // malformed JSON line answered with a parse error; the
        // blank line is skipped, exactly as `run_stdio_reader`
        // specifies).
        let input = std::io::Cursor::new(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\nnot-json\n".to_vec(),
        );
        let handle = spawn_stdio_reader(
            input,
            std::io::Cursor::new(Vec::<u8>::new()),
            NativeMcpState::default(),
        )
        .expect("spawn stdio reader thread");
        assert_eq!(join_stdio_reader(handle).expect("reader thread joins"), 2);
        // A panicked reader thread joins as `Err`, not a second panic.
        let panicked =
            std::thread::spawn(|| -> std::io::Result<usize> { panic!("probe") });
        assert!(join_stdio_reader(panicked).is_err());
    }
}
