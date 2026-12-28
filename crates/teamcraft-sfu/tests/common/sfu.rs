//! The SFU a test calls through, in the test's own process, and how a client reaches it.

// clippy.toml only relaxes these lints inside #[test] functions; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{Ipv6Addr, SocketAddr};
use std::sync::Arc;

use teamcraft_sfu::auth::DevTokenVerifier;
use teamcraft_sfu::config::SfuConfig;
use teamcraft_sfu::server::{CALL_PATH, Sfu, SfuControl};
use wtransport::{ClientConfig, Connection, Endpoint, Identity};

/// An SFU that runs until the test's runtime ends.
pub struct RunningSfu {
  /// Where it listens, over IPv6; the port takes IPv4 as well.
  pub address: SocketAddr,
  pub port: u16,
  pub certificate_hash: [u8; 32],
  pub control: SfuControl,
}

impl RunningSfu {
  /// Runs an SFU of [`bind_sfu`], after the test added what is special about it.
  pub fn run(sfu: Sfu) -> Self {
    let port = sfu.local_addr().unwrap().port();
    let running = Self {
      address: SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port),
      port,
      certificate_hash: *sfu.certificate_hash().as_ref(),
      control: sfu.control(),
    };
    tokio::spawn(sfu.run());
    running
  }
}

/// Starts an SFU with the default configuration.
pub fn start_sfu() -> RunningSfu {
  start_sfu_with(SfuConfig::default())
}

/// Starts an SFU with `config`, on a free port.
pub fn start_sfu_with(config: SfuConfig) -> RunningSfu {
  RunningSfu::run(bind_sfu(config))
}

/// Binds an SFU with `config` on a free port of both IP families, with a certificate of its own
/// and development tokens; it answers once it runs.
pub fn bind_sfu(config: SfuConfig) -> Sfu {
  let config = SfuConfig {
    bind_addr: SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    ..config
  };
  let identity = Identity::self_signed(["localhost", "127.0.0.1", "::1"]).unwrap();
  Sfu::bind(config, identity, Arc::new(DevTokenVerifier)).unwrap()
}

/// The call URL of the SFU on this machine's `port`.
pub fn sfu_url(port: u16) -> String {
  call_url(SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port))
}

/// The call URL of the SFU at `address`.
pub fn call_url(address: SocketAddr) -> String {
  format!("https://{address}{CALL_PATH}")
}

/// A bare WebTransport session with the SFU, for a test that speaks the protocol itself.
pub async fn connect(address: SocketAddr, certificate_hash: [u8; 32]) -> Connection {
  let config = ClientConfig::builder()
    .with_bind_default()
    .with_server_certificate_hashes([certificate_hash.into()])
    .build();
  Endpoint::client(config)
    .unwrap()
    .connect(call_url(address))
    .await
    .unwrap()
}
