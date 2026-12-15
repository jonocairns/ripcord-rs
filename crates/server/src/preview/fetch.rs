//! The same network policy applies to posted links and every image request.

use std::{net::IpAddr, sync::LazyLock, time::Duration};

use ipnet::IpNet;
use reqwest::{
    Client,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_TYPE, LOCATION},
};
use url::{Host, Url};

const MAX_BYTES: usize = 1024 * 1024;

fn public(ip: IpAddr) -> bool {
    // Exclude special-use IPv4 networks. For IPv6 start with allocated global
    // unicast (2000::/3), excluding special assignments, documentation and
    // transition networks. Check mapped IPv4 addresses as IPv4.
    static EXCLUDED: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
        [
            "0.0.0.0/8",
            "10.0.0.0/8",
            "100.64.0.0/10",
            "127.0.0.0/8",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.0.0.0/24",
            "192.0.2.0/24",
            "192.88.99.0/24",
            "192.168.0.0/16",
            "198.18.0.0/15",
            "198.51.100.0/24",
            "203.0.113.0/24",
            "224.0.0.0/3",
            "2001::/23",
            "2001:db8::/32",
            "2002::/16",
            "3ffe::/16",
            "3fff::/20",
        ]
        .map(|net| net.parse().expect("valid network"))
        .into()
    });
    let ip = ip.to_canonical();
    if let IpAddr::V6(v6) = ip
        && v6.octets()[0] >> 5 != 1
    {
        return false;
    }
    !EXCLUDED.iter().any(|net| net.contains(&ip))
}

/// Give the connector the vetted socket addresses directly. It keeps the
/// original Host and TLS server name without a second DNS lookup.
struct PublicDns;

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if addresses.is_empty() || addresses.iter().any(|a| !public(a.ip())) {
                return Err("no public address or mixed DNS answer".into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

pub struct Fetcher {
    client: Client,
    test_port: Option<u16>,
}

pub struct Resource {
    pub url: Url,
    pub mime: String,
    pub body: Vec<u8>,
}

impl Fetcher {
    pub fn new(test_port: Option<u16>) -> reqwest::Result<Self> {
        let client = Client::builder()
            .user_agent("Ripcord-LinkPreview/1.0")
            .no_proxy()
            .dns_resolver(PublicDns)
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .build()?;
        Ok(Self { client, test_port })
    }

    pub async fn get(&self, url: Url, image: bool) -> Option<Resource> {
        tokio::time::timeout(Duration::from_secs(5), self.follow(url, image))
            .await
            .ok()?
    }

    async fn follow(&self, mut url: Url, image: bool) -> Option<Resource> {
        for _ in 0..=5 {
            if !super::web_url(&url) {
                return None;
            }
            // Literal addresses bypass the connector's DNS resolver.
            match url.host()? {
                Host::Domain(_) => {}
                Host::Ipv4(std::net::Ipv4Addr::LOCALHOST)
                    if self.test_port == url.port_or_known_default() => {}
                Host::Ipv4(ip) if public(ip.into()) => {}
                Host::Ipv6(ip) if public(ip.into()) => {}
                _ => return None,
            }
            let mut response = self.client.get(url.clone()).send().await.ok()?;
            if response.status().is_redirection() {
                url = url
                    .join(response.headers().get(LOCATION)?.to_str().ok()?)
                    .ok()?;
                continue;
            }
            if !response.status().is_success() {
                return None;
            }
            let mime = response
                .headers()
                .get(CONTENT_TYPE)?
                .to_str()
                .ok()?
                .split(';')
                .next()?
                .trim()
                .to_ascii_lowercase();
            if !image && !matches!(mime.as_str(), "text/html" | "application/xhtml+xml") {
                return None;
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.ok()? {
                let remaining = MAX_BYTES - body.len();
                if image && chunk.len() > remaining {
                    return None;
                }
                body.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
                if !image && body.len() == MAX_BYTES {
                    break;
                }
            }
            return Some(Resource { url, mime, body });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn follows_five_redirects_and_never_returns_partial_images() -> anyhow::Result<()> {
        use axum::{
            Router,
            extract::Path,
            response::{Html, IntoResponse, Redirect},
            routing::get,
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = Url::parse(&format!("http://{addr}"))?;
        let app = Router::new().route(
            "/{count}",
            get(|Path(count): Path<u8>| async move {
                if count > 0 {
                    Redirect::temporary(&format!("/{}", count - 1)).into_response()
                } else {
                    Html("a".repeat(MAX_BYTES + 1)).into_response()
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let strict = Fetcher::new(None)?;
        assert!(strict.get(base.join("0")?, false).await.is_none());
        let fetcher = Fetcher::new(Some(addr.port()))?;
        let page = fetcher.get(base.join("5")?, false).await.unwrap();
        assert_eq!(page.body.len(), MAX_BYTES);
        assert_eq!(page.url, base.join("0")?);
        assert!(fetcher.get(base.join("6")?, false).await.is_none());
        assert!(fetcher.get(base.join("0")?, true).await.is_none());
        server.abort();
        Ok(())
    }

    #[test]
    fn only_public_unicast() {
        for ip in [
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "172.32.0.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.1.2.3",
            "169.254.169.254",
            "172.31.0.1",
            "192.0.2.3",
            "192.168.0.1",
            "198.19.0.1",
            "203.0.113.2",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "fc00::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
    }
}
