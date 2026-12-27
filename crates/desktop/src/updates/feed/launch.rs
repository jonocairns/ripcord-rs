use super::{Failure, INSTALLER_LIMIT, Release, ordinary};
use sha2::{Digest, Sha512};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{Read, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    process::Command,
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FileDispositionInfo, GetFileInformationByHandle,
        GetFinalPathNameByHandleW, SetFileInformationByHandle, VOLUME_NAME_DOS,
    },
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN},
};

// CreateProcess opens an image by *name*. Pin the resolved directories and
// file until spawn returns. NSIS needs a DOS path for its embedded manifest.
struct LockedImage {
    path: PathBuf,
    file: File,
    _dirs: Vec<File>,
}

impl LockedImage {
    fn open(path: &Path) -> Result<Self, Failure> {
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
            .map_err(|_| Failure::Untrusted)?;
        let mut buf = vec![0; 32768];
        // SAFETY: file owns the handle throughout the call; buf is writable.
        let n = unsafe {
            GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut buf, VOLUME_NAME_DOS)
        } as usize;
        if n == 0 || n >= buf.len() {
            return Err(Failure::Untrusted);
        }
        let path = PathBuf::from(OsString::from_wide(&buf[..n]));
        let parents: Vec<_> = path.ancestors().skip(1).collect();
        let mut dirs = Vec::new();
        for parent in parents.into_iter().rev().skip(1) {
            // the volume root cannot be renamed
            let dir = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(parent)
                .map_err(|_| Failure::Untrusted)?;
            let m = dir.metadata().map_err(|_| Failure::Untrusted)?;
            if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return Err(Failure::Untrusted);
            }
            dirs.push(dir);
        }
        // An ancestor might have moved before we finished pinning the chain.
        // Reopen and hash through the now-stable path that CreateProcess gets.
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path)
            .map_err(|_| Failure::Untrusted)?;
        let m = file.metadata().map_err(|_| Failure::Untrusted)?;
        if !m.is_file()
            || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            || m.len() > INSTALLER_LIMIT
        {
            return Err(Failure::Untrusted);
        }
        Ok(Self {
            path,
            file,
            _dirs: dirs,
        })
    }
}

fn verify(file: &mut File, hash: &[u8; 64]) -> Result<(), Failure> {
    let mut digest = Sha512::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|_| Failure::Untrusted)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    if digest.finalize()[..] != *hash {
        return Err(Failure::Untrusted);
    }
    Ok(())
}

pub(super) fn install(
    path: &Path,
    hash: &[u8; 64],
    release: &Release,
    restart: bool,
) -> Result<(), Failure> {
    // GPUI also calls the quit observer on WM_ENDSESSION. Windows may kill
    // the installer before it finishes replacing the app during logoff.
    // SAFETY: GetSystemMetrics takes only the documented metric index.
    if unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0 {
        return Err(ordinary(false, None));
    }
    let mut image = LockedImage::open(path)?;
    verify(&mut image.file, hash)?;
    let mut cmd = Command::new(&image.path);
    cmd.arg("/S")
        .arg(format!("/UPDATEPID={}", std::process::id()));
    if restart {
        cmd.arg("/RESTART");
    }
    cmd.spawn().map_err(|_| ordinary(false, Some(release)))?;
    Ok(())
}

// Deny cleanup's read access from before the first downloaded byte through
// launch, but allow NamedTempFile to unlink its own receipt on failure.
// A crash releases the lock even for a partial download.
pub(super) fn lease(path: &Path, file: &File) -> std::io::Result<tempfile::NamedTempFile> {
    let receipt = path.with_extension("stage");
    let marker = File::options()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_DELETE.0)
        .open(&receipt)?;
    let mut lease =
        tempfile::NamedTempFile::from_parts(marker, tempfile::TempPath::try_from_path(receipt)?);
    lease.write_all(&identity(file)?)?;
    Ok(lease)
}

// A pathname alone does not identify the file we created. Unlike a digest,
// the volume and file index stay constant while a download grows.
fn identity(file: &File) -> std::io::Result<[u8; 12]> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the handle and info is writable for this call.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    let mut id = [0; 12];
    id[..4].copy_from_slice(&info.dwVolumeSerialNumber.to_le_bytes());
    id[4..8].copy_from_slice(&info.nFileIndexHigh.to_le_bytes());
    id[8..].copy_from_slice(&info.nFileIndexLow.to_le_bytes());
    Ok(id)
}

