//! Local preferences and the saved session. Refresh tokens work once, so
//! the app saves the session after every token change.

mod native;
#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Result, ensure};
use ripcord_client::protocol::Tokens;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const APP_NAME: &str = if cfg!(feature = "preview") {
    "Ripcord Preview"
} else {
    "Ripcord"
};

/// A private distribution can supply a first-run address without publishing
/// it in the repository or the generic Windows build.
pub fn initial_server() -> Option<String> {
    if !cfg!(feature = "preview") {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let path = if cfg!(target_os = "macos") {
        dir.join("../Resources/server.txt")
    } else {
        dir.join("server.txt")
    };
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    server_url: String,
    credential: Option<Uuid>,
    #[serde(default)]
    deleting: bool,
    // Only ever read from pre-upgrade files.
    #[serde(skip_serializing)]
    tokens: Option<Tokens>,
}

/// `$RIPCORD_DESKTOP_DIR`, or the platform's per-user data directory.
pub fn default_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RIPCORD_DESKTOP_DIR") {
        return dir.into();
    }
    if cfg!(windows) {
        // Windows sets no HOME; %APPDATA% is the roaming profile.
        return PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(APP_NAME);
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support").join(APP_NAME)
    } else if cfg!(feature = "preview") {
        home.join(".local/share/ripcord-preview")
    } else {
        home.join(".local/share/ripcord")
    }
}

pub(crate) const ZOOM_LEVELS: [u16; 6] = [80, 90, 100, 110, 125, 150];

pub(crate) fn zoom(dir: &Path) -> u16 {
    std::fs::read_to_string(dir.join("zoom-percent"))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .filter(|percent| ZOOM_LEVELS.contains(percent))
        .unwrap_or(100)
}

pub(crate) fn show_avatars(dir: &Path) -> bool {
    !matches!(
        std::fs::read_to_string(dir.join("show-avatars")).as_deref(),
        Ok("false")
    )
}

pub(crate) fn save_appearance(dir: &Path, percent: u16, show_avatars: bool) {
    if let Err(error) = std::fs::write(dir.join("zoom-percent"), percent.to_string()) {
        tracing::warn!(%error, "saving the zoom level");
    }
    if let Err(error) = std::fs::write(dir.join("show-avatars"), show_avatars.to_string()) {
        tracing::warn!(%error, "saving the chat avatar preference");
    }
}

