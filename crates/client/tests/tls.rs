use std::{process::Command, sync::Arc, time::Duration};

use ripcord_client::{Auth, Error};
use rustls::{
    AlertDescription, ServerConfig, ServerConnection,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::net::TcpListener;

/// Exercise both production verifiers without installing a CA or storing a key.
#[tokio::test]
#[ignore = "requires OpenSSL 3: cargo test -p ripcord-client --test tls -- --ignored"]
async fn info_and_chat_reject_a_self_signed_server() {
    let pem = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
        ])
        .args(["-nodes", "-keyout", "-", "-out", "-", "-days", "1"])
        .args([
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
        ])
        .args(["-addext", "basicConstraints=CA:FALSE"])
        .output()
        .unwrap();
    assert!(pem.status.success());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let auth = Auth::new(&listener.local_addr().unwrap().to_string());
    let config = Arc::new(
        ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(&pem.stdout).unwrap()],
                PrivateKeyDer::from_pem_slice(&pem.stdout).unwrap(),
            )
            .unwrap(),
    );
    let limit = Duration::from_secs(10);
    let peer = tokio::spawn(async move {
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = socket.into_std().unwrap();
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(limit)).unwrap();
            let mut tls = ServerConnection::new(config.clone()).unwrap();
            tokio::task::spawn_blocking(move || {
                // A later error parsing HTTP or opening a socket isn't proof
                // that the client refused the certificate.
                let err = tls.complete_io(&mut socket).unwrap_err();
                assert!(
                    matches!(
                        err.get_ref()
                            .and_then(|e| e.downcast_ref::<rustls::Error>()),
                        Some(rustls::Error::AlertReceived(
                            AlertDescription::UnknownCA
                                | AlertDescription::CertificateUnknown
                                | AlertDescription::BadCertificate
                        ))
                    ),
                    "{err}"
                );
            })
            .await
            .unwrap();
        }
    });
    assert!(matches!(auth.info().await, Err(Error::Http(_))));
    assert!(matches!(
        auth.connect("fixture").await,
        Err(Error::WebSocket(_))
    ));
    tokio::time::timeout(limit, peer).await.unwrap().unwrap();
}
