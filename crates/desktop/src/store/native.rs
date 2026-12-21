use super::Vault;
use anyhow::Result;

pub(super) struct Native;

#[cfg(target_os = "macos")]
impl Vault for Native {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match security_framework::passwords::get_generic_password(super::APP_NAME, key) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
            Err(e) => Err(e.into()),
        }
    }

    fn write(&self, key: &str, bytes: &[u8]) -> Result<()> {
        security_framework::passwords::set_generic_password(super::APP_NAME, key, bytes)?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        match security_framework::passwords::delete_generic_password(super::APP_NAME, key) {
            Err(e) if e.code() != -25300 => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(windows)]
mod windows_vault {
    use super::*;
    use windows::{
        Win32::{Foundation::ERROR_NOT_FOUND, Security::Credentials::*},
        core::{HSTRING, PWSTR},
    };

    impl Vault for Native {
        fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
            let mut ptr = std::ptr::null_mut();
            // CredReadW owns the allocation until CredFree. Copy the blob first.
            unsafe {
                match CredReadW(&HSTRING::from(key), CRED_TYPE_GENERIC, None, &mut ptr) {
                    Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
                    result => result?,
                }
                let credential = &*ptr;
                let bytes = if credential.CredentialBlobSize == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(
                        credential.CredentialBlob,
                        credential.CredentialBlobSize as usize,
                    )
                    .to_vec()
                };
                CredFree(ptr.cast());
                Ok(Some(bytes))
            }
        }

        fn write(&self, key: &str, bytes: &[u8]) -> Result<()> {
            anyhow::ensure!(bytes.len() <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize);
            let target = HSTRING::from(key);
            // Unlike GPUI's CRED_PERSIST_SESSION, this survives a Windows logoff.
            let credential = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target.as_ptr().cast_mut()),
                CredentialBlob: bytes.as_ptr().cast_mut(),
                CredentialBlobSize: bytes.len() as u32,
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                ..Default::default()
            };
            // Both input buffers live for the duration of the call.
            unsafe { CredWriteW(&credential, 0)? };
            Ok(())
        }

        fn delete(&self, key: &str) -> Result<()> {
            match unsafe { CredDeleteW(&HSTRING::from(key), CRED_TYPE_GENERIC, None) } {
                Err(e) if e.code() != ERROR_NOT_FOUND.to_hresult() => Err(e.into()),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Native {
    // Use Secret Service directly. oo7::Keyring can also select a file backend.
    async fn collection() -> Result<oo7::dbus::Collection> {
        let collection = oo7::dbus::Service::new()
            .await?
            .default_collection()
            .await?;
        if collection.is_locked().await? {
            collection.unlock(None).await?;
            anyhow::ensure!(!collection.is_locked().await?);
        }
        Ok(collection)
    }
}

#[cfg(target_os = "linux")]
impl Vault for Native {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        async_io::block_on(async {
            let items = Self::collection()
                .await?
                .search_items(&[("ripcord-session", key)])
                .await?;
            match items.first() {
                Some(item) => Ok(Some(item.secret().await?.to_vec())),
                None => Ok(None),
            }
        })
    }

    fn write(&self, key: &str, bytes: &[u8]) -> Result<()> {
        async_io::block_on(async {
            Self::collection()
                .await?
                .create_item(
                    super::APP_NAME,
                    &[("ripcord-session", key)],
                    bytes.to_vec(),
                    true,
                    None,
                )
                .await?;
            Ok(())
        })
    }

    fn delete(&self, key: &str) -> Result<()> {
        async_io::block_on(async {
            for item in Self::collection()
                .await?
                .search_items(&[("ripcord-session", key)])
                .await?
            {
                item.delete(None).await?;
            }
            Ok(())
        })
    }
}
