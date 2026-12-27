//! The stable Windows feed. Only verified metadata can produce a download URL.
use super::{Failure, Release};
use ed25519_dalek::{Signature, VerifyingKey};
use reqwest::{Client, Response, StatusCode};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;

#[cfg(windows)]
pub(super) use launch::cleanup;
#[cfg(windows)]
mod launch;
#[cfg(test)]
mod tests;

const DOWNLOADS: &str = "https://github.com/jonocairns/ripcord-rs/releases/download";
const PINS: &str = include_str!("../../update-keys.txt");
const MANIFEST_LIMIT: u64 = 128 * 1024;
const INSTALLER_LIMIT: u64 = 256 * 1024 * 1024;

fn stable(s: &str) -> Option<Version> {
    Version::parse(s)
        .ok()
        .filter(|v| v.pre.is_empty() && v.build.is_empty() && v.to_string() == s)
}

fn installed(exe: &Path) -> bool {
    exe.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("Ripcord.exe"))
        && fs::symlink_metadata(exe.with_file_name("ripcord-installed.txt"))
            .is_ok_and(|m| m.is_file())
        && fs::symlink_metadata(exe.with_file_name("server.txt"))
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn lower_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    hex::decode_to_slice(s, &mut bytes).ok()?;
    Some(bytes)
}

fn keys() -> Option<Vec<VerifyingKey>> {
    let keys: Vec<_> = PINS
        .lines()
        .map(|line| VerifyingKey::from_bytes(&lower_hex(line)?).ok())
        .collect::<Option<_>>()?;
    (!keys.is_empty()).then_some(keys)
}

pub(super) fn enabled() -> bool {
    cfg!(all(
        windows,
        target_arch = "x86_64",
        not(debug_assertions),
        not(feature = "preview")
    )) && keys().is_some()
        && stable(env!("CARGO_PKG_VERSION")).is_some()
        && std::env::current_exe().is_ok_and(|exe| installed(&exe))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    file: String,
    sha512: String,
    notes: String,
    signature: String,
}

impl Manifest {
    fn verify(
        bytes: &[u8],
        keys: &[VerifyingKey],
        current: &Version,
    ) -> Result<Option<(Release, [u8; 64])>, Failure> {
        if bytes.len() as u64 > MANIFEST_LIMIT
            || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{')
        {
            return Err(Failure::Untrusted);
        }
        let Self {
            version,
            file,
            sha512,
            notes,
            signature,
        } = serde_json::from_slice(bytes).map_err(|_| Failure::Untrusted)?;
        let parsed = stable(&version).ok_or(Failure::Untrusted)?;
        if file != format!("Ripcord-{version}-windows-x64-setup.exe") || notes.len() > 16 * 1024 {
            return Err(Failure::Untrusted);
        }
        let hash = lower_hex(&sha512).ok_or(Failure::Untrusted)?;
        let sig = Signature::from_bytes(&lower_hex(&signature).ok_or(Failure::Untrusted)?);
        let notes_hash = hex::encode(Sha256::digest(notes.as_bytes()));
        let payload = format!(
            "ripcord-rs-windows-x64-v1\nversion={version}\nfile={file}\nsha512={sha512}\nnotes-sha256={notes_hash}"
        );
        if !keys
            .iter()
            .any(|k| k.verify_strict(payload.as_bytes(), &sig).is_ok())
        {
            return Err(Failure::Untrusted);
        }
        let url = format!("{DOWNLOADS}/v{version}/{file}");
        Ok((parsed > *current).then_some((
            Release {
                version,
                notes,
                url,
            },
            hash,
        )))
    }
}

fn ordinary(transient: bool, release: Option<&Release>) -> Failure {
    Failure::Ordinary {
        transient,
        release: release.cloned(),
    }
}

async fn get(
    client: &Client,
    url: &str,
    release: Option<&Release>,
    limit: u64,
) -> Result<Response, Failure> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| ordinary(!e.is_builder() && !e.is_redirect(), release))?;
    let status = response.status();
    if status != StatusCode::OK {
        return Err(ordinary(
            status.is_server_error()
                || matches!(
                    status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                ),
            release,
        ));
    }
    if response.content_length().is_some_and(|n| n > limit) {
        return Err(Failure::Untrusted);
    }
    Ok(response)
}

