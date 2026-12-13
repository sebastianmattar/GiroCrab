//! Name → core call. Each `Vault` method is one line in `vault_methods!`;
//! argument types come from the method signature, names are the Rust
//! parameter names (snake_case), missing arguments are `null` (→ `None`).

use std::sync::{Arc, Mutex};

use girocrab_core::Vault;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

type R = Result<Value, String>;

unsafe extern "C" {
    fn girocrab_grab_window(path: *const std::os::raw::c_char) -> bool;
    fn girocrab_print_pdf(
        path: *const std::os::raw::c_char,
        job_name: *const std::os::raw::c_char,
    ) -> i32;
    fn girocrab_print_pdf_supported() -> bool;
    fn girocrab_grab_window_titled(
        path: *const std::os::raw::c_char,
        title: *const std::os::raw::c_char,
    ) -> bool;
    fn girocrab_copy_secret(text: *const std::os::raw::c_char);
    fn girocrab_clipboard_concealed() -> bool;
    fn girocrab_compose_report(
        base: *const std::os::raw::c_char,
        masks: *const f64,
        count: usize,
        out: *const std::os::raw::c_char,
    ) -> bool;
    fn girocrab_compose_capture(
        spec: *const std::os::raw::c_char,
        out: *const std::os::raw::c_char,
    ) -> bool;
    fn girocrab_copy_image(path: *const std::os::raw::c_char) -> bool;
    fn girocrab_show_in_file_manager(path: *const std::os::raw::c_char) -> bool;
}

/// The vault on screen (demo or personal) – `AppModel.vault`. `None` = locked.
static VAULT: Mutex<Option<Arc<Vault>>> = Mutex::new(None);
/// The vault on screen, for the booking list model (booking_list.rs), which loads its pages
/// off the GUI thread.
pub(crate) fn shown_vault() -> Option<Arc<Vault>> {
    VAULT.lock().unwrap().clone()
}
/// The unlocked personal vault – `AppModel.ownVault` (stays open while the demo is shown).
static OWN: Mutex<Option<Arc<Vault>>> = Mutex::new(None);
static REFUND_TARGET: Mutex<Option<(String, std::sync::Weak<Vault>)>> = Mutex::new(None);

/// Puts `v` in front (or none). Every activation, also of the same vault again, ends the refund
/// target: a refund edit issued before it fails instead of landing in this activation
/// (CodeRabbit #1854). Same lock order as `edit_refund`: target, then vault.
fn set_active_vault(v: Option<Arc<Vault>>) {
    let mut target = REFUND_TARGET.lock().unwrap();
    *VAULT.lock().unwrap() = v;
    *target = None;
}

/// Whether `identity` (from `pin_refund_target`) still names `v`: every activation of a vault
/// ends the token (`set_active_vault`), so a request issued before a lock or switch fails.
pub(crate) fn is_pinned_vault(v: &Vault, identity: &str) -> bool {
    names_vault(&REFUND_TARGET.lock().unwrap(), v, identity)
}

fn names_vault(
    target: &Option<(String, std::sync::Weak<Vault>)>,
    v: &Vault,
    identity: &str,
) -> bool {
    target
        .as_ref()
        .and_then(|(token, vault)| (token == identity).then(|| vault.upgrade()).flatten())
        .is_some_and(|target| std::ptr::eq(target.as_ref(), v))
}

/// Runs `write` only while `identity` names `v`, holding the pin throughout: a restore on another
/// thread (which ends the pin) waits until the write is done instead of slipping in between.
fn with_pinned_vault(v: &Vault, identity: &str, write: impl FnOnce() -> R) -> R {
    let target = REFUND_TARGET.lock().unwrap();
    if !names_vault(&target, v, identity) {
        return Err(crate::i18n::tr("Tresor ist gesperrt"));
    }
    write()
}

fn pin_refund_target(v: &Arc<Vault>) -> String {
    let mut target = REFUND_TARGET.lock().unwrap();
    if let Some((token, current)) = &*target
        && current
            .upgrade()
            .is_some_and(|current| Arc::ptr_eq(&current, v))
    {
        return token.clone();
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let token = NEXT
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .to_string();
    *target = Some((token.clone(), Arc::downgrade(v)));
    token
}

/// `AppModel.vaultURL`: ~/.local/share/GiroCrab/tresor.girocrab (XDG data dir);
/// the keychain bypass uses a separate file, so the real vault is never opened
/// with the throw-away key.
pub fn vault_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/share")
        })
        .join("GiroCrab");
    let _ = std::fs::create_dir_all(&base);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700));
    }
    base.join(if crate::vault_key::keychain_bypassed() {
        "tresor-dev.girocrab"
    } else {
        "tresor.girocrab"
    })
}

/// QSettings of the app (UserDefaults): `~/.config/GiroCrab/GiroCrab.conf` (XDG config dir).
pub fn settings_file() -> std::path::PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("GiroCrab/GiroCrab.conf")
}

/// Deletes `path`; a missing file is fine.
fn remove_if_present(path: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// „App zurücksetzen“ ran in this process: `main` deletes the settings once more after
/// the QML engine is gone (QML `Settings` write pending values back on destruction)
/// and the new instance starts with `--app-was-reset`.
static APP_RESET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn app_was_reset() -> bool {
    APP_RESET.load(std::sync::atomic::Ordering::SeqCst)
}

/// Removes the settings file (and the lock file QSettings may leave next to it).
pub fn remove_settings_file() -> Result<(), String> {
    let conf = settings_file();
    remove_if_present(&conf)?;
    remove_if_present(&std::path::PathBuf::from(format!(
        "{}.lock",
        conf.display()
    )))
}

/// AppModel+Reset.swift / VaultResources.swift (#241): deletes the vault file with its
/// SQLite side files, the decrypted QuickLook copies, the settings and – last, since an
/// existing file is unreadable without it – the key in the Secret Service. A failed file
/// deletion stops before anything else is touched, so vault and key stay together.
/// Not deleted (as on the Mac): `banking-policy.json` (anti-rollback anchor of the
/// banking lock), documents exported by the user. Enable Banking credentials live in the
/// vault on Linux and go with it.
fn reset_app() -> R {
    // Tests must never reach the real home directory or keyring.
    #[cfg(test)]
    assert!(
        crate::vault_key::keychain_bypassed()
            && std::env::var_os("XDG_DATA_HOME").is_some()
            && std::env::var_os("XDG_CONFIG_HOME").is_some(),
        "reset_app in tests only with GIROCRAB_NO_KEYCHAIN and temporary XDG dirs"
    );
    crate::sessions::cancel_all();
    crate::local_api::stop();
    set_active_vault(None);
    OWN.lock().unwrap().take();
    remove_quicklook_files();
    let vault = vault_path();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        remove_if_present(&std::path::PathBuf::from(format!(
            "{}{suffix}",
            vault.display()
        )))?;
    }
    remove_settings_file()?;
    crate::vault_key::destroy()?;
    APP_RESET.store(true, std::sync::atomic::Ordering::SeqCst);
    ok(())
}

fn file_size(p: &std::path::Path) -> i64 {
    std::fs::metadata(p).map(|m| m.len() as i64).unwrap_or(-1)
}

/// `AppModel.unlock()` (core part): key from the keyring, open, starter categories.
fn unlock_own(a: &Value) -> R {
    let path = vault_path();
    let allow_create: bool =
        arg::<Option<bool>>(a, "allow_create")?.unwrap_or(false) && file_size(&path) <= 0;
    let u = crate::vault_key::unlock(allow_create)?;
    let v = Vault::open(path.display().to_string(), u.key.to_vec()).map_err(|e| e.to_string())?;
    v.seed_starter_categories().map_err(|e| e.to_string())?;
    let accounts = v.account_count().map_err(|e| e.to_string())?;
    let connections = v.list_bank_connections().map_err(|e| e.to_string())?.len();
    *OWN.lock().unwrap() = Some(v);
    ok(
        json!({ "account_count": accounts, "has_connections": connections > 0, "created_key": u.created }),
    )
}

/// Settings › Sicherheit: restore / adopt a key (rekeys the open vault, then stores it).
fn import_key(a: &Value) -> R {
    let text: String = arg(a, "text")?;
    let key = crate::vault_key::parse_key(&text)?;
    let Some(own) = OWN.lock().unwrap().clone() else {
        return restore_key(&key);
    };
    // Open vault whose key went missing from the keyring meanwhile: without the
    // previous key there is nothing to roll back to, so no rekey – the pasted
    // key must match the open vault, and is then just stored.
    let Ok(previous) = crate::vault_key::unlock(false) else {
        if !own.matches_key(&key) {
            return Err(crate::i18n::tr(
                "Der Schlüssel passt nicht zu diesem Tresor.",
            ));
        }
        crate::vault_key::store(&key)?;
        return ok(());
    };
    own.rekey(key.to_vec()).map_err(|e| e.to_string())?;
    if let Err(e) = crate::vault_key::store(&key) {
        // keep vault and keyring consistent: both on the previous key again
        let _ = own.rekey(previous.key.to_vec());
        return Err(e);
    }
    ok(())
}

/// Locked vault whose key is missing from (or wrong in) the keyring: the key
/// must open the existing vault file before it is stored. Never creates a vault.
fn restore_key(key: &[u8]) -> R {
    let path = vault_path();
    if file_size(&path) <= 0 {
        return Err(crate::i18n::tr(
            "Es gibt noch keinen Tresor, zu dem der Schlüssel passen könnte.",
        ));
    }
    let v = Vault::open(path.display().to_string(), key.to_vec()).map_err(|e| match e {
        girocrab_core::CoreError::WrongKey => {
            crate::i18n::tr("Der Schlüssel passt nicht zu diesem Tresor.")
        }
        e => e.to_string(),
    })?;
    drop(v);
    crate::vault_key::store(key)?;
    ok(())
}

/// Newest request per load channel (`AppModel.loadOffMain`): a background batch
/// whose token is no longer the newest stops before its next call, so fast
/// clicking does not queue one full load per click behind the vault mutex.
static LOAD_TOKENS: Mutex<Option<std::collections::HashMap<String, i64>>> = Mutex::new(None);

fn supersede(channel: String, token: i64) {
    LOAD_TOKENS
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .insert(channel, token);
}

fn is_current_load(channel: &str, token: i64) -> bool {
    LOAD_TOKENS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(channel))
        .is_none_or(|t| *t == token)
}

#[derive(serde::Deserialize)]
struct BatchCall {
    method: String,
    #[serde(default)]
    args: Value,
}

/// Several calls one after the other on one worker thread (`Core.callAsync("batch", …)`):
/// `{ "results": [...] }` in call order, the first error ends the batch, and
/// `{ "cancelled": true }` once a newer request of the same channel superseded it.
fn batch(a: &Value) -> R {
    let channel: Option<String> = arg(a, "channel")?;
    let token: i64 = arg::<Option<i64>>(a, "token")?.unwrap_or(0);
    let calls: Vec<BatchCall> = arg(a, "calls")?;
    let mut results = Vec::with_capacity(calls.len());
    for c in &calls {
        if channel
            .as_deref()
            .is_some_and(|ch| !is_current_load(ch, token))
        {
            return ok(json!({ "cancelled": true }));
        }
        results.push(call(&c.method, &c.args)?);
    }
    ok(json!({ "results": results }))
}

/// AccountSelectionList.save (#346): takes `self: Arc<Vault>` (a held-back fetch is
/// imported right away), so not part of `vault_methods!`.
fn set_connection_account_choices(v: &Arc<Vault>, a: &Value) -> R {
    v.clone()
        .set_connection_account_choices(arg(a, "connection_id")?, arg(a, "enabled_refs")?)
        .map_err(|e| e.to_string())?;
    ok(())
}

/// ConnectionEditSheet › „Historie neu aufbauen …“: `vault_identity` (`refund_vault_identity`
/// when the user confirmed) binds the reset to that vault, so a request that reaches the worker
/// after a lock or switch cannot reset a login with the same id in the vault now in front.
fn reset_trade_republic_history(v: &Vault, a: &Value) -> R {
    let identity: String = arg(a, "vault_identity")?;
    if !is_pinned_vault(v, &identity) {
        return Err(crate::i18n::tr("Tresor ist gesperrt"));
    }
    v.reset_trade_republic_history(arg(a, "connection_id")?)
        .map_err(|e| e.to_string())?;
    ok(())
}

/// Konten › „Mögliche Doppel …“ (AppModel+Duplicates.swift, #1497): `vault_identity`
/// (`refund_vault_identity` when the pairs were loaded) binds the booking ids to that vault
/// like `duplicatesVault()` on the Mac: ids from another vault never reach a merge.
fn merge_possible_duplicate(v: &Vault, a: &Value) -> R {
    let identity: String = arg(a, "vault_identity")?;
    let (bank, imported): (i64, i64) = (arg(a, "bank_booking_id")?, arg(a, "imported_booking_id")?);
    let keep_bank: bool = arg(a, "keep_bank")?;
    with_pinned_vault(v, &identity, || {
        v.merge_possible_duplicate(bank, imported, keep_bank)
            .map_err(|e| e.to_string())?;
        ok(())
    })
}

/// „Kein Doppel“: the pair is no longer offered; bound to its vault like the merge.
fn dismiss_possible_duplicate(v: &Vault, a: &Value) -> R {
    let identity: String = arg(a, "vault_identity")?;
    let (bank, imported): (i64, i64) = (arg(a, "bank_booking_id")?, arg(a, "imported_booking_id")?);
    with_pinned_vault(v, &identity, || {
        v.dismiss_possible_duplicate(bank, imported)
            .map_err(|e| e.to_string())?;
        ok(())
    })
}

/// Largest Finpension export read (a CSV/JSON of holdings and cash bookings is far smaller).
const MAX_FINPENSION_FILE: u64 = 32 * 1024 * 1024;

/// PortalUI.swift › importFinpension (#975): the export file the user picked, read here so
/// its bytes never travel through QML. Takes `self: Arc<Vault>`, so not part of `vault_methods!`.
/// An `InvalidInput` (nothing recognised) comes back as `{kind, message}` for
/// `AppModel.parseCoreError`, the sheet then shows its own hint (`catch CoreError.InvalidInput`).
/// `vault_identity` (`refund_vault_identity` when the import started) binds it to that vault
/// like `pinVault()` on the Mac: a request that reaches the worker after a lock or switch
/// is refused instead of writing to the vault now in front.
fn import_finpension_file(v: &Arc<Vault>, a: &Value) -> R {
    use std::io::Read;
    let identity: String = arg(a, "vault_identity")?;
    if !is_pinned_vault(v, &identity) {
        return Err(crate::i18n::tr("Tresor ist gesperrt"));
    }
    let path: String = arg(a, "path")?;
    // the read itself is bounded: a file that grows while it is read stays capped
    let mut data = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(MAX_FINPENSION_FILE + 1).read_to_end(&mut data))
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_FINPENSION_FILE {
        return Err(crate::i18n::tr("Die Datei ist zu groß."));
    }
    ok(v.clone()
        .import_finpension_export(arg(a, "connection_id")?, data)
        .map_err(|e| {
            let v = match e {
                girocrab_core::CoreError::InvalidInput { message } => {
                    json!({ "kind": "InvalidInput", "message": message })
                }
                other => json!({ "kind": "Other", "message": other.to_string() }),
            };
            format!("\u{1}{v}")
        })?)
}

/// Sammelüberweisung / Dauerauftrag / Lastschrift: `self: Arc<Self>`, each returns
/// an `Arc<TransferSession>` that goes into the session registry like "begin_transfer".
fn begin_payment_session(v: &Arc<Vault>, method: &str, a: &Value) -> R {
    let secret: String = arg(a, "secret")?;
    let demo: bool = arg(a, "demo")?;
    let v = v.clone();
    let t = match method {
        "begin_batch_transfer" => v.begin_batch_transfer(arg(a, "request")?, secret, demo),
        "begin_standing_order" => v.begin_standing_order(arg(a, "request")?, secret, demo),
        _ => v.begin_direct_debit(arg(a, "request")?, secret, demo),
    }
    .map_err(|e| e.to_string())?;
    ok(crate::sessions::register(
        crate::sessions::Session::Transfer(t),
    ))
}

/// The unlocked own vault (`AppModel.ownVault`), independent of the demo in front.
fn own_vault() -> Result<Arc<Vault>, String> {
    OWN.lock()
        .unwrap()
        .clone()
        .ok_or_else(|| crate::i18n::tr("Tresor ist gesperrt"))
}

/// `AppModel.localApiTarget`: the own vault while it is the one shown (never the demo).
pub(crate) fn local_api_target() -> Result<Arc<Vault>, String> {
    let own = OWN.lock().unwrap().clone();
    let shown = VAULT.lock().unwrap().clone();
    match (own, shown) {
        (Some(own), Some(shown)) if Arc::ptr_eq(&own, &shown) => Ok(own),
        _ => Err(crate::i18n::tr(
            "Die externe Analyse ist nur mit Ihrem eigenen, entsperrten Tresor verfügbar – nicht mit den Demo-Daten.",
        )),
    }
}

/// A path from a QML file dialog (`file://…` URL or plain path).
fn local_path(path: String) -> String {
    path.strip_prefix("file://").unwrap_or(&path).to_string()
}

/// RAH-10 key file: `path` (file dialog) or `bytes`; at most 1 MB.
fn keyfile_bytes(a: &Value) -> Result<Vec<u8>, String> {
    let Some(path) = arg::<Option<String>>(a, "path")? else {
        return arg(a, "bytes");
    };
    let path = local_path(path);
    let size = file_size(std::path::Path::new(&path));
    if !(0..=1_048_576).contains(&size) {
        return Err(crate::i18n::tr("Die Datei ist zu groß oder nicht lesbar."));
    }
    std::fs::read(&path).map_err(|e| format!("{path}: {e}"))
}

/// Text file chosen in a file dialog (Enable Banking .pem key); at most 1 MB.
fn read_text_file(a: &Value) -> R {
    let path: String = arg(a, "path")?;
    let path = path.strip_prefix("file://").unwrap_or(&path).to_string();
    let size = file_size(std::path::Path::new(&path));
    if !(0..=1_048_576).contains(&size) {
        return Err(crate::i18n::tr("Die Datei ist zu groß oder nicht lesbar."));
    }
    ok(std::fs::read_to_string(&path).map_err(|e| e.to_string())?)
}

/// Largest payment list the batch import reads (AppModel+Batch.swift › batchCsvMaxBytes).
const BATCH_CSV_MAX_BYTES: i64 = 2_000_000;

/// AppModel+Batch.swift › importBatchCSV (file part): the chosen or dropped CSV as UTF-8,
/// else Windows-1252 (spreadsheet exports), parsed by the core. Refuses big files unread.
fn read_batch_csv(a: &Value) -> R {
    let path = local_path(arg(a, "path")?);
    let size = file_size(std::path::Path::new(&path));
    if size > BATCH_CSV_MAX_BYTES {
        return Err(crate::i18n::tr("Die Datei ist zu groß (höchstens 2 MB)."));
    }
    let bytes = std::fs::read(&path)
        .ok()
        .filter(|b| b.len() as i64 <= BATCH_CSV_MAX_BYTES)
        .ok_or_else(|| crate::i18n::tr("Die Datei konnte nicht gelesen werden."))?;
    ok(girocrab_core::batch_csv::parse_batch_csv(decode_text(
        bytes,
    )))
}

/// AppModel+Mandates.swift › importMandateCSV (file part): the chosen or dropped member
/// list as UTF-8, else Windows-1252, parsed by the core. Same size limit as the batch list.
fn read_mandate_csv(a: &Value) -> R {
    let path = local_path(arg(a, "path")?);
    let size = file_size(std::path::Path::new(&path));
    if size > BATCH_CSV_MAX_BYTES {
        return Err(crate::i18n::tr("Die Datei ist zu groß (höchstens 2 MB)."));
    }
    let bytes = std::fs::read(&path)
        .ok()
        .filter(|b| b.len() as i64 <= BATCH_CSV_MAX_BYTES)
        .ok_or_else(|| crate::i18n::tr("Die Datei konnte nicht gelesen werden."))?;
    ok(girocrab_core::mandates::parse_mandate_csv(decode_text(
        bytes,
    )))
}

/// UTF-8, else Windows-1252 (`String(data:encoding: .utf8) ?? .windowsCP1252`).
fn decode_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| {
        const HIGH: [char; 32] = [
            '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
            '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ',
            '\u{9d}', 'ž', 'Ÿ',
        ];
        e.into_bytes()
            .into_iter()
            .map(|b| match b {
                0x80..=0x9f => HIGH[(b - 0x80) as usize],
                _ => char::from(b),
            })
            .collect()
    })
}

/// CSV export of the Abruf-Protokoll (file dialog → path).
fn write_text_file(a: &Value) -> R {
    let path: String = arg(a, "path")?;
    let path = path.strip_prefix("file://").unwrap_or(&path).to_string();
    let text: String = arg(a, "text")?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    ok(())
}