pub(crate) fn cleanup(temp: &Path) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("ripcord-update-")
            || !entry.metadata().is_ok_and(|m| {
                m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
            })
        {
            continue;
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_some_and(|ext| ext == "stage")
                && file.file_name().to_string_lossy().starts_with("setup-")
                && remove_inactive(&path).is_ok()
            {
                let _ = fs::remove_dir(&dir);
                break;
            }
        }
    }
}

fn remove_inactive(receipt: &Path) -> std::io::Result<()> {
    // Open exclusively and delete by handle. Leave running installers, links,
    // replacements and any other files in the same directory alone.
    let open = |path: &Path| {
        File::options()
            .access_mode(FILE_GENERIC_READ.0 | DELETE.0)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
    };
    let mut marker = open(receipt)?;
    let image = open(&receipt.with_extension("exe"))?;
    let mut id = [0; 12];
    let meta = marker.metadata()?;
    if meta.len() != id.len() as u64
        || (meta.file_attributes() | image.metadata()?.file_attributes())
            & FILE_ATTRIBUTE_REPARSE_POINT.0
            != 0
    {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    marker.read_exact(&mut id)?;
    if id != identity(&image)? {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
    for file in [image, marker] {
        // SAFETY: the file owns the handle and the disposition matches the info class.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                (&raw const delete).cast(),
                size_of_val(&delete) as u32,
            )?;
        }
    }
    Ok(())
}

#[test]
fn cleanup_only_removes_our_inactive_downloads() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("ripcord-update-abcdef");
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("setup-abcdef.exe");
    let receipt = exe.with_extension("stage");
    let other = dir.join("keep.txt");
    fs::write(&other, "unrelated").unwrap();
    let mut file = File::create_new(&exe).unwrap();
    let mut owner = lease(&exe, &file).unwrap();
    file.write_all(b"partial").unwrap();
    drop(file);
    cleanup(temp.path());
    assert!(exe.exists());
    owner.disable_cleanup(true);
    drop(owner);
    let active = File::open(&exe).unwrap();
    cleanup(temp.path());
    assert!(receipt.exists() && exe.exists());
    drop(active);
    let moved = dir.join("moved.exe");
    fs::rename(&exe, &moved).unwrap();
    fs::write(&exe, "replacement").unwrap();
    cleanup(temp.path());
    assert_eq!(fs::read(&exe).unwrap(), b"replacement");
    fs::rename(&moved, &exe).unwrap();
    cleanup(temp.path());
    assert!(!exe.exists() && !receipt.exists() && other.exists());
}

#[test]
fn locked_path_launches_executables_with_an_embedded_manifest() {
    // Like NSIS, Windows' where.exe has a manifest. A plain Rust test
    // executable can start via a volume GUID even when NSIS fails with 87.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setup.exe");
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    fs::copy(system.join("where.exe"), &path).unwrap();
    let image = LockedImage::open(&path).unwrap();
    let result = Command::new(&image.path).arg("/?").output().unwrap();
    assert!(result.status.success());
}

#[test]
fn pins_the_file_and_its_directories_through_process_creation() {
    let stage = tempfile::tempdir().unwrap();
    let parent = stage.path().join("a");
    let dir = parent.join("b");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("setup.exe");
    fs::write(&path, b"fixture").unwrap();
    let locked = LockedImage::open(&path).unwrap();
    assert!(File::options().write(true).open(&path).is_err());
    for p in [&path, &dir, &parent] {
        assert!(fs::rename(p, p.with_extension("moved")).is_err());
    }
    drop(locked);
    fs::write(&path, b"changed").unwrap();
    let release = Release {
        version: "1.0.0".into(),
        notes: String::new(),
        url: "https://example.invalid/fixture".into(),
    };
    assert!(matches!(
        install(&path, &Sha512::digest(b"fixture").into(), &release, false),
        Err(Failure::Untrusted)
    ));
    // Authenticated bytes, but not an executable: offer the verified manual URL.
    assert!(
        matches!(install(&path, &Sha512::digest(b"changed").into(), &release, false), Err(Failure::Ordinary { transient: false, release: Some(r) }) if r == release)
    );
}