pub(crate) fn panel_width(dir: &Path, file: &str) -> Option<u32> {
    std::fs::read_to_string(dir.join(file))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(crate) fn save_panel_width(dir: &Path, file: &str, width: u32) {
    if let Err(error) = std::fs::write(dir.join(file), width.to_string()) {
        tracing::warn!(%error, file, "saving the panel width");
    }
}

/// Only the test harness supplies a non-native implementation.
pub trait Vault: Send + Sync {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>>;
    fn write(&self, key: &str, bytes: &[u8]) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

#[derive(Clone)]
pub struct Store {
    pub(crate) dir: PathBuf,
    vault: Arc<dyn Vault>,
    // Serialize slot changes with rotations that outlive the resume screen.
    active: Arc<Mutex<Option<Uuid>>>,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self::with_vault(dir, Arc::new(native::Native))
    }

    pub fn with_vault(dir: PathBuf, vault: Arc<dyn Vault>) -> Self {
        Self {
            dir,
            vault,
            active: Arc::default(),
        }
    }

    fn metadata(&self) -> Result<Saved> {
        match std::fs::read(self.dir.join("session.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn replace(&self, saved: &Saved) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join("session.json.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut tmp_file = options.open(&tmp)?;
        std::io::Write::write_all(&mut tmp_file, &serde_json::to_vec_pretty(saved)?)?;
        tmp_file.sync_all()?;
        std::fs::rename(tmp, self.dir.join("session.json"))?;
        Ok(())
    }

    pub(crate) fn address(&self) -> Option<String> {
        Some(self.metadata().ok()?.server_url).filter(|s| !s.is_empty())
    }

    /// Finish migration before connecting: even a failed connection can spend
    /// a single-use refresh token.
    pub fn restore(&self) -> Result<Option<(Session, Tokens)>> {
        let saved = self.metadata()?;
        if let Some(tokens) = saved.tokens {
            let session = Session::new(Some(self.clone()), saved.server_url);
            session.save(&tokens)?;
            return Ok(Some((session, tokens)));
        }
        let Some(id) = saved.credential else {
            return Ok(None);
        };
        let session = Session {
            store: Some(self.clone()),
            server_url: saved.server_url,
            id,
        };
        if saved.deleting {
            session.clear()?;
            return Ok(None);
        }
        let Some(bytes) = self.vault.read(&session.key())? else {
            return Ok(None);
        };
        // An edited address must never redirect the saved credentials.
        let (url, tokens): (String, Tokens) = serde_json::from_slice(&bytes)?;
        ensure!(url == session.server_url);
        *self.active.lock().unwrap() = Some(id);
        Ok(Some((session, tokens)))
    }
}

/// A new slot per sign-in keeps even two accounts on one server separate.
/// A temporary session never opens the vault or changes the saved session.
#[derive(Clone)]
pub struct Session {
    store: Option<Store>,
    pub server_url: String,
    id: Uuid,
}

impl Session {
    pub(crate) fn new(store: Option<Store>, server_url: String) -> Self {
        Self {
            store,
            server_url,
            id: Uuid::new_v4(),
        }
    }

    fn key(&self) -> String {
        format!("{APP_NAME}/session/{}", self.id)
    }

    fn write_verified(&self, store: &Store, tokens: &Tokens) -> Result<()> {
        let key = self.key();
        let bytes = serde_json::to_vec(&(&self.server_url, tokens))?;
        store.vault.write(&key, &bytes)?;
        if store.vault.read(&key).ok().flatten() != Some(bytes) {
            let _ = store.vault.delete(&key);
            anyhow::bail!("could not verify the saved credentials");
        }
        Ok(())
    }

    /// Only a new sign-in or migration can replace the active account.
    pub(crate) fn save(&self, tokens: &Tokens) -> Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let url = reqwest::Url::parse(&self.server_url)?;
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        );
        let mut active = store.active.lock().unwrap();
        let old = store.metadata()?;
        self.write_verified(store, tokens)?;
        let commit = || -> Result<()> {
            if let Some(id) = old.credential.filter(|id| *id != self.id) {
                store.vault.delete(&format!("{APP_NAME}/session/{id}"))?;
            }
            store.replace(&Saved {
                server_url: self.server_url.clone(),
                credential: Some(self.id),
                ..Default::default()
            })
        };
        if let Err(e) = commit() {
            let _ = store.vault.delete(&self.key());
            return Err(e);
        }
        *active = Some(self.id);
        Ok(())
    }

    pub(crate) fn rotate(&self, tokens: &Tokens) -> Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let active = store.active.lock().unwrap();
        let mut saved = store.metadata()?;
        if *active != Some(self.id) || saved.credential != Some(self.id) {
            return Ok(());
        }
        let result = self.write_verified(store, tokens);
        // The old refresh token is spent. Don't resume this slot on restart
        // unless a retry succeeds, even if the user continues in memory.
        if saved.deleting != result.is_err() {
            saved.deleting = result.is_err();
            store.replace(&saved)?;
        }
        result
    }

    pub(crate) fn clear(&self) -> Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let mut active = store.active.lock().unwrap();
        let mut saved = store.metadata()?;
        if saved.credential == Some(self.id) {
            // Never resume a signed-out session, even if deletion needs an unlock.
            *active = None;
            saved.deleting = true;
            store.replace(&saved)?;
            store.vault.delete(&self.key())?;
            saved.deleting = false;
            saved.credential = None;
            store.replace(&saved)?;
        }
        Ok(())
    }
}
