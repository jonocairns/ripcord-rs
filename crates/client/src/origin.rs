//! Parse once before using an address in different URL stacks (HTTP, chat,
//! Swift and LiveKit). Never repair an explicit HTTP address or move its tokens.

#[cfg(all(
    feature = "test-loopback",
    not(any(
        all(debug_assertions, not(target_os = "ios")),
        all(target_os = "ios", target_abi = "sim")
    ))
))]
compile_error!("test-loopback is only for debug tests and the iOS simulator");

pub const TRUST_NOTICE: &str = "The operator can read messages, including DMs, and open files. Calls are encrypted between your device and the media server. Ripcord doesn’t provide end-to-end encryption.";

/// A canonical origin, with no path, credentials, query or fragment.
pub fn server_origin(address: &str) -> Option<String> {
    let address = address.trim().strip_suffix('/').unwrap_or(address.trim());
    let (scheme, host) = address.split_once("://").unwrap_or(("https", address));
    if host.is_empty()
        || host.contains(['/', '\\', '@', '?', '#', '%'])
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let https = scheme.eq_ignore_ascii_case("https");
    let test = cfg!(feature = "test-loopback")
        && scheme == "http"
        && host
            .strip_prefix("127.0.0.1:")
            .is_some_and(|port| !port.is_empty());
    if !https && !test {
        return None;
    }
    let url = reqwest::Url::parse(&format!("{scheme}://{host}")).ok()?;
    Some(url.origin().ascii_serialization())
}

/// Both WebSocket endpoints are on the server that issued the tokens.
pub fn signal_origin(address: &str) -> Option<String> {
    let origin = server_origin(address)?;
    Some(origin.replacen("http", "ws", 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_and_voice_use_the_same_https_authority() {
        for (address, host) in [
            (" chat.example.org/ ", "chat.example.org"),
            ("HTTPS://Home.Example.org:443", "home.example.org"),
            ("192.168.1.3:8443", "192.168.1.3:8443"),
            ("[::1]:4991", "[::1]:4991"),
        ] {
            assert_eq!(server_origin(address).unwrap(), format!("https://{host}"));
            assert_eq!(signal_origin(address).unwrap(), format!("wss://{host}"));
        }
        for address in [
            "",
            "http://home.example.org",
            "http://192.168.1.3:4992",
            "ws://x",
            "ftp://x",
            "https://x:123456",
            "https://x/../",
            "//x",
            "https://x?y",
            "x#fragment",
            "https://x@other",
            "https://x\\other",
            "x\ny",
            "http://127.0.0.1:",
            "http://127.0.0.1:99@other",
        ] {
            assert_eq!(server_origin(address), None, "{address}");
            assert_eq!(signal_origin(address), None, "{address}");
        }
        assert_eq!(
            server_origin("http://127.0.0.1:4991").is_some(),
            cfg!(feature = "test-loopback")
        );
    }
}