pub(super) async fn check(
    progress: impl Fn(Release, u64, Option<u64>) + Send,
) -> Result<Option<Pending>, Failure> {
    if !enabled() {
        return Ok(None);
    }
    let client = Client::builder()
        .https_only(true)
        .retry(reqwest::retry::never())
        .user_agent("Ripcord Windows Updater")
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(15 * 60))
        .build()
        .map_err(|_| ordinary(false, None))?;
    let mut response = get(
        &client,
        &format!("{DOWNLOADS}/windows-stable/windows-x64.json"),
        None,
        MANIFEST_LIMIT,
    )
    .await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ordinary(true, None))? {
        if bytes.len() + chunk.len() > MANIFEST_LIMIT as usize {
            return Err(Failure::Untrusted);
        }
        bytes.extend_from_slice(&chunk);
    }
    let Some((release, hash)) = Manifest::verify(
        &bytes,
        &keys().ok_or(Failure::Untrusted)?,
        &stable(env!("CARGO_PKG_VERSION")).ok_or(Failure::Untrusted)?,
    )?
    else {
        return Ok(None);
    };
    progress(release.clone(), 0, None);
    let response = get(&client, &release.url, Some(&release), INSTALLER_LIMIT).await?;
    download(response, release, hash, progress).await.map(Some)
}

async fn download(
    mut response: Response,
    release: Release,
    hash: [u8; 64],
    progress: impl Fn(Release, u64, Option<u64>) + Send,
) -> Result<Pending, Failure> {
    let io_error = |_| ordinary(false, Some(&release));
    let dir = StageDir(
        tempfile::Builder::new()
            .prefix("ripcord-update-")
            .tempdir()
            .map_err(io_error)?
            .keep(),
    );
    let (file, path) = tempfile::Builder::new()
        .prefix("setup-")
        .suffix(".exe")
        .tempfile_in(&dir.0)
        .map_err(io_error)?
        .into_parts();
    #[cfg(windows)]
    let lease = launch::lease(&path, &file).map_err(io_error)?;
    let mut file = tokio::fs::File::from_std(file);
    let total = response.content_length();
    let mut count = 0;
    let mut digest = Sha512::new();
    let mut last = Instant::now();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ordinary(true, Some(&release)))?
    {
        count += chunk.len() as u64;
        if count > INSTALLER_LIMIT {
            return Err(Failure::Untrusted);
        }
        file.write_all(&chunk).await.map_err(io_error)?;
        digest.update(&chunk);
        if last.elapsed() >= Duration::from_millis(200) {
            progress(release.clone(), count, total);
            last = Instant::now();
        }
    }
    file.flush().await.map_err(io_error)?;
    if digest.finalize()[..] != hash {
        return Err(Failure::Untrusted);
    }
    progress(release.clone(), count, total);
    Ok(Pending {
        release,
        path,
        #[cfg(windows)]
        lease,
        _dir: dir,
        hash,
    })
}

// Never recursively delete a tree by name: it could have been moved or replaced
// while the app waited for the user to quit. Only remove our file and an empty dir.
struct StageDir(PathBuf);
impl Drop for StageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) struct Pending {
    pub(super) release: Release,
    path: TempPath,
    #[cfg(windows)]
    lease: tempfile::NamedTempFile,
    _dir: StageDir,
    hash: [u8; 64],
}

impl Pending {
    pub(super) fn install(self, restart: bool) -> Result<(), Failure> {
        if !enabled() {
            return Err(Failure::Untrusted);
        }
        #[cfg(windows)]
        {
            launch::install(&self.path, &self.hash, &self.release, restart)?;
            // NSIS can still need its original file after the parent exits.
            let mut path = self.path;
            path.disable_cleanup(true);
            let mut lease = self.lease;
            lease.disable_cleanup(true);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (self.path, self.hash, restart);
            Err(Failure::Untrusted)
        }
    }
}
