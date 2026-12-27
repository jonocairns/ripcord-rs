use super::*;
use serde_json::json;

// Independent openssl pkeyutl fixtures; the corresponding private key was discarded.
const KEY: &str = "c35d791e7ba3b43c9478071e334b8a5224b27e72b565a22c407caf4e5067b158";
const HASH: &str = "94e950eda4a870e6565d44e14b90f16c0a381cd69304529c81f6bd408af13c515516b8417e005fc31093faa4b13de92436456dd25289ab2867c3a576fa948449";
const EMPTY: &str = "e98c656e83245e57de6561aa1f39a52bfd90cdc71e12bab12161f1e03da66b6a53f708ca3fbaba891d04351ba1a269f7d5818fbaef385c2bd4bfb7dd9574030e";
const MULTILINE: &str = "c2c1b1e0f115124f568621a35b24dceca4b31ee9e681c0289453acf8580fdb0cb9a28969745c1e1883b2f1bfbffba16190737d6043e7f00d3ed552bcf6198806";

fn fixture(notes: &str, signature: &str) -> serde_json::Value {
    json!({"version":"1.10.0","file":"Ripcord-1.10.0-windows-x64-setup.exe","sha512": HASH,"notes":notes,"signature":signature})
}

#[test]
fn verifies_notes_and_compares_stable_versions_numerically() {
    let key = VerifyingKey::from_bytes(&lower_hex(KEY).unwrap()).unwrap();
    for (notes, signature) in [("", EMPTY), ("Line one\nCafé", MULTILINE)] {
        let bytes = fixture(notes, signature).to_string();
        let verify =
            |current| Manifest::verify(bytes.as_bytes(), &[key], &Version::parse(current).unwrap());
        let (release, hash) = verify("1.9.9").unwrap().unwrap();
        assert_eq!(release.notes, notes);
        assert_eq!(
            release.url,
            format!("{DOWNLOADS}/v1.10.0/Ripcord-1.10.0-windows-x64-setup.exe")
        );
        assert_eq!(hex::encode(hash), HASH);
        assert!(verify("1.10.0").unwrap().is_none());
        assert!(verify("2.0.0").unwrap().is_none());
    }
}

#[test]
fn rejects_altered_or_ambiguous_metadata_even_for_old_releases() {
    let key = VerifyingKey::from_bytes(&lower_hex(KEY).unwrap()).unwrap();
    let current = Version::new(10, 0, 0);
    let manifest = fixture("", EMPTY);
    let reject = |bytes: &[u8]| {
        assert!(matches!(
            Manifest::verify(bytes, &[key], &current),
            Err(Failure::Untrusted)
        ))
    };
    for (field, value) in [
        ("sha512", HASH.to_uppercase()),
        ("signature", EMPTY.to_uppercase()),
        ("version", "1.10.0-beta.1".into()),
        ("notes", "changed".into()),
        ("file", "../setup.exe".into()),
        ("extra", "unsigned".into()),
    ] {
        let mut changed = manifest.clone();
        changed[field] = value.into();
        reject(changed.to_string().as_bytes());
    }
    reject(
        manifest
            .to_string()
            .replacen('{', "{\"version\":\"1.10.0\",", 1)
            .as_bytes(),
    );
    reject(
        json!(["1.10.0", manifest["file"], HASH, "", EMPTY])
            .to_string()
            .as_bytes(),
    );
    assert!(matches!(
        Manifest::verify(manifest.to_string().as_bytes(), &[], &current),
        Err(Failure::Untrusted)
    ));
}

#[test]
fn requires_installed_stable_executable_without_preview_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("Ripcord.exe");
    assert!(!installed(&exe));
    fs::write(dir.path().join("ripcord-installed.txt"), "").unwrap();
    assert!(installed(&exe));
    assert!(!installed(&dir.path().join("Ripcord Preview.exe")));
    fs::write(dir.path().join("server.txt"), "").unwrap();
    assert!(!installed(&exe));
}

#[tokio::test]
async fn chunked_download_reports_unknown_total_and_requires_signed_bytes() {
    use std::sync::Mutex;
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let release = Release {
        version: "1.10.0".into(),
        notes: "".into(),
        url: format!("http://{addr}"),
    };
    let server = tokio::spawn(async move {
        for body in ["fixture", "changed"] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut headers = BufReader::new(&mut stream).lines();
            while !headers.next_line().await.unwrap().unwrap().is_empty() {}
            stream.write_all(format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n7\r\n{body}\r\n0\r\n\r\n").as_bytes()).await.unwrap();
        }
    });
    for valid in [true, false] {
        let response = get(&client, &release.url, Some(&release), INSTALLER_LIMIT)
            .await
            .unwrap();
        let progress = Mutex::new(Vec::new());
        let result = download(
            response,
            release.clone(),
            lower_hex(HASH).unwrap(),
            |_, n, total| progress.lock().unwrap().push((n, total)),
        )
        .await;
        if valid {
            let pending = result.unwrap();
            assert_eq!(fs::read(&pending.path).unwrap(), b"fixture");
            assert_eq!(progress.into_inner().unwrap().last(), Some(&(7, None)));
        } else {
            assert!(matches!(result, Err(Failure::Untrusted)));
        }
    }
    server.await.unwrap();
}
