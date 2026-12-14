//! AI connection key persistence (T1300, per the T1106 design in
//! `ci-logs/AI-KEYCHAIN-DESIGN.md`): the raw API key lives only in the
//! OS credential store (Windows Credential Manager via `keyring` v3),
//! never in `AiSettings`, never in a file, never in a fallback.
//!
//! `crate::ai_settings::AiSettings` and `crate::ai_chat::ChatState`
//! hold only the `api_key_set` bool mirroring presence; this module is
//! the only other place a key value exists, transiently, on its way
//! in/out. The settings panel hands the typed buffer to
//! [`store_ai_key`] at submit time (before clearing it) and calls
//! [`clear_ai_key`] to forget; the integrator fetches the key fresh
//! at send time and hands it to the backend:
//!
//! ```ignore
//! let backend = crate::ai_http::HttpAiBackend::from_settings(
//!     &settings,
//!     crate::ai_keychain::ai_key_for_backend(&keychain),
//! );
//! ```
//!
//! Semantics are fail-closed in both directions (design §4.3):
//!
//! - [`store_ai_key`] propagates every store error and writes
//!   nothing anywhere on failure (no plaintext fallback); a failed
//!   overwrite leaves any previously stored key untouched.
//! - [`load_ai_key`] distinguishes absent (`Ok(None)`, including a
//!   `keyring::Error::NoEntry` miss or an empty stored value) from
//!   store-unavailable (`Err`).
//! - [`clear_ai_key`] is idempotent for an already-absent entry, but
//!   a real delete failure returns `Err` and the caller must keep
//!   `api_key_set = true` and surface the error. This deliberately
//!   deviates from Tauri's best-effort delete: that is safe there only
//!   because its id index gates re-reads, whereas this native store
//!   is single-account with no index — claiming "forgotten" while the
//!   entry survives would be a lie a later [`load_ai_key`] exposes.
//!
//! Interop: the service/account constants match the Tauri app
//! (`KEYRING_SERVICE` "OpenEditor", `AI_CONNECTION_KEY_ID`
//! "ai-connection-key"), so a key remembered by Tauri is readable
//! here with no index file. Electron `safeStorage` ciphertext is not
//! readable by `keyring` — re-save the key in this app.
//!
//! Threading: the Windows credential store does not guarantee calls
//! are serialized across threads, so touch the keychain from one
//! thread at a time (the UI-thread panel and send-time backend
//! construction); the fetched key then travels inside the backend.

use crate::ai_settings::AiSettings;

/// `keyring` service name — identical to Tauri (`services.rs` /
/// `cloud.rs`), so a key remembered by the Tauri app is readable here.
pub const AI_KEYCHAIN_SERVICE: &str = "OpenEditor";

/// Keychain account for the AI connection key — identical to the web
/// `AI_KEYCHAIN_ID` and Tauri `AI_CONNECTION_KEY_ID`
/// (`cloud.rs`), matching the Tauri cloud lookup.
pub const AI_KEY_ACCOUNT: &str = "ai-connection-key";

/// Alias under the design doc's name (T1106 §4.1); same account as
/// [`AI_KEY_ACCOUNT`].
pub const AI_CONNECTION_KEY_ACCOUNT: &str = AI_KEY_ACCOUNT;

/// Storage seam for the AI key (object-safe; tests inject a fake).
///
/// Errors are user-facing strings that must never contain key
/// material: implementations format the underlying store error
/// (display form, never the secret) and never interpolate the value.
pub trait KeychainStore {
    /// Store `secret` under `account`, overwriting any prior value.
    /// Fail-closed: an `Err` means nothing was written anywhere.
    fn set(&self, account: &str, secret: &str) -> Result<(), String>;
    /// Fetch the value under `account`. `Ok(None)` = nothing stored
    /// (including a no-entry miss or an empty stored value); `Err` =
    /// the store is unavailable — distinguished from absent.
    fn get(&self, account: &str) -> Result<Option<String>, String>;
    /// Remove the entry under `account`. `Ok(())` when already
    /// absent (idempotent forget); `Err` when a real removal failed.
    fn delete(&self, account: &str) -> Result<(), String>;
}

