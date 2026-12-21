#[path = "../../tests/support/vault.rs"]
mod vault;

use std::{fs, sync::atomic::Ordering::Relaxed};

use super::*;
use vault::TestVault;

const SERVER: &str = "https://credentials.invalid";

fn pair(name: &str) -> Tokens {
    Tokens {
        token: format!("dummy-access-{name}"),
        refresh_token: format!("dummy-refresh-{name}"),
    }
}

fn legacy(dir: &Path) -> Vec<u8> {
    let bytes =
        serde_json::to_vec(&serde_json::json!({ "serverUrl": SERVER, "tokens": pair("legacy") }))
            .unwrap();
    fs::write(dir.join("session.json"), &bytes).unwrap();
    bytes
}

fn assert_no_tokens(dir: &Path) {
    for file in fs::read_dir(dir).unwrap() {
        let text = fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!text.contains("dummy-") && !text.contains("tokens"));
    }
}

#[test]
fn migration_requires_exact_readback_before_replacing_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(TestVault::default());
    let store = Store::with_vault(dir.path().into(), vault.clone());
    let old = legacy(dir.path());
    for failure in [&vault.locked, &vault.mismatch] {
        failure.store(true, Relaxed);
        assert!(store.restore().is_err());
        assert_eq!(fs::read(dir.path().join("session.json")).unwrap(), old);
        assert!(vault.entries.lock().unwrap().is_empty());
        failure.store(false, Relaxed);
    }
    assert_eq!(store.restore().unwrap().unwrap().1, pair("legacy"));
    assert_no_tokens(dir.path());
    assert_eq!(store.restore().unwrap().unwrap().1, pair("legacy"));
}

#[test]
fn retry_and_temporary_use_leave_the_saved_account_alone() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(TestVault::default());
    let store = Store::with_vault(dir.path().into(), vault.clone());
    let alice = Session::new(Some(store.clone()), SERVER.into());
    alice.save(&pair("alice")).unwrap();
    vault.locked.store(true, Relaxed);
    assert!(store.restore().is_err());
    let bob = Session::new(None, SERVER.into());
    bob.save(&pair("bob")).unwrap();
    bob.rotate(&pair("rotated")).unwrap();
    bob.clear().unwrap();
    vault.locked.store(false, Relaxed);
    assert_eq!(store.restore().unwrap().unwrap().1, pair("alice"));
    vault.locked.store(true, Relaxed);
    assert!(alice.rotate(&pair("fresh")).is_err());
    vault.locked.store(false, Relaxed);
    alice.rotate(&pair("fresh")).unwrap();
    assert_eq!(store.restore().unwrap().unwrap().1, pair("fresh"));
    assert_no_tokens(dir.path());
    vault.locked.store(true, Relaxed);
    assert!(alice.clear().is_err());
    vault.locked.store(false, Relaxed);
    // A late resume must not undo the pending deletion once unlocked.
    alice.rotate(&pair("late")).unwrap();
    assert!(store.restore().unwrap().is_none());
    assert!(vault.entries.lock().unwrap().is_empty());
    assert_eq!(store.address().as_deref(), Some(SERVER));
}

#[test]
fn accounts_servers_and_distributions_do_not_share_credentials() {
    let vault = Arc::new(TestVault::default());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::with_vault(dir.path().into(), vault.clone());
    let alice = Session::new(Some(store.clone()), SERVER.into());
    alice.save(&pair("alice")).unwrap();
    let bob = Session::new(Some(store.clone()), SERVER.into());
    bob.save(&pair("bob")).unwrap();
    assert_ne!(alice.key(), bob.key());
    assert!(vault.read(&alice.key()).unwrap().is_none());
    alice.rotate(&pair("late")).unwrap();
    alice.clear().unwrap();
    assert_eq!(store.restore().unwrap().unwrap().1, pair("bob"));
    let other = if cfg!(feature = "preview") {
        "Ripcord"
    } else {
        "Ripcord Preview"
    };
    assert!(
        vault
            .read(&format!("{other}/session/{}", bob.id))
            .unwrap()
            .is_none()
    );
    let mut metadata = store.metadata().unwrap();
    metadata.server_url = "https://other.invalid".into();
    store.replace(&metadata).unwrap();
    assert!(store.restore().is_err());
    let other_server = Session::new(Some(store.clone()), metadata.server_url);
    other_server.save(&pair("other")).unwrap();
    assert_eq!(store.restore().unwrap().unwrap().1, pair("other"));
    assert_no_tokens(dir.path());
}

#[test]
#[ignore = "requires an unlocked native credential store; uses only a fresh random slot"]
fn native_migration_rotation_restart_and_removal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    legacy(dir.path());
    let reopen = || Store::new(dir.path().into()).restore();
    let (slot, tokens) = reopen()?.unwrap();
    assert_eq!(tokens, pair("legacy"));
    slot.rotate(&pair("renewed"))?;
    let restored = reopen()?.unwrap().1;
    slot.clear()?;
    assert_eq!(restored, pair("renewed"));
    assert!(native::Native.read(&slot.key())?.is_none());
    assert!(reopen()?.is_none());
    assert_no_tokens(dir.path());
    Ok(())
}