/// VaultBackup.suggestedPassword (VaultBackupUI.swift): three groups of six from 32
/// characters without look-alikes (l/1, o/0), e.g. "kawxe7-hupdyq-bomtiz" – about 90 bits
/// from the kernel's CSPRNG. 256 is a multiple of 32, so `byte % 32` is unbiased.
fn suggested_backup_password() -> Result<String, String> {
    use std::io::Read;
    const ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = zeroize::Zeroizing::new([0u8; 18]);
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes[..]))
        .map_err(|e| e.to_string())?;
    Ok(bytes
        .chunks(6)
        .map(|g| {
            g.iter()
                .map(|b| ALPHABET[usize::from(b % 32)] as char)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("-"))
}

pub fn call_json(method: &str, args: &str) -> String {
    let a: Value = if args.trim().is_empty() {
        Value::Null
    } else {
        match serde_json::from_str(args) {
            Ok(v) => v,
            Err(e) => {
                return json!({ "err": format!("bad arguments for {method}: {e}") }).to_string();
            }
        }
    };
    // A core panic must neither unwind into C++ (Core.call) nor end a worker
    // thread without its `finished` signal (Core.callAsync): it becomes an error.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(method, &a)))
        .unwrap_or_else(|p| {
            let what = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            Err(crate::i18n::tr("Interner Fehler in %1: %2")
                .replace("%1", method)
                .replace("%2", &what))
        });
    match result {
        Ok(v) => json!({ "ok": v }).to_string(),
        Err(e) => json!({ "err": e }).to_string(),
    }
}

fn arg<T: DeserializeOwned>(a: &Value, name: &str) -> Result<T, String> {
    serde_json::from_value(a.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("argument `{name}`: {e}"))
}

fn split_cents(a: &Value, name: &str) -> Result<i64, String> {
    match a.get(name).and_then(Value::as_str) {
        Some(cents) => cents.parse().map_err(|e| format!("argument `{name}`: {e}")),
        None => arg(a, name),
    }
}

fn ok<T: serde::Serialize>(v: T) -> R {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn vault() -> Result<Arc<Vault>, String> {
    VAULT
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| crate::i18n::tr("Tresor ist gesperrt"))
}

fn call(method: &str, a: &Value) -> R {
    match method {
        "refund_vault_identity" => ok(pin_refund_target(&vault()?)),
        "core_version" => ok(girocrab_core::core_version()),
        // --- Settings › Allgemein › Sprache (LanguagePreference.swift) ---
        // HelpView.swift › HelpCatalog, read by build.rs: topics (de/en) and shortcut labels.
        "help_content" => {
            serde_json::from_str::<Value>(include_str!(concat!(env!("OUT_DIR"), "/help.json")))
                .map_err(|e| e.to_string())
        }
        "language_state" => ok(json!({
            "choice": crate::i18n::choice(),
            "system": crate::i18n::system_language(),
            "running": crate::i18n::running(),
            "question": crate::i18n::question(),
        })),
        "acknowledge_system_language" => {
            crate::i18n::acknowledge_system_language();
            ok(())
        }
        "set_language_choice" => ok(crate::i18n::set_choice(&arg::<String>(a, "choice")?)?),
        "request_relaunch" => {
            crate::i18n::request_relaunch();
            ok(())
        }
        "fints_builtin_product_id_available" => {
            ok(girocrab_core::fints_builtin_product_id_available())
        }
        "account_color_palette" => ok(girocrab_core::user_groups::account_color_palette()),
        // sidebar category menu › „Rolle in Auswertungen“ (#931): the core's list, shown as it is
        "category_role_choices" => ok(girocrab_core::category_role_choices(
            arg(a, "role")?,
            arg(a, "inherited_role")?,
            arg(a, "has_parent")?,
        )),
        // --- account groups / AccountCopyMenu ---
        "bic_for_iban" => ok(girocrab_core::connectors::fints_directory::bic_for_iban(
            arg(a, "iban")?,
        )),
        // --- Depot-Wertverlauf (DepotDetailView.swift, #578): the key of a held position ---
        "holding_position_key" => ok(holding_position_key(
            &arg::<String>(a, "isin")?,
            &arg::<String>(a, "name")?,
        )),
        // the recipient's bank under the IBAN field and in the recipient lists (#1584)
        "bank_name_for_iban" => {
            ok(girocrab_core::connectors::fints_directory::bank_name_for_iban(arg(a, "iban")?))
        }
        "parse_amount_to_cents" => {
            ok(girocrab_core::parse_amount_to_cents(arg(a, "text")?).map_err(|e| e.to_string())?)
        }
        // SplitSheet (#1663): an amount or a share ("50 %") of the booking; the quick picks
        "parse_split_part_to_cents" => ok(girocrab_core::money::parse_split_part(
            &arg::<String>(a, "text")?,
            arg(a, "total_cents")?,
        )
        .map_err(|e| e.to_string())?),
        "split_share_cents" => {
            let share = girocrab_core::money::share_cents(
                split_cents(a, "total_cents")?,
                arg(a, "numerator")?,
                arg(a, "denominator")?,
            );
            if a["total_cents"].is_string() {
                ok(share.map(|cents| cents.to_string()))
            } else {
                ok(share)
            }
        }
        "calculate_split_draft" => {
            let texts: Vec<String> = arg(a, "split_off_texts")?;
            let draft = girocrab_core::planning::calculate_split_draft(
                split_cents(a, "booking_cents")?,
                &texts,
            );
            // QML JSON numbers are doubles. Preserve exact cents through preview and Save.
            ok(json!({
                "split_off_cents": draft.split_off_cents.iter().map(|c| c.map(|c| c.to_string())).collect::<Vec<_>>(),
                "rest_cents": draft.rest_cents.map(|c| c.to_string()),
                "rest_is_negative": draft.rest_is_negative,
                "problem": draft.problem,
                "amounts_to_save": draft.amounts_to_save.map(|parts| parts.iter().map(i64::to_string).collect::<Vec<_>>()),
            }))
        }
        "open_demo" => open_demo(arg::<Option<bool>>(a, "fresh")?.unwrap_or(false)),
        "connector_kind_key" => ok(girocrab_core::banking_gate::connector_kind_key(arg(
            a, "kind",
        )?)),
        "banking_policy_refresh" => ok(crate::banking_policy::refresh(
            arg::<Option<bool>>(a, "force")?.unwrap_or(false),
        )),
        // --- Mitteilungen (Announcements.swift → src/announcements.rs) ---
        "announcements_load" => ok(crate::announcements::load(
            &arg::<Option<String>>(a, "json")?.unwrap_or_default(),
            &arg::<Option<String>>(a, "signature")?.unwrap_or_default(),
        )),
        // network (at most every 6 h, only when switched on): called with Core.callAsync
        "announcements_refresh" => ok(crate::announcements::refresh(
            arg::<Option<bool>>(a, "enabled")?.unwrap_or(false),
            arg::<Option<bool>>(a, "force")?.unwrap_or(false),
            arg(a, "last_check_ms")?,
        )),
        "grab_window" => {
            let path =
                std::ffi::CString::new(arg::<String>(a, "path")?).map_err(|e| e.to_string())?;
            let title = arg::<Option<String>>(a, "title")?.unwrap_or_default();
            if title.is_empty() {
                // SAFETY: called through Core.call on the GUI thread; the path outlives the call.
                return ok(unsafe { girocrab_grab_window(path.as_ptr()) });
            }
            let title = std::ffi::CString::new(title).map_err(|e| e.to_string())?;
            // SAFETY: as above; both strings outlive the call.
            ok(unsafe { girocrab_grab_window_titled(path.as_ptr(), title.as_ptr()) })
        }
        // --- Hilfe › Problem melden (BugReport.swift, #301) ---
        "sanitize_report_text" => ok(girocrab_core::report_sanitizer::sanitize_report_text(
            arg(a, "text")?,
            arg(a, "known_terms")?,
        )),
        "bug_report_prepare" => {
            let v = VAULT.lock().unwrap().clone();
            ok(crate::bug_report::prepare(
                v.as_deref(),
                arg(a, "include_log")?,
                arg(a, "demo")?,
            ))
        }
        "bug_report_issue_url" => ok(crate::bug_report::issue_url(
            &arg(a, "info")?,
            &arg::<Vec<String>>(a, "log")?,
            arg(a, "with_screenshot")?,
        )),
        "bug_report_temp_dir" => ok(crate::bug_report::temp_dir()?.display().to_string()),
        "bug_report_clear" => {
            crate::bug_report::clear_temp_dir();
            ok(())
        }
        "bug_report_compose" => {
            // BugReport.compose: black boxes over unit rectangles, saved as PNG.
            let base =
                std::ffi::CString::new(arg::<String>(a, "base")?).map_err(|e| e.to_string())?;
            let out =
                std::ffi::CString::new(arg::<String>(a, "path")?).map_err(|e| e.to_string())?;
            let masks: Vec<[f64; 4]> = arg(a, "masks")?;
            let flat: Vec<f64> = masks.concat();
            // SAFETY: GUI thread (Core.call); strings and the slice outlive the call.
            ok(unsafe {
                girocrab_compose_report(base.as_ptr(), flat.as_ptr(), masks.len(), out.as_ptr())
            })
        }
        "bug_report_compose_capture" => {
            // BugReport.snapshot (#384): the main window and the dialogs over it on one
            // canvas (cpp/prepare.cpp › girocrab_compose_capture describes `spec`).
            let spec = std::ffi::CString::new(arg::<Value>(a, "spec")?.to_string())
                .map_err(|e| e.to_string())?;
            let out =
                std::ffi::CString::new(arg::<String>(a, "path")?).map_err(|e| e.to_string())?;
            // SAFETY: GUI thread (Core.call); both strings outlive the call.
            ok(unsafe { girocrab_compose_capture(spec.as_ptr(), out.as_ptr()) })
        }
        "copy_image" => {
            let path =
                std::ffi::CString::new(arg::<String>(a, "path")?).map_err(|e| e.to_string())?;
            // SAFETY: Core.call runs on the GUI thread (QClipboard); the string outlives the call.
            ok(unsafe { girocrab_copy_image(path.as_ptr()) })
        }
        // --- settings / recurring ---
        "copy_secret" => {
            let text =
                std::ffi::CString::new(arg::<String>(a, "text")?).map_err(|e| e.to_string())?;
            // SAFETY: Core.call runs on the GUI thread (QClipboard); the string outlives the call.
            unsafe { girocrab_copy_secret(text.as_ptr()) };
            ok(())
        }
        // ClipboardPaymentCheck (#663): is the clipboard marked secret by a password manager?
        "clipboard_concealed" => {
            // SAFETY: Core.call runs on the GUI thread (QClipboard); no pointers are passed.
            ok(unsafe { girocrab_clipboard_concealed() })
        }
        "read_text_file" => read_text_file(a),
        "write_text_file" => write_text_file(a),
        "check_enable_banking_application" => {
            let v = vault()?;
            let r = crate::sessions::RUNTIME.block_on(v.check_enable_banking_application(
                arg(a, "application_id")?,
                arg(a, "private_key_pem")?,
                arg(a, "redirect_url")?,
            ));
            ok(r.map_err(|e| e.to_string())?)
        }
        "vault_info" => {
            let p = vault_path();
            ok(
                json!({ "path": p.display().to_string(), "size": file_size(&p),
                       "keychain_bypassed": crate::vault_key::keychain_bypassed(),
                       "demo_seed": crate::vault_key::demo_seed_requested() }),
            )
        }
        "unlock_own" => unlock_own(a),
        "use_own" => {
            let own = OWN
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| crate::i18n::tr("Der eigene Tresor ist nicht geöffnet."))?;
            // preview copies are named by document id: none may survive into another vault
            remove_quicklook_files();
            set_active_vault(Some(own));
            ok(())
        }
        "has_own_vault" => ok(OWN.lock().unwrap().is_some()),
        "export_key" => ok(crate::vault_key::export_base64()?),
        "import_key" => import_key(a),
        "lock" => {
            // endBankDialogsForLock: no bank dialog keeps running or writing into the vault.
            crate::sessions::cancel_all();
            // the socket closes before the vault goes (AppModel+LocalApi.swift)
            crate::local_api::stop();
            remove_quicklook_files();
            if let Some(v) = OWN.lock().unwrap().take() {
                let _ = v.checkpoint();
            }
            set_active_vault(None);
            // again once the vault is gone: a job running in between may have started it
            crate::local_api::stop();
            ok(())
        }
        "is_unlocked" => ok(VAULT.lock().unwrap().is_some()),
        // --- Einstellungen › Analyse (AppModel+LocalApi.swift, #136): only on the own vault
        // while it is shown; each write is a job that ends by matching the socket to it ---
        "local_api_scope" => ok(local_api_target()?
            .local_api_scope()
            .map_err(|e| e.to_string())?),
        "local_api_reconcile" => ok(crate::local_api::job(local_api_target()?, |_| Ok(()))),
        "set_local_api_scope" => {
            let scope: girocrab_core::local_api::ShareScope = arg(a, "scope")?;
            ok(crate::local_api::job(local_api_target()?, move |v| {
                v.set_local_api_scope(scope)
            }))
        }
        "create_local_api_token" => ok(crate::local_api::job(local_api_target()?, |v| {
            v.create_local_api_token()
        })),
        "revoke_local_api_token" => ok(crate::local_api::job(local_api_target()?, |v| {
            v.revoke_local_api_token()
        })),
        // in process, without a token (tests, the app itself)
        "local_api_request" => {
            ok(local_api_target()?.local_api_request(&arg::<String>(a, "request")?))
        }
        "local_api_stop" => {
            crate::local_api::stop();
            ok(())
        }
        "local_api_client_config" => ok(crate::local_api::helper_path().map(|h| {
            crate::local_api::client_config(
                &h.display().to_string(),
                &crate::local_api::socket_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                arg::<Option<String>>(a, "token").ok().flatten().as_deref(),
            )
        })),
        // runs girocrab-mcp for up to 45 s: Core.callAsync only
        "local_api_check" => ok(crate::local_api::check(arg(a, "token")?)),
        "local_api_check_cancel" => {
            crate::local_api::cancel_check();
            ok(())
        }
        // --- background loads (AppModel.loadOffMain) ---
        "supersede" => {
            supersede(arg(a, "channel")?, arg(a, "token")?);
            ok(())
        }
        "batch" => batch(a),
        // rows the GUI thread wrote, and the vault in front: `run()` (AppModel.qml) compares both
        // around a call to notice that it wrote to the same vault, without the vault lock (#2710)
        "thread_write_count" => ok(json!({
            "count": girocrab_core::vault::thread_write_count(),
            "vault": VAULT.lock().unwrap().as_ref().map(|v| Arc::as_ptr(v) as usize),
        })),
        "reset_app" => reset_app(),
        // the search field's text as the core searches it (plural stems, #54f83952)
        "literal_search_term" => ok(crate::search_terms::literal_search_term(&arg::<String>(
            a, "text",
        )?)),
        // SidebarDensity.initials(of:) with Unicode's letter test (SidebarModel.initials)
        "owner_initials" => ok(crate::initials::owner_initials(&arg::<String>(a, "owner")?)),
        "set_connection_account_choices" => set_connection_account_choices(&vault()?, a),
        // Finpension export (#975), a local file: no login, no network
        "import_finpension_file" => import_finpension_file(&vault()?, a),
        // Trade Republic: the next syncs read the history again
        "reset_trade_republic_history" => reset_trade_republic_history(&*vault()?, a),
        // Konten › „Mögliche Doppel …“ (#1497, #2576)
        "merge_possible_duplicate" => merge_possible_duplicate(&*vault()?, a),
        "dismiss_possible_duplicate" => dismiss_possible_duplicate(&*vault()?, a),
        // catalog / directory (free functions of the core)
        "bank_catalog" => ok(girocrab_core::bank_catalog()),
        "fints_presets" => ok(girocrab_core::connectors::fints_presets::fints_presets()),
        "search_banks" => ok(girocrab_core::connectors::bank_directory::search_banks(
            arg(a, "query")?,
            arg::<Option<_>>(a, "live_psd2")?.unwrap_or_default(),
            arg::<Option<u32>>(a, "per_group_limit")?.unwrap_or(12),
        )),
        "lookup_fints_bank_by_blz" => ok(
            girocrab_core::connectors::fints_directory::lookup_fints_bank_by_blz(arg(a, "blz")?),
        ),
        "blz_from_bank_input" => {
            ok(girocrab_core::connectors::fints_directory::blz_from_bank_input(arg(a, "input")?))
        }
        "normalize_phone_number" => {
            ok(girocrab_core::connectors::trade_republic::normalize_phone_number(arg(a, "input")?))
        }
        "is_magic_demo_login" => ok(girocrab_core::demo::is_magic_demo_login(&arg::<String>(
            a, "login",
        )?)),
        // bank dialogs
        "begin_sync" => {
            let v = vault()?;
            let s = v
                .begin_sync(arg(a, "connection_id")?, arg(a, "secret")?, arg(a, "demo")?)
                .map_err(|e| core_error_json(&e))?;
            ok(crate::sessions::register(crate::sessions::Session::Sync(s)))
        }
        // Automatischer Abruf (AutoSync.qml, PSD2Consent.swift › autoSyncTick, #546): the same
        // SyncSession without anything that needs a new approval (no comdirect Postbox, #838).
        "begin_quiet_sync" => {
            let v = vault()?;
            let s = v
                .begin_quiet_sync(arg(a, "connection_id")?, arg(a, "secret")?, arg(a, "demo")?)
                .map_err(|e| core_error_json(&e))?;
            ok(crate::sessions::register(crate::sessions::Session::Sync(s)))
        }
        "fetch_account_statements" => {
            let v = vault()?;
            let s = v
                .fetch_account_statements(arg(a, "account_id")?, arg(a, "secret")?, arg(a, "demo")?)
                .map_err(|e| core_error_json(&e))?;
            ok(crate::sessions::register(crate::sessions::Session::Sync(s)))
        }
        "fetch_comdirect_postbox" => {
            let v = vault()?;
            let s = v
                .fetch_comdirect_postbox(
                    arg(a, "connection_id")?,
                    arg(a, "secret")?,
                    arg(a, "demo")?,
                )
                .map_err(|e| core_error_json(&e))?;
            ok(crate::sessions::register(crate::sessions::Session::Sync(s)))
        }
        "begin_transfer" => {
            let v = vault()?;
            let t = v
                .begin_transfer(arg(a, "request")?, arg(a, "secret")?, arg(a, "demo")?)
                .map_err(|e| e.to_string())?;
            ok(crate::sessions::register(
                crate::sessions::Session::Transfer(t),
            ))
        }
        // Sammelüberweisung, Dauerauftrag, Lastschrift-Einreichung (AppModel+Batch,
        // +StandingOrders, +DirectDebitSubmit): the same TransferSession as "begin_transfer",
        // so the TAN/PIN flow of AppModel.qml drives them through session_start/…
        "begin_batch_transfer" | "begin_standing_order" | "begin_direct_debit" => {
            begin_payment_session(&vault()?, method, a)
        }
        // --- Sammelüberweisung / Lastschriften: CSV import (free functions) ---
        "parse_batch_csv" => ok(girocrab_core::batch_csv::parse_batch_csv(arg(a, "text")?)),
        "read_batch_csv" => read_batch_csv(a),
        "read_mandate_csv" => read_mandate_csv(a),
        "parse_mandate_csv" => ok(girocrab_core::mandates::parse_mandate_csv(arg(a, "text")?)),
        // --- Portal: offene Vormerkungen (PortalUI); `self: Arc<Self>` ---
        "portal_open_holds" => ok(vault()?
            .portal_open_holds(arg(a, "connection_id")?, arg(a, "json_bodies")?)
            .map_err(|e| e.to_string())?),
        "discard_portal_holds" => ok(vault()?
            .discard_portal_holds(arg(a, "connection_id")?, arg(a, "ids")?)
            .map_err(|e| e.to_string())?),
        "portal_schema_dump" => ok(girocrab_core::importers::portal_import::portal_schema_dump(
            arg(a, "json_bodies")?,
            arg(a, "dom_rows_json")?,
        )),
        // --- FinTS mit Schlüsseldatei (Rah10AddForm, AppModel+Rah) ---
        // The key file comes as `path` (file dialog) or as `bytes` (JSON array).
        "inspect_rah10_keyfile" => ok(
            girocrab_core::connectors::fints::bank_keys::inspect_rah10_keyfile(
                keyfile_bytes(a)?,
                arg(a, "password")?,
            )
            .map_err(|e| e.to_string())?,
        ),
        "rah10_bank_key_candidates" => {
            // anonymous first-key request over the network: called with Core.callAsync
            let v = vault()?;
            ok(crate::sessions::RUNTIME
                .block_on(v.rah10_bank_key_candidates(arg(a, "blz")?))
                .map_err(|e| e.to_string())?)
        }
        "add_rah10_connection" => ok(vault()?
            .add_rah10_connection(
                keyfile_bytes(a)?,
                arg(a, "password")?,
                arg(a, "display_name")?,
            )
            .map_err(|e| e.to_string())?),
        "add_rah10_connection_with_bank_keys" => ok(vault()?
            .add_rah10_connection_with_bank_keys(
                keyfile_bytes(a)?,
                arg(a, "password")?,
                arg(a, "display_name")?,
                arg::<Option<_>>(a, "bank_keys")?.unwrap_or_default(),
                arg::<Option<_>>(a, "expected_fingerprints")?.unwrap_or_default(),
            )
            .map_err(|e| e.to_string())?),
        // --- Tresor sichern / wiederherstellen (VaultBackupUI, AppModel+Backup) ---
        // Always the own vault (`AppModel.ownVault`), also while the demo is shown.
        "write_backup" => {
            let own = own_vault()?;
            own.write_backup(local_path(arg(a, "dest_path")?), arg(a, "password")?)
                .map_err(|e| e.to_string())?;
            ok(())
        }
        "restore_backup" => {
            let mut refund_target = REFUND_TARGET.lock().unwrap();
            let Some(own) = OWN.lock().unwrap().clone() else {
                return Err(crate::i18n::tr(
                    "Bitte zuerst Ihren eigenen Tresor öffnen, dann die Sicherung wiederherstellen.",
                ));
            };
            let restored =
                own.restore_backup(local_path(arg(a, "backup_path")?), arg(a, "password")?);
            // also after a failure: the restore may have replaced data before it failed
            if refund_target
                .as_ref()
                .and_then(|(_, v)| v.upgrade())
                .is_some_and(|v| Arc::ptr_eq(&v, &own))
            {
                *refund_target = None;
            }
            restored.map_err(|e| e.to_string())?;
            remove_quicklook_files();
            ok(())
        }
        "suggested_backup_password" => ok(suggested_backup_password()?),
        // --- import / export ---
        "preview_moneymoney_file" => {
            let (data, file_name) = read_import_file(a)?;
            let p = vault()?
                .preview_moneymoney_import(data, file_name, arg(a, "target_account_id")?)
                .map_err(|e| core_error_json(&e))?;
            ok(p)
        }
        "import_moneymoney_file" => {
            let (data, file_name) = read_import_file(a)?;
            let r = vault()?
                .import_moneymoney_data(
                    data,
                    file_name,
                    arg(a, "target_account_id")?,
                    arg(a, "preserve_categories")?,
                    arg(a, "preserve_notes")?,
                )
                .map_err(|e| core_error_json(&e))?;
            ok(r)
        }
        "preview_moneymoney_database" => {
            let p = vault()?
                .preview_moneymoney_database(
                    arg(a, "path")?,
                    arg(a, "password")?,
                    arg(a, "statements_dir")?,
                )
                .map_err(|e| core_error_json(&e))?;
            ok(p)
        }
        "import_moneymoney_database" => import_moneymoney_database(a),
        "moneymoney_import_progress" => ok(MM_PROGRESS.lock().unwrap().clone()),
        "cancel_moneymoney_import" => {
            MM_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
            ok(())
        }
        "export_bookings_csv_file" => {
            let csv = vault()?
                .export_bookings_csv(arg(a, "filter")?)
                .map_err(|e| e.to_string())?;
            std::fs::write(arg::<String>(a, "path")?, csv).map_err(|e| e.to_string())?;
            ok(())
        }
        // --- Umsatz-Export (ExportSheet.swift): CSV / CAMT.053 from the core, files written here ---
        "export_csv" => ok(girocrab_core::export::export_csv(
            arg(a, "rows")?,
            arg(a, "columns")?,
            arg(a, "balance_lines")?,
        )),
        "save_export_file" => save_export_file(a),
        "print_pdf" => print_pdf(a),
        "print_html_file" => print_html_file(a),
        "remove_print_html" => {
            remove_print_html(&arg::<String>(a, "name")?);
            ok(true)
        }
        "print_web_assets" => print_web_assets(),
        "psd2_catalog" => ok(girocrab_core::connectors::bank_directory::psd2_catalog()),
        // documents: files are read / written here, bytes never travel through JSON
        "attach_file_to_booking" => {
            let path: String = arg(a, "path")?;
            let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
            let name = file_name_of(&path);
            ok(vault()?
                .attach_document_to_booking(arg(a, "booking_id")?, name, bytes)
                .map_err(|e| e.to_string())?)
        }
        "auto_match_file" => {
            let path: String = arg(a, "path")?;
            let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
            // photos: OCR text as the hint (Vision on the Mac); before the vault is touched
            let hint = crate::ocr::extract(&bytes);
            ok(vault()?
                .auto_match_document(file_name_of(&path), bytes, hint)
                .map_err(|e| e.to_string())?)
        }
        "document_temp_file" => document_temp_file(arg(a, "doc_id")?, arg(a, "mime_type")?),
        // „Im Dateimanager anzeigen“ (AppModel.showInFinder): false = no file manager answered.
        // May wait for the bus to start one: called with Core.callAsync.
        "show_in_file_manager" => {
            let path =
                std::ffi::CString::new(arg::<String>(a, "path")?).map_err(|e| e.to_string())?;
            // SAFETY: a blocking D-Bus call on its own connection; the string outlives it.
            ok(unsafe { girocrab_show_in_file_manager(path.as_ptr()) })
        }
        // "session_skip": „TAN auslassen“ (AppModel+Sync.swift › skipOrder, #1827) leaves out the
        // order of the fetch the bank wants a TAN for; a login question is `InvalidInput`.
        "session_start"
        | "session_submit"
        | "session_poll"
        | "session_confirm_payee"
        | "session_skip" => session_step(method, a),
        // AppModel.cancelTransferSession: for a transfer the bank's answer comes back as
        // `{"outcome": CancelOutcome}`. Anything but `Cancelled` keeps the session
        // registered, so "Status erneut prüfen" can call session_cancel again (the core
        // re-checks the bank before it resends anything).
        "session_cancel" => {
            let id: u64 = arg(a, "session")?;
            let outcome = match crate::sessions::get(id) {
                Ok(s) => crate::sessions::RUNTIME.block_on(async {
                    match s {
                        crate::sessions::Session::Sync(s) => {
                            s.cancel().await;
                            None
                        }
                        crate::sessions::Session::Transfer(t) => Some(t.cancel().await),
                    }
                }),
                Err(_) => None,
            };
            let settled = !matches!(
                outcome,
                Some(ref o) if *o != girocrab_core::connectors::CancelOutcome::Cancelled
            );
            if settled {
                crate::sessions::remove(id);
            }
            ok(json!({ "outcome": outcome }))
        }
        // --- transfer ---
        "validate_iban" => ok(girocrab_core::connectors::validate_iban(arg(a, "iban")?)),
        // girocrab://transfer (src/payment_link.rs): null = no girocrab link (ignored), an
        // error = the message „Link nicht übernommen“ shows. The link itself is never logged.
        "parse_payment_link" => {
            let url: String = arg(a, "url")?;
            if crate::payment_link::handles(&url) {
                ok(crate::payment_link::payment(&url).map_err(|f| f.message())?)
            } else {
                Ok(Value::Null)
            }
        }
        "parse_payment_text" => ok(girocrab_core::payment_input::parse_payment_text(arg(
            a, "text",
        )?)),
        "parse_epc_payload" => ok(girocrab_core::payment_input::parse_epc_payload(arg(
            a, "payload",
        )?)),
        "parse_amount_loose" => ok(girocrab_core::payment_input::parse_amount_loose(arg(
            a, "text",
        )?)),
        "girocode_payload" => ok(girocrab_core::payment_input::girocode_payload(
            arg(a, "name")?,
            arg(a, "iban")?,
            arg(a, "bic")?,
            arg(a, "amount_cents")?,
            arg(a, "purpose")?,
        )),
        "girocode_matrix" => ok(girocrab_core::payment_input::girocode_matrix(arg(
            a, "payload",
        )?)),
        "read_invoice" => read_invoice(a),
        // --- Sachwerte --- (gold prices over the network: called with Core.callAsync)
        "asset_weight_presets" => ok(girocrab_core::assets::asset_weight_presets()),
        "refresh_asset_prices" => {
            let v = vault()?;
            let force: bool = arg(a, "force")?;
            ok(crate::sessions::RUNTIME
                .block_on(v.refresh_asset_prices(force))
                .map_err(|e| e.to_string())?)
        }
        // PositionLogoDomain (#2231): ETF issuer or company of a depot position, None = no logo
        "security_logo_domain" => ok(girocrab_core::institutions::security_logo_domain(
            arg(a, "isin")?,
            arg(a, "wkn")?,
            arg(a, "name")?,
        )),
        // Account.logoDomain (#2614): the website of an account's bank, None = unknown
        "institution_domain" => ok(girocrab_core::institutions::institution_domain(
            arg(a, "connector")?,
            arg(a, "kind")?,
            arg(a, "iban")?,
            arg(a, "bank_name")?,
        )),
        // --- Händler-Logos (AppModel+Logos.swift, #33) --- network: called with Core.callAsync
        "merchant_logo" => merchant_logo(&*vault()?, a),
        // --- portal logins --- (src/web_login.rs: browser cookies, Amex/Amazon/FNZ/quirion/Schwäbisch Hall/EquatePlus imports)
        m if crate::web_login::handles(m) => crate::web_login::call(m, a, vault),
        _ => {
            let v = vault()?;
            dispatch_vault(&v, method, a)
                .unwrap_or_else(|| Err(format!("unknown core method `{method}`")))
        }
    }
}

/// Network favicon requests started by `merchant_logo` (tests: none while logos are off).
static LOGO_FETCHES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// AppModel+Logos.swift › logo(for:): the logo cached in the vault for the first candidate
/// domain that has one, else the favicon of the selected provider (network, worker thread).
/// Nothing – not even a cached logo, and no request – while online logos are off (#422).
/// Answer: `{ url: "data:…;base64,…", pixels }` (decodeLogo: `pixels` = largest width) or null.
fn merchant_logo(v: &Vault, a: &Value) -> R {
    let candidates: Vec<String> = arg(a, "candidates")?;
    let e = |e: girocrab_core::CoreError| e.to_string();
    if candidates.is_empty() || v.online_logo_provider().map_err(e)? == "off" {
        return ok(Value::Null);
    }
    for d in &candidates {
        if let Some(bytes) = v.get_merchant_logo_png(d.clone()).map_err(e)? {
            return ok(logo_payload(&bytes));
        }
    }
    LOGO_FETCHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let found = crate::sessions::RUNTIME
        .block_on(v.fetch_merchant_logo(candidates))
        .map_err(e)?;
    ok(found.map(|l| logo_payload(&l.bytes)).unwrap_or(Value::Null))
}

fn png_width(b: &[u8]) -> Option<u32> {
    (b.len() >= 24 && b.starts_with(b"\x89PNG\r\n\x1a\n"))
        .then(|| u32::from_be_bytes([b[16], b[17], b[18], b[19]]))
}

/// AppModel.decodeLogo: an ICO keeps only its largest image (Qt would draw the first one);
/// `pixels` is that image's width, the "sharp logo" threshold of MerchantSignet.
fn logo_payload(bytes: &[u8]) -> Value {
    let (data, mime, pixels): (Vec<u8>, &str, u32) = if let Some(w) = png_width(bytes) {
        (bytes.to_vec(), "image/png", w)
    } else if let Some((dir, entry, w)) = largest_ico_entry(bytes) {
        match png_width(entry) {
            Some(pw) => (entry.to_vec(), "image/png", pw),
            None => {
                // a one-image ICO around the largest bitmap
                let mut ico = vec![0, 0, 1, 0, 1, 0];
                ico.extend_from_slice(&dir[..8]);
                ico.extend_from_slice(&(entry.len() as u32).to_le_bytes());
                ico.extend_from_slice(&22u32.to_le_bytes());
                ico.extend_from_slice(entry);
                (ico, "image/x-icon", w)
            }
        }
    } else if bytes.starts_with(b"GIF8") && bytes.len() >= 10 {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        (bytes.to_vec(), "image/gif", w)
    } else {
        // JPEG, WebP, …: Qt reads them by content; size unknown = a small logo
        (bytes.to_vec(), "application/octet-stream", 0)
    };
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
    json!({ "url": format!("data:{mime};base64,{b64}"), "pixels": pixels })
}

/// The largest image of an ICO file: its directory entry, its bytes and its width
/// (0 in the directory = 256).
fn largest_ico_entry(bytes: &[u8]) -> Option<(&[u8], &[u8], u32)> {
    if bytes.len() < 6 || bytes[..4] != [0, 0, 1, 0] {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let mut best: Option<(&[u8], &[u8], u32)> = None;
    for i in 0..count {
        let Some(dir) = bytes.get(6 + 16 * i..6 + 16 * (i + 1)) else {
            break;
        };
        let size = u32::from_le_bytes([dir[8], dir[9], dir[10], dir[11]]) as usize;
        let offset = u32::from_le_bytes([dir[12], dir[13], dir[14], dir[15]]) as usize;
        let Some(data) = offset
            .checked_add(size)
            .and_then(|end| bytes.get(offset..end))
        else {
            continue;
        };
        let w = match png_width(data) {
            Some(pw) => pw,
            None if dir[0] == 0 => 256,
            None => dir[0] as u32,
        };
        if best.is_none_or(|(_, _, bw)| w > bw) {
            best = Some((dir, data, w));
        }
    }
    best
}

/// A MoneyMoney export file (`path`) as bytes plus its file name, which the
/// importer uses for the account name.
fn read_import_file(a: &Value) -> Result<(Vec<u8>, String), String> {
    let path: String = arg(a, "path")?;
    let data = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    let name = std::path::Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok((data, name))
}

/// Progress of the running MoneyMoney database import (`ImportProgressRelay`
/// in Swift): written by the importing worker thread, polled by the view.
static MM_PROGRESS: Mutex<
    Option<girocrab_core::importers::moneymoney_db::MoneyMoneyDbImportProgress>,
> = Mutex::new(None);
/// "Import abbrechen": the next progress callback tells the core to stop.
static MM_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct ImportProgressRelay;

impl girocrab_core::importers::moneymoney_db::MoneyMoneyImportObserver for ImportProgressRelay {
    fn progress(
        &self,
        progress: girocrab_core::importers::moneymoney_db::MoneyMoneyDbImportProgress,
    ) -> bool {
        *MM_PROGRESS.lock().unwrap() = Some(progress);
        !MM_CANCEL.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// `importMoneymoneyDatabaseWithProgress` – run through `Core.callAsync`.
fn import_moneymoney_database(a: &Value) -> R {
    let v = vault()?;
    MM_CANCEL.store(false, std::sync::atomic::Ordering::SeqCst);
    *MM_PROGRESS.lock().unwrap() = None;
    let r = v
        .import_moneymoney_database_with_progress(
            arg(a, "path")?,
            arg(a, "password")?,
            arg(a, "options")?,
            Arc::new(ImportProgressRelay),
        )
        .map_err(|e| core_error_json(&e))?;
    ok(r)
}

/// Stylesheet and paginator script of the printout (from the core, same as the Mac app)
/// plus whether a rendered PDF can go to a printer (Qt's PDF image plugin).
fn print_web_assets() -> R {
    let assets = girocrab_core::export::print_report_assets();
    // SAFETY: plain query, no arguments.
    let pdf = unsafe { girocrab_print_pdf_supported() };
    Ok(serde_json::json!({
        "css": assets.css,
        "paginator": assets.paginator,
        "pdf_supported": pdf,
    }))
}

/// The report WebPrinter.qml lays out, as a file only the user can read (it holds bookings):
/// `loadHtml` would pass it as a data: URL, which Chromium limits to 2 MB – a report of a few
/// thousand bookings is more. Returns `{ name, url }`; `remove_print_html` removes it by that
/// file name once loaded (the temp folder itself never travels as text: a byte that is no UTF-8
/// would come back changed).
fn print_html_file(a: &Value) -> R {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let html: String = arg(a, "html")?;
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "{PRINT_HTML_PREFIX}{}-{n}.html",
        std::process::id()
    ));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if let Err(e) = f.write_all(html.as_bytes()) {
        // e.g. a full temp folder: no half report stays behind
        drop(f);
        let _ = std::fs::remove_file(&path);
        return Err(format!("{}: {e}", path.display()));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    ok(serde_json::json!({ "name": name, "url": file_url(&path) }))
}

/// `file://` URL of a local path, every byte outside the unreserved set percent-encoded
/// (a temp folder may hold `#`, `?`, `%` or spaces).
fn file_url(path: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut url = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

const PRINT_HTML_PREFIX: &str = "girocrab-druck-";

/// Removes a report written by `print_html_file`, named by its file name in the temp folder;
/// any other name (another prefix, a path) is left alone.
fn remove_print_html(name: &str) {
    let ours = name.starts_with(PRINT_HTML_PREFIX)
        && name.ends_with(".html")
        && !name.contains('/')
        && !name.contains("..");
    if ours {
        let _ = std::fs::remove_file(std::env::temp_dir().join(name));
    }
}

/// AppModel+Printing.swift › presentExportFile: writes an export (`text`, or the PDF
/// WebPrinter.qml rendered at `from_path`, which is removed afterwards). With `path`
/// (save dialog, which already asked about replacing) exactly there; otherwise into
/// `dir` as `filename`, or the first free `Name-2.ext`, `Name-3.ext`, … so an export
/// never replaces an existing file without asking; a `dir` that is gone falls back to
/// `fallback_dir` (Downloads, created if needed). Returns the path written. `discard`
/// (save dialog cancelled) only removes the rendered PDF.
fn save_export_file(a: &Value) -> R {
    use std::io::Write;
    let text = arg::<Option<String>>(a, "text")?;
    let from = arg::<Option<String>>(a, "from_path")?;
    if arg::<Option<bool>>(a, "discard")?.unwrap_or(false) {
        // a report that cannot be removed must not stay unnoticed (one already gone is fine)
        if let Some(p) = from {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{p}: {e}"));
                }
                _ => {}
            }
        }
        return ok(());
    }
    let bytes = match (&text, &from) {
        (Some(t), _) => t.clone().into_bytes(),
        (None, Some(p)) => std::fs::read(p).map_err(|e| format!("{p}: {e}"))?,
        (None, None) => return Err("argument `text` or `from_path` missing".into()),
    };
    let written = if let Some(path) = arg::<Option<String>>(a, "path")? {
        std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
        path
    } else {
        let mut dir = std::path::PathBuf::from(arg::<String>(a, "dir")?);
        if !dir.is_dir()
            && let Some(fallback) = arg::<Option<String>>(a, "fallback_dir")?
        {
            dir = fallback.into();
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let filename: String = arg(a, "filename")?;
        let (stem, ext) = match filename.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (filename.clone(), String::new()),
        };
        let mut n = 1;
        loop {
            let name = if n == 1 {
                filename.clone()
            } else {
                format!("{stem}-{n}{ext}")
            };
            let path = dir.join(&name);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    f.write_all(&bytes).map_err(|e| e.to_string())?;
                    break path.display().to_string();
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    };
    if let Some(p) = from {
        let _ = std::fs::remove_file(p);
    }
    ok(written)
}

/// Prints a PDF that WebPrinter.qml rendered from the Mac markup: system print dialog,
/// "In Datei drucken" copies the PDF, a printer gets the pages at its resolution.
/// "printed" / "cancelled". The file is removed afterwards.
fn print_pdf(a: &Value) -> R {
    let path: String = arg(a, "path")?;
    let job = arg::<Option<String>>(a, "job_name")?.unwrap_or_default();
    let (p, j) = (
        std::ffi::CString::new(path.clone()).map_err(|e| e.to_string())?,
        std::ffi::CString::new(job).map_err(|e| e.to_string())?,
    );
    // SAFETY: called through Core.call on the GUI thread; the strings outlive the call.
    let r = unsafe { girocrab_print_pdf(p.as_ptr(), j.as_ptr()) };
    let _ = std::fs::remove_file(&path);
    match r {
        1 => ok("printed"),
        0 => ok("cancelled"),
        _ => Err(crate::i18n::tr(
            "Der Druckauftrag konnte nicht erstellt werden.",
        )),
    }
}

/// One step of a bank dialog; a finished or failed dialog leaves the registry.
/// A sync step carries `"fetching"` (`SyncSession::is_fetching`): the login is done, so a
/// question now is for one order of the fetch, which "session_skip" can leave out (#1827).
fn session_step(method: &str, a: &Value) -> R {
    use crate::sessions::{RUNTIME, Session};
    let id: u64 = arg(a, "session")?;
    let s = crate::sessions::get(id)?;
    // a transfer has no order to leave out: refused without ending its dialog
    if method == "session_skip" && matches!(s, Session::Transfer(_)) {
        return Err(core_error_json(&girocrab_core::CoreError::InvalidInput {
            message: "only a question during the fetch can be skipped".into(),
        }));
    }
    let code: Option<String> = arg(a, "code")?;
    let result = RUNTIME.block_on(async {
        match (&s, method) {
            (Session::Sync(s), "session_start") => {
                s.start().await.map(|x| serde_json::to_value(x).unwrap())
            }
            (Session::Sync(s), "session_submit") => s
                .submit_code(code.unwrap_or_default())
                .await
                .map(|x| serde_json::to_value(x).unwrap()),
            (Session::Sync(_), "session_confirm_payee") => {
                Err(girocrab_core::CoreError::SessionClosed)
            }
            (Session::Sync(s), "session_skip") => {
                s.skip().await.map(|x| serde_json::to_value(x).unwrap())
            }
            (Session::Sync(s), _) => s.poll().await.map(|x| serde_json::to_value(x).unwrap()),
            (Session::Transfer(t), "session_start") => {
                t.start().await.map(|x| serde_json::to_value(x).unwrap())
            }
            (Session::Transfer(t), "session_submit") => t
                .submit_code(code.unwrap_or_default())
                .await
                .map(|x| serde_json::to_value(x).unwrap()),
            (Session::Transfer(t), "session_confirm_payee") => t
                .confirm_payee()
                .await
                .map(|x| serde_json::to_value(x).unwrap()),
            (Session::Transfer(t), _) => t.poll().await.map(|x| serde_json::to_value(x).unwrap()),
        }
    });
    match result {
        Ok(mut step) => {
            if let (Session::Sync(s), Some(o)) = (&s, step.as_object_mut()) {
                o.insert("fetching".into(), Value::Bool(s.is_fetching()));
            }
            // AppModel+Transfer.swift › tanComparison (#949, #1475): whether this step's
            // challenge is the TAN of the order itself (not its login SCA), read right after
            // the step on the same thread, so the flag belongs to this reply and QML never
            // reads it from the session's state when a later reply arrives.
            if let (Session::Transfer(t), Some(o)) = (&s, step.as_object_mut()) {
                o.insert(
                    "order_approval".into(),
                    Value::Bool(t.awaits_order_approval()),
                );
            }
            let last = ["Finished", "Done", "InstantDeclined", "OutcomeUnknown"];
            if last.iter().any(|k| step.get(k).is_some()) {
                crate::sessions::remove(id);
            }
            ok(crate::sessions::with_image_url(step))
        }
        Err(e) => {
            crate::sessions::remove(id);
            Err(core_error_json(&e))
        }
    }
}

/// Errors keep their CoreError variant (`{"kind": "Bank", "code": …}`) so the model
/// can react like the Swift app (MissingSetting → setup sheet, BrowserLoginRequired, …).
fn core_error_json(e: &girocrab_core::CoreError) -> String {
    let mut v = serde_json::to_value(format!("{e:?}")).unwrap_or_default();
    if let Value::String(dbg) = &v {
        let kind = dbg
            .split(|c: char| !c.is_alphanumeric())
            .next()
            .unwrap_or("")
            .to_string();
        v = json!({ "kind": kind, "message": e.to_string(), "debug": dbg });
    }
    format!("\u{1}{v}")
}

fn file_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// QuickLook copy (`AppModel.quickLookURL`): a private, owner-only file in
/// the folder of `prepared_quicklook_dir`. Only the few documents on screen
/// keep a copy (the preview column and the receipt card in the inspector show
/// two at once): asking again for a shown document reuses its file, a new one
/// removes all but the newest `QUICKLOOK_KEEP - 1` others. All go on lock / quit.
fn document_temp_file(doc_id: i64, mime: String) -> R {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let bytes = vault()?
        .get_document_bytes(doc_id)
        .map_err(|e| e.to_string())?;
    let dir = prepared_quicklook_dir().ok_or_else(|| {
        crate::i18n::tr("Der Ordner für die Vorschau ist nicht sicher und wurde nicht verwendet.")
    })?;
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/heic" => "heic",
        _ => "pdf",
    };
    let name = format!("GiroCrab-Beleg-{doc_id}.{ext}");
    let path = dir.join(&name);
    // a view that shows this document already reads this file: replacing it
    // under the viewer breaks its page decoding
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        // shown again = newest: the clean-up below keeps it while two other documents open
        if let Ok(f) = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc_o_nofollow())
            .open(&path)
        {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        return ok(path.display().to_string());
    }
    // few decrypted copies at a time, newest kept (viewers that still show an
    // older one keep their open file handle)
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut files: Vec<_> = entries
            .flatten()
            .map(|e| {
                let modified = e.metadata().and_then(|m| m.modified()).ok();
                (modified, e.path())
            })
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        for (_, old) in files.into_iter().skip(QUICKLOOK_KEEP - 1) {
            let _ = std::fs::remove_file(old);
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc_o_nofollow())
        .open(&path)
        .map_err(|e| e.to_string())?;
    f.write_all(&bytes).map_err(|e| e.to_string())?;
    ok(path.display().to_string())
}