/// Production store: the OS credential store via `keyring`, under
/// [`Self::service`] (default [`AI_KEYCHAIN_SERVICE`]) and the
/// caller's account. Construction is inert — it only stores the
/// service name; `keyring::Entry::new` runs inside the trait methods,
/// so building an `OsAiKeychain` never touches the OS.
#[derive(Debug, Clone)]
pub struct OsAiKeychain {
    service: String,
}

impl OsAiKeychain {
    /// Keychain keyed by the default service ([`AI_KEYCHAIN_SERVICE`],
    /// `"OpenEditor"`). Does not touch the OS credential store.
    pub fn new() -> Self {
        Self {
            service: AI_KEYCHAIN_SERVICE.to_string(),
        }
    }

    /// Keychain keyed by an explicit service name. Exists so tests
    /// and manual smoke runs can use a scratch service instead of the
    /// real one (see the `#[ignore]` smoke test). Does not touch the
    /// OS credential store.
    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    /// The `keyring` service name this store is keyed by.
    pub fn service(&self) -> &str {
        &self.service
    }

    /// The single `keyring` entry point for one account. Creation
    /// failure is a fail-closed string (id-free, value-free).
    fn entry(&self, account: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, account)
            .map_err(|e| format!("system keychain unavailable: {e}"))
    }
}

impl Default for OsAiKeychain {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a `keyring` error is the no-entry miss. `keyring::Error`
/// is `#[non_exhaustive]`, so this uses `matches!` (specific variant
/// plus wildcard) rather than an exhaustive match.
fn is_no_entry(error: &keyring::Error) -> bool {
    matches!(error, keyring::Error::NoEntry)
}

impl KeychainStore for OsAiKeychain {
    fn set(&self, account: &str, secret: &str) -> Result<(), String> {
        // Fail-closed: propagate, never fall back to plaintext.
        self.entry(account)?
            .set_password(secret)
            .map_err(|e| format!("cannot store key in system keychain: {e}"))
    }

    fn get(&self, account: &str) -> Result<Option<String>, String> {
        match self.entry(account)?.get_password() {
            // An empty stored value counts as a miss (Tauri cloud
            // lookup rule carried into the native single-account store).
            Ok(value) if !value.is_empty() => Ok(Some(value)),
            Ok(_) => Ok(None),
            Err(e) if is_no_entry(&e) => Ok(None),
            Err(e) => Err(format!(
                "could not read the key from the system keychain: {e}"
            )),
        }
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        match self.entry(account)?.delete_credential() {
            Ok(()) => Ok(()),
            // Already forgotten: idempotent. Every other failure is a
            // real `Err` (see the module docs on why this deviates
            // from Tauri's best-effort delete).
            Err(e) if is_no_entry(&e) => Ok(()),
            Err(e) => Err(format!(
                "could not remove key from system keychain: {e}"
            )),
        }
    }
}

/// Fail-closed store of a typed key under [`AI_KEY_ACCOUNT`].
///
/// Rejects, before any store call, keys containing CR/LF (fixed
/// message; header-injection guard) and keys that are empty or
/// whitespace-only after trimming. Surrounding whitespace is trimmed
/// before storing. Every store error propagates unchanged — this
/// helper never writes any file and never falls back to plaintext.
pub fn store_ai_key(store: &dyn KeychainStore, key: &str) -> Result<(), String> {
    if key.contains('\r') || key.contains('\n') {
        return Err("API key must not contain line breaks".to_string());
    }
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err("API key must not be empty".to_string());
    }
    store.set(AI_KEY_ACCOUNT, trimmed)
}

/// Fetch the stored key. `Ok(None)` = absent (including an empty or
/// whitespace-only stored value); `Err` = the store is unavailable
/// (distinguished from absent, so send-time callers can surface it
/// and send nothing). Returned keys are trimmed of surrounding
/// whitespace, matching [`store_ai_key`]'s storage form.
pub fn load_ai_key(store: &dyn KeychainStore) -> Result<Option<String>, String> {
    match store.get(AI_KEY_ACCOUNT)? {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        None => Ok(None),
    }
}

