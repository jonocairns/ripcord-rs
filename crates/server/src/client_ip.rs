//! The client address that rate limits and the activity log use. Behind a
//! reverse proxy every request arrives from the proxy, so a request whose TCP
//! peer is a trusted proxy ([`Config::trusted_proxies`]) is attributed to the
//! address the proxies recorded in `X-Forwarded-For`. The header is ignored
//! from any other peer, so a client that reaches the port directly cannot
//! pick its own address.
//!
//! [`Config::trusted_proxies`]: crate::config::Config::trusted_proxies

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::request::Parts,
};
use ipnet::IpNet;

use crate::{error::ApiError, state::SharedState};

pub struct ClientIp(pub IpAddr);

impl FromRequestParts<SharedState> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &SharedState) -> Result<Self, ApiError> {
        let ConnectInfo(peer) = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .ok_or_else(|| ApiError::internal("no connection info"))?;
        let forwarded: Vec<&str> = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        Ok(ClientIp(resolve(
            peer.ip(),
            &forwarded,
            &state.trusted_proxies,
        )))
    }
}

/// Walks `X-Forwarded-For` from the right while each hop is trusted. The
/// first untrusted address is the client: entries to its left are whatever
/// that client sent, so they are never believed. An entry that is not an
/// address stops the walk at the last trusted hop.
fn resolve(peer: IpAddr, forwarded_for: &[&str], trusted: &[IpNet]) -> IpAddr {
    let is_trusted = |ip: &IpAddr| trusted.iter().any(|net| net.contains(ip));
    let mut client = peer.to_canonical();
    if !is_trusted(&client) {
        return client;
    }
    for entry in forwarded_for.iter().flat_map(|v| v.split(',')).rev() {
        let entry = entry.trim();
        let Some(ip) = entry
            .parse::<IpAddr>()
            .or_else(|_| entry.parse::<SocketAddr>().map(|a| a.ip()))
            .ok()
        else {
            break;
        };
        client = ip.to_canonical();
        if !is_trusted(&client) {
            break;
        }
    }
    client
}

/// Parses a comma-separated list of addresses and CIDR ranges.
pub fn parse_list(list: &str) -> Result<Vec<IpNet>, String> {
    list.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .parse::<IpNet>()
                .or_else(|_| entry.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_| entry.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn believes_the_header_only_from_a_trusted_peer() {
        let trusted = parse_list("10.0.0.0/8, 192.168.1.5").unwrap();
        // A direct client cannot choose its address.
        assert_eq!(
            resolve(ip("203.0.113.9"), &["198.51.100.1"], &trusted),
            ip("203.0.113.9")
        );
        assert_eq!(
            resolve(ip("192.168.1.5"), &["198.51.100.1"], &trusted),
            ip("198.51.100.1")
        );
        assert_eq!(resolve(ip("192.168.1.6"), &[], &trusted), ip("192.168.1.6"));
    }

    #[test]
    fn takes_the_rightmost_untrusted_hop() {
        let trusted = parse_list("10.0.0.0/8").unwrap();
        // The client sent a fake first entry; the proxies appended the rest.
        let chain = ["6.6.6.6, 198.51.100.7", "10.1.2.3"];
        assert_eq!(
            resolve(ip("10.0.0.1"), &chain, &trusted),
            ip("198.51.100.7")
        );
        // Every hop trusted: the leftmost is the best known.
        assert_eq!(
            resolve(ip("10.0.0.1"), &["10.9.9.9, 10.1.1.1"], &trusted),
            ip("10.9.9.9")
        );
        // Garbage right of every untrusted hop stops at the last trusted one.
        assert_eq!(
            resolve(ip("10.0.0.1"), &["198.51.100.7, unknown"], &trusted),
            ip("10.0.0.1")
        );
    }

    #[test]
    fn maps_ipv4_in_ipv6_to_ipv4() {
        let trusted = parse_list("127.0.0.1").unwrap();
        assert_eq!(
            resolve(ip("::ffff:127.0.0.1"), &["[2001:db8::1]:443"], &trusted),
            ip("2001:db8::1")
        );
        assert_eq!(
            resolve(ip("::ffff:10.0.0.1"), &[], &trusted),
            ip("10.0.0.1")
        );
    }

    #[test]
    fn rejects_entries_that_are_not_addresses() {
        assert_eq!(parse_list("10.0.0.0/8, nginx"), Err("nginx".to_string()));
        assert_eq!(parse_list(" ").unwrap(), vec![]);
    }
}
