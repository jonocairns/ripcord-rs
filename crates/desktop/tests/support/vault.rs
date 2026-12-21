use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use super::Vault;
use anyhow::{Result, ensure};

#[derive(Default)]
pub struct TestVault {
    pub entries: Mutex<HashMap<String, Vec<u8>>>,
    pub locked: AtomicBool,
    pub mismatch: AtomicBool,
}

impl Vault for TestVault {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        ensure!(!self.locked.load(Relaxed));
        if self.mismatch.load(Relaxed) {
            return Ok(Some(vec![0]));
        }
        Ok(self.entries.lock().unwrap().get(key).cloned())
    }

    fn write(&self, key: &str, bytes: &[u8]) -> Result<()> {
        ensure!(!self.locked.load(Relaxed));
        self.entries
            .lock()
            .unwrap()
            .insert(key.into(), bytes.to_vec());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        ensure!(!self.locked.load(Relaxed));
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}
