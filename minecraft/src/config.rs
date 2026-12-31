use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use thiserror::Error;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub max_connections: usize,
    /// How long a client may take from connecting to entering the world.
    pub login_timeout: Duration,
    /// A keep-alive is sent this often. A client that has not answered the previous one by then is
    /// disconnected.
    pub keep_alive_interval: Duration,
    /// How long a client may refuse to read what we send it.
    pub write_timeout: Duration,
    pub max_view_distance: u8,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 25565)),
            max_connections: 32,
            login_timeout: Duration::from_secs(30),
            keep_alive_interval: Duration::from_secs(15),
            write_timeout: Duration::from_secs(15),
            max_view_distance: 10,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error(
    "refusing to listen on {0}: accounts are not checked, so the address must be loopback, \
     private (10/8, 172.16/12, 192.168/16, fc00::/7) or Tailscale (100.64.0.0/10)"
)]
pub struct PublicAddress(IpAddr);

pub fn require_private(address: IpAddr) -> Result<(), PublicAddress> {
    let allowed = match address.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            let is_tailscale = a == 100 && (64..128).contains(&b);
            v4.is_loopback() || v4.is_private() || is_tailscale
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    };
    allowed.then_some(()).ok_or(PublicAddress(address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_loopback_private_and_tailscale_addresses() {
        for ok in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.5",
            "100.64.0.1",
            "100.127.255.255",
            "::1",
            "fd7a:115c:a1e0::1",
            "::ffff:192.168.1.5",
        ] {
            assert_eq!(require_private(ok.parse().unwrap()), Ok(()), "{ok}");
        }
        for public in [
            "0.0.0.0",
            "8.8.8.8",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.0",
            "::",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(
                require_private(public.parse().unwrap()).is_err(),
                "{public}"
            );
        }
    }
}