/// Forget the stored key. Idempotent for an already-absent entry;
/// `Err` when a real removal failed (the caller then keeps
/// `api_key_set = true` and shows the error — see module docs).
pub fn clear_ai_key(store: &dyn KeychainStore) -> Result<(), String> {
    store.delete(AI_KEY_ACCOUNT)
}

/// Sync the `api_key_set` presence flag from the store: `Ok(Some(_))`
/// → `true`; absent/empty/`Err` → `false` (never claim "set" on
/// error). Returns the synced value. Call at startup and after
/// set/delete — send-time truth is re-fetched via [`load_ai_key`],
/// not this bool.
///
/// Settings-only by design here: `ChatState` carries its own
/// duplicate `api_key_set` bool, so the integrator mirrors the
/// returned value into it (`chat.api_key_set = present;`) at the
/// layer owning both structs.
pub fn refresh_api_key_set(settings: &mut AiSettings, store: &dyn KeychainStore) -> bool {
    let present = matches!(load_ai_key(store), Ok(Some(_)));
    settings.api_key_set = present;
    present
}

/// Load the key flattened for backend construction:
/// `Ok(Some(key))` → `Some(key)`, absent or store-error → `None`.
/// The direct argument for `HttpAiBackend::from_settings(settings,
/// key)` callers; code paths that must distinguish absent from
/// store-unavailable should use [`load_ai_key`] instead.
pub fn ai_key_for_backend(store: &dyn KeychainStore) -> Option<String> {
    load_ai_key(store).ok().flatten()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;

    /// Stand-in secret used only to assert errors never echo it.
    const SECRET: &str = "sk-secret-material-for-tests";

    /// Fixed, value-free failure string for the fake (mirrors the
    /// Tauri injected-failure precedent: the message names the
    /// keychain, never any stored or attempted value).
    const FAKE_FAILURE: &str = "system keychain unavailable: simulated test failure";

    #[derive(Default)]
    struct FakeState {
        values: HashMap<String, String>,
        fail_set: bool,
        fail_get: bool,
        fail_delete: bool,
        // Only `set` is counted: it backs the assertion that input
        // validation rejects blank/CR-LF keys before any store call.
        set_calls: usize,
    }

    /// In-memory [`KeychainStore`] fake: a `HashMap` slot per account
    /// (the native store is single-account, but the trait stays
    /// account-addressed like the Tauri generic store). Failure flags
    /// and call counters let tests assert fail-closed behaviour and
    /// that validation rejects before any store call. Absent lookups
    /// collapse to `Ok(None)` / `Ok(())`, mirroring the real store's
    /// `NoEntry` handling.
    struct FakeKeychainStore {
        state: RefCell<FakeState>,
    }

    impl FakeKeychainStore {
        fn new() -> Self {
            Self {
                state: RefCell::new(FakeState::default()),
            }
        }

        fn insert_raw(&self, account: &str, secret: &str) {
            self.state
                .borrow_mut()
                .values
                .insert(account.to_string(), secret.to_string());
        }

        fn set_calls(&self) -> usize {
            self.state.borrow().set_calls
        }
    }

    impl KeychainStore for FakeKeychainStore {
        fn set(&self, account: &str, secret: &str) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            state.set_calls += 1;
            if state.fail_set {
                return Err(FAKE_FAILURE.to_string());
            }
            state
                .values
                .insert(account.to_string(), secret.to_string());
            Ok(())
        }

        fn get(&self, account: &str) -> Result<Option<String>, String> {
            let state = self.state.borrow_mut();
            if state.fail_get {
                return Err(FAKE_FAILURE.to_string());
            }
            Ok(state.values.get(account).cloned())
        }

        fn delete(&self, account: &str) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            if state.fail_delete {
                return Err(FAKE_FAILURE.to_string());
            }
            state.values.remove(account);
            Ok(())
        }
    }

    #[test]
    fn store_load_clear_roundtrip() {
        let fake = FakeKeychainStore::new();
        assert_eq!(load_ai_key(&fake), Ok(None));
        assert_eq!(ai_key_for_backend(&fake), None);

        store_ai_key(&fake, SECRET).expect("store must succeed on the fake");
        assert_eq!(load_ai_key(&fake), Ok(Some(SECRET.to_string())));
        assert_eq!(ai_key_for_backend(&fake), Some(SECRET.to_string()));

        clear_ai_key(&fake).expect("clear must succeed on the fake");
        assert_eq!(load_ai_key(&fake), Ok(None));
        assert_eq!(ai_key_for_backend(&fake), None);

        // Forget is idempotent when already absent (panel "Forget"
        // on a key that was never set is a no-op success).
        clear_ai_key(&fake).expect("clearing an absent key must be Ok");
    }

    #[test]
    fn store_trims_surrounding_whitespace() {
        let fake = FakeKeychainStore::new();
        store_ai_key(&fake, "  sk-trimmed  ").expect("padded key must store");
        assert_eq!(load_ai_key(&fake), Ok(Some("sk-trimmed".to_string())));
    }

    #[test]
    fn empty_and_whitespace_only_keys_rejected_without_store_call() {
        let fake = FakeKeychainStore::new();
        for key in ["", "   ", "\t  "] {
            let err = store_ai_key(&fake, key).expect_err("blank key must be rejected");
            assert_eq!(err, "API key must not be empty");
        }
        assert_eq!(fake.set_calls(), 0, "validation must not reach the store");
        assert_eq!(load_ai_key(&fake), Ok(None));
    }

    #[test]
    fn crlf_keys_rejected_without_store_call() {
        let fake = FakeKeychainStore::new();
        for key in ["sk-abc\r\nX-Injected: 1", "sk-\nabc", "sk-\rabc"] {
            let err = store_ai_key(&fake, key).expect_err("CR/LF key must be rejected");
            assert_eq!(err, "API key must not contain line breaks");
            assert!(!err.contains("sk-"), "error must not echo key material");
        }
        assert_eq!(fake.set_calls(), 0, "validation must not reach the store");
        assert_eq!(load_ai_key(&fake), Ok(None));
    }

    #[test]
    fn set_failure_fails_closed_preserves_previous_and_never_echoes_secret() {
        let fake = FakeKeychainStore::new();
        store_ai_key(&fake, "sk-previous-key").expect("initial store must succeed");

        fake.state.borrow_mut().fail_set = true;
        let err = store_ai_key(&fake, SECRET).expect_err("failing set must propagate");
        assert!(err.contains("system keychain"));
        assert!(!err.contains(SECRET), "error must not contain the attempted key");

        fake.state.borrow_mut().fail_set = false;
        assert_eq!(
            load_ai_key(&fake),
            Ok(Some("sk-previous-key".to_string())),
            "a failed overwrite must leave the previous key untouched"
        );
    }

    #[test]
    fn delete_failure_keeps_stored_key_and_never_echoes_secret() {
        let fake = FakeKeychainStore::new();
        store_ai_key(&fake, SECRET).expect("store must succeed on the fake");

        fake.state.borrow_mut().fail_delete = true;
        let err = clear_ai_key(&fake).expect_err("failing delete must propagate");
        assert!(err.contains("system keychain"));
        assert!(!err.contains(SECRET), "error must not contain the stored key");

        fake.state.borrow_mut().fail_delete = false;
        assert_eq!(
            load_ai_key(&fake),
            Ok(Some(SECRET.to_string())),
            "a failed forget must not drop the stored key (panel keeps the flag)"
        );
    }

    #[test]
    fn empty_stored_value_counts_as_absent() {
        let fake = FakeKeychainStore::new();
        // Raw trait write bypassing store_ai_key validation (e.g. a
        // legacy/foreign entry): load must still report absent.
        fake.insert_raw(AI_KEY_ACCOUNT, "");
        assert_eq!(load_ai_key(&fake), Ok(None));
        assert_eq!(ai_key_for_backend(&fake), None);
    }

    #[test]
    fn refresh_syncs_settings_flag_in_both_states() {
        let fake = FakeKeychainStore::new();
        let mut settings = AiSettings::default();
        assert!(!settings.api_key_set);

        // Absent: flag stays/becomes false even from a preset true
        // (e.g. a stale persisted flag or an externally deleted key).
        settings.api_key_set = true;
        assert!(!refresh_api_key_set(&mut settings, &fake));
        assert!(!settings.api_key_set);

        // Present: flag becomes true.
        store_ai_key(&fake, SECRET).expect("store must succeed on the fake");
        assert!(refresh_api_key_set(&mut settings, &fake));
        assert!(settings.api_key_set);

        // Cleared: back to false.
        clear_ai_key(&fake).expect("clear must succeed on the fake");
        assert!(!refresh_api_key_set(&mut settings, &fake));
        assert!(!settings.api_key_set);
    }

    #[test]
    fn refresh_and_backend_load_collapse_store_error_to_false_and_none() {
        let fake = FakeKeychainStore::new();
        store_ai_key(&fake, SECRET).expect("store must succeed on the fake");
        fake.state.borrow_mut().fail_get = true;

        // Err is distinguished from absent at the load layer...
        let err = load_ai_key(&fake).expect_err("failing get must propagate");
        assert!(err.contains("system keychain"));
        assert!(!err.contains(SECRET), "error must not contain the stored key");

        // ...but refresh never claims "set" on error, and the
        // backend flattening yields a keyless None.
        let mut settings = AiSettings {
            api_key_set: true,
            ..Default::default()
        };
        assert!(!refresh_api_key_set(&mut settings, &fake));
        assert!(!settings.api_key_set);
        assert_eq!(ai_key_for_backend(&fake), None);
    }

    #[test]
    fn os_keychain_construction_is_inert_and_defaults_to_openeditor_service() {
        // Construction only stores the service string: `Entry::new`
        // runs exclusively inside the trait methods, so building (and
        // even dropping) a store here never touches the OS keychain —
        // safe to run in CI with no user credential profile.
        let defaulted = OsAiKeychain::default();
        assert_eq!(defaulted.service, "OpenEditor");
        assert_eq!(defaulted.service(), AI_KEYCHAIN_SERVICE);
        assert_eq!(OsAiKeychain::new().service, "OpenEditor");
        assert_eq!(AI_KEYCHAIN_SERVICE, "OpenEditor");
        assert_eq!(AI_KEY_ACCOUNT, "ai-connection-key");
        assert_eq!(AI_CONNECTION_KEY_ACCOUNT, AI_KEY_ACCOUNT);
    }

    #[test]
    #[ignore = "needs the real Windows Credential Manager: manual verification only on a dev machine; CI runners must not create a real credential (voiceover smoke-test pattern)"]
    fn os_keychain_real_store_roundtrip_manual_only() {
        // Manual smoke against the real store under a scratch service
        // name, so a mid-test abort can never clobber the developer's
        // actual remembered AI key under ("OpenEditor", AI_KEY_ACCOUNT).
        let keychain = OsAiKeychain::with_service("OpenEditor-AiKeychainSmoke");

        clear_ai_key(&keychain).expect("clean slate (absent is Ok)");
        store_ai_key(&keychain, "sk-manual-smoke-test-key")
            .expect("real store set must succeed on a dev Windows box");
        assert_eq!(
            load_ai_key(&keychain),
            Ok(Some("sk-manual-smoke-test-key".to_string()))
        );
        assert_eq!(
            ai_key_for_backend(&keychain),
            Some("sk-manual-smoke-test-key".to_string())
        );

        clear_ai_key(&keychain).expect("real store delete must succeed");
        assert_eq!(load_ai_key(&keychain), Ok(None));
        assert_eq!(ai_key_for_backend(&keychain), None);
    }
}
