use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};

/// Server settings, read once at start from the environment and the v2.8
/// `config.ini` in the data dir.
#[derive(Debug, Clone)]
pub struct Config {
    /// Holds `db.sqlite` and `config.ini`. `RIPCORD_DATA_DIR`, else the v2.8
    /// location, so an existing install is adopted by a restart.
    pub data_dir: PathBuf,
    /// `RIPCORD_HOST` (default `0.0.0.0`) and `RIPCORD_PORT`, else
    /// `SHARKORD_PORT`, else `[server] port` in `config.ini`, else 4991.
    /// Port 0 picks a free port; the `listening` log line reports it.
    pub listen: SocketAddr,
    /// Login and 2FA attempts allowed per client IP per minute
    /// (`RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE`, default 5). The e2e suite raises
    /// it because all its clients share 127.0.0.1.
    pub login_attempts_per_minute: u32,
    /// How long a WebSocket may stay silent before the server closes it
    /// (`RIPCORD_IDLE_TIMEOUT_SECS`, default 60). Clients ping every 20 s;
    /// only the e2e suite shortens this.
    pub idle_timeout: Duration,
    /// Allow the e2e preview fixture at 127.0.0.1 on this one port, only
    /// in a debug server listening on loopback.
    pub preview_test_port: Option<u16>,
    /// Reverse proxies whose `X-Forwarded-For` is believed
    /// (`RIPCORD_TRUSTED_PROXIES`: comma-separated addresses and CIDR ranges,
    /// default none). See `client_ip`.
    pub trusted_proxies: Vec<ipnet::IpNet>,
}

impl Config {
    pub fn from_env() -> Result<Config> {
        let data_dir = match std::env::var_os("RIPCORD_DATA_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => default_data_dir()?,
        };
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data dir {}", data_dir.display()))?;

        let port = match env_parse::<u16>("RIPCORD_PORT")?.or(env_parse("SHARKORD_PORT")?) {
            Some(port) => port,
            None => ini_port(&data_dir.join("config.ini"))?.unwrap_or(4991),
        };
        let host = env_parse::<IpAddr>("RIPCORD_HOST")?.unwrap_or(Ipv4Addr::UNSPECIFIED.into());
        let trusted_proxies = crate::client_ip::parse_list(
            &std::env::var("RIPCORD_TRUSTED_PROXIES").unwrap_or_default(),
        )
        .map_err(|entry| {
            anyhow::anyhow!("RIPCORD_TRUSTED_PROXIES: {entry} is not an address or CIDR range")
        })?;

        Ok(Config {
            data_dir,
            listen: SocketAddr::new(host, port),
            login_attempts_per_minute: env_parse("RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE")?.unwrap_or(5),
            idle_timeout: Duration::from_secs(
                env_parse("RIPCORD_IDLE_TIMEOUT_SECS")?.unwrap_or(60),
            ),
            preview_test_port: if cfg!(debug_assertions) && host.is_loopback() {
                env_parse("RIPCORD_E2E_PREVIEW_PORT")?
            } else {
                None
            },
            trusted_proxies,
        })
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("db.sqlite")
    }
}

fn env_parse<T: std::str::FromStr>(name: &str) -> Result<Option<T>> {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => value
            .parse()
            .map(Some)
            .map_err(|_| anyhow::anyhow!("{name} has an invalid value: {value}")),
        _ => Ok(None),
    }
}

/// The directory the v2.8 server used in production.
fn default_data_dir() -> Result<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".config")))
    };
    Ok(base
        .context("cannot find the home directory; set RIPCORD_DATA_DIR")?
        .join("sharkord"))
}

/// Reads `port` from the `[server]` section of a v2.8 `config.ini`.
fn ini_port(path: &Path) -> Result<Option<u16>> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(None);
    };
    let mut in_server = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_server = line == "[server]";
        } else if in_server
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "port"
        {
            let value = value.trim().trim_matches('"');
            return value
                .parse()
                .map(Some)
                .with_context(|| format!("invalid port in {}", path.display()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_port_from_the_server_section_only() {
        let dir = std::env::temp_dir().join(format!("ripcord-ini-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.ini");
        std::fs::write(
            &path,
            "[webRtc]\nport=40000\n\n[server]\ndebug=false\nport=5123\n",
        )
        .unwrap();
        assert_eq!(ini_port(&path).unwrap(), Some(5123));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
