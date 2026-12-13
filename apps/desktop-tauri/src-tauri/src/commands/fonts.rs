//! Fonts Brotli decompression (T68): the Tauri/Rust replacement for the
//! Electron main-process handler in `apps/desktop/src/main/ipc/fonts.ts`
//! (`brotliDecompressBounded`, registered on channel
//! `openreel:fonts:brotliDecompress` in `apps/desktop/src/shared/channels.ts`).
//!
//! Why it exists: Electron's Chromium has no `DecompressionStream("brotli")`,
//! so the renderer asks the shell to decode a WOFF2 font's (single) table
//! stream with a native Brotli decoder to read the OS/2 `fsType` licence bits
//! (`apps/web/src/services/font-embedding.ts`: `brotliViaDesktopBridge`, the
//! second decoder tried after `DecompressionStream("brotli")` and before the
//! bundled wasm fallback; a failed decode makes the font report an unknown
//! licence instead of being embedded unchecked).
//!
//! INTEGRATION for `src/lib.rs` / `src/commands/mod.rs` (T25 wired the
//! existing 129 commands in the one `generate_handler!`; this command is
//! appended in the integration wave by main — do not create a second handler
//! list, Tauri allows only one):
//! - `commands/mod.rs`: add `pub mod fonts;`
//! - `lib.rs` `run()`: append `commands::fonts::fonts_brotli_decompress`
//!   to the existing `tauri::generate_handler![...]` list.
//! No `.manage()` state and no `AppHandle` are needed (pure function of its
//! input). Cargo dependency added by this change: `brotli = "8"`.
//!
//! Preload -> Tauri shape mapping (already assumed by the bridge):
//! - Electron preload (`apps/desktop/src/preload/index.ts`):
//!   `window.openreel.fonts.brotliDecompress(data: Uint8Array)`
//!   -> `ipcRenderer.invoke(CHANNELS.fontsBrotliDecompress, { data })`
//!   -> `Promise<Uint8Array | null>`
//!   (type declared in `apps/web/src/types/global.d.ts`).
//! - Tauri bridge (`apps/web/src/desktop/tauri-bridge.ts`):
//!   `fonts.brotliDecompress: (data: Uint8Array) =>`
//!   `invokeOrUnavailable("fonts_brotli_decompress", { data })`
//!   so the JS call is `invoke('fonts_brotli_decompress', { data })` and the
//!   arg key `data` matches this fn's `data` parameter verbatim. The
//!   `Uint8Array` crosses IPC as a JSON number array into `Vec<u8>`, and the
//!   returned `Vec<u8>` crosses back as a JSON number array — the existing
//!   caller already wraps either shape (`new Uint8Array(out)` in
//!   `brotliViaDesktopBridge`).
//! - Electron `null` (invalid Brotli, truncated stream, or output past the
//!   cap) maps to `Err(String)` here: Tauri rejects the invoke promise, the
//!   bridge rethrows (it is not a "command not found", so
//!   `invokeOrUnavailable` does not rewrite it), and
//!   `brotliViaDesktopBridge` catches it and returns `null` — exactly the
//!   Electron behaviour, after which the wasm fallback still runs.
//!
//! Caps (both mirror Electron's `MAX_FONT_BYTES = 64 * 1024 * 1024`):
//! - Input: Electron's zod schema refined `data.byteLength <= MAX_FONT_BYTES`;
//!   mirrored by the length check below.
//! - Output: Electron passed `maxOutputLength`, so a stream expanding past
//!   64 MiB failed instead of allocating unboundedly; mirrored by aborting
//!   the stream as soon as the accumulated output would exceed the cap
//!   (decompression-bomb guard). A font table stream never legitimately
//!   approaches this.

use std::io::{Cursor, Read};

/// 64 MiB, Electron `MAX_FONT_BYTES` (`apps/desktop/src/main/ipc/fonts.ts`);
/// also `BROTLI_MAX_OUTPUT_BYTES` in `apps/web/src/services/font-embedding.ts`.
pub const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;

/// Internal buffer for `brotli::Decompressor::new` (the crate's documented
/// example size); not the output cap — output is accumulated chunk by chunk.
const DECOMPRESSOR_BUFFER_SIZE: usize = 4096;
/// Chunk size pulled from the decompressor per `read` call.
const READ_CHUNK_SIZE: usize = 8 * 1024;

/// Decompress one Brotli stream (a WOFF2 font table stream sent by the
/// renderer). Mirrors preload `fonts.brotliDecompress(data: Uint8Array)`:
/// `Ok(bytes)` on success (Electron: the `Uint8Array`), `Err` where Electron
/// resolved `null` (not valid Brotli / truncated, input over 64 MiB, or
/// output expanding past 64 MiB).
#[tauri::command]
pub fn fonts_brotli_decompress(data: Vec<u8>) -> Result<Vec<u8>, String> {
    if data.len() > MAX_FONT_BYTES {
        return Err(format!(
            "brotli input of {} bytes exceeds the {MAX_FONT_BYTES}-byte cap",
            data.len()
        ));
    }

    let mut reader = brotli::Decompressor::new(Cursor::new(data), DECOMPRESSOR_BUFFER_SIZE);
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; READ_CHUNK_SIZE];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len().saturating_add(n) > MAX_FONT_BYTES {
                    return Err(format!(
                        "brotli output exceeds the {MAX_FONT_BYTES}-byte cap"
                    ));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("brotli decompress failed: {e}")),
        }
    }
    Ok(out)
}
