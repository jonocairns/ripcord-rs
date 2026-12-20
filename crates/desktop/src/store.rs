//! Local preferences and the saved session. Refresh tokens work once, so
//! the app saves the session after every token change.

use std::path::{Path, PathBuf};

use ripcord_client::protocol::Tokens;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub server_url: Option<String>,
    pub tokens: Option<Tokens>,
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

fn file(dir: &Path) -> PathBuf {
    dir.join("session.json")
}

pub fn load(dir: &Path) -> Saved {
    std::fs::read(file(dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Writes through a temporary file, readable only by the user, so a crash
/// mid-write never loses the only valid refresh token.
pub fn save(dir: &Path, saved: &Saved) {
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join("session.json.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut tmp_file = options.open(&tmp)?;
        std::io::Write::write_all(&mut tmp_file, &serde_json::to_vec_pretty(saved)?)?;
        tmp_file.sync_all()?;
        std::fs::rename(tmp, file(dir))
    };
    if let Err(error) = write() {
        tracing::error!(%error, "saving the session");
    }
}