/// Decrypted preview copies kept at once (see `document_temp_file`).
const QUICKLOOK_KEEP: usize = 3;

const fn libc_o_nofollow() -> i32 {
    0o400000 // O_NOFOLLOW on Linux
}

unsafe extern "C" {
    fn getuid() -> u32;
}

fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

/// $XDG_RUNTIME_DIR/girocrab-quicklook; without a runtime dir a per-user
/// folder in the temp dir (/tmp/girocrab-quicklook-<uid>).
fn quicklook_dir() -> std::path::PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(run) => run.join("girocrab-quicklook"),
        None => std::env::temp_dir().join(format!("girocrab-quicklook-{}", current_uid())),
    }
}

/// `AppModel.preparedQuickLookDirectory`: creates the folder owner-only and
/// refuses a symlink or a folder of another user in its place.
fn prepared_quicklook_dir() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let dir = quicklook_dir();
    match std::fs::symlink_metadata(&dir) {
        Ok(m) => {
            if !m.file_type().is_dir() || m.uid() != current_uid() {
                return None;
            }
            if m.mode() & 0o077 != 0 {
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
            }
            Some(dir)
        }
        Err(_) => {
            std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
            Some(dir)
        }
    }
}

/// Deletes every decrypted QuickLook copy (lock, quit, next launch). A folder
/// that is not ours (symlink, other user) is left alone.
pub fn remove_quicklook_files() {
    use std::os::unix::fs::MetadataExt;
    let dir = quicklook_dir();
    if let Ok(m) = std::fs::symlink_metadata(&dir)
        && m.file_type().is_dir()
        && m.uid() == current_uid()
    {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// (developer) GIROCRAB_DEMO_VAULT=<file>: a ready demo vault (e.g. 30k bookings from
/// `OUT=<file> cargo run --release --example category_perf`) opened as is, for profiling.
/// AppModel.swift reads it only in openDemoVault (`--demo-seed`, „Demo anzeigen“, the end of the
/// lock preview, a cancelled unlock); the first start without real data and an empty own vault
/// make a fresh demo there (makeDemoVault): `fresh`. A path that does not exist is refused
/// instead of becoming a new, empty vault (a typo would measure an empty list).
fn prepared_demo_vault(setting: Option<String>, fresh: bool) -> Result<Option<String>, String> {
    let Some(path) = setting.filter(|p| !p.is_empty() && !fresh) else {
        return Ok(None);
    };
    if !std::path::Path::new(&path).is_file() {
        return Err(format!("GIROCRAB_DEMO_VAULT: {path} gibt es nicht."));
    }
    Ok(Some(path))
}

/// Where a fresh demo is made: the throw-away file in the temp dir, but never the file
/// GIROCRAB_DEMO_VAULT names (it is deleted and seeded anew, a prepared vault would be lost).
fn fresh_demo_path(setting: Option<&str>) -> std::path::PathBuf {
    let dir = std::env::temp_dir();
    let usual = dir.join("GiroCrab-Demo.girocrab");
    let same = |a: &std::path::Path, b: &std::path::Path| match (a.canonicalize(), b.canonicalize())
    {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    };
    match setting.filter(|p| !p.is_empty()) {
        Some(p) if same(std::path::Path::new(p), &usual) => {
            dir.join("GiroCrab-Demo-frisch.girocrab")
        }
        _ => usual,
    }
}

/// Monotonic suffix so each throw-away demo open gets its own temp file and
/// never collides on the advisory vault lock with a background worker still
/// holding an `Arc<Vault>` to the previous demo.
static DEMO_OPEN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `AppModel.makeDemoVault`: throw-away vault in the temp dir with fixed key.
fn open_demo(fresh: bool) -> R {
    // a missing prepared vault is refused before anything is stopped: the own vault stays as it was
    let setting = std::env::var("GIROCRAB_DEMO_VAULT").ok();
    let prepared = prepared_demo_vault(setting.clone(), fresh)?;
    // the socket never serves the demo (AppModel+LocalApi.swift › localApiTarget)
    crate::local_api::stop();
    remove_quicklook_files();
    if let Some(ref prep) = prepared {
        let same =
            |a: &std::path::Path, b: &std::path::Path| match (a.canonicalize(), b.canonicalize()) {
                (Ok(x), Ok(y)) => x == y,
                _ => a == b,
            };
        let already_open = VAULT.lock().unwrap().as_ref().is_some_and(|active| {
            same(
                std::path::Path::new(active.path()),
                std::path::Path::new(prep),
            )
        });
        if already_open {
            return ok(());
        }
    }
    let base = fresh_demo_path(setting.as_deref());
    let seq = DEMO_OPEN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("GiroCrab-Demo");
    let path = base.with_file_name(format!("{stem}-{}-{seq}.girocrab", std::process::id()));
    if prepared.is_none() {
        for suffix in ["", "-wal", "-shm", ".lock"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
    // throw-away demo key (the demo vault holds only fictitious data)
    let key: Vec<u8> = (0..32u32).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect();
    let v = Vault::open(
        prepared
            .clone()
            .unwrap_or_else(|| path.display().to_string()),
        key,
    )
    .map_err(|e| e.to_string())?;
    if prepared.is_none() {
        v.seed_demo_data().map_err(|e| e.to_string())?;
    }
    set_active_vault(Some(v));
    // again after the swap: a job that reconciled in the gap above may have started it
    // on the own vault; from here on `local_api_target` sees the demo and refuses
    crate::local_api::stop();
    ok(())
}

fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// Largest invoice file read at all, and the most one PDF stream may inflate to
/// (a ZUGFeRD XML is a few kB; this stops a zip bomb).
const MAX_INVOICE_FILE: u64 = 32 * 1024 * 1024;
const MAX_INFLATED_STREAM: usize = 8 * 1024 * 1024;

/// XML bytes as text: UTF-8, or ISO-8859-1 when the bytes are not valid UTF-8
/// (XMLParser in Swift honours the declared encoding).
fn xml_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

/// PaymentParser.swift › embeddedInvoiceXML: scans PDF streams (inflating
/// Flate ones) for a CrossIndustryInvoice (ZUGFeRD / Factur-X) document.
fn embedded_invoice_xml(pdf: &[u8]) -> Option<String> {
    const MARKER: &[u8] = b"CrossIndustryInvoice";
    let mut cursor = 0;
    while let Some(s) = find_bytes(pdf, b"stream", cursor) {
        let body_start = s + b"stream".len();
        let e = find_bytes(pdf, b"endstream", body_start)?;
        cursor = e + b"endstream".len();
        let mut body = &pdf[body_start..e];
        if body.first() == Some(&0x0D) {
            body = &body[1..];
        }
        if body.first() == Some(&0x0A) {
            body = &body[1..];
        }
        if find_bytes(body, MARKER, 0).is_some() {
            return Some(xml_text(body));
        }
        if body.len() > 8
            && body[0] == 0x78
            && let Ok(inflated) =
                miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(body, MAX_INFLATED_STREAM)
            && find_bytes(&inflated, MARKER, 0).is_some()
        {
            return Some(xml_text(&inflated));
        }
    }
    None
}

/// PaymentParser.parseFile (file part): a dropped invoice as ZUGFeRD XML, the
/// GiroCode payload of an image or PDF (`epc`, src/qr_scan.rs) and the text layer
/// of a PDF or the OCR text of a photo (used when neither is usable); QML parses
/// the fields.
fn read_invoice(a: &Value) -> R {
    let path: String = arg(a, "path")?;
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_INVOICE_FILE {
        return Err(crate::i18n::tr("Die Datei ist zu groß."));
    }
    let data = std::fs::read(&path).map_err(|e| e.to_string())?;
    let is_pdf = data.starts_with(b"%PDF");
    let xml = if is_pdf {
        embedded_invoice_xml(&data)
    } else if find_bytes(&data[..data.len().min(4096)], b"CrossIndustryInvoice", 0).is_some() {
        Some(xml_text(&data))
    } else {
        None
    };
    // PaymentParser.parseFile: embedded XML → EPC QR → text layer. The XML is read in QML
    // (parseInvoiceXML), so the GiroCode is looked for on every image or PDF.
    let epc = if is_pdf || xml.is_none() {
        crate::qr_scan::epc_payload(&data)
    } else {
        None
    };
    // a usable GiroCode (parseEPC: "BCD" and at least 7 lines) makes the text unnecessary
    let text = if epc.as_ref().is_some_and(|p| p.lines().count() >= 7) {
        String::new()
    } else if is_pdf {
        girocrab_core::documents::extract_pdf_text(&data)
    } else if xml.is_none() {
        // a photo of an invoice: OCR text (ReceiptText.extract), when tesseract is there
        crate::ocr::extract(&data).unwrap_or_default()
    } else {
        String::new()
    };
    ok(json!({ "xml": xml, "epc": epc, "text": text }))
}

/// `holding_position_key` of the core (ffi.rs, not reachable from Rust): the key under which
/// `depot_value_positions` lists a held position. A valid ISIN, else `cash` for the liquidity
/// line, else `name:` and the lower-cased name with single spaces
/// (`depot_values::observations::position_key`).
fn holding_position_key(isin: &str, name: &str) -> Option<String> {
    if let Some(isin) = girocrab_core::asset_classification::normalized_isin(isin) {
        return Some(isin);
    }
    let low = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    match low.as_str() {
        "" => None,
        "liquidität" | "liquiditaet" | "liquidity" | "cash" => Some("cash".into()),
        _ => Some(format!("name:{low}")),
    }
}

/// Vault methods, plus the ones whose errors the sheet shows differently.
fn dispatch_vault(v: &Vault, method: &str, a: &Value) -> Option<R> {
    match method {
        // Umsatz-Export: CAMT.053 straight from the vault (#483). ExportSheet.swift shows
        // a refusal (`InvalidInput`: loan/depot, gap in the marked bookings) as its plain
        // message, without the „Ungültige Eingabe:“ prefix of other errors.
        "camt053_export" => Some(camt053_export(v, a)),
        // The Linux cashflow card is the overview: an overall money figure
        // (#337) — only the effective total set contributes, like the Windows
        // overview card. Not in the macro below because it carries no
        // `respect_in_total` from QML.
        "cashflow_by_period" => Some(cashflow_by_period_totals(v, a)),
        // PlanningUI.swift › CashflowBookingDetailSheet (#2272): the bookings behind one bar,
        // with the same total set as the card above (`cashflow_by_period_totals`)
        "cashflow_bookings" => Some((|| {
            ok(v.cashflow_bookings(
                arg(a, "granularity")?,
                arg(a, "period_key")?,
                arg(a, "income")?,
                arg::<Option<Vec<i64>>>(a, "account_ids")?,
                true,
            )
            .map_err(|e| e.to_string())?)
        })()),
        "refund_sheet" => Some(crate::refunds::sheet(v, a)),
        "refund_card" => Some(crate::refunds::card(v, a)),
        "seed_refund_demo" | "edit_refund" => Some((|| {
            let identity: String = arg(a, "vault_identity")?;
            let refund_target = REFUND_TARGET.lock().unwrap();
            let active = VAULT.lock().unwrap();
            if active
                .as_ref()
                .is_none_or(|active| !std::ptr::eq(active.as_ref(), v))
            {
                return Err(crate::i18n::tr("Tresor ist gesperrt"));
            }
            let target = refund_target
                .as_ref()
                .and_then(|(token, vault)| (token == &identity).then(|| vault.upgrade()).flatten());
            if target
                .as_ref()
                .is_none_or(|target| !std::ptr::eq(target.as_ref(), v))
            {
                return Err(crate::i18n::tr("Tresor ist gesperrt"));
            }
            if method == "seed_refund_demo" {
                crate::refunds::seed(v, a)
            } else {
                crate::refunds::edit(v, a)
            }
        })()),
        // Regeln und Tags als Datei (RuleTagExchangeUI.swift, #1057); the file is read and
        // written here, errors keep their CoreError kind (`InvalidInput`: no GiroCrab file).
        "export_rules_tags_file" => Some(export_rules_tags_file(v, a)),
        "preview_rules_tags_file" => Some(preview_rules_tags_file(v, a)),
        "import_rules_and_tags_selected" => Some(import_rules_and_tags_selected(v, a)),
        "split_editor_data" => Some(split_editor_data(v, a)),
        "set_transaction_splits" => Some(set_transaction_splits(v, a)),
        _ => dispatch_vault_methods(v, method, a),
    }
}

fn split_editor_data(v: &Vault, a: &Value) -> R {
    let (booking_cents, parts) = v
        .split_editor_data(arg(a, "transaction_id")?)
        .map_err(|e| e.to_string())?;
    let stored_parts_differ = !parts.is_empty()
        && !girocrab_core::planning::split_amounts_match(
            booking_cents,
            parts.iter().map(|part| part.amount_cents),
        );
    let parts: Vec<_> = parts
        .into_iter()
        .map(|part| {
            json!({
                "uuid": part.uuid, "category_id": part.category_id,
                "amount_cents": part.amount_cents.to_string(), "note": part.note,
            })
        })
        .collect();
    ok(json!({
        "booking_cents": booking_cents.to_string(),
        "parts": parts,
        "stored_parts_differ": stored_parts_differ,
    }))
}

fn set_transaction_splits(v: &Vault, a: &Value) -> R {
    let mut splits: Vec<Value> = arg(a, "splits")?;
    for part in &mut splits {
        part["amount_cents"] = json!(split_cents(part, "amount_cents")?);
    }
    let splits = serde_json::from_value(Value::Array(splits)).map_err(|e| e.to_string())?;
    v.set_transaction_splits(arg(a, "transaction_id")?, splits)
        .map_err(|e| e.to_string())?;
    ok(())
}

fn cashflow_by_period_totals(v: &Vault, a: &Value) -> R {
    ok(v.cashflow_by_period(
        arg(a, "granularity")?,
        arg(a, "count")?,
        arg::<Option<Vec<i64>>>(a, "account_ids")?,
        true,
    )
    .map_err(|e| e.to_string())?)
}

fn camt053_export(v: &Vault, a: &Value) -> R {
    ok(v.camt053_export(arg(a, "request")?).map_err(|e| match e {
        girocrab_core::CoreError::InvalidInput { message } => message,
        e => e.to_string(),
    })?)
}

/// Largest rules/tags file the import reads (AppModel+RuleExchange.swift › previewRulesTagsFile).
const RULES_TAGS_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// AppModel+RuleExchange.swift › exportRulesFile / exportTagsFile: the rules or tags
/// `ids` (empty = all) as JSON, written to `path` (save panel).
fn export_rules_tags_file(v: &Vault, a: &Value) -> R {
    let ids: Vec<i64> = arg(a, "ids")?;
    let json = if arg::<String>(a, "kind")? == "tags" {
        v.export_tags(ids)
    } else {
        v.export_rules(ids)
    }
    .map_err(|e| core_error_json(&e))?;
    std::fs::write(local_path(arg(a, "path")?), json).map_err(|e| e.to_string())?;
    ok(())
}

/// AppModel+RuleExchange.swift › previewRulesTagsFile: the chosen file (never more than
/// `RULES_TAGS_MAX_BYTES` read) and what it holds, `{ json, preview }`; QML hands `json`
/// back to `import_rules_and_tags_selected`.
fn preview_rules_tags_file(v: &Vault, a: &Value) -> R {
    use std::io::Read;
    let path = local_path(arg(a, "path")?);
    let unreadable = || crate::i18n::tr("Die Datei ist zu groß oder nicht lesbar.");
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(RULES_TAGS_MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > RULES_TAGS_MAX_BYTES {
        return Err(unreadable());
    }
    // not UTF-8: refused as it is (a lossy decode would turn a broken byte into U+FFFD, which
    // the core would then import as part of a name)
    let json = String::from_utf8(bytes).map_err(|_| {
        core_error_json(&girocrab_core::CoreError::InvalidInput {
            message: "UTF-8".into(),
        })
    })?;
    let preview = v
        .preview_rules_and_tags(json.clone())
        .map_err(|e| core_error_json(&e))?;
    ok(json!({ "json": json, "preview": preview }))
}

/// AppModel+RuleExchange.swift › importRulesAndTags: the chosen rules (file positions)
/// and tags of a previewed file.
fn import_rules_and_tags_selected(v: &Vault, a: &Value) -> R {
    ok(v.import_rules_and_tags_selected(
        arg(a, "json")?,
        arg(a, "rule_indices")?,
        arg(a, "tag_names")?,
    )
    .map_err(|e| core_error_json(&e))?)
}

macro_rules! vault_methods {
    ($($name:ident ( $($p:ident),* ))*) => {
        fn dispatch_vault_methods(v: &Vault, method: &str, _a: &Value) -> Option<R> {
            match method {
                $( stringify!($name) => Some((|| -> R {
                    ok(v.$name($(arg(_a, stringify!($p))?),*).map_err(|e| e.to_string())?)
                })()), )*
                _ => None,
            }
        }
    };
}

vault_methods! {
    // vault.rs / demo.rs
    is_empty() account_count() has_account_history() checkpoint()
    // Konten › „Mögliche Doppel …“ (#1497): read only, merge/dismiss are pinned below
    possible_duplicates()
    // accounts
    list_bank_connections() list_accounts() list_account_groups()
    connection_key(connection_id) add_bank_connection(connector, display_name, login_name)
    add_fints_connection(blz, url, display_name, login_name, tan_medium)
    add_enable_banking_connection(aspsp, country, display_name, login_name)
    delete_bank_connection(connection_id) delete_account(account_id)
    update_bank_connection(connection_id, display_name, login_name)
    set_connection_pin(connection_id, pin) connection_status(connection_id)
    clear_connection_session(connection_id) set_connection_session(connection_id, cookies)
    switch_comdirect_access(connection_id)
    // full fetch of a login at its next sync (#1043)
    request_full_history(connection_id, range) pending_full_history(connection_id)
    cancel_full_history(connection_id)
    // Enable Banking application per login (#824)
    connection_enable_banking_app(connection_id) connection_enable_banking_key(connection_id)
    list_connection_enable_banking_apps()
    set_connection_enable_banking_app(connection_id, application_id, private_key_pem)
    set_comdirect_postbox(connection_id, enabled) comdirect_postbox_enabled(connection_id)
    // Dokumentenabruf je Bankzugang (ConnectionsUI.swift › „Dokumente abrufen“, #954)
    documents_fetch_supported(connection_id) documents_fetch_enabled(connection_id)
    set_documents_fetch(connection_id, enabled)
    // ConnectionEditSheet › „TAN-Verfahren“ (#2047): the bank's methods from the last sync
    fints_tan_functions(connection_id)
    set_document_account(doc_id, account_id)
    fints_product_id_mode() set_fints_product_id_mode(mode) fints_product_id_source()
    list_holdings(account_id) balance_history(account_ids, days)
    balance_history_aggregate(account_ids, days)
    // ConnectionEditSheet › „Dokumente neu einsortieren …“ (AppModel+Documents.swift)
    resort_portal_documents(connection_id)
    // DepotPositionsTable › „Einstandskurs bearbeiten …“ (#1987)
    set_holding_purchase_price(account_id, isin, wkn, purchase_price_cents)
    rename_account(account_id, name)
    // --- depot / loans / dashboard ---
    set_account_initial_balance(account_id, cents) investment_dashboard(months)
    // --- Vermögen (WealthView) ---
    list_security_transactions(account_id)
    list_tangible_account_ids() list_all_asset_items()
    // --- Sachwerte (TangibleAssetsUI) ---
    create_tangible_account(name) list_asset_items(account_id)
    save_asset_item(account_id, item_id, setup) delete_asset_item(item_id)
    set_asset_quantity(item_id, date, quantity) delete_asset_quantity(item_id, date)
    set_asset_value(item_id, date, value_cents) delete_asset_value(item_id, date)
    sell_asset(item_id, date, count, price_cents) set_asset_price(symbol, date, price_cents)
    asset_price_on(symbol, date) asset_unit_value_on(item_id, date) asset_item_history(item_id)
    // --- loans / opening balance ---
    list_manual_loans() list_loan_links() create_manual_loan(setup)
    update_manual_loan(account_id, setup) preview_manual_loan(account_id, setup, limit)
    set_booking_loan(transaction_id, loan_account_id)
    set_split_part_loan(transaction_id, part_uuid, loan_account_id)
    set_account_opening_balance(account_id, cents, date)
    preview_account_opening_balance(account_id, date)
    // --- documents ---
    list_documents_for_booking(booking_id) list_all_documents(filter)
    // the accounts the list counts to a bank login, imported ones of its bank too (#2714)
    document_connection_account_ids(connection_id) document_account_ids()
    link_document(doc_id, booking_id) delete_document(doc_id)
    export_document(doc_id, dest_path) export_all_documents(dest_dir)
    // read status and export of the filtered list (#934)
    mark_documents_seen(doc_ids, seen) mark_all_documents_seen(account_id) unseen_document_count()
    export_documents(dest_dir, doc_ids, subfolder)
    auto_statements_enabled(account_id) set_auto_statements(account_id, enabled)
    // user groups
    list_user_groups()
    // --- sidebar drag & drop ---
    move_account_to_group(account_id, group_uuid, index) set_user_group_parent(uuid, parent_uuid)
    reorder_user_groups(uuids) reorder_accounts_in_group(group_uuid, account_ids)
    // --- account groups ---
    create_user_group(name, sf_symbol) update_user_group(uuid, name, sf_symbol, include_in_total)
    // a subgroup right in its parent: only its siblings must not use the name (#2627)
    create_user_group_in(name, sf_symbol, parent_uuid)
    delete_user_group(uuid) merge_user_groups(from_uuid, into_uuid) set_user_group_color(uuid, color_hex)
    set_account_archived(account_id, archived) set_account_color(account_id, color_hex)
    set_account_symbol(account_id, sf_symbol) reset_account_symbol(account_id)
    set_account_kind(account_id, kind) set_account_owner(account_id, owner)
    // Kontoeinstellungen › IBAN of an account the bank delivers without one (#2607)
    set_account_iban(account_id, iban)
    set_account_note(account_id, note)
    // Kontoeinstellungen › Bank in der Seitenleiste (#1467)
    set_account_bank_label(account_id, label)
    // categories
    list_categories(date_from, date_to)
    create_category(name, parent_id, sf_symbol, color_hex)
    // bookings
    count_transactions(filter) list_transactions(filter)
    // the bookings the inspector and sheets hold, at the current state (#2710)
    list_bookings_by_ids(ids)
    // what bookings add to the income / expense tiles (ADR 0003): selection and print totals
    booking_kpi_shares(ids)
    set_transaction_category(transaction_id, category_id)
    replace_split_with_category(transaction_id, category_id)
    set_transaction_checked(transaction_id, checked)
    set_checked_for_ids(ids, checked)
    update_transaction_note(transaction_id, note)
    update_transaction_text(transaction_id, counterparty, purpose)
    set_booking_salary_flag(booking_id, flag) salary_cycle(account_ids)
    mark_booking_recurring(booking_id, interval, custom_dates)
    ignore_recurring(series_key) reset_recurring(series_key)
    booking_date(booking_id)
    // insights / planning / recurring
    merchant_stats(merchant_key) merchant_history(merchant_key, account_id)
    selection_flow(account_ids, date_from, date_to)
    list_category_budget_progress(year, month)
    list_recurring(account_ids) recurring_month(account_ids, year, month)
    // settings
    list_settings() get_setting(key) set_setting(key, value)
    // --- categorizer / rules ---
    list_rules() save_rule(rule) delete_rule(rule_id) preview_rule(rule, limit)
    apply_rules(only_uncategorized)
    // „Speichern & anwenden“ with the scope the user chose (RuleEditorView.swift)
    apply_rule(rule_id, only_uncategorized)
    update_category(id, name, parent_id, sf_symbol, color_hex) delete_category(id)
    // sidebar drag & drop of categories, „Nach oben“ / „Nach unten“ (#977)
    reorder_categories(parent_id, ids)
    set_category_budget(category_id, budget_cents) set_category_role(category_id, role)
    list_transaction_splits(transaction_id)
    // --- import / export ---
    export_bookings_csv(filter) count_booking_csv(request) export_booking_csv(request)
    // --- transfer ---
    suggest_recipients(query, limit) list_known_recipients(query) set_recipient_hidden(iban, hidden)
    list_transfer_templates() save_transfer_template(template) delete_transfer_template(id)
    // --- settings / recurring ---
    list_ignored_recurring(account_ids)
    list_sync_log(filter) clear_sync_log()
    // --- Problem melden (#301) ---
    counterparty_names(limit)
    // --- main window / editing ---
    set_checked_for_filter(filter, checked) recurring_snapshot(account_ids, year, month)
    log_sync(connection_id, source, outcome, message, imported)
    // --- account selection per login (AccountSelectionView.swift, #346) ---
    connection_account_choices(connection_id) pending_account_selection_connections()
    seed_demo_account_selection()
    // --- Seitenleiste: Zähler und gefilterte Kategorien (AppModel+Loading/Selection) ---
    count_planned_payments() count_active_mandates()
    list_offline_account_ids()
    list_categories_filtered(date_from, date_to, account_ids, checked, direction)
    link_refund(refund_id, refund_part, original_id, original_part)
    unlink_refund(refund_id, refund_part, original_id, original_part, expected_changed_ms)
    restore_refund(refund_id, refund_part, original_id, original_part, token)
    refund_links(transaction_id) refund_candidates(transaction_id, own_part, query, limit)
    refund_suggestions(transaction_id, own_part)
    net_refunds_in_stats() set_net_refunds_in_stats(on)
    // Buchungsliste: Betragsfilter (#357, ListFilters.qml)
    list_categories_filtered_amount(date_from, date_to, account_ids, checked, direction, amount_min_cents, amount_max_cents, tag_ids, untagged_only)
    category_history_by_unit(category_id, account_ids, date_from, date_to, key_length)
    // --- Offline-Konten und manuelle Buchungen (OfflineAccountsUI.swift, #679, #81) ---
    create_offline_account(name, kind, currency, opening_cents)
    save_manual_booking(account_id, booking_id, setup) delete_manual_booking(booking_id)
    mirror_booking_to_offline_account(booking_id, account_id)
    correct_offline_balance(account_id, target_cents)
    // Offline-Darlehen mit manueller Tilgung (#1981)
    create_offline_loan(name, currency, original_cents, remaining_cents)
    mirror_offline_loan_payment(booking_id, account_id, principal_cents)
    // --- Geplante Zahlungen (AppModel+Planned, PlannedPaymentsView) ---
    list_planned_payments(from, to, account_ids) planned_payment_totals(from, to, account_ids)
    // --- Daueraufträge (AppModel+StandingOrders, StandingOrderSheet) ---
    list_standing_orders(account_ids) standing_order_limits(account_id, action)
    // --- Lastschriften / Mandate (AppModel+Mandates, DirectDebitsView, MandateInspector) ---
    list_mandates(account_id) save_mandate(id, input) delete_mandate(id)
    import_mandate_rows(account_id, rows) import_pain008(account_id, xml)
    export_mandates_csv(account_id)
    creditor_id(account_id) set_creditor_id(account_id, creditor_id) suggested_creditor_id()
    build_collection_files(account_id, items, collection_date)
    mark_collected(mandate_ids, due_date)
    mandate_bookings(mandate_id) open_mandate_returns(account_id)
    acknowledge_mandate_returns(mandate_id)
    // --- Tags (AppModel+Tags, TagsUI) ---
    list_tags() create_tag(name, color_hex)
    add_tag_to_bookings(booking_ids, tag_id) remove_tag_from_bookings(booking_ids, tag_id)
    rename_tag(id, name) set_tag_color(id, color_hex) reorder_tags(ids) delete_tag(id)
    merge_tag_into(source, target) set_booking_tags(booking_id, tag_ids)
    // --- Tag-Filter und Auswertung (AppModel+Tags, TagFilterUI, TagManagerView, #778) ---
    tag_totals(filter) tag_account_counts(tag_id)
    // --- Regeln vergeben Tags (AppModel+Tags, RuleEditorView, #580) ---
    rule_tag_counts()
    // --- Kategorie-Vorschläge (AppModel+Loading, BookingDetailView, BookingListView, #664) ---
    suggest_categories(booking_ids)
    // --- Anlageklassen (AssetClassificationUI, DepotMetrics) ---
    classified_assets(account_id)
    // --- Depot-Wertverlauf (DepotValueHistory.swift, PositionHistorySheet.swift, #578/#761) ---
    depot_value_history(account_ids, days) depot_value_history_aggregate(account_ids, days)
    depot_value_positions(account_id)
    position_value_history(account_id, position)
    wealth_snapshot_on(date, account_ids)
    set_asset_class_override(security_key, value) set_instrument_override(security_key, value)
    // --- Händler-Logos (AppModel+Logos, MerchantLogoSettingsSection); logos: `merchant_logo` ---
    online_logo_provider() clear_logo_cache() set_merchant_domain(merchant_key, domain)
    // --- Händlererkennung (AppModel+Merchants, MerchantRecognitionSettings, #1373) ---
    merchant_recognition() merchant_recognition_enabled()
    set_merchant_recognition_enabled(enabled) set_builtin_merchant_enabled(key, enabled)
    save_custom_merchant(uuid, name, needles, based_on) delete_custom_merchant(uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests share the process-wide vault slots.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn refund_mutation_rejects_replaced_vault_and_superseded_pin() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let old = vault().unwrap();
        let fixture = crate::refunds::seed(&old, &json!({})).unwrap();
        let token = pin_refund_target(&old);
        assert_eq!(pin_refund_target(&old), token);
        let mut args = json!({"action":"link", "vault_identity":token,
            "refund_id":fixture["refund"], "refund_part":fixture["part"],
            "original_id":fixture["original"], "original_part":""});
        call_ok("open_demo", json!({}));
        let new = vault().unwrap();
        assert!(dispatch_vault(&new, "edit_refund", &args).unwrap().is_err());
        assert!(dispatch_vault(&old, "edit_refund", &args).unwrap().is_err());
        args["vault_identity"] = json!(pin_refund_target(&new));
        assert!(dispatch_vault(&old, "edit_refund", &args).unwrap().is_err());
        args.as_object_mut().unwrap().remove("vault_identity");
        assert!(dispatch_vault(&new, "edit_refund", &args).unwrap().is_err());
    }

    /// CodeRabbit (#1854): putting the same vault in front again (demo -> own -> demo with one
    /// `Arc`) starts a new activation; a refund edit of the previous one fails.
    #[test]
    fn refund_pin_ends_when_the_same_vault_is_activated_again() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let v = vault().unwrap();
        let fixture = crate::refunds::seed(&v, &json!({})).unwrap();
        let args = json!({"action":"link", "vault_identity":pin_refund_target(&v),
            "refund_id":fixture["refund"], "refund_part":fixture["part"],
            "original_id":fixture["original"], "original_part":""});
        set_active_vault(Some(v.clone()));
        assert!(dispatch_vault(&v, "edit_refund", &args).unwrap().is_err());
        let mut current = args.clone();
        current["vault_identity"] = json!(pin_refund_target(&v));
        assert!(dispatch_vault(&v, "edit_refund", &current).unwrap().is_ok());
    }

    #[test]
    fn refund_worker_cannot_write_its_captured_vault_after_lock() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let captured = vault().unwrap();
        let args = json!({"vault_identity":pin_refund_target(&captured)});
        assert!(
            dispatch_vault(&captured, "seed_refund_demo", &args)
                .unwrap()
                .is_ok()
        );
        let before = captured.list_accounts().unwrap().len();
        call_ok("lock", json!({}));
        assert!(
            dispatch_vault(&captured, "seed_refund_demo", &args)
                .unwrap()
                .is_err()
        );
        assert_eq!(captured.list_accounts().unwrap().len(), before);
    }

    #[test]
    fn refund_demo_seed_rejects_replaced_vault_before_writing() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let old = vault().unwrap();
        let args = json!({"vault_identity":pin_refund_target(&old)});
        call_ok("open_demo", json!({}));
        let new = vault().unwrap();
        let before = new.list_accounts().unwrap().len();
        for args in [args.clone(), json!({}), json!({"vault_identity":""})] {
            assert!(
                dispatch_vault(&new, "seed_refund_demo", &args)
                    .unwrap()
                    .is_err()
            );
            assert_eq!(new.list_accounts().unwrap().len(), before);
        }
        assert!(
            dispatch_vault(&old, "seed_refund_demo", &args)
                .unwrap()
                .is_err()
        );
        let current = json!({"vault_identity":pin_refund_target(&new)});
        assert!(
            dispatch_vault(&old, "seed_refund_demo", &args)
                .unwrap()
                .is_err()
        );
        assert!(
            dispatch_vault(&new, "seed_refund_demo", &current)
                .unwrap()
                .is_ok()
        );
    }

    /// #2627: `create_user_group_in` puts the group right in its parent, where a name a
    /// top-level group has is free; a sibling's name and `parent_uuid: null` beside a
    /// top-level group of that name are refused.
    #[test]
    fn create_user_group_in_puts_the_group_in_its_parent() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let v = vault().unwrap();
        let top: Vec<_> = v
            .list_user_groups()
            .unwrap()
            .into_iter()
            .filter(|g| !g.is_ungrouped && g.parent_uuid.is_none())
            .collect();
        let (name, parent) = (top[0].name.clone(), top[1].uuid.clone());
        let create = |parent: Value| {
            dispatch_vault(
                &v,
                "create_user_group_in",
                &json!({"name": name, "sf_symbol": "folder", "parent_uuid": parent}),
            )
            .unwrap()
        };
        let made = create(json!(parent)).unwrap();
        let group = v
            .list_user_groups()
            .unwrap()
            .into_iter()
            .find(|g| json!(g.uuid) == made)
            .unwrap();
        assert_eq!(group.parent_uuid, Some(parent.clone()));
        assert!(create(json!(parent)).is_err());
        assert!(create(Value::Null).is_err());
    }

    /// Sets (`Some`) or removes (`None`) an environment variable for a test that holds
    /// `SERIAL`.
    fn set_env(key: &str, value: Option<impl AsRef<std::ffi::OsStr>>) {
        // SAFETY: test-only; every test that changes the environment holds `SERIAL`.
        unsafe {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }

    fn call_ok(method: &str, args: Value) -> Value {
        let r: Value = serde_json::from_str(&call_json(method, &args.to_string())).unwrap();
        assert!(r.get("err").is_none(), "{method}: {r}");
        r["ok"].clone()
    }

    /// Preview copies (`document_temp_file`): a shown document asked for again
    /// counts as newest, so opening two others keeps it (#941 review); a vault
    /// switch removes every copy.
    #[test]
    fn quicklook_copies_keep_the_shown_document() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let run = std::env::temp_dir().join(format!("girocrab-ql-{}", std::process::id()));
        std::fs::create_dir_all(&run).unwrap();
        let saved = std::env::var_os("XDG_RUNTIME_DIR");
        set_env("XDG_RUNTIME_DIR", Some(&run));
        call_ok("open_demo", json!({}));
        let docs = call_ok(
            "list_all_documents",
            json!({ "filter": { "account_id": null,
            "doc_type": null, "search": null, "unlinked_only": false } }),
        );
        let docs = docs.as_array().unwrap();
        assert!(docs.len() >= 4, "demo has documents");
        let temp = |i: usize| {
            let d = &docs[i];
            let p = call_ok(
                "document_temp_file",
                json!({ "doc_id": d["id"], "mime_type": d["mime_type"] }),
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::path::PathBuf::from(p.as_str().unwrap())
        };
        let shown = temp(0);
        let older = temp(1);
        assert_eq!(temp(0), shown, "a shown document reuses its copy");
        let third = temp(2);
        let fourth = temp(3);
        assert!(shown.exists(), "the shown document survives two others");
        assert!(!older.exists(), "the oldest copy goes");
        assert!(third.exists() && fourth.exists());
        call_ok("open_demo", json!({}));
        assert!(
            !shown.exists() && !fourth.exists(),
            "a vault switch removes every copy"
        );
        set_env("XDG_RUNTIME_DIR", saved);
        let _ = std::fs::remove_dir_all(run);
    }

    #[test]
    fn refund_parts_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "girocrab-dispatch-refunds-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let v = Vault::open(path.to_string_lossy().into(), vec![7; 32]).unwrap();
        let call = |method: &str, args: Value| {
            crate::dispatch::dispatch_vault(&v, method, &args)
                .unwrap()
                .unwrap_or_else(|e| panic!("{method}: {e}"))
        };
        let cat = call(
            "create_category",
            json!({"name":"Shopping", "parent_id":null, "sf_symbol":"tag", "color_hex":"#2563EB"}),
        );
        let account = call(
            "create_offline_account",
            json!({"name":"Pie", "kind":"Cash", "currency":"EUR", "opening_cents":0}),
        );
        let booking = |amount, date| {
            call(
                "save_manual_booking",
                json!({"account_id":account, "booking_id":null, "setup":{"booking_date":date, "amount_cents":amount, "counterparty":"Shop", "purpose":"Order", "category_id":cat, "note":""}}),
            )
        };
        let original = booking(-10000, "2026-11-01");
        let refund = booking(6000, "2026-11-02");
        call(
            "set_transaction_splits",
            json!({"transaction_id":refund, "splits":[{"uuid":null, "category_id":cat, "amount_cents":2000, "note":"First"}, {"uuid":null, "category_id":cat, "amount_cents":4000, "note":"Second"}]}),
        );
        let parts = call("list_transaction_splits", json!({"transaction_id":refund}));
        let pair = json!({"refund_id":refund, "refund_part":parts[1]["uuid"], "original_id":original, "original_part":""});
        call("link_refund", pair.clone());
        let card = |id: Value| call("refund_card", json!({"transaction_id":id}));
        let linked = card(refund.clone());
        assert_eq!(linked[0]["booking"]["id"], original);
        assert_eq!(linked[0]["booking"]["account_name"], "Pie");
        assert_eq!(linked[0]["booking"]["currency"], "EUR");
        assert_eq!(linked[0]["link"]["allocated_cents"], 4000);
        assert_eq!(card(original.clone())[0]["booking"]["id"], refund);
        assert!(
            !card(original.clone())[0]["part_label"]
                .as_str()
                .unwrap()
                .is_empty()
        );
        assert!(
            crate::dispatch::dispatch_vault(&v, "refund_card", &json!({}))
                .unwrap()
                .is_err()
        );
        let sheet = |own: Value, query: &str| {
            call(
                "refund_sheet",
                json!({"transaction_id":refund, "own_part":own, "query":query}),
            )
        };
        let first = sheet(json!(""), "");
        assert_eq!(first["own_part"], parts[0]["uuid"]);
        assert_eq!(first["own_open"], 2000);
        let second = sheet(parts[1]["uuid"].clone(), "shop");
        assert_eq!(second["own_open"], 0);
        assert_eq!(second["linked"][0]["allocated_cents"], 4000);
        assert_eq!(second["suggestions"], json!([]));
        assert_eq!(second["candidates"], json!([]));
        assert_eq!(
            sheet(parts[0]["uuid"].clone(), "not present")["candidates"],
            json!([])
        );
        let mut invalid = pair.clone();
        invalid["refund_part"] = json!("missing");
        assert!(
            crate::dispatch::dispatch_vault(&v, "link_refund", &invalid)
                .unwrap()
                .is_err()
        );
        let token = call("unlink_refund", pair.clone());
        assert_eq!(card(refund.clone()), json!([]));
        assert_eq!(sheet(parts[1]["uuid"].clone(), "")["linked"], json!([]));
        let mut restore = pair;
        restore["token"] = token;
        call("restore_refund", restore);
        assert_eq!(card(refund)[0]["booking"]["id"], original);
        drop(v);
        let _ = std::fs::remove_file(path);
    }

    /// TAN-Abgleich (#949): every step of a transfer says whether its challenge is the TAN of
    /// the order itself. The demo bank asks for a push at the login first (`false`), then for
    /// the order's push once it was sent (`true`).
    #[test]
    fn transfer_step_carries_order_approval() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let pushes: Vec<Value> = call_ok("list_bank_connections", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["connector"] == "VolksbankKasselGoettingen")
            .map(|c| c["id"].clone())
            .collect();
        let mut session = None;
        for a in call_ok("list_accounts", json!({})).as_array().unwrap() {
            if !pushes.contains(&a["connection_id"]) {
                continue;
            }
            let r: Value = serde_json::from_str(&call_json(
                "begin_transfer",
                &json!({ "request": { "account_id": a["id"], "recipient_name": "Mia Beispiel",
                    "recipient_iban": "DE89370400440532013000", "recipient_bic": null,
                    "amount_cents": 1250, "purpose": "Test", "instant": false,
                    "execution_date": null }, "secret": "", "demo": true })
                .to_string(),
            ))
            .unwrap();
            if let Some(id) = r["ok"].as_u64() {
                session = Some(id);
                break;
            }
        }
        let id = session.expect("a demo account accepts a transfer");
        let mut step = call_ok("session_start", json!({ "session": id }));
        assert!(step.get("NeedsChallenge").is_some(), "{step}");
        // the login's push: nothing to compare yet
        assert_eq!(step["order_approval"], json!(false), "{step}");
        for _ in 0..5 {
            if step["order_approval"] == json!(true) {
                break;
            }
            assert!(
                step.get("NeedsChallenge").is_some() || step.get("StillWaiting").is_some(),
                "{step}"
            );
            step = call_ok("session_poll", json!({ "session": id }));
        }
        // the order was sent: its own TAN, the one the sheet compares
        assert!(step.get("NeedsChallenge").is_some(), "{step}");
        assert_eq!(step["order_approval"], json!(true), "{step}");
        crate::sessions::remove(id);
    }

    /// Automatischer Abruf (#546, AutoSync.qml): `begin_quiet_sync` registers a SyncSession in
    /// the registry that `session_start` drives like a manual one (demo bank, no network).
    #[test]
    fn quiet_sync_session_round_trip() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let conns = call_ok("list_bank_connections", json!({}));
        let conn = conns
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["connector"] == "FinTsGeneric")
            .or_else(|| conns.as_array().unwrap().first())
            .expect("the demo has bank connections")
            .clone();
        let id = call_ok(
            "begin_quiet_sync",
            json!({ "connection_id": conn["id"], "secret": "", "demo": true }),
        );
        let id = id.as_u64().expect("a session handle");
        assert!(crate::sessions::get(id).is_ok());
        let step = call_ok("session_start", json!({ "session": id }));
        assert!(
            ["NeedsChallenge", "StillWaiting", "Finished"]
                .iter()
                .any(|k| step.get(k).is_some()),
            "{step}"
        );
        if step.get("Finished").is_none() {
            call_ok("session_cancel", json!({ "session": id }));
        }
        assert!(
            crate::sessions::get(id).is_err(),
            "the session left the registry"
        );
        let missing: Value = serde_json::from_str(&call_json(
            "begin_quiet_sync",
            &json!({ "connection_id": -1, "secret": "", "demo": true }).to_string(),
        ))
        .unwrap();
        assert!(
            missing.get("err").is_some(),
            "unknown connection is refused"
        );
    }

    #[test]
    fn unioninvestment_imports_require_current_vault_identity() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let active = vault().unwrap();
        let old_identity = pin_refund_target(&active);
        // Even reactivating the same vault ends the pin from the previous login.
        set_active_vault(Some(active.clone()));
        let current_identity = pin_refund_target(&active);
        for method in [
            "import_unioninvestment_snapshot",
            "import_unioninvestment_document",
        ] {
            let call = |args: Value| crate::web_login::call(method, &args, vault).unwrap_err();
            assert!(call(json!({})).contains("argument `vault_identity`"));
            assert_eq!(
                call(json!({"vault_identity": old_identity})),
                crate::i18n::tr("Tresor ist gesperrt")
            );
            // A current pin lets the request reach normal import argument validation.
            assert!(
                call(json!({"vault_identity": current_identity}))
                    .contains("argument `connection_id`")
            );
        }
    }

    /// A rendered report that is not printed or saved is removed; a removal that fails is an error
    /// (it would stay in the temp folder unnoticed), one that is already gone is not.
    #[test]
    fn discarding_a_rendered_report() {
        let dir = std::env::temp_dir().join(format!("girocrab-discard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("bericht.pdf");
        std::fs::write(&file, "pdf").unwrap();
        let discard = |p: &std::path::Path| {
            save_export_file(&json!({ "from_path": p.display().to_string(), "discard": true }))
        };
        assert!(discard(&file).is_ok());
        assert!(!file.exists(), "removed");
        assert!(discard(&file).is_ok(), "already gone is fine");
        // a directory cannot be removed as a file: the failure is reported
        assert!(discard(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finpension (#975, ConnectionEditSheet.qml › „Finpension-Export importieren …“): the export
    /// file is read here and imported once; an unrecognised file is an `InvalidInput` the sheet
    /// tells apart from other errors (synthetic CSV as in girocrab-core's finpension tests).
    #[test]
    fn finpension_export_file_round_trip() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let id = call_ok(
            "add_bank_connection",
            json!({ "connector": "Finpension", "display_name": "Finpension", "login_name": "3a" }),
        );
        let dir = std::env::temp_dir().join(format!("girocrab-finpension-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("export.csv");
        std::fs::write(
            &file,
            "Datum,Beschreibung,Betrag,Währung,Referenz\n\
             15.03.2026,Einzahlung,100.00,CHF,R-1\n\
             2026-03-31,Verwaltungsgebühr,-12.34,CHF,R-2\n",
        )
        .unwrap();
        let identity = call_ok("refund_vault_identity", json!({}));
        let args = json!({ "connection_id": id, "path": file.display().to_string(),
                           "vault_identity": identity });
        let s = call_ok("import_finpension_file", args.clone());
        assert_eq!(s["transactions_imported"], json!(2));
        let again = call_ok("import_finpension_file", args.clone());
        assert_eq!(again["transactions_imported"], json!(0), "no duplicates");
        let junk = dir.join("junk.txt");
        std::fs::write(&junk, "x").unwrap();
        let r: Value = serde_json::from_str(&call_json(
            "import_finpension_file",
            &json!({ "connection_id": id, "path": junk.display().to_string(),
                     "vault_identity": identity })
            .to_string(),
        ))
        .unwrap();
        let e = r["err"].as_str().expect("refused");
        let e: Value = serde_json::from_str(e.strip_prefix('\u{1}').unwrap()).unwrap();
        assert_eq!(e["kind"], json!("InvalidInput"));
        // started before another vault came to the front: refused, nothing written there
        call_ok("open_demo", json!({}));
        let r: Value =
            serde_json::from_str(&call_json("import_finpension_file", &args.to_string())).unwrap();
        let e = r["err"].as_str().expect("a stale import is refused");
        assert!(!e.starts_with('\u{1}'), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// „TAN-Verfahren“ in ConnectionEditSheet.qml (#2047): a FinTS login without a sync that
    /// brought the bank's methods offers none (the sheet shows only „Automatisch“), an unknown
    /// login is refused, and the choice is the setting `fints.tan_function.<id>`.
    #[test]
    fn fints_tan_functions_of_a_login() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let conns = call_ok("list_bank_connections", json!({}));
        let fints = conns
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["connector"] == "VolksbankKasselGoettingen")
            .expect("a demo FinTS login");
        let id = fints["id"].clone();
        assert_eq!(
            call_ok("fints_tan_functions", json!({ "connection_id": id })),
            json!([])
        );
        let unknown: Value = serde_json::from_str(&call_json(
            "fints_tan_functions",
            &json!({ "connection_id": -1 }).to_string(),
        ))
        .unwrap();
        assert!(unknown.get("err").is_some(), "unknown login is refused");
        let key = format!("fints.tan_function.{id}");
        call_ok("set_setting", json!({ "key": key, "value": "910" }));
        assert_eq!(call_ok("get_setting", json!({ "key": key })), json!("910"));
        call_ok("set_setting", json!({ "key": key, "value": "" }));
    }

    /// Dokumentenabruf je Bankzugang (#954, ConnectionEditSheet.qml): offered only where the bank
    /// delivers documents, on by default, switched off and on again; „Belege & Postbox“ filters by
    /// bank login (#1042, `DocumentFilter.connection_id`).
    #[test]
    fn documents_fetch_per_connection_round_trip() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let conns = call_ok("list_bank_connections", json!({}));
        let conns = conns.as_array().unwrap();
        let supported: Vec<&Value> = conns
            .iter()
            .filter(|c| {
                call_ok(
                    "documents_fetch_supported",
                    json!({ "connection_id": c["id"] }),
                ) == json!(true)
            })
            .collect();
        let conn = supported
            .first()
            .expect("a demo bank that delivers documents");
        let id = conn["id"].clone();
        let enabled = || call_ok("documents_fetch_enabled", json!({ "connection_id": id }));
        assert_eq!(enabled(), json!(true), "on by default");
        call_ok(
            "set_documents_fetch",
            json!({ "connection_id": id, "enabled": false }),
        );
        assert_eq!(enabled(), json!(false));
        call_ok(
            "set_documents_fetch",
            json!({ "connection_id": id, "enabled": true }),
        );
        assert_eq!(enabled(), json!(true));
        let unknown: Value = serde_json::from_str(&call_json(
            "documents_fetch_supported",
            &json!({ "connection_id": -1 }).to_string(),
        ))
        .unwrap();
        assert!(
            unknown.get("err").is_some(),
            "unknown connection is refused"
        );
        // #1042: only documents of accounts of that login; the field may be left out
        let accounts = call_ok("list_accounts", json!({}));
        let of_conn: Vec<Value> = accounts
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["connection_id"] == id)
            .map(|a| a["id"].clone())
            .collect();
        let docs = call_ok(
            "list_all_documents",
            json!({ "filter": { "account_id": null, "doc_type": null, "search": null,
                    "unlinked_only": false, "connection_id": id } }),
        );
        assert!(
            docs.as_array()
                .unwrap()
                .iter()
                .all(|d| of_conn.contains(&d["account_id"]))
        );
        // the account menu of that filter offers at least the login's own accounts (#2816)
        let counted = call_ok(
            "document_connection_account_ids",
            json!({ "connection_id": id }),
        );
        assert!(
            of_conn
                .iter()
                .all(|a| counted.as_array().unwrap().contains(a))
        );
        // and keeps an archived account when it holds documents (#2015)
        assert!(call_ok("document_account_ids", json!({})).is_array());
    }

    /// „TAN auslassen“ (#1827): a sync step says whether the fetch runs; a login question
    /// cannot be skipped (`InvalidInput`, the dialog ends like a failed step) and a skip
    /// without a session is refused.
    #[test]
    fn session_skip_refuses_a_login_question() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let err = |method: &str, args: Value| -> String {
            let r: Value = serde_json::from_str(&call_json(method, &args.to_string())).unwrap();
            r.get("err").expect("an error").to_string()
        };
        assert!(!err("session_skip", json!({ "session": u64::MAX })).is_empty());
        call_ok("open_demo", json!({}));
        let conns = call_ok("list_bank_connections", json!({}));
        let conn = conns
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["connector"] == "FinTsGeneric")
            .or_else(|| conns.as_array().unwrap().first())
            .expect("the demo has bank connections")
            .clone();
        let id = call_ok(
            "begin_sync",
            json!({ "connection_id": conn["id"], "secret": "", "demo": true }),
        );
        let id = id.as_u64().expect("a session handle");
        let step = call_ok("session_start", json!({ "session": id }));
        if step.get("Finished").is_some() {
            assert_eq!(step["fetching"], json!(true), "{step}");
            return;
        }
        // the demo bank asks at the login: no order to leave out yet
        assert_eq!(step["fetching"], json!(false), "{step}");
        let e = err("session_skip", json!({ "session": id }));
        assert!(e.contains("InvalidInput"), "{e}");
        assert!(
            crate::sessions::get(id).is_err(),
            "the session left the registry"
        );
    }

    /// Belege & Postbox (#934): read status, the sidebar's unread count and the export of
    /// the filtered list into a subfolder, as DocumentsView.qml / AppModel.qml call them.
    #[test]
    fn documents_read_status_and_filtered_export() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let list = || {
            call_ok(
                "list_all_documents",
                json!({ "filter": { "account_id": null, "doc_type": null, "search": null,
                        "unlinked_only": false } }),
            )
            .as_array()
            .unwrap()
            .clone()
        };
        let docs = list();
        assert!(docs.len() >= 2 && docs.iter().all(|d| d["seen"].is_boolean()));
        let ids: Vec<i64> = docs.iter().map(|d| d["id"].as_i64().unwrap()).collect();
        call_ok(
            "mark_documents_seen",
            json!({ "doc_ids": ids, "seen": true }),
        );
        assert_eq!(call_ok("unseen_document_count", json!({})), json!(0));
        call_ok(
            "mark_documents_seen",
            json!({ "doc_ids": [ids[0], ids[1]], "seen": false }),
        );
        assert_eq!(call_ok("unseen_document_count", json!({})), json!(2));
        assert!(
            list()
                .iter()
                .any(|d| d["id"] == ids[0] && d["seen"] == false)
        );
        call_ok("mark_all_documents_seen", json!({ "account_id": null }));
        assert_eq!(call_ok("unseen_document_count", json!({})), json!(0));
        let dir = std::env::temp_dir().join(format!("girocrab-docexp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let n = call_ok(
            "export_documents",
            json!({ "dest_dir": dir, "doc_ids": [ids[0]], "subfolder": "Girokonto" }),
        );
        assert_eq!(n, json!(1));
        assert!(dir.join("Girokonto").is_dir(), "the account's subfolder");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Own vault lifecycle with the keychain bypass: create, use, lock, reopen,
    /// demo in front of the unlocked own vault.
    #[test]
    fn own_vault_lifecycle() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("girocrab-test-{}", std::process::id()));
        set_env("XDG_DATA_HOME", Some(&dir));
        set_env("GIROCRAB_NO_KEYCHAIN", Some("1"));
        assert_eq!(call_ok("vault_info", json!({}))["size"], json!(-1));
        let r = call_ok("unlock_own", json!({ "allow_create": true }));
        assert_eq!(r["account_count"], json!(0));
        call_ok("use_own", json!({}));
        let cats = call_ok("list_categories", json!({}));
        assert!(cats.as_array().unwrap().len() > 3, "starter categories");
        call_ok("open_demo", json!({}));
        assert!(
            call_ok("account_count", json!({})).as_u64().unwrap() > 0,
            "demo in front"
        );
        assert_eq!(call_ok("has_own_vault", json!({})), json!(true));
        call_ok("lock", json!({}));
        assert_eq!(call_ok("is_unlocked", json!({})), json!(false));
        assert!(call_ok("vault_info", json!({}))["size"].as_i64().unwrap() > 0);
        // reopening an existing file never creates a key
        call_ok("unlock_own", json!({ "allow_create": true }));
        call_ok("use_own", json!({}));
        call_ok("lock", json!({}));
        // Settings › Sicherheit: restoring a key while locked checks it against the file.
        let wrong: Value = serde_json::from_str(&call_json(
            "import_key",
            &json!({ "text": "11".repeat(32) }).to_string(),
        ))
        .unwrap();
        assert!(wrong.get("err").is_some(), "wrong key must be refused");
        call_ok("import_key", json!({ "text": "42".repeat(32) }));
        // settings / recurring calls on the demo vault
        call_ok("open_demo", json!({}));
        assert!(call_ok("fints_product_id_mode", json!({})).is_string());
        assert!(call_ok("list_ignored_recurring", json!({ "account_ids": [] })).is_array());
        assert!(call_ok("list_known_recipients", json!({ "query": "" })).is_array());
        let filter =
            json!({ "connection_id": null, "only_errors": false, "search": null, "limit": 0 });
        let before = call_ok("list_sync_log", json!({ "filter": filter }))
            .as_array()
            .unwrap()
            .len();
        call_ok(
            "log_sync",
            json!({ "connection_id": null, "source": "Manual", "outcome": "Error", "message": "Test", "imported": 0 }),
        );
        let after = call_ok("list_sync_log", json!({ "filter": filter }));
        assert_eq!(after.as_array().unwrap().len(), before + 1);
        call_ok("clear_sync_log", json!({}));
        let pem = dir.join("key.pem");
        call_ok(
            "write_text_file",
            json!({ "path": pem.display().to_string(), "text": "-----BEGIN PRIVATE KEY-----" }),
        );
        assert_eq!(
            call_ok(
                "read_text_file",
                json!({ "path": format!("file://{}", pem.display()) })
            ),
            json!("-----BEGIN PRIVATE KEY-----")
        );
        call_ok("lock", json!({}));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Händler-Logos (#33): while the provider is "off" (the default) `merchant_logo` answers
    /// null without any network request; the domain override and the cache calls round-trip.
    #[test]
    fn merchant_logos_stay_offline_while_off() {
        use std::sync::atomic::Ordering;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        call_ok(
            "set_setting",
            json!({ "key": "merchants.online_logos", "value": "off" }),
        );
        assert_eq!(call_ok("online_logo_provider", json!({})), json!("off"));
        let before = LOGO_FETCHES.load(Ordering::SeqCst);
        let logo = call_ok(
            "merchant_logo",
            json!({ "candidates": ["lidl.de", "lidl.com"] }),
        );
        assert_eq!(logo, Value::Null);
        assert_eq!(
            LOGO_FETCHES.load(Ordering::SeqCst),
            before,
            "no fetch while off"
        );
        assert!(call_ok("clear_logo_cache", json!({})).is_u64());
        let key = "test-merchant-logo";
        assert_eq!(
            call_ok(
                "set_merchant_domain",
                json!({ "merchant_key": key, "domain": "https://www.EnBW.com/privat" })
            ),
            json!("enbw.com")
        );
        assert_eq!(
            call_ok(
                "set_merchant_domain",
                json!({ "merchant_key": key, "domain": null })
            ),
            Value::Null
        );
        // switched on: a fetch starts (an invalid domain is refused before the network)
        call_ok(
            "set_setting",
            json!({ "key": "merchants.online_logos", "value": "duckduckgo" }),
        );
        let logo = call_ok("merchant_logo", json!({ "candidates": ["not a domain!"] }));
        assert_eq!(logo, Value::Null);
        assert_eq!(LOGO_FETCHES.load(Ordering::SeqCst), before + 1);
        assert_eq!(
            call_ok("merchant_logo", json!({ "candidates": [] })),
            Value::Null
        );
        call_ok(
            "set_setting",
            json!({ "key": "merchants.online_logos", "value": "off" }),
        );
    }

    /// Erstattungen mit der Ursprungsbuchung verrechnen (#714, GeneralSettings.qml): off by default,
    /// the switch round-trips.
    #[test]
    fn net_refunds_in_stats_round_trips() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        assert_eq!(call_ok("net_refunds_in_stats", json!({})), json!(false));
        call_ok("set_net_refunds_in_stats", json!({ "on": true }));
        assert_eq!(call_ok("net_refunds_in_stats", json!({})), json!(true));
        call_ok("set_net_refunds_in_stats", json!({ "on": false }));
        assert_eq!(call_ok("net_refunds_in_stats", json!({})), json!(false));
    }

    /// Einstellungen › Händler (#1373): master switch and a bundled merchant off and on, an
    /// own merchant created, changed and deleted; a copy replaces its original while it lives.
    #[test]
    fn merchant_recognition_round_trips() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let r = call_ok("merchant_recognition", json!({}));
        assert_eq!(r["enabled"], json!(true));
        assert_eq!(r["custom"], json!([]));
        let rewe = r["builtin"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["key"] == json!("rewe"))
            .expect("REWE is bundled")
            .clone();
        assert_eq!(rewe["enabled"], json!(true));
        assert_eq!(rewe["replaced"], json!(false));
        assert!(rewe["kind"].is_string());

        // master switch off and on
        call_ok(
            "set_merchant_recognition_enabled",
            json!({ "enabled": false }),
        );
        assert_eq!(
            call_ok("merchant_recognition_enabled", json!({})),
            json!(false)
        );
        call_ok(
            "set_merchant_recognition_enabled",
            json!({ "enabled": true }),
        );
        assert_eq!(
            call_ok("merchant_recognition_enabled", json!({})),
            json!(true)
        );

        // a bundled merchant off and on; an unknown key is refused
        let builtin = |key: &str| {
            call_ok("merchant_recognition", json!({}))["builtin"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["key"] == json!(key))
                .unwrap()
                .clone()
        };
        call_ok(
            "set_builtin_merchant_enabled",
            json!({ "key": "rewe", "enabled": false }),
        );
        assert_eq!(builtin("rewe")["enabled"], json!(false));
        call_ok(
            "set_builtin_merchant_enabled",
            json!({ "key": "rewe", "enabled": true }),
        );
        assert_eq!(builtin("rewe")["enabled"], json!(true));
        let unknown: Value = serde_json::from_str(&call_json(
            "set_builtin_merchant_enabled",
            &json!({ "key": "no-such-merchant", "enabled": false }).to_string(),
        ))
        .unwrap();
        assert!(unknown.get("err").is_some());

        // own merchant: created (missing uuid / based_on = None), changed, deleted
        let own = call_ok(
            "save_custom_merchant",
            json!({ "name": "Supermarkt Ecke", "needles": ["muster markt", "ecke"] }),
        );
        let uuid = own["uuid"].as_str().unwrap().to_string();
        assert_eq!(own["name"], json!("Supermarkt Ecke"));
        assert_eq!(own["based_on"], json!(""));
        let changed = call_ok(
            "save_custom_merchant",
            json!({ "uuid": uuid, "name": "Laden Ecke", "needles": ["ecke"], "based_on": null }),
        );
        assert_eq!(changed["uuid"], json!(uuid));
        assert_eq!(changed["needles"], json!(["ecke"]));
        let custom = call_ok("merchant_recognition", json!({}))["custom"].clone();
        assert_eq!(custom.as_array().unwrap().len(), 1);
        assert_eq!(custom[0]["name"], json!("Laden Ecke"));
        // no search word: the core's message, nothing stored
        let empty: Value = serde_json::from_str(&call_json(
            "save_custom_merchant",
            &json!({ "uuid": null, "name": "Leer", "needles": [], "based_on": null }).to_string(),
        ))
        .unwrap();
        assert!(empty.get("err").is_some());
        call_ok("delete_custom_merchant", json!({ "uuid": uuid }));
        assert_eq!(
            call_ok("merchant_recognition", json!({}))["custom"],
            json!([])
        );

        // a copy of a bundled merchant replaces it until it is deleted
        let copy = call_ok(
            "save_custom_merchant",
            json!({ "name": "Mein REWE", "needles": rewe["needles"], "based_on": "rewe" }),
        );
        assert_eq!(copy["based_on"], json!("rewe"));
        assert_eq!(builtin("rewe")["replaced"], json!(true));
        call_ok("delete_custom_merchant", json!({ "uuid": copy["uuid"] }));
        assert_eq!(builtin("rewe")["replaced"], json!(false));
    }

    /// AppModel.decodeLogo: PNG width, the largest image of an ICO, unknown formats.
    #[test]
    fn logo_payload_picks_largest_image() {
        let png = |w: u32| {
            let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            b.extend_from_slice(&w.to_be_bytes());
            b.extend_from_slice(&w.to_be_bytes());
            b.extend_from_slice(&[8, 6, 0, 0, 0]);
            b
        };
        let p = logo_payload(&png(64));
        assert_eq!(p["pixels"], json!(64));
        assert!(
            p["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        // ICO: a 16 px bitmap and an embedded 48 px PNG → the PNG alone
        let bmp = vec![0u8; 40];
        let big = png(48);
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        let entry = |w: u8, len: usize, off: usize| {
            let mut e = vec![w, w, 0, 0, 1, 0, 32, 0];
            e.extend_from_slice(&(len as u32).to_le_bytes());
            e.extend_from_slice(&(off as u32).to_le_bytes());
            e
        };
        ico.extend(entry(16, bmp.len(), 38));
        ico.extend(entry(48, big.len(), 38 + bmp.len()));
        ico.extend(&bmp);
        ico.extend(&big);
        let p = logo_payload(&ico);
        assert_eq!(p["pixels"], json!(48));
        assert!(p["url"].as_str().unwrap().starts_with("data:image/png;"));
        // bitmaps only: a one-image ICO of the largest
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        ico.extend(entry(16, 40, 38));
        ico.extend(entry(32, 40, 78));
        ico.extend(vec![0u8; 80]);
        let p = logo_payload(&ico);
        assert_eq!(p["pixels"], json!(32));
        assert!(p["url"].as_str().unwrap().starts_with("data:image/x-icon;"));
        assert_eq!(logo_payload(b"\xff\xd8\xff")["pixels"], json!(0));
    }

    /// AppModel.loadOffMain: a batch answers in call order, stops at the first error and
    /// does nothing more once a newer request of its channel superseded it.
    #[test]
    fn batch_in_order_until_superseded() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let calls =
            json!([{ "method": "account_count" }, { "method": "core_version", "args": {} }]);
        let r = call_ok(
            "batch",
            json!({ "channel": "test", "token": 1, "calls": calls }),
        );
        assert!(r["results"][0].as_u64().unwrap() > 0);
        assert_eq!(r["results"][1], json!(girocrab_core::core_version()));
        call_ok("supersede", json!({ "channel": "test", "token": 2 }));
        let stale = call_ok(
            "batch",
            json!({ "channel": "test", "token": 1, "calls": calls }),
        );
        assert_eq!(stale, json!({ "cancelled": true }));
        let fresh = call_ok(
            "batch",
            json!({ "channel": "test", "token": 2, "calls": calls }),
        );
        assert_eq!(fresh["results"].as_array().unwrap().len(), 2);
        // without a channel nothing can supersede it
        let plain = call_ok("batch", json!({ "calls": calls }));
        assert_eq!(plain["results"].as_array().unwrap().len(), 2);
        let bad: Value = serde_json::from_str(&call_json(
            "batch",
            &json!({ "calls": [{ "method": "no_such_method" }, { "method": "account_count" }] })
                .to_string(),
        ))
        .unwrap();
        assert!(
            bad.get("err").is_some(),
            "the first error ends the batch: {bad}"
        );
        call_ok("lock", json!({}));
    }

    /// „App zurücksetzen“ (#241) with the keychain bypass and temporary XDG dirs only:
    /// vault, side files and settings go, the banking policy stays, the next start is a
    /// first start (no vault file, a new one can be created).
    #[test]
    fn app_reset_deletes_vault_and_settings() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("girocrab-reset-{}", std::process::id()));
        let (data, config) = (dir.join("data"), dir.join("config"));
        std::fs::create_dir_all(config.join("GiroCrab")).unwrap();
        set_env("XDG_DATA_HOME", Some(&data));
        set_env("XDG_CONFIG_HOME", Some(&config));
        set_env("GIROCRAB_NO_KEYCHAIN", Some("1"));
        assert!(vault_path().starts_with(&data) && settings_file().starts_with(&config));
        call_ok("unlock_own", json!({ "allow_create": true }));
        call_ok("use_own", json!({}));
        call_ok("checkpoint", json!({}));
        let conf = settings_file();
        std::fs::write(&conf, "[General]\nhasRealData=true\n").unwrap();
        let policy = config.join("GiroCrab/banking-policy.json");
        std::fs::write(&policy, "{}").unwrap();
        let side = std::path::PathBuf::from(format!("{}-journal", vault_path().display()));
        std::fs::write(&side, "x").unwrap();
        assert!(call_ok("vault_info", json!({}))["size"].as_i64().unwrap() > 0);

        call_ok("reset_app", json!({}));
        assert!(app_was_reset());
        assert_eq!(call_ok("vault_info", json!({}))["size"], json!(-1));
        assert!(
            !side.exists() && !conf.exists(),
            "side files and settings deleted"
        );
        assert!(policy.exists(), "banking policy anchor survives");
        assert_eq!(call_ok("has_own_vault", json!({})), json!(false));
        assert_eq!(call_ok("is_unlocked", json!({})), json!(false));
        // a second reset (nothing left) is no error
        call_ok("reset_app", json!({}));
        // first start again: a new, empty vault
        let r = call_ok("unlock_own", json!({ "allow_create": true }));
        assert_eq!(r["account_count"], json!(0));
        call_ok("lock", json!({}));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Einstellungen › Sicherheit › „Tresor sichern …“ / „Tresor wiederherstellen …“ on the
    /// own vault (keychain bypass, temporary XDG dir), plus the suggested password.
    #[test]
    fn backup_roundtrip_and_suggested_password() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("girocrab-backup-pw-{}", std::process::id()));
        let saved: Vec<_> = ["XDG_DATA_HOME", "GIROCRAB_NO_KEYCHAIN"]
            .iter()
            .map(|k| (*k, std::env::var_os(k)))
            .collect();
        set_env("XDG_DATA_HOME", Some(dir.join("data")));
        set_env("GIROCRAB_NO_KEYCHAIN", Some("1"));
        let p = call_ok("suggested_backup_password", json!({}));
        let p = p.as_str().unwrap();
        assert_eq!(p.len(), 20);
        assert!(p.split('-').all(|g| {
            g.len() == 6
                && g.bytes()
                    .all(|b| b"abcdefghijkmnpqrstuvwxyz23456789".contains(&b))
        }));
        assert_ne!(
            p,
            call_ok("suggested_backup_password", json!({}))
                .as_str()
                .unwrap()
        );

        call_ok("unlock_own", json!({ "allow_create": true }));
        call_ok("use_own", json!({}));
        let rules = call_ok("list_rules", json!({})).as_array().unwrap().len();
        let file = dir.join("GiroCrab-Sicherung 2026-11-16.girocrab-backup");
        call_ok(
            "write_backup",
            json!({ "dest_path": file.display().to_string(), "password": "geheim123" }),
        );
        assert!(file.exists());
        let wrong: Value = serde_json::from_str(&call_json(
            "restore_backup",
            &json!({ "backup_path": file.display().to_string(), "password": "falsch123" })
                .to_string(),
        ))
        .unwrap();
        assert!(wrong.get("err").is_some(), "wrong password must be refused");
        call_ok(
            "restore_backup",
            json!({ "backup_path": file.display().to_string(), "password": "geheim123" }),
        );
        call_ok("use_own", json!({}));
        assert_eq!(
            call_ok("list_rules", json!({})).as_array().unwrap().len(),
            rules
        );
        call_ok("lock", json!({}));
        let _ = std::fs::remove_dir_all(dir);
        for (k, v) in saved {
            set_env(k, v);
        }
    }

    /// The categorizer / rules / split arms with the JSON the QML sends.
    #[test]
    fn rules_categories_splits_roundtrip() {
        let path =
            std::env::temp_dir().join(format!("girocrab-rules-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let cats = call("list_categories", json!({}));
        let cat = cats
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["depth"] == json!(1))
            .unwrap()
            .clone();
        let rule = json!({ "id": 0, "name": "Test", "category_id": cat["id"], "field": "Any",
            "match_kind": "Keyword", "pattern": "REWE", "case_sensitive": false, "min_amount_cents": null,
            "max_amount_cents": 0, "account_ids": [], "priority": 999, "enabled": true, "match_count": 0 });
        let b = call("preview_rule", json!({ "rule": rule, "limit": 200 }))[0].clone();
        let id = call("save_rule", json!({ "rule": rule }));
        call("apply_rules", json!({ "only_uncategorized": false }));
        call("delete_rule", json!({ "rule_id": id }));
        call(
            "set_category_budget",
            json!({ "category_id": cat["id"], "budget_cents": 12000 }),
        );
        // Category role (#931): the JSON argument names and the enum spelling at the bridge.
        let role_of = |field: &str| {
            call("list_categories", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == cat["id"])
                .unwrap()[field]
                .clone()
        };
        call(
            "set_category_role",
            json!({ "category_id": cat["id"], "role": "Neutral" }),
        );
        assert_eq!(role_of("role"), json!("Neutral"));
        assert_eq!(role_of("effective_role"), json!("Neutral"));
        call(
            "set_category_role",
            json!({ "category_id": cat["id"], "role": null }),
        );
        assert_eq!(role_of("role"), Value::Null);
        // „Rolle in Auswertungen“: "inherit" first, then every role; the current setting is selected.
        let choices = |a: Value| super::call("category_role_choices", &a).unwrap();
        let inherit = |has_parent| {
            choices(
                json!({ "role": null, "inherited_role": "Consumption", "has_parent": has_parent }),
            )
        };
        assert_eq!(inherit(true)[0]["selected"], json!(true));
        // a sub-category takes its parent's role, a main category the default: two different labels
        assert_ne!(inherit(true)[0]["label"], inherit(false)[0]["label"]);
        let choices = choices(
            json!({ "role": "Neutral", "inherited_role": role_of("inherited_role"),
            "has_parent": false }),
        );
        let choices = choices.as_array().unwrap();
        assert_eq!(choices.len(), 7);
        assert_eq!(choices[0]["role"], Value::Null);
        let selected: Vec<_> = choices.iter().filter(|c| c["selected"] == true).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0]["role"], json!("Neutral"));
        call(
            "update_category",
            json!({ "id": cat["id"], "name": "Umbenannt", "parent_id": null,
            "sf_symbol": "tag", "color_hex": "#2563EB" }),
        );
        let editor = call("split_editor_data", json!({ "transaction_id": b["id"] }));
        assert_eq!(editor["booking_cents"], b["amount_cents"].to_string());
        assert_eq!(editor["parts"], json!([]));
        let draft: Value = serde_json::from_str(&call_json(
            "calculate_split_draft",
            &json!({ "booking_cents": editor["booking_cents"], "split_off_texts": ["50 %"] })
                .to_string(),
        ))
        .unwrap();
        let amounts = &draft["ok"]["amounts_to_save"];
        assert!(amounts[0].is_string());
        call(
            "set_transaction_splits",
            json!({ "transaction_id": b["id"], "splits": [
            { "category_id": cat["id"], "amount_cents": amounts[0], "note": "" },
            { "category_id": null, "amount_cents": amounts[1], "note": "x" }] }),
        );
        assert_eq!(
            call(
                "list_transaction_splits",
                json!({ "transaction_id": b["id"] })
            )
            .as_array()
            .unwrap()
            .len(),
            2
        );
        let saved = call("split_editor_data", json!({ "transaction_id": b["id"] }));
        assert_eq!(saved["parts"][0]["amount_cents"], amounts[0]);
        assert_eq!(saved["parts"][1]["amount_cents"], amounts[1]);
        assert_eq!(saved["stored_parts_differ"], false);
        // a split booking gets a category only by giving up its split (#1662)
        assert!(
            dispatch_vault(
                &v,
                "set_transaction_category",
                &json!({ "transaction_id": b["id"], "category_id": cat["id"] })
            )
            .unwrap()
            .is_err()
        );
        call(
            "replace_split_with_category",
            json!({ "transaction_id": b["id"], "category_id": cat["id"] }),
        );
        assert_eq!(
            call(
                "list_transaction_splits",
                json!({ "transaction_id": b["id"] })
            ),
            json!([])
        );
        call("delete_category", json!({ "id": cat["id"] }));
        assert_eq!(
            call_json("parse_amount_to_cents", r#"{"text":"1.234,56"}"#),
            r#"{"ok":123456}"#
        );
        assert_eq!(
            call_json(
                "parse_split_part_to_cents",
                r#"{"text":"50 %","total_cents":8743}"#
            ),
            r#"{"ok":4371}"#
        );
        assert_eq!(
            call_json(
                "split_share_cents",
                r#"{"total_cents":10000,"numerator":1,"denominator":3}"#
            ),
            r#"{"ok":3333}"#
        );
        // #1663: SplitSheet.qml reads an error as null (unreadable part) and relies on `None` → null
        let unreadable: Value = serde_json::from_str(&call_json(
            "parse_split_part_to_cents",
            r#"{"text":"halb","total_cents":8743}"#,
        ))
        .unwrap();
        assert!(unreadable.get("err").is_some(), "{unreadable}");
        assert_eq!(
            call_json(
                "split_share_cents",
                r#"{"total_cents":100,"numerator":1,"denominator":0}"#
            ),
            r#"{"ok":null}"#
        );
        drop(v);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[test]
    fn split_editor_bridge_preserves_i64_precision_and_reports_overflow() {
        let evaluate = |texts: [&str; 2]| {
            let result: Value = serde_json::from_str(&call_json(
                "calculate_split_draft",
                &json!({ "booking_cents": "1", "split_off_texts": texts }).to_string(),
            ))
            .unwrap();
            result["ok"].clone()
        };
        let valid = evaluate(["90071992547409,93", "-90071992547409,93"]);
        assert_eq!(valid["rest_cents"], "1");
        assert_eq!(
            valid["amounts_to_save"],
            json!(["1", "9007199254740993", "-9007199254740993"])
        );
        let overflowing = evaluate(["92233720368547758,07", "-92233720368547758,08"]);
        assert_eq!(overflowing["rest_cents"], "2");
        assert_eq!(overflowing["problem"], "OutOfRange");
        assert!(overflowing["amounts_to_save"].is_null());
        assert_eq!(
            call_json(
                "split_share_cents",
                r#"{"total_cents":"-9223372036854775808","numerator":1,"denominator":2}"#
            ),
            r#"{"ok":"-4611686018427387904"}"#
        );
    }

    /// #2710: the inspector and sheets read the bookings they hold by id, as list rows;
    /// an unknown id is left out.
    #[test]
    fn list_bookings_by_ids_call() {
        let path =
            std::env::temp_dir().join(format!("girocrab-by-ids-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![8; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let row = v
            .list_transactions(Default::default())
            .unwrap()
            .transactions[2]
            .clone();
        let held = dispatch_vault(&v, "list_bookings_by_ids", &json!({ "ids": [row.id, -1] }))
            .unwrap()
            .unwrap();
        assert_eq!(held, json!([row]));
        // `run()` (AppModel.qml) reads the inspector's booking again only when this moved
        let count = || call("thread_write_count", &json!({})).unwrap()["count"].clone();
        let before = count();
        let read = json!({ "date_from": null, "date_to": null });
        dispatch_vault(&v, "list_categories", &read)
            .unwrap()
            .unwrap();
        assert_eq!(count(), before, "a read is no write");
        let note = json!({ "transaction_id": row.id, "note": "neu" });
        dispatch_vault(&v, "update_transaction_note", &note)
            .unwrap()
            .unwrap();
        assert_ne!(count(), before);
        let _ = std::fs::remove_file(path);
    }

    /// Kategorie-Vorschläge (#664, CategorySuggestions.qml) and Regeln vergeben Tags (#580,
    /// RuleEditorView.qml / RuleForm.qml / TagManagerSheet.qml): suggestions only for
    /// uncategorised bookings, with the basis as its enum name; a tag-only rule (category 0)
    /// keeps its `tag_ids` through `save_rule` / `list_rules` and gets a `rule_tag_counts` row.
    #[test]
    fn suggestion_and_rule_tag_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-suggest-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![8; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        assert_eq!(
            call("suggest_categories", json!({ "booking_ids": [] })),
            json!([])
        );
        let filter = json!({
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 0, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": false, "tag_ids": [], "untagged_only": false });
        let list =
            |f: &Value| call("list_transactions", json!({ "filter": f }))["transactions"].clone();
        // nothing decides yet: no booking of the demo has a clear history of its own
        let page = list(&filter);
        let all = page.as_array().unwrap();
        // three bookings at one merchant: two chosen by hand, the third without a category
        let key = all
            .iter()
            .find(|b| b["merchant"]["name"] == json!("REWE"))
            .expect("demo has REWE bookings")["merchant"]["key"]
            .clone();
        let rewe: Vec<&Value> = all
            .iter()
            .filter(|b| b["merchant"]["key"] == key)
            .take(3)
            .collect();
        assert_eq!(rewe.len(), 3, "demo has REWE bookings");
        let category = rewe[0]["category_id"].clone();
        for b in &rewe[..2] {
            call(
                "set_transaction_category",
                json!({ "transaction_id": b["id"], "category_id": category }),
            );
        }
        call(
            "set_transaction_category",
            json!({ "transaction_id": rewe[2]["id"], "category_id": null }),
        );
        let page = list(&filter);
        let all = page.as_array().unwrap();
        let ids: Vec<i64> = all.iter().map(|b| b["id"].as_i64().unwrap()).collect();
        let found = call("suggest_categories", json!({ "booking_ids": ids }));
        let found = found.as_array().unwrap();
        for s in found {
            let b = all.iter().find(|b| b["id"] == s["booking_id"]).unwrap();
            assert!(
                b["category_id"].is_null(),
                "only uncategorised bookings: {s}"
            );
            assert!(s["category_id"].is_i64());
            assert!(["Iban", "Merchant", "Similar"].contains(&s["basis"].as_str().unwrap()));
            assert!(s["support"].as_u64().unwrap() >= 2);
            assert!(s["considered"].as_u64() >= s["support"].as_u64());
        }
        let s = found
            .iter()
            .find(|s| s["booking_id"] == rewe[2]["id"])
            .expect("a suggestion for the uncategorised REWE booking");
        assert_eq!(s["category_id"], category);
        // a rule that only adds a tag
        let tag = call("list_tags", json!({}))[0]["id"].clone();
        let id = call(
            "save_rule",
            json!({ "rule": {
                "id": 0, "name": "Nur Tag", "category_id": 0, "field": "Any", "match_kind": "Keyword",
                "pattern": "a", "case_sensitive": false, "min_amount_cents": null, "max_amount_cents": null,
                "account_ids": [], "priority": 999, "enabled": true, "match_count": 0, "tag_ids": [tag] } }),
        );
        call("apply_rules", json!({ "only_uncategorized": false }));
        let rules = call("list_rules", json!({}));
        let saved = rules
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone();
        assert_eq!(saved["category_id"], json!(0));
        assert_eq!(saved["tag_ids"], json!([tag]));
        let counts = call("rule_tag_counts", json!({}));
        let row = counts
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["rule_id"] == id)
            .unwrap()
            .clone();
        assert!(row["booking_count"].as_u64().unwrap() > 0);
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// Regeln und Tags als Datei (#1057, RuleTagExchange.qml): a rule with its tag and a
    /// tag alone go to a file, are deleted and come back through preview and import; a
    /// file that is no GiroCrab rules/tags file is refused as `InvalidInput`.
    #[test]
    fn rules_and_tags_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("girocrab-exchange-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = Vault::open(dir.join("v.girocrab").display().to_string(), vec![10; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let tag_named = |name: &str| {
            call("list_tags", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == json!(name))
                .cloned()
        };
        let cat = call("list_categories", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["depth"] == json!(1))
            .unwrap()["id"]
            .clone();
        let tag = call(
            "create_tag",
            json!({ "name": "Austausch", "color_hex": "#FF9500" }),
        );
        let alone = call(
            "create_tag",
            json!({ "name": "Nur Datei", "color_hex": "#2E86DE" }),
        );
        let rule = call(
            "save_rule",
            json!({ "rule": {
                "id": 0, "name": "Austauschregel", "category_id": cat, "field": "Any", "match_kind": "Keyword",
                "pattern": "AUSTAUSCH", "case_sensitive": false, "min_amount_cents": null, "max_amount_cents": null,
                "account_ids": [], "priority": 999, "enabled": true, "match_count": 0, "tag_ids": [tag["id"]] } }),
        );
        let rules_file = dir.join("GiroCrab-Regel.json").display().to_string();
        let tags_file = dir.join("GiroCrab-Tag.json").display().to_string();
        call(
            "export_rules_tags_file",
            json!({ "kind": "rules", "ids": [rule], "path": format!("file://{rules_file}") }),
        );
        call(
            "export_rules_tags_file",
            json!({ "kind": "tags", "ids": [alone["id"]], "path": tags_file }),
        );
        call("delete_rule", json!({ "rule_id": rule }));
        call("delete_tag", json!({ "id": tag["id"] }));
        call("delete_tag", json!({ "id": alone["id"] }));
        assert!(tag_named("Austausch").is_none() && tag_named("Nur Datei").is_none());

        let read = call("preview_rules_tags_file", json!({ "path": rules_file }));
        let preview = &read["preview"];
        assert_eq!(preview["rules"].as_array().unwrap().len(), 1, "{preview}");
        assert_eq!(preview["rules"][0]["name"], json!("Austauschregel"));
        assert!(preview["rules"][0]["problem"].is_null(), "{preview}");
        assert_eq!(preview["tags"][0]["exists"], json!(false));
        let report = call(
            "import_rules_and_tags_selected",
            json!({ "json": read["json"], "rule_indices": [0], "tag_names": [] }),
        );
        assert_eq!(report["rules_imported"], json!(1), "{report}");
        assert_eq!(report["tags_created"], json!(1), "{report}");
        let back = call("list_rules", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["pattern"] == json!("AUSTAUSCH"))
            .cloned()
            .expect("the rule is back");
        assert_eq!(back["category_id"], cat);
        let tag = tag_named("Austausch").expect("its tag is back");
        assert_eq!(back["tag_ids"], json!([tag["id"]]));

        let read = call("preview_rules_tags_file", json!({ "path": tags_file }));
        assert!(read["preview"]["rules"].as_array().unwrap().is_empty());
        let report = call(
            "import_rules_and_tags_selected",
            json!({ "json": read["json"], "rule_indices": [], "tag_names": ["Nur Datei"] }),
        );
        assert_eq!(report["tags_created"], json!(1), "{report}");
        assert_eq!(
            tag_named("Nur Datei").unwrap()["color_hex"],
            json!("#2E86DE")
        );

        let foreign = dir.join("fremd.json");
        std::fs::write(&foreign, r#"{"format":"etwas-anderes","version":1}"#).unwrap();
        let e = dispatch_vault(
            &v,
            "preview_rules_tags_file",
            &json!({ "path": foreign.display().to_string() }),
        )
        .unwrap()
        .unwrap_err();
        assert!(e.contains("InvalidInput"), "{e}");
        // a broken byte in a name is refused, not turned into U+FFFD and imported
        let mut broken = std::fs::read(&tags_file).unwrap();
        let at = broken.windows(4).position(|w| w == b"Nur ").unwrap();
        broken[at + 1] = 0xFF;
        std::fs::write(&foreign, broken).unwrap();
        let e = dispatch_vault(
            &v,
            "preview_rules_tags_file",
            &json!({ "path": foreign.display().to_string() }),
        )
        .unwrap()
        .unwrap_err();
        assert!(e.contains("InvalidInput"), "{e}");
        drop(v);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// „Auf welche Buchungen soll die Regel angewendet werden?“: `apply_rule` with only
    /// uncategorised bookings keeps a category set by hand, with all bookings it replaces it.
    #[test]
    fn apply_rule_scopes() {
        let path = std::env::temp_dir().join(format!(
            "girocrab-apply-rule-{}.girocrab",
            std::process::id()
        ));
        let v = Vault::open(path.display().to_string(), vec![9; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let filter = json!({
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 0, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": false, "tag_ids": [], "untagged_only": false });
        let booking = |pick: &dyn Fn(&Value) -> bool| {
            call("list_transactions", json!({ "filter": filter }))["transactions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| pick(b))
                .expect("demo booking")
                .clone()
        };
        let id = booking(&|b| b["purpose"] == json!("Konzertticket"))["id"].clone();
        let cats = call("list_categories", json!({}));
        let cats: Vec<Value> = cats
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["depth"] == json!(1))
            .map(|c| c["id"].clone())
            .collect();
        let (old, new) = (cats[0].clone(), cats[1].clone());
        call(
            "set_transaction_category",
            json!({ "transaction_id": id, "category_id": old }),
        );
        let rule = json!({ "id": 0, "name": "Konzert", "category_id": new, "field": "Purpose",
            "match_kind": "Keyword", "pattern": "Konzertticket", "case_sensitive": false,
            "min_amount_cents": null, "max_amount_cents": null, "account_ids": [], "priority": 0,
            "enabled": true, "match_count": 0, "tag_ids": [] });
        let rule_id = call("save_rule", json!({ "rule": rule }));
        let apply = |only: bool| {
            call(
                "apply_rule",
                json!({ "rule_id": rule_id, "only_uncategorized": only }),
            )
            .as_u64()
            .unwrap()
        };
        // „Nur unkategorisierte Buchungen“: the manual category stays; the count is the
        // other uncategorised bookings with that purpose (none in today's demo)
        let others = call("list_transactions", json!({ "filter": filter }))["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["purpose"] == json!("Konzertticket") && b["category_id"].is_null())
            .count() as u64;
        assert_eq!(apply(true), others);
        let b = booking(&|b| b["id"] == id);
        assert_eq!(b["category_id"], old);
        assert_eq!(b["category_source"], json!("Manual"));
        // „Alle Buchungen“: the rule replaces it
        assert!(apply(false) >= 1);
        assert_eq!(apply(false), 0, "a second run changes nothing");
        let b = booking(&|b| b["id"] == id);
        assert_eq!(b["category_id"], new);
        assert_eq!(b["category_source"], json!("Rule"));
        // uncategorised again: the restricted scope reaches it
        call(
            "set_transaction_category",
            json!({ "transaction_id": id, "category_id": null }),
        );
        assert_eq!(apply(true), 1, "just the booking set back to uncategorised");
        assert_eq!(booking(&|b| b["id"] == id)["category_id"], new);
        // an unknown rule changes nothing
        assert_eq!(
            call(
                "apply_rule",
                json!({ "rule_id": 999_999, "only_uncategorized": false })
            ),
            json!(0)
        );
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// `reorder_categories` (#977) with the JSON the sidebar sends: new order among the
    /// siblings, a move under another category, and the refusal to go below itself.
    #[test]
    fn reorder_categories_roundtrip() {
        let path =
            std::env::temp_dir().join(format!("girocrab-reorder-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let children = |parent: &Value| -> Vec<i64> {
            call("list_categories", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| &c["parent_id"] == parent)
                .map(|c| c["id"].as_i64().unwrap())
                .collect()
        };
        let tops = children(&Value::Null);
        let main = tops
            .iter()
            .copied()
            .find(|&id| children(&json!(id)).len() >= 2)
            .expect("a main category with sub-categories");
        // reversed order among the siblings
        let mut ids = children(&json!(main));
        ids.reverse();
        call(
            "reorder_categories",
            json!({ "parent_id": main, "ids": ids }),
        );
        assert_eq!(children(&json!(main)), ids);
        // the last sub-category moves to the top level, first place
        let moved = ids[ids.len() - 1];
        let mut top_ids = vec![moved];
        top_ids.extend(tops.iter().copied());
        call(
            "reorder_categories",
            json!({ "parent_id": null, "ids": top_ids }),
        );
        assert_eq!(children(&Value::Null), top_ids);
        assert!(!children(&json!(main)).contains(&moved));
        // a main category never goes below one of its own sub-categories
        let sub = children(&json!(main))[0];
        assert!(
            dispatch_vault(
                &v,
                "reorder_categories",
                &json!({ "parent_id": sub, "ids": [main] })
            )
            .unwrap()
            .is_err()
        );
        drop(v);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    /// Händler-Historie (#299): the merchant's stats over all accounts and in one account.
    #[test]
    fn merchant_history() {
        let path =
            std::env::temp_dir().join(format!("girocrab-merchant-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let filter = json!({ "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 1, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": true });
        let b = call("list_transactions", json!({ "filter": filter }))["transactions"][0].clone();
        let key = b["merchant"]["key"].clone();
        let h = call(
            "merchant_history",
            json!({ "merchant_key": key, "account_id": b["account_id"] }),
        );
        let (all, own) = (h["all"].clone(), h["account"].clone());
        assert_eq!(own["key"], all["key"]);
        assert!(own["count"].as_u64().unwrap() >= 1);
        assert!(own["count"].as_u64().unwrap() <= all["count"].as_u64().unwrap());
        drop(v);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    /// MoneyMoney export file → preview → import, CSV export of the result,
    /// and a database that cannot be read reports its error.
    #[test]
    fn moneymoney_file_import_and_csv_export() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("girocrab-mm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Girokonto.csv");
        std::fs::write(
            &file,
            "\"Datum\";\"Wertstellung\";\"Kategorie\";\"Name\";\"Verwendungszweck\";\"Konto\";\"Bank\";\"Betrag\";\"Währung\";\"Notiz\"\n\
             \"15.03.2012\";\"15.03.2012\";\"Haushalt\\Supermarkt\";\"REWE Markt\";\"Einkauf\";\"DE02120300000000202051\";\"BYLADEM1001\";\"-1.234,56\";\"EUR\";\"Wocheneinkauf\"\n\
             \"01.04.2012\";\"01.04.2012\";\"Steuern\";\"Finanzamt\";\"Erstattung\";\"\";\"\";\"2.000,00\";\"EUR\";\"\"\n",
        )
        .unwrap();
        let path = file.display().to_string();
        call_ok("open_demo", json!({}));
        let p = call_ok("preview_moneymoney_file", json!({ "path": path }));
        assert_eq!(p["total_rows"], json!(2));
        assert_eq!(p["new_bookings"], json!(2));
        assert_eq!(p["notes_count"], json!(1));
        let r = call_ok(
            "import_moneymoney_file",
            json!({ "path": path, "target_account_id": null, "preserve_categories": true, "preserve_notes": true }),
        );
        assert_eq!(r["imported"], json!(2));
        assert_eq!(r["account_created"], json!(true));
        let out = dir.join("GiroCrab-Buchungen.csv");
        let filter = json!({ "account_ids": [r["account_id"]], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null, "limit": 0, "offset": 0,
            "scope": "All", "merchant_key": null, "direction": "All", "checked": null, "whole_days": true });
        call_ok(
            "export_bookings_csv_file",
            json!({ "filter": filter, "path": out.display().to_string() }),
        );
        let csv = std::fs::read_to_string(&out).unwrap();
        assert!(csv.starts_with("\u{FEFF}Datum;Konto;"), "{csv}");
        assert!(csv.contains("Finanzamt") && csv.contains("REWE"), "{csv}");
        // not a MoneyMoney database: an error, not a panic
        let r: Value = serde_json::from_str(&call_json(
            "preview_moneymoney_database",
            &json!({ "path": path, "password": "x", "statements_dir": null }).to_string(),
        ))
        .unwrap();
        assert!(r["err"].is_string(), "{r}");
        assert_eq!(
            call_ok("moneymoney_import_progress", json!({})),
            Value::Null
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The loan editor and Startsaldo sheets with the JSON the QML sends.
    #[test]
    fn loans_and_opening_balance_roundtrip() {
        let path =
            std::env::temp_dir().join(format!("girocrab-loans-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let setup = json!({ "name": "Testkredit", "original_cents": null, "anchor_date": "2026-01-31",
                            "anchor_balance_cents": 500000, "interest_rate_ppm": 49900, "match_expr": "" });
        let preview = call(
            "preview_manual_loan",
            json!({ "account_id": null, "setup": setup, "limit": 5 }),
        );
        assert_eq!(preview["status"]["remaining_cents"], json!(500000));
        let id = call("create_manual_loan", json!({ "setup": setup }));
        let loans = call("list_manual_loans", json!({}));
        assert!(
            loans
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["account_id"] == id)
        );
        call(
            "update_manual_loan",
            json!({ "account_id": id, "setup": setup }),
        );
        assert!(call("list_loan_links", json!({})).is_array());
        // #2345: split-part loan link round-trip through Linux JSON dispatch
        let page = call(
            "list_transactions",
            json!({ "filter": girocrab_core::models::BookingFilter {
                direction: girocrab_core::models::BookingDirection::Expense,
                limit: 50,
                ..Default::default()
            } }),
        );
        let b = page["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| {
                !t["is_pending"].as_bool().unwrap_or(false)
                    && t["currency"] == "EUR"
                    && t["amount_cents"].as_i64().unwrap_or(0) <= -200
                    && t["split_count"] == 0
            })
            .unwrap();
        let tx_id = b["id"].as_i64().unwrap();
        let amount = b["amount_cents"].as_i64().unwrap();
        let half = amount / 2;
        call(
            "set_transaction_splits",
            json!({
                "transaction_id": tx_id,
                "splits": [
                    { "uuid": null, "category_id": null, "amount_cents": half, "note": "Darlehensteil" },
                    { "uuid": null, "category_id": null, "amount_cents": amount - half, "note": "Rest" },
                ],
            }),
        );
        let splits = call(
            "list_transaction_splits",
            json!({ "transaction_id": tx_id }),
        );
        let part_uuid = splits[0]["uuid"].as_str().unwrap().to_string();
        call(
            "set_split_part_loan",
            json!({ "transaction_id": tx_id, "part_uuid": part_uuid, "loan_account_id": id }),
        );
        let loan_page = call(
            "list_transactions",
            json!({ "filter": girocrab_core::models::BookingFilter {
                account_ids: vec![id.as_i64().unwrap()],
                limit: 20,
                ..Default::default()
            } }),
        );
        let pulled = loan_page["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == json!(tx_id))
            .unwrap();
        assert_eq!(pulled["shown_cents"], json!(half));
        assert_eq!(pulled["parts"][0]["uuid"], json!(part_uuid));
        assert_eq!(pulled["parts"][0]["loan_account_id"], id);
        call(
            "set_split_part_loan",
            json!({ "transaction_id": tx_id, "part_uuid": part_uuid, "loan_account_id": null }),
        );
        call(
            "set_transaction_splits",
            json!({ "transaction_id": tx_id, "splits": [] }),
        );

        let accounts = call("list_accounts", json!({}));
        let derived = accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["balance_derived"] == json!(true))
            .unwrap()["id"]
            .clone();
        let p = call(
            "preview_account_opening_balance",
            json!({ "account_id": derived, "date": "" }),
        );
        assert!(p["counted"].as_u64().is_some());
        call(
            "set_account_opening_balance",
            json!({ "account_id": derived, "cents": 1000, "date": "2026-01-01" }),
        );
        call(
            "set_account_opening_balance",
            json!({ "account_id": derived, "cents": null, "date": "" }),
        );
        drop(v);
        let _ = std::fs::remove_file(path);
    }

    /// Offline-Konten (#679, #81, OfflineAccounts.qml): create a cash account, book by hand,
    /// edit, mirror, correct the balance and delete – the balance follows every step.
    #[test]
    fn offline_account_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-offline-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![5; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let balance = |id: &Value| {
            call("list_accounts", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .find(|a| &a["id"] == id)
                .unwrap()["balance_cents"]
                .as_i64()
                .unwrap()
        };
        let id = call(
            "create_offline_account",
            json!({ "name": "Kasse", "kind": "Cash", "currency": "", "opening_cents": 5000 }),
        );
        assert!(
            call("list_offline_account_ids", json!({}))
                .as_array()
                .unwrap()
                .contains(&id)
        );
        assert_eq!(balance(&id), 5000);
        let setup = |cents: i64| {
            json!({ "booking_date": "2026-11-01", "amount_cents": cents, "counterparty": "Bäcker",
                    "purpose": "Brötchen", "category_id": null, "note": "" })
        };
        let booking = call(
            "save_manual_booking",
            json!({ "account_id": id, "booking_id": null, "setup": setup(-350) }),
        );
        assert_eq!(balance(&id), 4650);
        assert_eq!(
            call(
                "save_manual_booking",
                json!({ "account_id": id, "booking_id": booking, "setup": setup(-400) }),
            ),
            booking
        );
        assert_eq!(balance(&id), 4600);
        // a booking of another account, mirrored with the amount reversed
        let other = call(
            "list_transactions",
            json!({ "filter": {
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 1, "offset": 0, "scope": "All", "merchant_key": null, "direction": "Expense",
            "checked": null, "whole_days": true, "amount_min_cents": null,
            "amount_max_cents": null, "with_balances": false } }),
        )["transactions"][0]
            .clone();
        assert_ne!(other["account_id"], id);
        call(
            "mirror_booking_to_offline_account",
            json!({ "booking_id": other["id"], "account_id": id }),
        );
        let mirrored = 4600 - other["amount_cents"].as_i64().unwrap();
        assert_eq!(balance(&id), mirrored);
        assert!(
            call(
                "correct_offline_balance",
                json!({ "account_id": id, "target_cents": 10000 })
            )
            .is_i64()
        );
        assert_eq!(balance(&id), 10000);
        assert!(
            call(
                "correct_offline_balance",
                json!({ "account_id": id, "target_cents": 10000 })
            )
            .is_null()
        );
        call("delete_manual_booking", json!({ "booking_id": booking }));
        assert_eq!(balance(&id), 10400);
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// Offline-Darlehen (#1981, OfflineAccounts.qml): create a loan with original amount and
    /// remaining debt, take over the principal of a payment once – the debt goes down by it.
    #[test]
    fn offline_loan_calls() {
        let path = std::env::temp_dir().join(format!(
            "girocrab-offline-loan-{}.girocrab",
            std::process::id()
        ));
        let v = Vault::open(path.display().to_string(), vec![6; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let account = |id: &Value| {
            call("list_accounts", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .find(|a| &a["id"] == id)
                .unwrap()
                .clone()
        };
        let id = call(
            "create_offline_loan",
            json!({ "name": "Autokredit", "currency": "EUR", "original_cents": 2_000_000,
                    "remaining_cents": 1_500_000 }),
        );
        assert!(
            call("list_offline_account_ids", json!({}))
                .as_array()
                .unwrap()
                .contains(&id)
        );
        let loan = account(&id);
        assert_eq!(loan["kind"], json!("Loan"));
        assert_eq!(loan["balance_cents"], json!(-1_500_000));
        assert_eq!(loan["initial_balance_cents"], json!(2_000_000));
        // an outgoing EUR booking of another account: only the principal lowers the debt
        let payment = call(
            "list_transactions",
            json!({ "filter": {
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 50, "offset": 0, "scope": "All", "merchant_key": null, "direction": "Expense",
            "checked": null, "whole_days": true, "amount_min_cents": null,
            "amount_max_cents": null, "with_balances": false } }),
        )["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| {
                t["amount_cents"].as_i64().unwrap() <= -100
                    && matches!(t["currency"].as_str(), Some("" | "EUR") | None)
                    && account(&t["account_id"])["currency"] == json!("EUR")
            })
            .unwrap()
            .clone();
        let args = json!({ "booking_id": payment["id"], "account_id": id, "principal_cents": 100 });
        assert!(call("mirror_offline_loan_payment", args.clone()).is_i64());
        assert_eq!(account(&id)["balance_cents"], json!(-1_499_900));
        // the same payment counts once per loan
        assert!(
            dispatch_vault(&v, "mirror_offline_loan_payment", &args)
                .unwrap()
                .is_err()
        );
        assert_eq!(account(&id)["balance_cents"], json!(-1_499_900));
        // more than the payment is refused: a fresh loan, so the duplicate check cannot answer
        let fresh = call(
            "create_offline_loan",
            json!({ "name": "Ratenkredit", "currency": "EUR", "original_cents": 500_000,
                    "remaining_cents": 400_000 }),
        );
        let too_much = -payment["amount_cents"].as_i64().unwrap() + 1;
        assert!(
            dispatch_vault(
                &v,
                "mirror_offline_loan_payment",
                &json!({ "booking_id": payment["id"], "account_id": fresh, "principal_cents": too_much }),
            )
            .unwrap()
            .is_err()
        );
        assert_eq!(account(&fresh)["balance_cents"], json!(-400_000));
        // the whole payment is the upper bound and still allowed
        let whole = too_much - 1;
        assert!(
            call(
                "mirror_offline_loan_payment",
                json!({ "booking_id": payment["id"], "account_id": fresh, "principal_cents": whole }),
            )
            .is_i64()
        );
        assert_eq!(account(&fresh)["balance_cents"], json!(-400_000 + whole));
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// A fresh demo is never made in the file GIROCRAB_DEMO_VAULT names (it would be deleted).
    #[test]
    fn a_fresh_demo_never_replaces_the_prepared_vault() {
        let usual = std::env::temp_dir().join("GiroCrab-Demo.girocrab");
        assert_eq!(fresh_demo_path(None), usual);
        assert_eq!(fresh_demo_path(Some("")), usual);
        assert_eq!(fresh_demo_path(Some("/somewhere/else.girocrab")), usual);
        let named = fresh_demo_path(Some(&usual.display().to_string()));
        assert_ne!(
            named, usual,
            "the file GIROCRAB_DEMO_VAULT names is never deleted"
        );
        assert_eq!(named.parent(), usual.parent());
    }

    /// GIROCRAB_DEMO_VAULT (#2148): only where the Mac reads it, and never as a new empty vault.
    #[test]
    fn prepared_demo_vault_only_when_asked_and_present() {
        let file = std::env::temp_dir().join(format!(
            "girocrab-demo-vorbereitet-{}.girocrab",
            std::process::id()
        ));
        std::fs::write(&file, "x").unwrap();
        let set = Some(file.display().to_string());
        assert_eq!(prepared_demo_vault(set.clone(), false), Ok(set.clone()));
        assert_eq!(
            prepared_demo_vault(set.clone(), true),
            Ok(None),
            "first start / empty vault: fresh demo"
        );
        assert_eq!(prepared_demo_vault(None, false), Ok(None));
        assert_eq!(prepared_demo_vault(Some(String::new()), false), Ok(None));
        let typo = Some(format!("{}x", file.display()));
        assert!(
            prepared_demo_vault(typo, false)
                .unwrap_err()
                .contains("gibt es nicht")
        );
        let _ = std::fs::remove_file(&file);
    }

    /// WebPrinter.qml: the report goes through a private temp file (no 2 MB data: URL limit),
    /// which only `remove_print_html` removes, and nothing else.
    #[test]
    fn print_report_file() {
        use std::os::unix::fs::PermissionsExt;
        /// Removes the test's files on every exit, also after a failed assertion.
        struct Cleanup(Vec<std::path::PathBuf>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for p in &self.0 {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        let html = format!(
            "<html><body>{}</body></html>",
            "<p>Buchung</p>".repeat(300_000)
        );
        let written = print_html_file(&json!({ "html": html })).unwrap();
        let name = written["name"].as_str().unwrap().to_string();
        let path = std::env::temp_dir().join(&name);
        let mut cleanup = Cleanup(vec![path.clone()]);
        assert!(written["url"].as_str().unwrap().starts_with("file:///"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().len(),
            html.len(),
            "over 2 MB, whole"
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only the user may read it");
        let other = print_html_file(&json!({ "html": "x" })).unwrap()["name"].clone();
        let other = other.as_str().unwrap();
        cleanup.0.push(std::env::temp_dir().join(other));
        assert_ne!(other, name, "every report its own file");
        // another name, a path or a way out of the temp folder is left alone
        let foreign = std::env::temp_dir().join(format!("fremd-{}.html", std::process::id()));
        cleanup.0.push(foreign.clone());
        std::fs::write(&foreign, "x").unwrap();
        remove_print_html(&format!("fremd-{}.html", std::process::id()));
        remove_print_html(&foreign.display().to_string());
        remove_print_html(&format!(
            "{PRINT_HTML_PREFIX}../fremd-{}.html",
            std::process::id()
        ));
        assert!(foreign.exists());
        remove_print_html(&name);
        remove_print_html(other);
        assert!(!path.exists());
        assert!(!std::env::temp_dir().join(other).exists());
    }

    /// A temp folder with `#`, `?`, `%` or a space still gives the URL of the file itself.
    #[test]
    fn print_report_file_url() {
        assert_eq!(
            file_url(std::path::Path::new(
                "/tmp/a b#c?d%e/girocrab-druck-1-0.html"
            )),
            "file:///tmp/a%20b%23c%3Fd%25e/girocrab-druck-1-0.html"
        );
        assert_eq!(
            file_url(std::path::Path::new("/tmp/Bericht ä.html")),
            "file:///tmp/Bericht%20%C3%A4.html"
        );
    }

    /// „Dokumente neu einsortieren …“ (ConnectionEditSheet): the call answers with the counts the
    /// toast and the sync log show, for a login of the demo and for one that is gone.
    #[test]
    fn resort_portal_documents_call() {
        let path =
            std::env::temp_dir().join(format!("girocrab-resort-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![9; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let tr = dispatch_vault(&v, "list_bank_connections", &json!({}))
            .unwrap()
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["connector"] == json!("TradeRepublic"))
            .unwrap()["id"]
            .clone();
        for id in [tr, json!(-1)] {
            let r = dispatch_vault(
                &v,
                "resort_portal_documents",
                &json!({ "connection_id": id }),
            )
            .unwrap()
            .unwrap_or_else(|e| panic!("{e}"));
            assert!(r["resorted"].is_u64() && r["linked"].is_u64(), "{r}");
        }
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transfer_helpers() {
        assert_eq!(
            call_ok(
                "validate_iban",
                json!({ "iban": "DE89 3704 0044 0532 0130 00" })
            ),
            json!(true)
        );
        assert_eq!(
            call_ok("parse_amount_to_cents", json!({ "text": "1.234,56" })),
            json!(123456)
        );
        // payment_input (#663): the wiring of each core call; the rules are tested in the core
        let p = call_ok(
            "parse_payment_text",
            json!({ "text": "Empfänger: Max Müller\nIBAN DE89 3704 0044 0532 0130 00\nBetrag: 1.234,56 EUR" }),
        );
        assert_eq!(p["name"], json!("Max Müller"), "{p}");
        assert_eq!(p["amount_cents"], json!(123456), "{p}");
        assert_eq!(p["bic"], Value::Null, "{p}");
        let payload = call_ok(
            "girocode_payload",
            json!({ "name": "Test", "iban": "DE89 3704 0044 0532 0130 00", "bic": "",
                    "amount_cents": 100, "purpose": "x" }),
        );
        assert_eq!(
            payload,
            json!("BCD\n002\n1\nSCT\n\nTest\nDE89370400440532013000\nEUR1.00\n\n\nx")
        );
        let epc = call_ok("parse_epc_payload", json!({ "payload": payload }));
        assert_eq!(epc["amount_cents"], json!(100), "{epc}");
        assert_eq!(
            call_ok("parse_amount_loose", json!({ "text": "1,234.56" })),
            json!(123456)
        );
        let m = call_ok("girocode_matrix", json!({ "payload": payload }));
        let w = m["width"].as_u64().unwrap() as usize;
        let modules = m["modules"].as_array().unwrap();
        assert_eq!(modules.len(), w * w);
        // … and back: that GiroCode as a dropped image (PGM, 4 px per module, quiet
        // zone included) comes out of read_invoice as `epc`, without OCR text
        let side = w * 4;
        let mut pgm = format!("P5\n{side} {side}\n255\n").into_bytes();
        for y in 0..side {
            for x in 0..side {
                let dark = modules[(y / 4) * w + x / 4] == json!(true);
                pgm.push(if dark { 0 } else { 255 });
            }
        }
        let img = std::env::temp_dir().join(format!("girocrab-qr-{}.pgm", std::process::id()));
        std::fs::write(&img, &pgm).unwrap();
        let r = call_ok("read_invoice", json!({ "path": img.display().to_string() }));
        let _ = std::fs::remove_file(&img);
        assert_eq!(
            r["epc"],
            json!("BCD\n002\n1\nSCT\n\nTest\nDE89370400440532013000\nEUR1.00\n\n\nx"),
            "{r}"
        );
        assert_eq!(r["text"], json!(""), "{r}");
        // ZUGFeRD XML in a Flate stream of a PDF
        let xml =
            b"<rsm:CrossIndustryInvoice><ram:IBANID>DE89</ram:IBANID></rsm:CrossIndustryInvoice>";
        let z = miniz_oxide::deflate::compress_to_vec_zlib(xml, 6);
        let mut pdf = b"%PDF-1.7\n1 0 obj\nstream\n".to_vec();
        pdf.extend_from_slice(&z);
        pdf.extend_from_slice(b"\nendstream\n");
        assert!(embedded_invoice_xml(&pdf).unwrap().contains("IBANID"));
    }

    /// Main window calls: recurring snapshot, "Alle als gelesen markieren", BIC lookup.
    #[test]
    fn main_window_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-main-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![9; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let snap = call(
            "recurring_snapshot",
            json!({ "account_ids": [], "year": 2026, "month": 11 }),
        );
        assert!(snap["series"].is_array() && snap["ignored"].is_array());
        assert!(snap["month"]["items"].is_array());
        let filter = json!({ "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 0, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": false, "whole_days": false });
        let ids = call(
            "set_checked_for_filter",
            json!({ "filter": filter, "checked": true }),
        );
        assert!(!ids.as_array().unwrap().is_empty());
        let again = call(
            "set_checked_for_filter",
            json!({ "filter": filter, "checked": true }),
        );
        assert!(again.as_array().unwrap().is_empty());
        // Sidebar › account menu: Kontoart ändern …, Kontoinhaber …
        let id = call("list_accounts", json!({}))[0]["id"].clone();
        call(
            "set_account_kind",
            json!({ "account_id": id, "kind": "Savings" }),
        );
        call(
            "set_account_owner",
            json!({ "account_id": id, "owner": "  Erika Muster " }),
        );
        let acc = call("list_accounts", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .cloned()
            .unwrap();
        assert_eq!(acc["kind"], "Savings");
        assert_eq!(acc["owner"], "Erika Muster");
        // Kontoeinstellungen › IBAN of an account the bank delivers without one (#2607)
        let card = |v: &Value| -> Value {
            v.as_array()
                .unwrap()
                .iter()
                .find(|a| a["kind"] == "CreditCard")
                .cloned()
                .unwrap()
        };
        let visa = card(&call("list_accounts", json!({})));
        assert_eq!(
            (visa["iban"].clone(), visa["iban_editable"].clone()),
            (json!(""), json!(true))
        );
        let invalid = json!({ "account_id": visa["id"], "iban": "DE00 1234" });
        assert!(
            dispatch_vault(&v, "set_account_iban", &invalid)
                .unwrap()
                .is_err()
        );
        call(
            "set_account_iban",
            json!({ "account_id": visa["id"], "iban": "de77 1001 0010 0123 4567 89" }),
        );
        let visa = card(&call("list_accounts", json!({})));
        assert_eq!(visa["iban"], "DE77100100100123456789");
        assert_eq!(visa["iban_editable"], true);
        assert_eq!(
            call_ok("bic_for_iban", json!({ "iban": "DE89370400440532013000" })),
            json!("COBADEFF")
        );
        assert_eq!(
            call_ok(
                "bank_name_for_iban",
                json!({ "iban": "DE89370400440532013000" })
            ),
            json!("Commerzbank")
        );
        assert_eq!(
            call_ok(
                "bank_name_for_iban",
                json!({ "iban": "AT611904300234573201" })
            ),
            Value::Null
        );
        // Kontoauswahl (#346): a second login reaching accounts the first one delivers
        let second = call("seed_demo_account_selection", json!({}));
        assert_eq!(
            call("pending_account_selection_connections", json!({})),
            json!([second])
        );
        let choices = call(
            "connection_account_choices",
            json!({ "connection_id": second }),
        );
        let rows = choices.as_array().unwrap();
        assert!(
            rows.iter()
                .any(|c| c["pending"] == true && c["enabled"] == false)
        );
        assert!(
            rows.iter()
                .all(|c| c["account_ref"].is_string() && c["existing_connection"].is_string())
        );
        let keep: Vec<Value> = rows
            .iter()
            .filter(|c| c["enabled"] == true)
            .map(|c| c["account_ref"].clone())
            .collect();
        set_connection_account_choices(
            &v,
            &json!({ "connection_id": second, "enabled_refs": keep }),
        )
        .unwrap();
        assert_eq!(
            call("pending_account_selection_connections", json!({})),
            json!([])
        );
        let after = call(
            "connection_account_choices",
            json!({ "connection_id": second }),
        );
        assert!(
            after
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["pending"] == false)
        );
        assert!(
            set_connection_account_choices(
                &v,
                &json!({ "connection_id": second, "enabled_refs": ["unknown"] }),
            )
            .is_err()
        );
        let _ = std::fs::remove_file(path);
    }

    /// Vermögen (WealthView.qml): Sachwerte accounts and items, depot transactions,
    /// with the JSON field names the QML reads.
    #[test]
    fn wealth_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-wealth-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![5; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let tangible = call("list_tangible_account_ids", json!({}));
        let tangible = tangible.as_array().unwrap();
        assert!(!tangible.is_empty(), "demo has a Sachwerte account");
        let items = call("list_all_asset_items", json!({}));
        let items = items.as_array().unwrap();
        assert!(!items.is_empty());
        for it in items {
            assert!(tangible.contains(&it["account_id"]));
            assert!(it["setup"]["name"].is_string() && it["setup"]["price_source"].is_string());
            assert!(it["holding"]["value_cents"].is_i64() && it["holding"]["quantity"].is_f64());
            assert!(it["sold"].is_boolean());
        }
        let accounts = call("list_accounts", json!({}));
        let depot = accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["kind"] == "Brokerage" && !tangible.contains(&a["id"]))
            .expect("demo depot")["id"]
            .clone();
        let txs = call("list_security_transactions", json!({ "account_id": depot }));
        for t in txs.as_array().unwrap() {
            assert!(t["direction"].is_string() && t["booking_date"].is_string());
            assert!(t["fees_cents"].is_i64() && t["taxes_cents"].is_i64());
        }
        let _ = std::fs::remove_file(path);
    }

    /// Depot and Sachwerte views (DepotDetailView.qml, DepotPositionsTable.qml, DepotActivitiesView.qml,
    /// TangibleAccountDetailView.qml, #564/#625): the fields DepotMetrics.qml reads, round-tripped as JSON.
    #[test]
    fn depot_view_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-depot-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![6; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let tangible = call("list_tangible_account_ids", json!({}));
        let accounts = call("list_accounts", json!({}));
        let depots: Vec<_> = accounts
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| {
                a["kind"] == "Brokerage" && !tangible.as_array().unwrap().contains(&a["id"])
            })
            .map(|a| a["id"].clone())
            .collect();
        assert!(!depots.is_empty(), "demo has a securities depot");
        let mut holdings = 0;
        let mut linked = 0;
        for depot in &depots {
            for c in call("classified_assets", json!({ "account_id": depot }))
                .as_array()
                .unwrap()
            {
                let h = &c["holding"];
                for key in ["isin", "wkn", "name", "custody_type", "currency"] {
                    assert!(h[key].is_string(), "holding.{key}");
                }
                assert!(h["quantity"].is_f64() && h["value_cents"].is_i64());
                assert!(h["current_price_cents"].is_i64() && h["purchase_price_cents"].is_i64());
                // optional figures and the trading currency (#625) are present, null or a number
                for key in [
                    "prev_day_value_cents",
                    "profit_loss_purchase_cents",
                    "profit_loss_prev_day_cents",
                    "native_price_cents",
                    "native_value_cents",
                ] {
                    assert!(h[key].is_null() || h[key].is_i64(), "holding.{key}");
                }
                assert!(c["classification"]["asset_class"].is_string());
                assert!(c["classification"]["instrument"].is_string());
                assert!(c["asset_item_id"].is_null());
                // what the QML sends back for a holding (e.g. a merged position) parses again
                let back: girocrab_core::Holding =
                    serde_json::from_value(h.clone()).expect("holding round trip");
                assert_eq!(serde_json::to_value(&back).unwrap(), *h);
                holdings += 1;
            }
            for t in call("list_security_transactions", json!({ "account_id": depot }))
                .as_array()
                .unwrap()
            {
                assert_eq!(&t["account_id"], depot);
                for key in [
                    "booking_date",
                    "settlement_date",
                    "isin",
                    "wkn",
                    "name",
                    "currency",
                    "booking_text",
                ] {
                    assert!(t[key].is_string(), "transaction.{key}");
                }
                for key in ["value_cents", "fees_cents", "taxes_cents"] {
                    assert!(t[key].is_i64(), "transaction.{key}");
                }
                assert!(
                    [
                        "Buy",
                        "Sell",
                        "Dividend",
                        "Fee",
                        "Tax",
                        "TaxRefund",
                        "Other"
                    ]
                    .contains(&t["direction"].as_str().unwrap())
                );
                assert!(t["cash_transaction_id"].is_null() || t["cash_transaction_id"].is_i64());
                if t["cash_transaction_id"].is_i64() {
                    linked += 1;
                }
            }
        }
        assert!(holdings > 0, "demo depots hold positions");
        assert!(linked > 0, "demo activities link to clearing bookings");
        // Sachwerte: items as positions, yesterday's unit value of a priced item
        for c in call("classified_assets", json!({ "account_id": tangible[0] }))
            .as_array()
            .unwrap()
        {
            assert!(c["asset_item_id"].is_i64());
        }
        let _ = std::fs::remove_file(path);
    }

    /// Depot value history (DepotValueHistory.qml, PositionHistorySheet.qml, #578/#761): the demo
    /// depots have a history, held positions find theirs by `holding_position_key`, and every
    /// point carries the fields the chart reads.
    #[test]
    fn depot_value_history_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-values-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![6; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let point_fields = |p: &Value| {
            let date = p["date"].as_str().expect("date");
            assert_eq!(date.len(), 10, "ISO day");
            assert!(p["value_cents"].is_i64());
            assert!(p["covered_depots"].as_u64().unwrap() <= p["total_depots"].as_u64().unwrap());
        };
        let tangible = call("list_tangible_account_ids", json!({}));
        let depots: Vec<i64> = call("list_accounts", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| {
                a["kind"] == "Brokerage" && !tangible.as_array().unwrap().contains(&a["id"])
            })
            .map(|a| a["id"].as_i64().unwrap())
            .collect();
        // all depots in the total, then one by one
        let all = call(
            "depot_value_history",
            json!({ "account_ids": [], "days": 3650 }),
        );
        assert!(
            all.as_array().unwrap().len() > 1,
            "demo depots have a history"
        );
        all.as_array().unwrap().iter().for_each(point_fields);
        let back: Vec<girocrab_core::DepotValuePoint> =
            serde_json::from_value(all.clone()).expect("points round trip");
        assert_eq!(serde_json::to_value(&back).unwrap(), all);
        // Historical Stichtag snapshot (#2782) round-trips cleanly over JSON
        let first_date = all.as_array().unwrap()[0]["date"].as_str().unwrap();
        let snap = call(
            "wealth_snapshot_on",
            json!({ "date": first_date, "account_ids": [] }),
        );
        assert_eq!(snap["date"], json!(first_date));
        assert!(snap["accounts"].is_array());
        assert!(snap["missing_account_ids"].is_array());
        assert!(snap["unitemized_depot_ids"].is_array());
        assert!(snap["partially_itemized_depot_ids"].is_array());
        let snap_rt: girocrab_core::wealth_snapshot::WealthSnapshot =
            serde_json::from_value(snap.clone()).expect("snapshot round trip");
        assert_eq!(snap_rt.date, first_date);
        let mut matched = 0;
        for depot in &depots {
            for p in call(
                "depot_value_history",
                json!({ "account_ids": [depot], "days": 3650 }),
            )
            .as_array()
            .unwrap()
            {
                point_fields(p);
            }
            let positions = call("depot_value_positions", json!({ "account_id": depot }));
            for p in positions.as_array().unwrap() {
                for key in ["position", "name", "currency", "first_date", "last_date"] {
                    assert!(p[key].is_string(), "position.{key}");
                }
                assert!(p["last_value_cents"].is_i64() && p["held"].is_boolean());
                let history = call(
                    "position_value_history",
                    json!({ "account_id": depot, "position": p["position"] }),
                );
                history.as_array().unwrap().iter().for_each(point_fields);
            }
            // DepotDetailView.qml: a held position's key is one `depot_value_positions` lists
            let held: Vec<Value> = positions
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| p["held"] == json!(true))
                .map(|p| p["position"].clone())
                .collect();
            for c in call("classified_assets", json!({ "account_id": depot }))
                .as_array()
                .unwrap()
            {
                let key: Value = serde_json::from_str::<Value>(&call_json(
                    "holding_position_key",
                    &json!({ "isin": c["holding"]["isin"], "name": c["holding"]["name"] })
                        .to_string(),
                ))
                .unwrap()["ok"]
                    .clone();
                if held.contains(&key) {
                    matched += 1;
                }
            }
        }
        assert!(matched > 0, "held demo positions find their history");
        assert_eq!(
            holding_position_key(" de0005557508 ", "x"),
            Some("DE0005557508".into())
        );
        assert_eq!(
            holding_position_key("-", "  Liquidität "),
            Some("cash".into())
        );
        assert_eq!(
            holding_position_key("", "Gold  Bar"),
            Some("name:gold bar".into())
        );
        assert_eq!(holding_position_key("", " "), None);
        let _ = std::fs::remove_file(path);
    }

    /// Sachwerte (AssetEditorSheet.qml, AssetActionSheet.qml): the JSON the sheets send.
    #[test]
    fn tangible_asset_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-assets-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![6; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let presets = call_ok("asset_weight_presets", json!({}));
        assert!(presets[0]["label"].is_string() && presets[0]["grams"].is_f64());
        let account = call("create_tangible_account", json!({ "name": "" }));
        assert!(
            call("list_tangible_account_ids", json!({}))
                .as_array()
                .unwrap()
                .contains(&account)
        );
        let setup = json!({ "name": "Bild", "price_source": "manual", "weight_grams": 0.0,
            "purity_permille": 1000.0, "interpolation": "Linear", "purchase_date": "2024-01-10",
            "quantity": 2.0, "purchase_price_cents": 200000, "start_value_cents": 100000,
            "note": "Atelier", "symbol": "photo.artframe" });
        let item = call(
            "save_asset_item",
            json!({ "account_id": account, "item_id": null, "setup": setup }),
        );
        call(
            "set_asset_value",
            json!({ "item_id": item, "date": "2025-01-10", "value_cents": 150000 }),
        );
        call(
            "set_asset_quantity",
            json!({ "item_id": item, "date": "2025-06-01", "quantity": 3.0 }),
        );
        assert_eq!(
            call(
                "asset_unit_value_on",
                json!({ "item_id": item, "date": "2025-01-10" })
            ),
            json!(150000)
        );
        assert!(
            call("asset_item_history", json!({ "item_id": item }))[0]["balance_cents"].is_i64()
        );
        let price = call(
            "asset_price_on",
            json!({ "symbol": "XAU", "date": "2025-01-10" }),
        );
        assert!(price.is_null() || price["value_cents"].is_i64());
        call(
            "sell_asset",
            json!({ "item_id": item, "date": "2025-07-01", "count": 3.0, "price_cents": 160000 }),
        );
        let items = call("list_asset_items", json!({ "account_id": account }));
        let it = &items[0];
        assert_eq!(it["setup"]["interpolation"], "Linear");
        assert_eq!(it["sold"], json!(true));
        assert!(it["values"].as_array().unwrap().len() >= 2);
        assert!(it["quantities"].as_array().unwrap().len() >= 3);
        call(
            "delete_asset_quantity",
            json!({ "item_id": item, "date": "2025-07-01" }),
        );
        call(
            "delete_asset_value",
            json!({ "item_id": item, "date": "2025-07-01" }),
        );
        call("delete_asset_item", json!({ "item_id": item }));
        assert!(
            call("list_asset_items", json!({ "account_id": account }))
                .as_array()
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_file(path);
    }

    /// Umsatz-Export: CSV and CAMT.053 from demo bookings, saved without replacing a file.
    #[test]
    fn export_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-export-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let accounts = call("list_accounts", json!({}));
        let account = accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["kind"] == "Checking")
            .unwrap()
            .clone();
        let filter = json!({ "account_ids": [account["id"]], "category_id": null,
            "include_subcategories": true, "uncategorized_only": false, "search": null,
            "date_from": null, "date_to": null, "limit": 0, "offset": 0, "scope": "All",
            "merchant_key": null, "direction": "All", "checked": null, "whole_days": true });
        let bookings =
            call("list_transactions", json!({ "filter": filter }))["transactions"].clone();
        let first = &bookings.as_array().unwrap()[0];
        let request = girocrab_core::export::BookingCsvRequest {
            filter: serde_json::from_value(filter).unwrap(),
            booking_ids: Some(vec![first["id"].as_i64().unwrap()]),
            ..Default::default()
        };
        let expected = v.export_booking_csv(request.clone()).unwrap();
        let file = call("export_booking_csv", json!({ "request": request }));
        assert_eq!(file["text"], expected.text);
        assert_eq!(file["booking_count"], 1);
        assert_eq!(call("count_booking_csv", json!({ "request": request })), 1);
        let rows = json!([{ "date": first["booking_date"], "account_name": account["name"],
            "counterparty": "=SUMME(A1)", "purpose": "Miete; März", "category": "Wohnen",
            "note": "", "amount_cents": -123456, "currency": "EUR", "day_balance_cents": 50 }]);
        let csv = call_ok(
            "export_csv",
            json!({ "rows": rows, "columns": { "category": true, "note": false, "daily_balance": true },
                    "balance_lines": [] }),
        );
        let csv = csv.as_str().unwrap();
        assert!(csv.starts_with(
            "\u{FEFF}Datum;Konto;Name;Verwendungszweck;Kategorie;Betrag;Währung;Tagessaldo\r\n"
        ));
        assert!(csv.contains(";'=SUMME(A1);\"Miete; März\";Wohnen;-1234,56;EUR;0,50\r\n"));
        // Optional „IBAN der Gegenseite“ and „Tags“ columns (#831), as BookingExport.qml › csv sends them
        let rows = json!([{ "date": "2026-03-02", "account_name": "Giro", "counterparty": "Markt",
            "counterparty_iban": "DE02120300000000202051", "purpose": "Einkauf", "category": "",
            "note": "", "tags": "Urlaub, Bar", "amount_cents": -4599, "currency": "EUR",
            "day_balance_cents": null, "balance_cents": null }]);
        let csv = call_ok(
            "export_csv",
            json!({ "rows": rows, "columns": { "category": false, "note": false, "daily_balance": false,
                    "running_balance": false, "iban": true, "tags": true }, "balance_lines": [] }),
        );
        let csv = csv.as_str().unwrap();
        assert!(csv.contains("Datum;Konto;Name;IBAN;Verwendungszweck;Tags;Betrag;Währung\r\n"));
        assert!(csv.contains(
            "2026-03-02;Giro;Markt;DE02120300000000202051;Einkauf;Urlaub, Bar;-45,99;EUR\r\n"
        ));
        // CAMT.053 straight from the vault: account and period only (#483)
        let camt = call(
            "camt053_export",
            json!({ "request": { "account_id": account["id"], "date_from": null, "date_to": null,
                    "booking_ids": null, "version": "V08", "created_at": "2026-11-15T12:00:00+01:00" } }),
        );
        let camt = camt.as_str().unwrap();
        assert!(camt.contains("urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"));
        assert!(camt.contains("<Cd>OPBD</Cd>") && camt.contains("<Cd>CLBD</Cd>"));
        // A period in the older version, as BookingExport.qml › camtRequest sends it
        let days: Vec<String> = bookings
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["booking_date"].as_str().unwrap().to_string())
            .collect();
        let (from, to) = (days.iter().min().unwrap(), days.iter().max().unwrap());
        let camt = call(
            "camt053_export",
            json!({ "request": { "account_id": account["id"], "date_from": from, "date_to": to,
                    "booking_ids": null, "version": "V02", "created_at": "2026-11-15T11:00:00Z" } }),
        );
        let camt = camt.as_str().unwrap();
        assert!(camt.contains("urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"));
        assert!(camt.contains(&format!("<Dt>{to}</Dt>")));
        // Marked bookings („Auswahl“): every booking of the newest day is a gapless marking
        let newest: Vec<i64> = bookings
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["booking_date"].as_str() == Some(to.as_str()))
            .map(|b| b["id"].as_i64().unwrap())
            .collect();
        let camt = call(
            "camt053_export",
            json!({ "request": { "account_id": account["id"], "date_from": null, "date_to": null,
                    "booking_ids": newest, "version": "V08", "created_at": "2026-11-15T11:00:00Z" } }),
        );
        assert_eq!(
            camt.as_str().unwrap().matches("<Ntry>").count(),
            newest.len()
        );
        // A marking with a gap and a loan/depot are refused with the core's plain
        // message (ExportSheet.swift: `catch CoreError.InvalidInput(message)`).
        let ids: Vec<i64> = bookings
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["id"].as_i64().unwrap())
            .collect();
        let (oldest, newest_id) = (ids[ids.len() - 1], ids[0]);
        let gap = dispatch_vault(
            &v,
            "camt053_export",
            &json!({ "request": { "account_id": account["id"], "date_from": null, "date_to": null,
                     "booking_ids": [oldest, newest_id], "version": "V08",
                     "created_at": "2026-11-15T11:00:00Z" } }),
        )
        .unwrap()
        .unwrap_err();
        assert!(gap.starts_with("CAMT.053 "), "{gap}");
        if let Some(depot) = accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["kind"] == "Brokerage" || a["kind"] == "Loan")
        {
            let refused = dispatch_vault(
                &v,
                "camt053_export",
                &json!({ "request": { "account_id": depot["id"], "date_from": null, "date_to": null,
                         "booking_ids": null, "version": "V08", "created_at": "2026-11-15T11:00:00Z" } }),
            )
            .unwrap()
            .unwrap_err();
            assert!(refused.starts_with("CAMT.053 "), "{refused}");
        }
        let dir = std::env::temp_dir().join(format!("girocrab-export-out-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |a: Value| call_ok("save_export_file", a).as_str().unwrap().to_string();
        let args = json!({ "text": "a", "dir": dir, "filename": "Umsaetze-Giro.csv" });
        assert!(save(args.clone()).ends_with("/Umsaetze-Giro.csv"));
        assert!(save(args).ends_with("/Umsaetze-Giro-2.csv"));
        let tmp = dir.join("render.pdf");
        std::fs::write(&tmp, b"%PDF-1.4").unwrap();
        let target = dir.join("Umsaetze-Giro.pdf");
        let written = save(json!({ "from_path": tmp, "path": target }));
        assert_eq!(std::fs::read(&written).unwrap(), b"%PDF-1.4");
        assert!(!tmp.exists());
        std::fs::write(&tmp, b"%PDF-1.4").unwrap();
        call_ok(
            "save_export_file",
            json!({ "from_path": tmp, "discard": true }),
        );
        assert!(!tmp.exists());
        let moved = save(json!({ "text": "b", "dir": dir.join("gone"),
            "fallback_dir": dir.join("Downloads"), "filename": "x.xml" }));
        assert!(moved.ends_with("/Downloads/x.xml"));
        assert_eq!(
            std::fs::read_to_string(dir.join("Umsaetze-Giro.csv")).unwrap(),
            "a"
        );
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(path);
    }

    /// Amazon orders (#333, #349, #354): the booking JSON carries what
    /// AmazonOrderRef.qml reads – the purpose "<items> – Bestellung <code>" (items
    /// joined by "; "), the refund purpose, the booking texts and `item_refs` with
    /// one ASIN per item. No network: the capture JSON is invented.
    #[test]
    fn amazon_order_bookings_carry_items_and_asins() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let conn = call_ok(
            "add_bank_connection",
            json!({ "connector": "AmazonOrders", "display_name": "Amazon Bestellungen", "login_name": "" }),
        );
        let orders = json!({ "orders": [{
            "code": "302-1234567-7654321", "date": "12. März 2025",
            "items": [{ "title": "USB-Kabel", "qty": 2, "asin": "B08XYZ1234" },
                      { "title": "Buch" },
                      { "title": "Lampe", "asin": "3453146883" }],
            "rows": [{ "label": "Gesamtsumme:", "value": "45,98 €", "bold": true },
                     { "label": "Erstattung gesamt", "value": "10,00 €" }] }] });
        call_ok(
            "import_amazon_orders",
            json!({ "connection_id": conn, "orders_json": orders.to_string() }),
        );
        let filter = json!({ "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": "302-1234567-7654321", "date_from": null,
            "date_to": null, "limit": 0, "offset": 0, "scope": "All", "merchant_key": null,
            "direction": "All", "checked": null, "whole_days": true });
        let list =
            call_ok("list_transactions", json!({ "filter": filter }))["transactions"].clone();
        let list = list.as_array().unwrap();
        let order = list
            .iter()
            .find(|b| b["amount_cents"] == json!(-4598))
            .expect("order booking");
        assert_eq!(
            order["purpose"],
            json!("2× USB-Kabel; Buch; Lampe – Bestellung 302-1234567-7654321")
        );
        assert_eq!(order["booking_text"], json!("Amazon-Bestellung"));
        assert_eq!(order["item_refs"], json!("B08XYZ1234,,3453146883"));
        let refund = list
            .iter()
            .find(|b| b["amount_cents"] == json!(1000))
            .expect("refund booking");
        assert_eq!(
            refund["purpose"],
            json!("Erstattung für Bestellung 302-1234567-7654321")
        );
        assert_eq!(refund["booking_text"], json!("Amazon-Erstattung"));
        assert_eq!(refund["account_id"], order["account_id"]);
        call_ok("lock", json!({}));
    }

    /// Problem melden (#384): the main window and a dialog over it on one canvas, which grows
    /// to hold a dialog that stands out of the window; an unreadable layer leaves no picture.
    #[test]
    fn bug_report_compose_capture() {
        let dir = std::env::temp_dir().join(format!("girocrab-compose-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |n: &str| dir.join(n).display().to_string();
        let png_size = |p: &str| {
            let b = std::fs::read(p).unwrap();
            assert_eq!(&b[1..4], b"PNG");
            let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            (be(16), be(20))
        };
        // a "window" and a "dialog" picture to compose
        let window = path("window.png");
        let spec = json!({ "width": 40, "height": 30, "background": "#ffffffff",
                           "layers": [{ "fill": "#ff336699", "x": 0, "y": 0, "width": 40, "height": 30, "radius": 0 }] });
        assert_eq!(
            call_ok(
                "bug_report_compose_capture",
                json!({ "spec": spec, "path": window })
            ),
            json!(true)
        );
        assert_eq!(png_size(&window), (40, 30));
        let out = path("capture.png");
        let spec = json!({ "width": 50, "height": 40, "background": "#00000000", "layers": [
            { "image": window, "x": 0, "y": 10, "width": 40, "height": 30 },
            { "fill": "#20000000", "x": 0, "y": 10, "width": 40, "height": 30, "radius": 0 },
            { "image": window, "x": 20, "y": 0, "width": 30, "height": 20, "radius": 6 },
            { "fill": "#ff8e8e93", "x": 24, "y": 4, "width": 10, "height": 6, "radius": 3 } ] });
        assert_eq!(
            call_ok(
                "bug_report_compose_capture",
                json!({ "spec": spec, "path": out })
            ),
            json!(true)
        );
        assert_eq!(png_size(&out), (50, 40));
        // fail closed: a missing layer picture, a bad colour or no size
        for spec in [
            json!({ "width": 10, "height": 10, "layers": [{ "image": path("missing.png"), "x": 0, "y": 0, "width": 5, "height": 5 }] }),
            json!({ "width": 10, "height": 10, "layers": [{ "fill": "nope", "x": 0, "y": 0, "width": 5, "height": 5 }] }),
            json!({ "width": 0, "height": 10, "layers": [] }),
        ] {
            assert_eq!(
                call_ok(
                    "bug_report_compose_capture",
                    json!({ "spec": spec, "path": path("x.png") })
                ),
                json!(false)
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Problem melden (#301): the sanitizer through the bridge, the vault's payee names and
    /// the issue URL. No network: the URL is only built, never opened.
    #[test]
    fn bug_report_calls() {
        let text = call_ok(
            "sanitize_report_text",
            json!({ "text": "Überweisung an Erika Mustermann (DE89370400440532013000) über 1.234,56 € abgelehnt\nZeile 2",
                    "known_terms": ["Erika Mustermann"] }),
        );
        let text = text.as_str().unwrap();
        for leak in ["Erika", "DE89", "0532013000", "1.234,56"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        assert!(
            text.contains("[REDACTED]") && text.ends_with("\nZeile 2"),
            "{text}"
        );

        let path =
            std::env::temp_dir().join(format!("girocrab-report-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let names = dispatch_vault(&v, "counterparty_names", &json!({ "limit": 3 }))
            .unwrap()
            .unwrap();
        let names = names.as_array().unwrap();
        assert!(!names.is_empty() && names.len() <= 3, "{names:?}");
        let terms = crate::bug_report::known_terms(
            &v,
            &names
                .iter()
                .map(|n| n.as_str().unwrap().to_string())
                .collect::<Vec<_>>(),
            &girocrab_core::bank_catalog(),
        )
        .unwrap();
        assert!(!terms.is_empty());
        let prepared = crate::bug_report::prepare(Some(&v), true, true);
        assert_eq!(prepared["log_unavailable"], json!(false));
        assert!(prepared["text"].as_str().unwrap().starts_with("GiroCrab "));
        let url = call_ok(
            "bug_report_issue_url",
            json!({ "info": prepared["info"], "log": ["2026-11-14 10:00 · FinTS · manual · error · +1"],
                    "with_screenshot": true }),
        );
        let url = url.as_str().unwrap();
        assert!(url.starts_with("https://github.com/GiroCrab/GiroCrab/issues/new?title="));
        assert!(url.contains("%2B1") && !url.contains('+'), "{url}");
        drop(v);
        let _ = std::fs::remove_file(path);
    }

    /// Calls of the features since v0.7.0 (Geplant, Daueraufträge, Lastschriften, Tags,
    /// Anlageklassen, Seitenleisten-Zähler) on the seeded demo vault.
    #[test]
    fn feature_calls_since_v070() {
        let path =
            std::env::temp_dir().join(format!("girocrab-feat-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![9; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        // Seitenleiste: counters and the filtered category tree
        assert!(call("count_planned_payments", json!({})).is_u64());
        assert!(call("count_active_mandates", json!({})).as_u64().unwrap() > 0);
        let cats = call(
            "list_categories_filtered",
            json!({ "date_from": null, "date_to": null, "account_ids": [], "checked": null,
                    "direction": "All" }),
        );
        let cat = cats.as_array().unwrap()[0]["id"].clone();
        assert!(
            call(
                "category_history_by_unit",
                json!({ "category_id": cat, "account_ids": [], "date_from": null, "date_to": null,
                    "key_length": 7 }),
            )
            .is_array()
        );
        // Geplant
        let range = json!({ "from": null, "to": null, "account_ids": [] });
        assert!(call("list_planned_payments", range.clone()).is_array());
        assert!(call("planned_payment_totals", range)["count"].is_u64());
        // Daueraufträge
        let orders = call("list_standing_orders", json!({ "account_ids": [] }));
        assert!(
            !orders.as_array().unwrap().is_empty(),
            "demo standing orders"
        );
        let acc = orders[0]["account_id"].clone();
        let limits = call(
            "standing_order_limits",
            json!({ "account_id": acc, "action": "Create" }),
        );
        assert!(limits.is_null() || limits.is_object());
        // Lastschriften / Mandate
        let mandates = call("list_mandates", json!({ "account_id": null }));
        let first = mandates[0].clone();
        let giro = first["account_id"].clone();
        assert_eq!(
            call("creditor_id", json!({ "account_id": giro })),
            json!("DE98ZZZ09999999999")
        );
        assert_eq!(
            call("suggested_creditor_id", json!({})),
            json!("DE98ZZZ09999999999")
        );
        assert!(call("mandate_bookings", json!({ "mandate_id": first["id"] })).is_array());
        assert!(call("open_mandate_returns", json!({ "account_id": null })).is_array());
        let csv = call("export_mandates_csv", json!({ "account_id": giro }));
        assert!(csv.as_str().unwrap().contains("M-2024-001"));
        let parsed = call_ok("parse_mandate_csv", json!({ "text": csv }));
        assert_eq!(
            parsed["rows"].as_array().unwrap().len(),
            mandates.as_array().unwrap().len()
        );
        let saved = call(
            "save_mandate",
            json!({ "id": null, "input": { "account_id": giro, "debtor_name": "Testverein",
                "debtor_iban": "DE02120300000000202051", "debtor_bic": "", "reference": "WP0-1",
                "signed_date": "2025-01-02", "scheme": "Core", "one_off": false,
                "default_amount_cents": 500, "default_purpose": "Beitrag", "note": "",
                "active": true } }),
        );
        assert_eq!(saved["reference"], "WP0-1");
        call("delete_mandate", json!({ "id": saved["id"] }));
        // Tags: create, assign, list, clear, rename, delete
        let booking = call(
            "list_transactions",
            json!({ "filter": {
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 1, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": false, "tag_ids": [], "untagged_only": false } }),
        )["transactions"][0]["id"]
            .clone();
        let tag = call(
            "create_tag",
            json!({ "name": "Testlauf", "color_hex": "#FF9500" }),
        );
        let changed = call(
            "add_tag_to_bookings",
            json!({ "booking_ids": [booking], "tag_id": tag["id"] }),
        );
        assert_eq!(changed, json!([booking]));
        let listed = call("list_tags", json!({}));
        let row = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == tag["id"])
            .cloned()
            .unwrap();
        assert_eq!(
            (row["name"].clone(), row["booking_count"].clone()),
            (json!("Testlauf"), json!(1))
        );
        call(
            "set_booking_tags",
            json!({ "booking_id": booking, "tag_ids": [] }),
        );
        call("rename_tag", json!({ "id": tag["id"], "name": "Reise" }));
        let listed = call("list_tags", json!({}));
        let row = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == tag["id"])
            .unwrap();
        assert_eq!(
            (row["name"].clone(), row["booking_count"].clone()),
            (json!("Reise"), json!(0))
        );
        call("delete_tag", json!({ "id": tag["id"] }));
        // Anlageklassen
        for a in call("list_accounts", json!({})).as_array().unwrap() {
            assert!(call("classified_assets", json!({ "account_id": a["id"] })).is_array());
        }
        // Sammelüberweisung: CSV import (free function)
        let batch = call_ok(
            "parse_batch_csv",
            json!({ "text": "Name;IBAN;Betrag;Verwendungszweck\nMia Beispiel;DE89370400440532013000;12,50;Test\n" }),
        );
        assert_eq!(batch["rows"].as_array().unwrap().len(), 1, "{batch}");
        // … from a file in Windows-1252 (spreadsheet export): „ü“ survives
        let csv = std::env::temp_dir().join(format!("girocrab-batch-{}.csv", std::process::id()));
        std::fs::write(
            &csv,
            b"Name;IBAN;Betrag;Verwendungszweck\nJ\xfcrgen M\x80ller;DE89370400440532013000;12,50;Beitrag\n",
        )
        .unwrap();
        let read = call_ok(
            "read_batch_csv",
            json!({ "path": format!("file://{}", csv.display()) }),
        );
        assert_eq!(read["rows"][0]["name"], json!("Jürgen M€ller"), "{read}");
        let _ = std::fs::remove_file(&csv);
        // Lastschriften: member list from a file in Windows-1252
        let csv =
            std::env::temp_dir().join(format!("girocrab-mandates-{}.csv", std::process::id()));
        std::fs::write(
            &csv,
            b"Name;IBAN;Mandatsreferenz;Datum\nJ\xfcrgen Beispiel;DE89370400440532013000;M-1;01.02.2025\n",
        )
        .unwrap();
        let read = call_ok(
            "read_mandate_csv",
            json!({ "path": format!("file://{}", csv.display()) }),
        );
        assert_eq!(
            read["rows"][0]["debtor_name"],
            json!("Jürgen Beispiel"),
            "{read}"
        );
        let _ = std::fs::remove_file(&csv);
        drop(v);
        let _ = std::fs::remove_file(path);
    }

    /// Calls that use the vault slots: backup of the own vault (write, change, restore)
    /// and a batch transfer session in the registry.
    #[test]
    fn backup_round_trip_and_payment_sessions() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("girocrab-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = Vault::open(dir.join("own.girocrab").display().to_string(), vec![7; 32]).unwrap();
        v.seed_demo_data().unwrap();
        *VAULT.lock().unwrap() = Some(v.clone());
        *OWN.lock().unwrap() = Some(v.clone());
        let backup = dir.join("sicherung.girocrab");
        let refund_fixture = crate::refunds::seed(&v, &json!({})).unwrap();
        let refund_pin = pin_refund_target(&v);
        call_ok(
            "write_backup",
            json!({ "dest_path": format!("file://{}", backup.display()), "password": "geheim1234" }),
        );
        assert!(backup.exists());
        let tag = call_ok(
            "create_tag",
            json!({ "name": "Nach Sicherung", "color_hex": "" }),
        );
        let wrong: Value = serde_json::from_str(&call_json(
            "restore_backup",
            &json!({ "backup_path": backup.display().to_string(), "password": "falsch" })
                .to_string(),
        ))
        .unwrap();
        assert!(wrong.get("err").is_some(), "wrong password must be refused");
        // a failed restore may have replaced data too: the earlier pin is gone
        let fresh_pin = pin_refund_target(&v);
        assert_ne!(fresh_pin, refund_pin);
        call_ok(
            "restore_backup",
            json!({ "backup_path": backup.display().to_string(), "password": "geheim1234" }),
        );
        assert_ne!(pin_refund_target(&v), fresh_pin);
        let mut args = json!({"action":"link", "vault_identity":fresh_pin,
            "refund_id":refund_fixture["refund"], "refund_part":refund_fixture["part"],
            "original_id":refund_fixture["original"], "original_part":""});
        assert!(dispatch_vault(&v, "edit_refund", &args).unwrap().is_err());
        args["vault_identity"] = json!(pin_refund_target(&v));
        assert!(dispatch_vault(&v, "edit_refund", &args).unwrap().is_ok());
        let demo = Vault::open(
            dir.join("other.girocrab").display().to_string(),
            vec![7; 32],
        )
        .unwrap();
        let demo_pin = pin_refund_target(&demo);
        call_ok(
            "restore_backup",
            json!({ "backup_path": backup.display().to_string(), "password": "geheim1234" }),
        );
        assert_eq!(pin_refund_target(&demo), demo_pin);
        let tags = call_ok("list_tags", json!({}));
        assert!(
            !tags
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["id"] == tag["id"]),
            "restored vault is the backed-up one"
        );
        // Sammelüberweisung on the demo FinTS account: a TransferSession in the registry
        let mut session = None;
        for a in call_ok("list_accounts", json!({})).as_array().unwrap() {
            let r: Value = serde_json::from_str(&call_json(
                "begin_batch_transfer",
                &json!({ "request": { "account_id": a["id"], "batch_booking": true,
                    "execution_date": null, "payments": [{ "name": "Mia Beispiel",
                    "iban": "DE89370400440532013000", "bic": null, "amount_cents": 1250,
                    "purpose": "Test" }] }, "secret": "", "demo": true })
                .to_string(),
            ))
            .unwrap();
            if let Some(id) = r["ok"].as_u64() {
                session = Some(id);
                break;
            }
        }
        let id = session.expect("a demo account accepts a batch transfer");
        assert!(crate::sessions::get(id).is_ok());
        crate::sessions::remove(id);
        *VAULT.lock().unwrap() = None;
        *OWN.lock().unwrap() = None;
        drop(v);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Tags verwalten (#228, TagManager.qml): colour, order, rename, merge, delete with the
    /// argument names the QML sends.
    #[test]
    fn tag_management_calls() {
        let path =
            std::env::temp_dir().join(format!("girocrab-tags-{}.girocrab", std::process::id()));
        let v = Vault::open(path.display().to_string(), vec![5; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let row = |id: &Value| {
            call("list_tags", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == *id)
                .cloned()
        };
        let bookings = call(
            "list_transactions",
            json!({ "filter": {
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 2, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": false, "tag_ids": [], "untagged_only": false } }),
        )["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["id"].clone())
            .collect::<Vec<_>>();
        let a = call(
            "create_tag",
            json!({ "name": "Verwaltet A", "color_hex": "" }),
        );
        let b = call(
            "create_tag",
            json!({ "name": "Verwaltet B", "color_hex": "" }),
        );
        call(
            "add_tag_to_bookings",
            json!({ "booking_ids": [bookings[0]], "tag_id": a["id"] }),
        );
        call(
            "add_tag_to_bookings",
            json!({ "booking_ids": [bookings[1]], "tag_id": b["id"] }),
        );
        call(
            "set_tag_color",
            json!({ "id": a["id"], "color_hex": "#16A085" }),
        );
        assert_eq!(row(&a["id"]).unwrap()["color_hex"], json!("#16A085"));
        // reorder: B first
        let mut ids: Vec<Value> = call("list_tags", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].clone())
            .filter(|id| *id != b["id"])
            .collect();
        ids.insert(0, b["id"].clone());
        call("reorder_tags", json!({ "ids": ids }));
        assert_eq!(call("list_tags", json!({}))[0]["id"], b["id"]);
        // a case-only rename is allowed
        call(
            "rename_tag",
            json!({ "id": a["id"], "name": "verwaltet a" }),
        );
        assert_eq!(row(&a["id"]).unwrap()["name"], json!("verwaltet a"));
        // merge B into A: A carries both bookings, B is gone
        call(
            "merge_tag_into",
            json!({ "source": b["id"], "target": a["id"] }),
        );
        assert!(row(&b["id"]).is_none());
        assert_eq!(row(&a["id"]).unwrap()["booking_count"], json!(2));
        call("delete_tag", json!({ "id": a["id"] }));
        assert!(row(&a["id"]).is_none());
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// Tag-Filter und Auswertung (#778, TagFilter.qml / TagManagerSheet.qml): the list filter's
    /// `tag_ids` (AND) and `untagged_only`, `tag_totals` per tag plus „Ohne Tag“, and
    /// `tag_account_counts`, whose own rows add up to the tag's booking count.
    #[test]
    fn tag_filter_calls() {
        let path = std::env::temp_dir().join(format!(
            "girocrab-tagfilter-{}.girocrab",
            std::process::id()
        ));
        let v = Vault::open(path.display().to_string(), vec![6; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let filter = |tag_ids: Value, untagged: bool| {
            json!({
            "account_ids": [], "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 0, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": false, "tag_ids": tag_ids, "untagged_only": untagged })
        };
        let count = |f: Value| {
            call("list_transactions", json!({ "filter": f }))["transactions"]
                .as_array()
                .unwrap()
                .len() as u64
        };
        let tags = call("list_tags", json!({}));
        let used: Vec<Value> = tags
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["booking_count"].as_u64().unwrap() > 0)
            .cloned()
            .collect();
        assert!(used.len() >= 2, "demo has tagged bookings");
        let first = &used[0];
        let all = count(filter(json!([]), false));
        let tagged = count(filter(json!([first["id"]]), false));
        assert_eq!(json!(tagged), first["booking_count"]);
        let untagged = count(filter(json!([]), true));
        assert!(untagged > 0 && untagged < all);
        // several tags: only bookings carrying all of them
        let both = count(filter(json!([used[0]["id"], used[1]["id"]]), false));
        assert!(both <= tagged);
        // totals ignore the filter's own tag choice
        let totals = call(
            "tag_totals",
            json!({ "filter": filter(json!([first["id"]]), true) }),
        );
        let rows = totals.as_array().unwrap();
        let of = |id: &Value| rows.iter().find(|r| r["tag_id"] == *id).cloned();
        let row = of(&first["id"]).unwrap();
        assert_eq!(row["booking_count"], first["booking_count"]);
        assert!(row["sum_cents"].is_i64());
        assert_eq!(of(&Value::Null).unwrap()["booking_count"], json!(untagged));
        // per account: own rows add up to the tag's count, linked loans come extra
        let accounts = call("tag_account_counts", json!({ "tag_id": first["id"] }));
        let own: u64 = accounts
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["linked"] == json!(false))
            .map(|r| r["booking_count"].as_u64().unwrap())
            .sum();
        assert_eq!(json!(own), first["booking_count"]);
        assert!(accounts[0]["account_id"].is_i64());
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// Buchungsliste (#357, #577, ListFilters.qml / ListBalances.qml): the amount range narrows the
    /// list (absolute amounts), the category sums and the „Ohne Kategorie“ count alike;
    /// `with_balances` brings the running and end-of-day balances; offline account ids (#815).
    #[test]
    fn booking_list_filter_calls() {
        let path = std::env::temp_dir().join(format!(
            "girocrab-listfilter-{}.girocrab",
            std::process::id()
        ));
        let v = Vault::open(path.display().to_string(), vec![4; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let call = |m: &str, a: Value| {
            dispatch_vault(&v, m, &a)
                .unwrap()
                .unwrap_or_else(|e| panic!("{m}: {e}"))
        };
        let filter = |accounts: Value, min: Value, max: Value, balances: bool| {
            json!({
            "account_ids": accounts, "category_id": null, "include_subcategories": true,
            "uncategorized_only": false, "search": null, "date_from": null, "date_to": null,
            "limit": 0, "offset": 0, "scope": "All", "merchant_key": null, "direction": "All",
            "checked": null, "whole_days": true, "amount_min_cents": min,
            "amount_max_cents": max, "with_balances": balances })
        };
        let page = |f: Value| call("list_transactions", json!({ "filter": f }));
        let all = page(filter(json!([]), Value::Null, Value::Null, false));
        let total = all["transactions"].as_array().unwrap().len();
        let ranged = page(filter(json!([]), json!(1000), json!(5000), false));
        let rows = ranged["transactions"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() < total);
        assert!(rows.iter().all(|b| {
            let c = b["amount_cents"].as_i64().unwrap().abs();
            (1000..=5000).contains(&c)
        }));
        assert_eq!(
            call(
                "count_transactions",
                json!({ "filter": filter(json!([]), json!(1000), json!(5000), false) })
            ),
            json!(rows.len())
        );
        // category sums follow the amount range
        let cats = |min: Value, max: Value| {
            call(
                "list_categories_filtered_amount",
                json!({ "date_from": null, "date_to": null, "account_ids": [], "checked": null,
                        "direction": "All", "amount_min_cents": min, "amount_max_cents": max,
                        "tag_ids": [], "untagged_only": false }),
            )
        };
        let open = cats(Value::Null, Value::Null);
        assert_eq!(
            open,
            call(
                "list_categories_filtered",
                json!({ "date_from": null, "date_to": null, "account_ids": [], "checked": null,
                        "direction": "All" }),
            )
        );
        let narrow = cats(json!(1000), json!(5000));
        assert_eq!(
            narrow.as_array().unwrap().len(),
            open.as_array().unwrap().len()
        );
        assert_ne!(narrow, open);
        // running balances of one account: one per booked row, plus end-of-day balances
        let acc = all["transactions"][0]["account_id"].clone();
        let with = page(filter(json!([acc]), Value::Null, Value::Null, true));
        assert!(!with["running_balances"].as_array().unwrap().is_empty());
        assert!(with["running_balances"][0]["balance_cents"].is_i64());
        assert!(with["day_balances"][0]["date"].is_string());
        let without = page(filter(json!([acc]), Value::Null, Value::Null, false));
        assert!(without["running_balances"].as_array().unwrap().is_empty());
        assert!(call("list_offline_account_ids", json!({})).is_array());
        drop(v);
        let _ = std::fs::remove_file(&path);
    }

    /// Kontoeinstellungen › Bank in der Seitenleiste (#1467): an own name (trimmed),
    /// hidden (`""`) and back to the bank name (`null`); `bank_name` stays as it was.
    #[test]
    fn account_bank_label_calls() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let account = |id: &Value| {
            call_ok("list_accounts", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .find(|a| &a["id"] == id)
                .cloned()
                .unwrap()
        };
        let id = call_ok("list_accounts", json!({}))[0]["id"].clone();
        let bank = account(&id)["bank_name"].clone();
        assert_eq!(
            account(&id)["bank_label"],
            Value::Null,
            "the bank name by default"
        );
        call_ok(
            "set_account_bank_label",
            json!({ "account_id": id, "label": "  Haushalt " }),
        );
        let a = account(&id);
        assert_eq!(a["bank_label"], "Haushalt");
        assert_eq!(a["bank_name"], bank);
        call_ok(
            "set_account_bank_label",
            json!({ "account_id": id, "label": "" }),
        );
        assert_eq!(account(&id)["bank_label"], "", "hidden");
        call_ok(
            "set_account_bank_label",
            json!({ "account_id": id, "label": null }),
        );
        let a = account(&id);
        assert_eq!(a["bank_label"], Value::Null, "the bank name again");
        assert_eq!(a["bank_name"], bank);
        let r: Value = serde_json::from_str(&call_json(
            "set_account_bank_label",
            &json!({ "account_id": -1, "label": null }).to_string(),
        ))
        .unwrap();
        assert!(r.get("err").is_some(), "unknown account");
    }

    /// Zeitraum beim ersten Abruf (#1043): AddBankSheet and ConnectionEditSheet
    /// request a full fetch, read it back and call it off with the JSON
    /// AppModel.qml sends (`HistoryRange`: "Maximum" or {"Days":{"days":n}}).
    #[test]
    fn full_history_calls() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let id = call_ok("list_bank_connections", json!({}))[0]["id"].clone();
        let pending = || {
            call_ok(
                "pending_full_history",
                json!({ "connection_id": id.clone() }),
            )
        };
        call_ok(
            "request_full_history",
            json!({ "connection_id": id, "range": "Maximum" }),
        );
        assert_eq!(pending(), json!("Maximum"));
        call_ok(
            "request_full_history",
            json!({ "connection_id": id, "range": { "Days": { "days": 365 } } }),
        );
        assert_eq!(pending(), json!({ "Days": { "days": 365 } }));
        call_ok("cancel_full_history", json!({ "connection_id": id }));
        assert_eq!(pending(), Value::Null);
        let r: Value = serde_json::from_str(&call_json(
            "request_full_history",
            &json!({ "connection_id": -1, "range": "Maximum" }).to_string(),
        ))
        .unwrap();
        assert!(r.get("err").is_some(), "unknown login");
    }

    #[test]
    fn parse_key_accepts_base64_and_hex() {
        assert_eq!(
            crate::vault_key::parse_key(&"ab".repeat(32)).unwrap().len(),
            32
        );
        assert!(crate::vault_key::parse_key("AAAA").is_err());
    }

    /// Mitteilungen: switched off (or checked recently) no request is made; a stored
    /// file that does not verify is no document. No network in tests.
    #[test]
    fn announcements_calls() {
        let off = call_ok(
            "announcements_refresh",
            json!({ "enabled": false, "force": true, "last_check_ms": null }),
        );
        assert_eq!(off, json!({ "fetched": false }));
        let fresh = call_ok(
            "announcements_refresh",
            json!({ "enabled": true, "force": false, "last_check_ms": now_ms() }),
        );
        assert_eq!(fresh, json!({ "fetched": false }));
        assert_eq!(
            call_ok(
                "announcements_load",
                json!({ "json": "e30=", "signature": "" })
            ),
            Value::Null
        );
        assert_eq!(call_ok("announcements_load", json!({})), Value::Null);
    }

    fn now_ms() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as f64
    }

    /// „Historie neu aufbauen …“: resets a Trade Republic login, refuses other logins, and a
    /// reset confirmed before another vault came to the front (CodeRabbit #2454).
    #[test]
    fn reset_trade_republic_history_call() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let connections = call_ok("list_bank_connections", json!({}));
        let id_of = |kind: &str| {
            connections
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["connector"] == json!(kind))
                .unwrap()["id"]
                .clone()
        };
        let identity = call_ok("refund_vault_identity", json!({}));
        let reset = |id: &Value| -> Value {
            serde_json::from_str(&call_json(
                "reset_trade_republic_history",
                &json!({ "connection_id": id, "vault_identity": identity }).to_string(),
            ))
            .unwrap()
        };
        let tr = id_of("TradeRepublic");
        assert!(reset(&tr)["err"].is_null(), "{}", reset(&tr));
        assert!(reset(&id_of("VolksbankKasselGoettingen"))["err"].is_string());
        // confirmed before another vault came to the front: refused there
        call_ok("open_demo", json!({}));
        assert!(reset(&tr)["err"].is_string(), "a stale reset is refused");
    }

    /// Konten › „Mögliche Doppel …“ (#1497, #2576): a booking entered twice is offered as a
    /// pair; dismiss and merge act only on the vault the pairs were loaded from.
    #[test]
    fn possible_duplicates_calls() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // a fresh demo vault with an offline account; the booking is entered with `purpose`
        let open = || {
            call_ok("open_demo", json!({}));
            call_ok(
                "create_offline_account",
                json!({ "name": "Kasse", "kind": "Cash", "currency": "", "opening_cents": 0 }),
            )
        };
        let add = |account: &Value, purpose: &str| {
            call_ok(
                "save_manual_booking",
                json!({ "account_id": account, "booking_id": null, "setup": {
                    "booking_date": "2026-11-01", "amount_cents": -350, "counterparty": "Bäcker",
                    "purpose": purpose, "category_id": null, "note": "" } }),
            )
        };
        let pairs = |account: &Value| -> Vec<Value> {
            let all = call_ok("possible_duplicates", json!({}));
            let all = all.as_array().unwrap();
            all.iter()
                .filter(|p| &p["account_id"] == account)
                .cloned()
                .collect()
        };
        let act = |method: &str, pair: &Value, identity: &Value| -> Value {
            serde_json::from_str(&call_json(
                method,
                &json!({ "bank_booking_id": pair["bank"]["booking_id"],
                         "imported_booking_id": pair["imported"]["booking_id"],
                         "keep_bank": true, "vault_identity": identity })
                .to_string(),
            ))
            .unwrap()
        };
        let account = open();
        let (a, b) = (add(&account, "Brötchen"), add(&account, "Brötchen"));
        let found = pairs(&account);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["kind"], json!("Bank"));
        let ids = [
            &found[0]["bank"]["booking_id"],
            &found[0]["imported"]["booking_id"],
        ];
        assert!(ids.contains(&&a) && ids.contains(&&b));
        // loaded before another vault came to the front: refused there
        let stale = call_ok("refund_vault_identity", json!({}));
        let account = open();
        add(&account, "Brötchen");
        add(&account, "Brötchen");
        let pair = pairs(&account).remove(0);
        assert!(act("dismiss_possible_duplicate", &pair, &stale)["err"].is_string());
        assert!(act("merge_possible_duplicate", &pair, &stale)["err"].is_string());
        assert_eq!(pairs(&account).len(), 1, "a stale request changes nothing");
        let identity = call_ok("refund_vault_identity", json!({}));
        assert!(act("dismiss_possible_duplicate", &pair, &identity)["err"].is_null());
        assert!(
            pairs(&account).is_empty(),
            "a dismissed pair is not offered again"
        );
        add(&account, "Kaffee");
        add(&account, "Kaffee");
        let pair = pairs(&account).remove(0);
        assert!(act("merge_possible_duplicate", &pair, &identity)["err"].is_null());
        assert!(pairs(&account).is_empty(), "merged into one booking");
    }

    /// Cashflow › a bar's bookings (#2272): their contributions add up to the bar of the card.
    #[test]
    fn cashflow_bookings_match_the_bars() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let bars = call_ok(
            "cashflow_by_period",
            json!({ "granularity": "Month", "count": 6, "account_ids": null }),
        );
        let mut checked = 0;
        for bar in bars.as_array().unwrap() {
            for (income, field) in [(true, "income_cents"), (false, "expense_cents")] {
                let cents = bar[field].as_i64().unwrap();
                if cents == 0 {
                    continue;
                }
                let rows = call_ok(
                    "cashflow_bookings",
                    json!({ "granularity": "Month", "period_key": bar["key"], "income": income,
                            "account_ids": null }),
                );
                let sum: i64 = rows
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["contribution_cents"].as_i64().unwrap())
                    .sum();
                assert_eq!(sum, cents, "{} {field}", bar["key"]);
                assert!(rows[0]["booking"]["id"].is_i64());
                checked += 1;
            }
        }
        assert!(checked > 1, "the demo has bars to check");
    }

    /// `with_pinned_vault` keeps the pin locked while the write runs, so a restore (which takes the
    /// pin first and then ends it) waits for the write; after another activation the old identity
    /// is refused (CodeRabbit #2891).
    #[test]
    fn pinned_write_holds_the_pin() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        call_ok("open_demo", json!({}));
        let identity = call_ok("refund_vault_identity", json!({}));
        let identity = identity.as_str().unwrap();
        let v = vault().unwrap();
        let mut ran = false;
        with_pinned_vault(&v, identity, || {
            assert!(
                REFUND_TARGET.try_lock().is_err(),
                "a restore cannot end the pin while the write runs"
            );
            ran = true;
            ok(())
        })
        .unwrap();
        assert!(ran);
        assert!(REFUND_TARGET.try_lock().is_ok(), "released after the write");
        call_ok("open_demo", json!({}));
        let refused = with_pinned_vault(&vault().unwrap(), identity, || {
            panic!("a write with the old identity must not run")
        });
        assert!(refused.is_err());
    }

    /// Einstellungen › Analyse (#136, AppModel+LocalApi.swift): the socket starts only for the
    /// own vault while it is shown, switched on and with a key; it answers with that key in
    /// `$XDG_RUNTIME_DIR` (folder 0700, socket 0600) and closes for the demo, when switched
    /// off (which revokes the key) and on lock.
    #[test]
    fn local_api_socket_round_trip() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::fs::PermissionsExt;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        struct Cleanup {
            run: std::path::PathBuf,
            saved_xdg: Option<std::ffi::OsString>,
            saved_flatpak: Option<std::ffi::OsString>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                crate::local_api::stop();
                *VAULT.lock().unwrap() = None;
                *OWN.lock().unwrap() = None;
                set_env("XDG_RUNTIME_DIR", self.saved_xdg.as_ref());
                set_env("FLATPAK_ID", self.saved_flatpak.as_ref());
                let _ = std::fs::remove_dir_all(&self.run);
            }
        }
        // short: sun_path holds 108 bytes
        let run = (0u32..)
            .map(|n| std::path::PathBuf::from(format!("/tmp/gcl-{}-{n}", std::process::id())))
            .find(|p| match std::fs::create_dir(p) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(e) => panic!("runtime dir {}: {e}", p.display()),
            })
            .expect("exclusive runtime dir");
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _guard = Cleanup {
            run: run.clone(),
            saved_xdg: std::env::var_os("XDG_RUNTIME_DIR"),
            saved_flatpak: std::env::var_os("FLATPAK_ID"),
        };
        set_env("XDG_RUNTIME_DIR", Some(&run));
        set_env("FLATPAK_ID", Option::<&str>::None);
        let socket = run.join("girocrab/girocrab.sock");
        let v = Vault::open(run.join("own.girocrab").display().to_string(), vec![9; 32]).unwrap();
        v.seed_demo_data().unwrap();
        let request = |token: &str, method: &str| -> Value {
            let mut s = std::os::unix::net::UnixStream::connect(&socket).unwrap();
            writeln!(s, "{}", json!({ "v": 1, "token": token, "method": method })).unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };

        // nothing for the demo (own vault not in front)
        call_ok("open_demo", json!({}));
        *OWN.lock().unwrap() = Some(v.clone());
        let demo: Value = serde_json::from_str(&call_json("local_api_reconcile", "{}")).unwrap();
        assert!(demo.get("err").is_some(), "never the demo: {demo}");
        *VAULT.lock().unwrap() = Some(v.clone());

        let state = call_ok("local_api_reconcile", json!({}))["state"].clone();
        assert_eq!(state["running"], json!(false), "off by default");
        assert_eq!(state["scope"]["enabled"], json!(false));
        assert_eq!(state["socket_path"], json!(socket.display().to_string()));
        let account = call_ok("list_accounts", json!({}))[0]["id"].clone();
        let mut scope = state["scope"].clone();
        scope["enabled"] = json!(true);
        scope["account_ids"] = json!([account]);
        let r = call_ok("set_local_api_scope", json!({ "scope": scope }));
        assert_eq!(r["error"], Value::Null);
        assert_eq!(r["state"]["running"], json!(false), "no key yet");
        let r = call_ok("create_local_api_token", json!({}));
        let token = r["value"].as_str().unwrap().to_string();
        assert!(token.starts_with("gcapi_"));
        assert_eq!(r["state"]["running"], json!(true), "{r}");
        assert_eq!(
            r["state"]["scope"]["token_sha256"].as_str().unwrap().len(),
            64
        );
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&run.join("girocrab")), 0o700);
        assert_eq!(mode(&socket), 0o600);

        let info = request(&token, "info");
        assert!(info.get("result").is_some(), "{info}");
        let accounts = request(&token, "accounts");
        assert_eq!(
            accounts["result"].as_array().map(Vec::len),
            Some(1),
            "{accounts}"
        );
        assert_eq!(
            request("gcapi_wrong", "info")["error"]["code"],
            json!("unauthorized")
        );
        // in process, without a key
        let inproc: Value = serde_json::from_str(
            call_ok(
                "local_api_request",
                json!({ "request": r#"{"v":1,"method":"info"}"# }),
            )
            .as_str()
            .unwrap(),
        )
        .unwrap();
        assert!(inproc.get("result").is_some(), "{inproc}");
        // the entry for an MCP client names this socket
        let config = call_ok("local_api_client_config", json!({ "token": null }));
        if let Some(c) = config.as_str() {
            assert!(c.contains(&socket.display().to_string()) && c.contains("gcapi_…"));
            // „Verbindung testen“ with a built helper (`cargo build -p girocrab-mcp`)
            let check = call_ok("local_api_check", json!({ "token": token }));
            assert_eq!(check["result"], json!("works"), "{check}");
            let check = call_ok("local_api_check", json!({ "token": null }));
            assert_eq!(check["result"], json!("reachableWithoutKey"), "{check}");
            let check = call_ok("local_api_check", json!({ "token": "gcapi_wrong" }));
            assert_eq!(check["result"], json!("keyRejected"), "{check}");
        }

        // the demo in front closes the socket and removes its file
        call_ok("open_demo", json!({}));
        assert!(!socket.exists(), "closed for the demo");
        *VAULT.lock().unwrap() = Some(v.clone());
        assert_eq!(
            call_ok("local_api_reconcile", json!({}))["state"]["running"],
            json!(true)
        );
        assert!(socket.exists());

        // switching off revokes the key (#811)
        let mut off = call_ok("local_api_scope", json!({}));
        off["enabled"] = json!(false);
        let r = call_ok("set_local_api_scope", json!({ "scope": off }));
        assert_eq!(r["state"]["running"], json!(false));
        assert_eq!(r["state"]["scope"]["token_sha256"], json!(""));
        assert!(!socket.exists());
        let mut on = r["state"]["scope"].clone();
        on["enabled"] = json!(true);
        let r = call_ok("set_local_api_scope", json!({ "scope": on }));
        assert_eq!(
            r["state"]["running"],
            json!(false),
            "back on needs a new key"
        );

        // lock closes it as well
        let token = call_ok("create_local_api_token", json!({}))["value"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(request(&token, "info")["v"], json!(1));
        call_ok("lock", json!({}));
        assert!(!socket.exists(), "closed on lock");
        assert!(std::os::unix::net::UnixStream::connect(&socket).is_err());

        drop(v);
    }

    /// Depot logos (#2231): the core's issuer or company domain reaches QML, none is guessed.
    #[test]
    fn security_logo_domain_names_issuer_or_nothing() {
        let domain = |isin: &str, wkn: &str, name: &str| {
            call_ok(
                "security_logo_domain",
                json!({"isin": isin, "wkn": wkn, "name": name}),
            )
        };
        assert_eq!(
            domain("IE00B4L5Y983", "", "Fondsname der Bank"),
            json!("ishares.com")
        );
        assert_eq!(domain("", "716460", "716460"), json!("sap.com"));
        assert_eq!(domain("", "", "Eigenes Gemälde"), json!(null));
    }

    /// Bank logos in the sidebar (#2614): an account's bank from its connector or its IBAN,
    /// nothing for a bank the core does not know.
    #[test]
    fn institution_domain_from_connector_or_iban() {
        let domain = |connector: Value, kind: &str, iban: &str| {
            call_ok(
                "institution_domain",
                json!({"connector": connector, "kind": kind, "iban": iban, "bank_name": ""}),
            )
        };
        assert_eq!(
            domain(json!("TradeRepublic"), "Brokerage", ""),
            json!("traderepublic.com")
        );
        assert_eq!(domain(json!(null), "Checking", ""), json!(null));
    }
}

/// Dev helper: `GIROCRAB_FIXTURE_DIR=<dir> cargo test -- --ignored make_dev_vault`
/// writes a seeded `tresor-dev.girocrab` (dev key) for UI tests of the own vault.
#[cfg(test)]
#[test]
#[ignore]
fn make_dev_vault() {
    let dir = std::path::PathBuf::from(
        std::env::var("GIROCRAB_FIXTURE_DIR").expect("GIROCRAB_FIXTURE_DIR"),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let v = Vault::open(
        dir.join("tresor-dev.girocrab").display().to_string(),
        vec![0x42; 32],
    )
    .unwrap();
    v.seed_demo_data().unwrap();
    v.checkpoint().unwrap();
}

/// `GIROCRAB_FIXTURE_DIR=… cargo test -q make_big_dev_vault -- --ignored`
/// writes a large `tresor-dev.girocrab` (dev key) with invented data in the size of
/// a real MoneyMoney archive: 8 accounts, ~7000 bookings, 240 categories. For
/// performance checks of the UI with many accounts, bookings and categories.
#[cfg(test)]
#[test]
#[ignore]
fn make_big_dev_vault() {
    let dir = std::path::PathBuf::from(
        std::env::var("GIROCRAB_FIXTURE_DIR").expect("GIROCRAB_FIXTURE_DIR"),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tresor-dev.girocrab");
    let _ = std::fs::remove_file(&path);
    let v = Vault::open(path.display().to_string(), vec![0x42; 32]).unwrap();
    let mains = [
        "Haushalt",
        "Wohnen",
        "Mobilität",
        "Freizeit",
        "Gesundheit",
        "Versicherungen",
        "Steuern",
        "Kinder",
        "Reisen",
        "Einkommen",
        "Sparen",
        "Technik",
    ];
    let names = [
        "REWE Markt",
        "EDEKA",
        "Stadtwerke",
        "Deutsche Bahn",
        "Apotheke",
        "Allianz",
        "Finanzamt",
        "Kita Sonnenschein",
        "Lufthansa",
        "Arbeitgeber GmbH",
        "ETF Sparplan",
        "MediaMarkt",
    ];
    let mut seed: u64 = 7;
    let mut rnd = |m: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % m
    };
    for acc in 0..8 {
        let mut csv = String::from(
            "\"Datum\";\"Wertstellung\";\"Kategorie\";\"Name\";\"Verwendungszweck\";\"Konto\";\"Bank\";\"Betrag\";\"Währung\";\"Notiz\"\n",
        );
        for i in 0..875u64 {
            // 875 bookings over 17 years (2009–2026), like a long-used MoneyMoney archive
            let day = 1 + (i * 3 + acc as u64) % 28;
            let month = 1 + (i / 4) % 12;
            let year = 2009 + i / 52;
            let m = rnd(mains.len() as u64) as usize;
            let sub = rnd(20);
            let cents = 100 + rnd(25_000) as i64;
            let amount = if m == 9 { cents * 10 } else { -cents };
            csv.push_str(&format!(
                "\"{day:02}.{month:02}.{year}\";\"{day:02}.{month:02}.{year}\";\"{}\\Unterkategorie {sub:02}\";\"{} {i}\";\"Buchung {i}\";\"DE02120300000000{acc:06}\";\"BYLADEM1001\";\"{},{:02}\";\"EUR\";\"\"\n",
                mains[m], names[m], amount / 100, (amount % 100).abs()
            ));
        }
        let file = dir.join(format!("Konto-{acc}.csv"));
        std::fs::write(&file, csv).unwrap();
        v.import_moneymoney_data(
            std::fs::read(&file).unwrap(),
            format!("Konto-{acc}.csv"),
            None,
            true,
            true,
        )
        .unwrap();
        let _ = std::fs::remove_file(&file);
    }
    v.checkpoint().unwrap();
}
