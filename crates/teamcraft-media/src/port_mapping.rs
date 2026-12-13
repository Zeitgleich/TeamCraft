//! Port mapping for the direct path (#127, ARCHITECTURE.md §6.7, "Endpoint discovery"): asks the
//! router to forward a UDP port to the direct path socket, so the other device reaches it even
//! where the NAT would drop its packets. PCP (RFC 6887), NAT-PMP (RFC 6886) and UPnP-IGD are asked
//! at once; the first mapping granted is the candidate, renewed at half its lifetime while the call
//! runs and removed when it ends. Where no router answers, nothing changes: the call has its other
//! candidates and the SFU.
//!
//! On IPv6 there is no NAT, but the router's stateful firewall drops what nobody inside asked for.
//! [`PortMapper::start_pinhole`] asks the IPv6 default router through PCP for a pinhole to the
//! socket's own global address (RFC 6887 §11.1), renewed and removed the same way; a router whose
//! firewall translates the address (NPTv6) names the outside one, which is offered too. Once the
//! other device's offer is in, [`PortMapper::narrow_to`] narrows the pinhole to its IPv6
//! candidates with PCP's FILTER option (RFC 6887 §13.3, #2752); a router that refuses the option
//! keeps the pinhole open to anyone, as before, and the socket's pinned QUIC handshake stays what
//! protects it. Answers are untrusted ([`crate::port_mapping_wire`]); UPnP's description and SOAP answers are read by
//! `igd-next`, which bounds their size and only follows URLs of the router that answered. A
//! router's external address that the other device couldn't reach is never offered. Addresses are
//! never logged.

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use igd_next::aio::Gateway;
use igd_next::aio::tokio::{Tokio, search_gateway};
use igd_next::{PortMappingProtocol, SearchOptions};
use rand_core::{OsRng, RngCore};
use thiserror::Error;
use tokio::net::UdpSocket;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::debug;

use crate::port_mapping_wire::{
  GATEWAY_PORT, GrantedMapping, MAX_ANSWER_BYTES, MAX_PCP_FILTERS, MappingAnswerError, PCP_NONCE_BYTES,
  RemoteScope, is_filter_refusal, is_reachable_external, is_reachable_external_v6,
  nat_pmp_external_address_request, nat_pmp_map_request, pcp_map_request, read_nat_pmp_external_address,
  read_nat_pmp_map, read_pcp_map,
};

/// The lifetime asked for: renewed at half of it, so a mapping left behind by a crash is gone
/// within this.
pub const MAPPING_LIFETIME: Duration = Duration::from_secs(20 * 60);
/// NAT-PMP's and PCP's waits for an answer before the request is sent again (RFC 6886 §3.1 starts
/// at 250 ms and doubles); three tries, so a router that doesn't speak it costs under 2 s.
const ANSWER_WAITS: [Duration; 3] = [
  Duration::from_millis(250),
  Duration::from_millis(500),
  Duration::from_millis(1000),
];
/// How long UPnP's search for a router waits for answers.
const UPNP_SEARCH: Duration = Duration::from_secs(2);
/// The wait after a round that found no mapping; it doubles up to [`MAX_RETRY_WAIT`]. Routers
/// rarely start offering mappings during a call, so the tries are far apart.
const FIRST_RETRY_WAIT: Duration = Duration::from_secs(60);
const MAX_RETRY_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long the removal of the mapping at the end may take.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(2);
/// The description UPnP routers show in their mapping lists.
const UPNP_DESCRIPTION: &str = "TeamCraft call";

/// Keeps a port mapping (or an IPv6 pinhole) for the direct path socket while it lives: maps when
/// started, renews, and removes the mapping once stopped or dropped (in a task of its own, so the removal runs after
/// the call is gone).
pub struct PortMapper {
  maybe_stop: Option<oneshot::Sender<()>>,
  /// The remote peers a pinhole is narrowed to; empty until the other device's offer is in.
  peers: watch::Sender<Vec<SocketAddrV6>>,
  task: JoinHandle<()>,
}

/// Which protocol granted a mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingProtocol {
  Pcp,
  NatPmp,
  Upnp,
}

/// A mapping the router holds for the direct path socket.
#[derive(Debug, Clone)]
pub struct PortMapping {
  pub protocol: MappingProtocol,
  /// Where the other device reaches the socket.
  pub external: SocketAddr,
  pub lifetime: Duration,
  /// Whom the router lets in: a pinhole the router narrowed is [`RemoteScope::OnlyPeers`].
  pub scope: RemoteScope,
  network: LocalNetwork,
  internal_port: u16,
  nonce: [u8; PCP_NONCE_BYTES],
  /// The peers the pinhole was asked to be narrowed to.
  peers: Vec<SocketAddrV6>,
  filtering: Filtering,
  maybe_upnp: Option<Arc<Gateway<Tokio>>>,
}

/// Whether a pinhole's requests carry FILTER options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filtering {
  /// They do, once there are peers to name.
  Ask,
  /// The router refused them: its renewals ask for the plain pinhole, not again for filters it
  /// would refuse for the same reason (RFC 6887 §7.4: the same request gets the same error).
  Refused,
}

/// The local network as the mapping sees it: the default gateway, where PCP and NAT-PMP are asked,
/// and the own address toward it. Both of one family: IPv4 for a mapping, IPv6 for a pinhole (the
/// gateway usually link-local, with its interface as the scope).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalNetwork {
  pub gateway: SocketAddr,
  pub local_ip: IpAddr,
}

/// Why no mapping was granted.
#[derive(Debug, Error)]
pub enum PortMapError {
  #[error("no default gateway")]
  NoGateway,
  #[error(transparent)]
  Io(#[from] io::Error),
  #[error("the router didn't answer")]
  NoAnswer,
  #[error(transparent)]
  Answer(#[from] MappingAnswerError),
  #[error("UPnP: {0}")]
  Upnp(String),
}

/// A PCP mapping nonce (RFC 6887 §11.1).
type Nonce = [u8; PCP_NONCE_BYTES];

type Attempt = Pin<Box<dyn Future<Output = Result<PortMapping, PortMapError>> + Send>>;

impl PortMapper {
  /// Starts mapping the IPv4 `internal_port` through PCP, NAT-PMP and UPnP; `on_change` hears the
  /// external address whenever it changes (`None`: no mapping any more).
  pub fn start(internal_port: u16, on_change: impl Fn(Option<SocketAddr>) + Send + 'static) -> Self {
    Self::keep(
      move |_peers, maybe_nonce| async move {
        let network = LocalNetwork::discover().await?;
        map_port(network, internal_port, maybe_nonce).await
      },
      on_change,
    )
  }

  /// Starts keeping a PCP pinhole through the IPv6 router's firewall for `internal_port` of the
  /// own global address `local_ip`; `on_change` as for [`Self::start`]. It is open to any remote
  /// address until [`Self::narrow_to`] names the other device.
  pub fn start_pinhole(
    internal_port: u16,
    local_ip: Ipv6Addr,
    on_change: impl Fn(Option<SocketAddr>) + Send + 'static,
  ) -> Self {
    Self::keep(
      move |peers, maybe_nonce| async move {
        let network = LocalNetwork::discover_ipv6(local_ip).await?;
        open_pinhole(network, internal_port, &peers, maybe_nonce).await
      },
      on_change,
    )
  }

  /// Narrows the pinhole to `peers`, the other device's candidates from its sealed offer: only
  /// their global IPv6 addresses count, at most [`MAX_PCP_FILTERS`]. A changed set is sent to the
  /// router at once and replaces the old one in one request. No such address leaves the pinhole
  /// as it is: nobody new to let in, and widening it again would help nobody. An IPv4 mapping
  /// ignores this.
  pub fn narrow_to(&self, peers: impl IntoIterator<Item = SocketAddrV6>) {
    let mut wanted: Vec<SocketAddrV6> = Vec::with_capacity(MAX_PCP_FILTERS);
    for peer in peers {
      let peer = SocketAddrV6::new(*peer.ip(), peer.port(), 0, 0);
      if is_reachable_external_v6(*peer.ip()) && peer.port() != 0 && !wanted.contains(&peer) {
        wanted.push(peer);
      }
      if wanted.len() == MAX_PCP_FILTERS {
        break;
      }
    }
    if wanted.is_empty() {
      return;
    }
    self.peers.send_if_modified(|peers| {
      let is_new = *peers != wanted;
      if is_new {
        *peers = wanted;
      }
      is_new
    });
  }

  /// Stops renewing and removes the mapping (in the background).
  pub fn stop(&mut self) {
    if let Some(stop) = self.maybe_stop.take() {
      // The task may have ended already; nothing to remove then.
      let _ = stop.send(());
    }
  }

  /// Whether the background task still runs (it ends after the removal).
  pub fn is_running(&self) -> bool {
    !self.task.is_finished()
  }

  fn keep<F>(
    acquire: impl Fn(Vec<SocketAddrV6>, Option<Nonce>) -> F + Send + 'static,
    on_change: impl Fn(Option<SocketAddr>) + Send + 'static,
  ) -> Self
  where
    F: Future<Output = Result<PortMapping, PortMapError>> + Send + 'static,
  {
    let (stop, stopped) = oneshot::channel();
    let (peers, peers_rx) = watch::channel(Vec::new());
    let task = tokio::spawn(keep_mapped(acquire, on_change, peers_rx, stopped));
    Self {
      maybe_stop: Some(stop),
      peers,
      task,
    }
  }
}

impl Drop for PortMapper {
  fn drop(&mut self) {
    self.stop();
  }
}

impl LocalNetwork {
  /// The default IPv4 gateway and the own address on its interface, from the system's routes.
  pub async fn discover() -> Result<Self, PortMapError> {
    let interface = tokio::task::spawn_blocking(netdev::get_default_interface)
      .await
      .map_err(|_| PortMapError::NoGateway)?
      .map_err(|_| PortMapError::NoGateway)?;
    let gateway = interface
      .gateway
      .as_ref()
      .and_then(|gateway| gateway.ipv4.first().copied())
      .ok_or(PortMapError::NoGateway)?;
    let local_ip = interface
      .ipv4
      .iter()
      .map(|net| net.addr())
      .find(|ip| !ip.is_loopback() && !ip.is_unspecified())
      .ok_or(PortMapError::NoGateway)?;
    Ok(Self {
      gateway: SocketAddr::V4(SocketAddrV4::new(gateway, GATEWAY_PORT)),
      local_ip: IpAddr::V4(local_ip),
    })
  }

  /// The IPv6 default router of the interface that holds the global address `local_ip`, where PCP
  /// is asked for a pinhole. A link-local router address gets that interface as its scope.
  pub async fn discover_ipv6(local_ip: Ipv6Addr) -> Result<Self, PortMapError> {
    if !is_reachable_external_v6(local_ip) {
      return Err(MappingAnswerError::UnusableExternal.into());
    }
    let interfaces = tokio::task::spawn_blocking(netdev::get_interfaces)
      .await
      .map_err(|_| PortMapError::NoGateway)?;
    let interface = interfaces
      .iter()
      .find(|interface| interface.ipv6.iter().any(|net| net.addr() == local_ip))
      .ok_or(PortMapError::NoGateway)?;
    let gateway = interface
      .gateway
      .as_ref()
      .and_then(|gateway| gateway.ipv6.first().copied())
      .filter(|gateway| !gateway.is_unspecified() && !gateway.is_multicast())
      .ok_or(PortMapError::NoGateway)?;
    let is_link_local = (gateway.segments()[0] & 0xffc0) == 0xfe80;
    let scope_id = if is_link_local { interface.index } else { 0 };
    Ok(Self {
      gateway: SocketAddr::V6(SocketAddrV6::new(gateway, GATEWAY_PORT, 0, scope_id)),
      local_ip: IpAddr::V6(local_ip),
    })
  }
}

/// Asks PCP, NAT-PMP and UPnP at once for a mapping of `internal_port`; the first granted one is
/// taken. PCP asks with `maybe_nonce` where given (the nonce of a mapping the router may still
/// hold), else with a fresh one. A protocol that grants one later to another external address has it removed again; one
/// to the same external address is the same entry of the same router and stays with the winner.
pub async fn map_port(
  network: LocalNetwork,
  internal_port: u16,
  maybe_nonce: Option<Nonce>,
) -> Result<PortMapping, PortMapError> {
  let nonce = maybe_nonce.unwrap_or_else(fresh_nonce);
  let mut attempts: FuturesUnordered<Attempt> = FuturesUnordered::new();
  attempts.push(Box::pin(map_pcp(network, internal_port, nonce, Vec::new())));
  attempts.push(Box::pin(map_nat_pmp(network, internal_port)));
  attempts.push(Box::pin(map_upnp(network, internal_port)));
  let mut maybe_error = None;
  while let Some(result) = attempts.next().await {
    match result {
      Ok(mapping) => {
        let external = mapping.external;
        tokio::spawn(async move {
          while let Some(late) = attempts.next().await {
            if let Ok(late) = late
              && late.external != external
            {
              remove(&late).await;
            }
          }
        });
        return Ok(mapping);
      },
      Err(error) => maybe_error = Some(error),
    }
  }
  Err(maybe_error.unwrap_or(PortMapError::NoAnswer))
}

/// Asks PCP for a pinhole through the IPv6 router's firewall to `internal_port` of the own address
/// (`network` is IPv6), narrowed to `peers` where there are any, with `maybe_nonce` as for
/// [`map_port`]. NAT-PMP and UPnP-IGD's IPv4 mappings don't apply; UPnP's IPv6 firewall service is
/// rare in home routers and left out.
pub async fn open_pinhole(
  network: LocalNetwork,
  internal_port: u16,
  peers: &[SocketAddrV6],
  maybe_nonce: Option<Nonce>,
) -> Result<PortMapping, PortMapError> {
  if !network.local_ip.is_ipv6() {
    return Err(PortMapError::NoGateway);
  }
  let nonce = maybe_nonce.unwrap_or_else(fresh_nonce);
  map_pinhole(network, internal_port, nonce, peers.to_vec(), Filtering::Ask).await
}

/// Renews `mapping` with the protocol that granted it; the router may move it.
pub async fn renew(mapping: &PortMapping) -> Result<PortMapping, PortMapError> {
  match mapping.protocol {
    MappingProtocol::Pcp if mapping.network.local_ip.is_ipv6() => {
      map_pinhole(
        mapping.network,
        mapping.internal_port,
        mapping.nonce,
        mapping.peers.clone(),
        mapping.filtering,
      )
      .await
    },
    MappingProtocol::Pcp => map_pcp(mapping.network, mapping.internal_port, mapping.nonce, Vec::new()).await,
    MappingProtocol::NatPmp => map_nat_pmp(mapping.network, mapping.internal_port).await,
    MappingProtocol::Upnp => {
      let Some(gateway) = mapping.maybe_upnp.clone() else {
        return Err(PortMapError::NoAnswer);
      };
      let SocketAddr::V4(held) = mapping.external else {
        return Err(PortMapError::NoAnswer);
      };
      upnp_add(gateway, mapping.network, mapping.internal_port, Some(held)).await
    },
  }
}

/// Removes `mapping`; a router that doesn't answer lets it expire.
pub async fn remove(mapping: &PortMapping) {
  let result = match mapping.protocol {
    MappingProtocol::Pcp => {
      let request = pcp_map_request(
        mapping.network.local_ip,
        mapping.internal_port,
        Duration::ZERO,
        &mapping.nonce,
        &[],
      );
      // PCP answers a removal with lifetime 0, which `read_pcp_map` refuses as too short: any
      // answer will do.
      exchange(mapping.network, &request, |_| Ok(())).await
    },
    MappingProtocol::NatPmp => {
      let request = nat_pmp_map_request(mapping.internal_port, Duration::ZERO);
      exchange(mapping.network, &request, |_| Ok(())).await
    },
    MappingProtocol::Upnp => match &mapping.maybe_upnp {
      Some(gateway) => gateway
        .remove_port(PortMappingProtocol::UDP, mapping.external.port())
        .await
        .map_err(|error| PortMapError::Upnp(error.to_string())),
      None => Ok(()),
    },
  };
  if let Err(error) = result {
    debug!(%error, protocol = ?mapping.protocol, "the port mapping couldn't be removed: it expires");
  }
}

/// Maps (`acquire`, with the peers known so far), renews at half the lifetime and at once when the
/// peers change, retries with a backoff after failures, and removes the mapping once stopped.
///
/// A PCP mapping whose renewal failed may still be held by the router, which refuses the same
/// mapping under another nonce until it expires (NOT_AUTHORIZED, RFC 6887 §11.3): the next try
/// asks with the old nonce.
async fn keep_mapped<F>(
  acquire: impl Fn(Vec<SocketAddrV6>, Option<Nonce>) -> F,
  on_change: impl Fn(Option<SocketAddr>),
  mut peers: watch::Receiver<Vec<SocketAddrV6>>,
  mut stopped: oneshot::Receiver<()>,
) where
  F: Future<Output = Result<PortMapping, PortMapError>>,
{
  let mut maybe_mapping: Option<PortMapping> = None;
  let mut maybe_lost_nonce: Option<Nonce> = None;
  let mut failed: u32 = 0;
  let mut next = Instant::now();
  loop {
    tokio::select! {
      _ = &mut stopped => break,
      () = tokio::time::sleep_until(next) => {},
      changed = peers.changed() => {
        // The sender lives in the `PortMapper`, which sends the stop before it goes.
        if changed.is_err() {
          break;
        }
        // Without a mapping the next try takes the new peers along; it keeps its backoff.
        if maybe_mapping.is_none() {
          continue;
        }
      },
    }
    let wanted = peers.borrow_and_update().clone();
    let result = match &maybe_mapping {
      Some(mapping) => renew(&mapping.with_peers(wanted)).await,
      None => acquire(wanted, maybe_lost_nonce).await,
    };
    match result {
      Ok(mapping) => {
        let is_new = maybe_mapping
          .as_ref()
          .is_none_or(|held| held.external != mapping.external);
        let is_rescoped = maybe_mapping
          .as_ref()
          .is_none_or(|held| held.scope != mapping.scope);
        if is_new || is_rescoped {
          debug!(
            protocol = ?mapping.protocol,
            scope = ?mapping.scope,
            lifetime_s = mapping.lifetime.as_secs(),
            "port mapped"
          );
        }
        if is_new {
          on_change(Some(mapping.external));
        }
        failed = 0;
        maybe_lost_nonce = None;
        next = Instant::now() + mapping.lifetime / 2;
        maybe_mapping = Some(mapping);
      },
      Err(error) => {
        debug!(%error, "no port mapping");
        if let Some(lost) = maybe_mapping.take() {
          if lost.protocol == MappingProtocol::Pcp {
            maybe_lost_nonce = Some(lost.nonce);
          }
          on_change(None);
        }
        next = Instant::now() + retry_wait(failed);
        failed = failed.saturating_add(1);
      },
    }
  }
  if let Some(mapping) = maybe_mapping {
    // The router lets an unremoved mapping expire.
    let _ = tokio::time::timeout(REMOVE_TIMEOUT, remove(&mapping)).await;
  }
}

/// Asks PCP for the pinhole narrowed to `peers` (while the router hasn't refused filters); a router
/// that refuses them gets the plain request at once, and the pinhole stays open to anyone.
async fn map_pinhole(
  network: LocalNetwork,
  internal_port: u16,
  nonce: [u8; PCP_NONCE_BYTES],
  peers: Vec<SocketAddrV6>,
  filtering: Filtering,
) -> Result<PortMapping, PortMapError> {
  if peers.is_empty() || filtering == Filtering::Refused {
    let mut mapping = map_pcp(network, internal_port, nonce, Vec::new()).await?;
    mapping.peers = peers;
    mapping.filtering = filtering;
    return Ok(mapping);
  }
  match map_pcp(network, internal_port, nonce, peers.clone()).await {
    Err(PortMapError::Answer(MappingAnswerError::Refused(result))) if is_filter_refusal(result) => {
      // A refusal changes nothing on the router (RFC 6887 §7.3): the pinhole is asked again
      // without the filters.
      debug!(
        result,
        "the router refused to narrow the pinhole: open to any remote address"
      );
      let mut mapping = map_pcp(network, internal_port, nonce, Vec::new()).await?;
      mapping.peers = peers;
      mapping.filtering = Filtering::Refused;
      Ok(mapping)
    },
    other => other,
  }
}

async fn map_pcp(
  network: LocalNetwork,
  internal_port: u16,
  nonce: [u8; PCP_NONCE_BYTES],
  peers: Vec<SocketAddrV6>,
) -> Result<PortMapping, PortMapError> {
  let request = pcp_map_request(network.local_ip, internal_port, MAPPING_LIFETIME, &nonce, &peers);
  let granted = exchange(network, &request, |answer| {
    read_pcp_map(answer, network.local_ip, internal_port, &nonce, &peers)
  })
  .await?;
  let ip = granted.maybe_external_ip.ok_or(PortMapError::NoAnswer)?;
  let mut mapping = mapping(MappingProtocol::Pcp, network, internal_port, ip, granted, nonce);
  mapping.peers = peers;
  Ok(mapping)
}

async fn map_nat_pmp(network: LocalNetwork, internal_port: u16) -> Result<PortMapping, PortMapError> {
  let external_ip = exchange(
    network,
    &nat_pmp_external_address_request(),
    read_nat_pmp_external_address,
  )
  .await?;
  let request = nat_pmp_map_request(internal_port, MAPPING_LIFETIME);
  let granted = exchange(network, &request, |answer| {
    read_nat_pmp_map(answer, internal_port)
  })
  .await?;
  Ok(mapping(
    MappingProtocol::NatPmp,
    network,
    internal_port,
    IpAddr::V4(external_ip),
    granted,
    [0; PCP_NONCE_BYTES],
  ))
}

async fn map_upnp(network: LocalNetwork, internal_port: u16) -> Result<PortMapping, PortMapError> {
  let mut options = SearchOptions::default();
  options.bind_addr = SocketAddr::new(network.local_ip, 0);
  options.timeout = Some(UPNP_SEARCH);
  options.single_search_timeout = Some(UPNP_SEARCH);
  let gateway = search_gateway(options)
    .await
    .map_err(|error| PortMapError::Upnp(error.to_string()))?;
  upnp_add(Arc::new(gateway), network, internal_port, None).await
}

/// Adds (or renews) the UDP mapping: the same external port as the internal one where it is free,
/// else whichever the router picks.
async fn upnp_add(
  gateway: Arc<Gateway<Tokio>>,
  network: LocalNetwork,
  internal_port: u16,
  maybe_held: Option<SocketAddrV4>,
) -> Result<PortMapping, PortMapError> {
  let upnp_error = |error: &dyn std::fmt::Display| PortMapError::Upnp(error.to_string());
  let external_ip = match gateway
    .get_external_ip()
    .await
    .map_err(|error| upnp_error(&error))?
  {
    IpAddr::V4(ip) if is_reachable_external(ip) => ip,
    _ => return Err(MappingAnswerError::UnusableExternal.into()),
  };
  let local = SocketAddr::new(network.local_ip, internal_port);
  let lease = u32::try_from(MAPPING_LIFETIME.as_secs()).unwrap_or(u32::MAX);
  let wanted = maybe_held.map_or(internal_port, |held| held.port());
  let external_port = match gateway
    .add_port(PortMappingProtocol::UDP, wanted, local, lease, UPNP_DESCRIPTION)
    .await
  {
    Ok(()) => wanted,
    Err(_) => gateway
      .add_any_port(PortMappingProtocol::UDP, local, lease, UPNP_DESCRIPTION)
      .await
      .map_err(|error| upnp_error(&error))?,
  };
  if external_port == 0 {
    return Err(MappingAnswerError::UnusableExternal.into());
  }
  Ok(PortMapping {
    protocol: MappingProtocol::Upnp,
    external: SocketAddr::V4(SocketAddrV4::new(external_ip, external_port)),
    lifetime: MAPPING_LIFETIME,
    scope: RemoteScope::Anyone,
    network,
    internal_port,
    nonce: [0; PCP_NONCE_BYTES],
    peers: Vec::new(),
    filtering: Filtering::Ask,
    maybe_upnp: Some(gateway),
  })
}

/// Sends `request` to the network's gateway and waits for an answer `read` takes, sending again
/// after each of [`ANSWER_WAITS`]. A refusal or a useless mapping ends it at once; anything else
/// that arrives and isn't the answer (another request's answer, garbage) is skipped.
async fn exchange<T>(
  network: LocalNetwork,
  request: &[u8],
  read: impl Fn(&[u8]) -> Result<T, MappingAnswerError>,
) -> Result<T, PortMapError> {
  // On IPv6 from the own global address: PCP refuses a request whose source isn't the client
  // address it names (ADDRESS_MISMATCH), and a link-local gateway would get a link-local source.
  let bind = match network.local_ip {
    IpAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
    IpAddr::V6(ip) => SocketAddr::from((ip, 0)),
  };
  let socket = UdpSocket::bind(bind).await?;
  // Connected: the system drops datagrams from anybody but the gateway's port.
  socket.connect(network.gateway).await?;
  let mut buffer = vec![0u8; MAX_ANSWER_BYTES + 1];
  for wait in ANSWER_WAITS {
    socket.send(request).await?;
    let deadline = Instant::now() + wait;
    loop {
      let received = tokio::time::timeout_at(deadline, socket.recv(&mut buffer)).await;
      let Ok(received) = received else {
        break;
      };
      let length = match received {
        Ok(length) => length,
        // ICMP port unreachable: nobody listens there.
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
          return Err(PortMapError::NoAnswer);
        },
        Err(error) => return Err(error.into()),
      };
      match read(&buffer[..length]) {
        Ok(answer) => return Ok(answer),
        // The router's word on this request: no need to ask again.
        Err(
          final_answer @ (MappingAnswerError::Refused(_)
          | MappingAnswerError::UnusableExternal
          | MappingAnswerError::TooShort(_)),
        ) => return Err(final_answer.into()),
        Err(error) => debug!(%error, "an answer that isn't the router's to this request"),
      }
    }
  }
  Err(PortMapError::NoAnswer)
}

fn mapping(
  protocol: MappingProtocol,
  network: LocalNetwork,
  internal_port: u16,
  external_ip: IpAddr,
  granted: GrantedMapping,
  nonce: [u8; PCP_NONCE_BYTES],
) -> PortMapping {
  PortMapping {
    protocol,
    external: SocketAddr::new(external_ip, granted.external_port),
    lifetime: granted.lifetime,
    scope: granted.scope,
    network,
    internal_port,
    nonce,
    peers: Vec::new(),
    filtering: Filtering::Ask,
    maybe_upnp: None,
  }
}

impl PortMapping {
  /// The same mapping, to be renewed narrowed to `peers`. A new set of peers asks for filters
  /// again even where the router refused them: the refusal may not have been the router's (anyone
  /// who sees the request has its nonce), and a router that keeps old filters would otherwise
  /// shut the moved peer out.
  fn with_peers(&self, peers: Vec<SocketAddrV6>) -> Self {
    let filtering = if peers == self.peers {
      self.filtering
    } else {
      Filtering::Ask
    };
    Self {
      peers,
      filtering,
      ..self.clone()
    }
  }
}

fn fresh_nonce() -> Nonce {
  let mut nonce = [0u8; PCP_NONCE_BYTES];
  OsRng.fill_bytes(&mut nonce);
  nonce
}

fn retry_wait(failed: u32) -> Duration {
  FIRST_RETRY_WAIT
    .saturating_mul(1u32 << failed.min(16))
    .min(MAX_RETRY_WAIT)
}

#[cfg(test)]
mod tests {
  use std::sync::Mutex;

  use super::*;

  const INTERNAL_PORT: u16 = 40_000;
  const PUBLIC: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);

  /// A NAT-PMP router on loopback: the mapping is read from its answers.
  #[tokio::test]
  async fn nat_pmp_maps_through_a_router_that_answers() {
    let router = FakeRouter::start(|request| match request {
      [0, 0] => Some(external_answer(PUBLIC).to_vec()),
      [0, 1, ..] => Some(map_answer(INTERNAL_PORT, 41_000, 1200).to_vec()),
      _ => None,
    })
    .await;
    let mapping = map_nat_pmp(router.network(), INTERNAL_PORT).await.unwrap();
    assert_eq!(mapping.protocol, MappingProtocol::NatPmp);
    assert_eq!(mapping.external, public(41_000));
    assert_eq!(mapping.lifetime, Duration::from_secs(1200));
    remove(&mapping).await;
    let requests = router.requests();
    assert_eq!(
      requests.last().unwrap()[..],
      nat_pmp_map_request(INTERNAL_PORT, Duration::ZERO),
      "the removal asks for no time"
    );
  }

  /// Garbage and other requests' answers before the real one are skipped; it still maps.
  #[tokio::test]
  async fn garbage_before_the_answer_is_skipped() {
    let router = FakeRouter::start(|request| match request {
      [0, 0] => Some(external_answer(PUBLIC).to_vec()),
      [0, 1, ..] => Some(map_answer(INTERNAL_PORT, 41_000, 1200).to_vec()),
      _ => None,
    })
    .with_noise(vec![
      vec![0xff; 3],
      vec![0, 129],
      map_answer(INTERNAL_PORT + 1, 9, 1200).to_vec(),
    ])
    .await;
    let mapping = map_nat_pmp(router.network(), INTERNAL_PORT).await.unwrap();
    assert_eq!(mapping.external.port(), 41_000);
  }

  /// A refusal without the request's nonce (a host on the link posing as the gateway) is skipped;
  /// the router's own answer after it still maps.
  #[tokio::test]
  async fn a_spoofed_pcp_refusal_does_not_end_the_attempt() {
    let mut spoofed = [0u8; 60];
    spoofed[0] = 2;
    spoofed[1] = 0x81;
    spoofed[3] = 2;
    spoofed[24..36].copy_from_slice(&[0xee; 12]);
    spoofed[36] = 17;
    spoofed[40..42].copy_from_slice(&INTERNAL_PORT.to_be_bytes());
    let router = FakeRouter::start(|request| {
      (request.len() == 60 && request[0] == 2).then(|| {
        let mut answer = [0u8; 60];
        answer[0] = 2;
        answer[1] = 0x81;
        answer[4..8].copy_from_slice(&1200u32.to_be_bytes());
        answer[24..36].copy_from_slice(&request[24..36]);
        answer[36] = 17;
        answer[40..42].copy_from_slice(&request[40..42]);
        answer[42..44].copy_from_slice(&41_000u16.to_be_bytes());
        answer[44..60].copy_from_slice(&PUBLIC.to_ipv6_mapped().octets());
        answer.to_vec()
      })
    })
    .with_noise(vec![spoofed.to_vec()])
    .await;
    let mapping = map_pcp(router.network(), INTERNAL_PORT, [5; 12], Vec::new())
      .await
      .unwrap();
    assert_eq!(mapping.external, public(41_000));
  }

  /// A router that refuses says so at once.
  #[tokio::test]
  async fn a_refusal_ends_the_attempt() {
    let router = FakeRouter::start(|request| match request {
      [0, 0] => Some(external_answer(PUBLIC).to_vec()),
      [0, 1, ..] => {
        let mut refused = map_answer(INTERNAL_PORT, 0, 0);
        refused[3] = 2;
        Some(refused.to_vec())
      },
      _ => None,
    })
    .await;
    let error = map_nat_pmp(router.network(), INTERNAL_PORT).await.unwrap_err();
    assert!(matches!(
      error,
      PortMapError::Answer(MappingAnswerError::Refused(2))
    ));
  }

  /// A router behind another NAT names an address of the outer NAT's inside: no candidate.
  #[tokio::test]
  async fn an_external_address_behind_another_nat_is_not_taken() {
    let router = FakeRouter::start(|request| match request {
      [0, 0] => Some(external_answer(Ipv4Addr::new(100, 64, 3, 4)).to_vec()),
      _ => None,
    })
    .await;
    let error = map_nat_pmp(router.network(), INTERNAL_PORT).await.unwrap_err();
    assert!(
      matches!(error, PortMapError::Answer(MappingAnswerError::UnusableExternal)),
      "{error}"
    );
  }

  /// PCP's answer names the address and port; its renewal carries the same nonce.
  #[tokio::test]
  async fn pcp_maps_and_renews_with_the_same_nonce() {
    let router = FakeRouter::start(|request| {
      (request.len() == 60 && request[0] == 2).then(|| {
        let mut answer = [0u8; 60];
        answer[0] = 2;
        answer[1] = 0x81;
        answer[4..8].copy_from_slice(&1200u32.to_be_bytes());
        answer[24..36].copy_from_slice(&request[24..36]);
        answer[36] = 17;
        answer[40..42].copy_from_slice(&request[40..42]);
        answer[42..44].copy_from_slice(&41_000u16.to_be_bytes());
        answer[44..60].copy_from_slice(&PUBLIC.to_ipv6_mapped().octets());
        answer.to_vec()
      })
    })
    .await;
    let mapping = map_pcp(router.network(), INTERNAL_PORT, [5; 12], Vec::new())
      .await
      .unwrap();
    assert_eq!(mapping.external, public(41_000));
    let renewed = renew(&mapping).await.unwrap();
    assert_eq!(renewed.external, mapping.external);
    let requests = router.requests();
    assert_eq!(requests[0][24..36], requests[1][24..36]);
  }

  /// Nobody listens: the attempt ends within the waits, without a mapping.
  #[tokio::test]
  async fn a_router_that_never_answers_costs_under_two_seconds() {
    let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let network = LocalNetwork {
      gateway: silent.local_addr().unwrap(),
      local_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    let started = Instant::now();
    assert!(map_nat_pmp(network, INTERNAL_PORT).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
  }

  mod pinhole {
    use super::*;

    /// The IPv6 router grants the pinhole for the own address; the removal at the end asks for no
    /// time with the same nonce.
    #[tokio::test]
    async fn pcp_opens_renews_and_removes_a_pinhole() {
      let router = FakeRouter::start_v6(|request| pinhole_answer(request, 0, EXTERNAL_V6, 1200)).await;
      let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[], None)
        .await
        .unwrap();
      assert_eq!(mapping.protocol, MappingProtocol::Pcp);
      assert_eq!(
        mapping.external,
        SocketAddr::new(IpAddr::V6(EXTERNAL_V6), INTERNAL_PORT)
      );
      let renewed = renew(&mapping).await.unwrap();
      assert_eq!(renewed.external, mapping.external);
      remove(&mapping).await;
      let requests = router.requests();
      assert_eq!(requests.len(), 3);
      assert_eq!(
        requests[0][8..24],
        Ipv6Addr::LOCALHOST.octets(),
        "the own address"
      );
      assert_eq!(requests[0][44..60], [0; 16], "no suggested address");
      assert!(
        requests
          .iter()
          .all(|request| request[24..36] == requests[0][24..36])
      );
      assert_eq!(requests[2][4..8], [0; 4], "the removal asks for no time");
    }

    /// The pinhole's keeper reports it, and removes it when stopped.
    #[tokio::test]
    async fn the_keeper_reports_and_removes_the_pinhole() {
      let router = FakeRouter::start_v6(|request| pinhole_answer(request, 0, EXTERNAL_V6, 1200)).await;
      let network = router.network();
      let (changes_tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
      let mut keeper = PortMapper::keep(
        move |peers: Vec<SocketAddrV6>, maybe_nonce| async move {
          open_pinhole(network, INTERNAL_PORT, &peers, maybe_nonce).await
        },
        move |change| {
          let _ = changes_tx.send(change);
        },
      );
      let first = changes.recv().await.unwrap();
      assert_eq!(
        first,
        Some(SocketAddr::new(IpAddr::V6(EXTERNAL_V6), INTERNAL_PORT))
      );
      keeper.stop();
      tokio::time::timeout(Duration::from_secs(5), async {
        while keeper.is_running() {
          tokio::task::yield_now().await;
        }
      })
      .await
      .unwrap();
      let requests = router.requests();
      assert_eq!(requests.last().unwrap()[4..8], [0; 4], "removed at the end");
    }

    /// A router (or anyone on the link) that names an address nobody outside reaches, or one of the
    /// other family, gives no candidate; nor does a refusal.
    #[tokio::test]
    async fn hostile_or_useless_pinhole_answers_give_no_candidate() {
      for (result, external) in [
        (0, "fe80::1"),
        (0, "fd12::1"),
        (0, "::ffff:198.51.100.7"),
        (0, "ff02::1"),
        (2, "2001:db8:9::1"),
      ] {
        let external: Ipv6Addr = external.parse().unwrap();
        let router =
          FakeRouter::start_v6(move |request| pinhole_answer(request, result, external, 1200)).await;
        assert!(
          open_pinhole(router.network(), INTERNAL_PORT, &[], None)
            .await
            .is_err(),
          "{external} {result}"
        );
      }
    }

    /// Garbage, a NAT-PMP answer and an answer with another nonce before the real one are skipped.
    #[tokio::test]
    async fn noise_before_the_pinhole_answer_is_skipped() {
      let mut other_nonce = [0u8; 60];
      other_nonce[0] = 2;
      other_nonce[1] = 0x81;
      other_nonce[24..36].copy_from_slice(&[0xaa; 12]);
      let router = FakeRouter::start_v6(|request| pinhole_answer(request, 0, EXTERNAL_V6, 1200))
        .with_noise(vec![
          vec![0xff; 7],
          vec![0, 129, 0, 0],
          other_nonce.to_vec(),
          vec![2; 1100],
        ])
        .await;
      let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[], None)
        .await
        .unwrap();
      assert_eq!(mapping.external.ip(), IpAddr::V6(EXTERNAL_V6));
    }

    #[tokio::test]
    async fn an_ipv4_network_opens_no_pinhole() {
      let router = FakeRouter::start(|_| None).await;
      assert!(matches!(
        open_pinhole(router.network(), INTERNAL_PORT, &[], None).await,
        Err(PortMapError::NoGateway)
      ));
      assert!(router.requests().is_empty());
    }

    #[tokio::test]
    async fn a_non_global_own_address_asks_no_router() {
      for local in ["fe80::1", "fd00::1", "::1"] {
        assert!(
          LocalNetwork::discover_ipv6(local.parse().unwrap()).await.is_err(),
          "{local}"
        );
      }
    }

    /// Narrowed to the other device: the request names it in FILTER options, and a router that
    /// confirms them narrowed the pinhole. Renewals and the removal keep the nonce; the removal
    /// carries no filters.
    #[tokio::test]
    async fn a_pinhole_narrowed_to_the_peer_names_it_in_filters() {
      let router = FakeRouter::start_v6(|request| filtering_answer(request, Filters::Echo)).await;
      let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[PEER], None)
        .await
        .unwrap();
      assert_eq!(mapping.scope, RemoteScope::OnlyPeers);
      let renewed = renew(&mapping).await.unwrap();
      assert_eq!(renewed.scope, RemoteScope::OnlyPeers);
      remove(&mapping).await;
      let requests = router.requests();
      assert_eq!(requests.len(), 3);
      for request in &requests[..2] {
        assert_eq!(request.len(), 60 + 2 * 24, "a clearing filter, then the peer's");
        assert_eq!(request[84 + 8..84 + 24], PEER.ip().octets());
        assert_eq!(request[24..36], requests[0][24..36]);
      }
      assert_eq!(requests[2].len(), 60, "the removal carries no filters");
      assert_eq!(requests[2][24..36], requests[0][24..36]);
    }

    /// A router that refuses the FILTER option (UNSUPP_OPTION, MALFORMED_OPTION or
    /// EXCESSIVE_REMOTE_PEERS) gets the plain request at once: the pinhole is open to anyone, as
    /// without narrowing, and its renewals don't ask for filters again.
    #[tokio::test]
    async fn a_router_that_refuses_filters_gets_the_open_pinhole() {
      for code in [5, 6, 13] {
        let router =
          FakeRouter::start_v6(move |request| filtering_answer(request, Filters::Refuse(code))).await;
        let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[PEER], None)
          .await
          .unwrap();
        assert_eq!(mapping.scope, RemoteScope::Anyone, "{code}");
        assert_eq!(mapping.external.ip(), IpAddr::V6(EXTERNAL_V6));
        renew(&mapping).await.unwrap();
        let lengths: Vec<usize> = router.requests().iter().map(Vec::len).collect();
        assert_eq!(lengths, [108, 60, 60], "{code}");
      }
    }

    /// A router that grants the pinhole but doesn't confirm the filters: it is taken as open to
    /// anyone. Another refusal (NO_RESOURCES) is no reason to drop the filters: no pinhole.
    #[tokio::test]
    async fn an_unconfirmed_or_otherwise_refused_filter_is_not_taken_as_narrowed() {
      let router = FakeRouter::start_v6(|request| filtering_answer(request, Filters::Ignore)).await;
      let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[PEER], None)
        .await
        .unwrap();
      assert_eq!(mapping.scope, RemoteScope::Anyone);
      let router = FakeRouter::start_v6(|request| filtering_answer(request, Filters::Refuse(8))).await;
      assert!(matches!(
        open_pinhole(router.network(), INTERNAL_PORT, &[PEER], None).await,
        Err(PortMapError::Answer(MappingAnswerError::Refused(8)))
      ));
      assert_eq!(router.requests().len(), 1);
    }

    /// A spoofed UNSUPP_OPTION without the request's nonce doesn't make the device drop the
    /// filters: the router's own answer after it narrows the pinhole.
    #[tokio::test]
    async fn a_spoofed_filter_refusal_does_not_widen_the_pinhole() {
      let mut spoofed = pcp_map_request(
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        INTERNAL_PORT,
        MAPPING_LIFETIME,
        &[0xee; 12],
        &[PEER],
      );
      spoofed[1] |= 0x80;
      spoofed[3] = 5;
      let router = FakeRouter::start_v6(|request| filtering_answer(request, Filters::Echo))
        .with_noise(vec![spoofed])
        .await;
      let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[PEER], None)
        .await
        .unwrap();
      assert_eq!(mapping.scope, RemoteScope::OnlyPeers);
      assert_eq!(router.requests().len(), 1);
    }

    /// The keeper opens the pinhole to anyone, narrows it at once when the peer's offer comes in,
    /// and again when the offer changes; the candidate isn't reported twice. Addresses nobody
    /// outside reaches don't change it.
    #[tokio::test]
    async fn the_keeper_narrows_the_pinhole_when_the_peer_is_known() {
      let router = FakeRouter::start_v6(|request| filtering_answer(request, Filters::Echo)).await;
      let network = router.network();
      let (changes_tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
      let mut keeper = PortMapper::keep(
        move |peers: Vec<SocketAddrV6>, maybe_nonce| async move {
          open_pinhole(network, INTERNAL_PORT, &peers, maybe_nonce).await
        },
        move |change| {
          let _ = changes_tx.send(change);
        },
      );
      assert!(changes.recv().await.unwrap().is_some());
      assert_eq!(router.requests()[0].len(), 60, "open until the peer is known");
      keeper.narrow_to([
        SocketAddrV6::new("fe80::1".parse().unwrap(), 1, 0, 3),
        SocketAddrV6::new("fd00::1".parse().unwrap(), 1, 0, 0),
      ]);
      keeper.narrow_to([PEER, PEER]);
      wait_for_requests(&router, 2).await;
      let narrowed = &router.requests()[1];
      assert_eq!(narrowed.len(), 60 + 2 * 24, "the peer once");
      assert_eq!(narrowed[84 + 8..84 + 24], PEER.ip().octets());
      keeper.narrow_to([PEER]);
      let moved = SocketAddrV6::new("2001:db8:c::3".parse().unwrap(), 50_002, 0, 0);
      keeper.narrow_to([moved]);
      wait_for_requests(&router, 3).await;
      assert_eq!(router.requests()[2][84 + 8..84 + 24], moved.ip().octets());
      keeper.stop();
      tokio::time::timeout(Duration::from_secs(5), async {
        while keeper.is_running() {
          tokio::task::yield_now().await;
        }
      })
      .await
      .unwrap();
      let requests = router.requests();
      assert_eq!(requests.len(), 4, "no request for an unchanged set");
      assert_eq!(requests[3][4..8], [0; 4], "removed at the end");
      assert!(
        changes.try_recv().is_err(),
        "the same candidate, not reported again"
      );
    }

    /// A refusal of the filters holds for the peers it was given for; a new set asks again. A
    /// refusal from somebody who saw the nonce, or a router that has changed its mind, doesn't
    /// keep a moved peer's filters from going out.
    #[tokio::test]
    async fn a_new_peer_set_asks_for_filters_again_after_a_refusal() {
      let refused_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
      let router = FakeRouter::start_v6(move |request| {
        let has_filters = request.len() > 60;
        if has_filters && !refused_once.swap(true, std::sync::atomic::Ordering::SeqCst) {
          return filtering_answer(request, Filters::Refuse(5));
        }
        filtering_answer(request, Filters::Echo)
      })
      .await;
      let mapping = open_pinhole(router.network(), INTERNAL_PORT, &[PEER], None)
        .await
        .unwrap();
      assert_eq!(mapping.scope, RemoteScope::Anyone);
      let same = renew(&mapping.with_peers(vec![PEER])).await.unwrap();
      assert_eq!(same.scope, RemoteScope::Anyone, "the same peers: not asked again");
      let moved = SocketAddrV6::new("2001:db8:c::3".parse().unwrap(), 50_002, 0, 0);
      let narrowed = renew(&same.with_peers(vec![moved])).await.unwrap();
      assert_eq!(narrowed.scope, RemoteScope::OnlyPeers);
      let lengths: Vec<usize> = router.requests().iter().map(Vec::len).collect();
      assert_eq!(lengths, [108, 60, 60, 108]);
    }

    /// A renewal that gets no answer drops the pinhole, but the router may still hold it: the next
    /// try asks with the same nonce, which a router that refuses others (NOT_AUTHORIZED) grants.
    #[tokio::test(start_paused = true)]
    async fn a_lost_pinhole_is_asked_for_again_with_its_nonce() {
      let first_nonce = Arc::new(Mutex::new(None::<Vec<u8>>));
      let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
      let router = FakeRouter::start_v6(move |request| {
        if request.len() < 60 {
          return None;
        }
        let nonce = request[24..36].to_vec();
        let held = first_nonce
          .lock()
          .unwrap()
          .get_or_insert_with(|| nonce.clone())
          .clone();
        let count = answered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // The first renewal's three tries go unanswered.
        if (1..4).contains(&count) {
          return None;
        }
        let result = if nonce == held { 0 } else { 2 };
        pinhole_answer(request, result, EXTERNAL_V6, 60)
      })
      .await;
      let network = router.network();
      let (changes_tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
      let _keeper = PortMapper::keep(
        move |peers: Vec<SocketAddrV6>, maybe_nonce| async move {
          open_pinhole(network, INTERNAL_PORT, &peers, maybe_nonce).await
        },
        move |change| {
          let _ = changes_tx.send(change);
        },
      );
      assert!(changes.recv().await.unwrap().is_some());
      assert_eq!(changes.recv().await.unwrap(), None, "the renewal got no answer");
      assert!(changes.recv().await.unwrap().is_some(), "granted again");
      let requests = router.requests();
      assert_eq!(requests.len(), 5);
      assert!(
        requests
          .iter()
          .all(|request| request[24..36] == requests[0][24..36])
      );
    }

    const EXTERNAL_V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 7, 0, 0, 0, 0, 1);
    const PEER: SocketAddrV6 =
      SocketAddrV6::new(Ipv6Addr::new(0x2001, 0xdb8, 0xa, 0, 0, 0, 0, 1), 50_000, 0, 0);

    /// How a fake router treats FILTER options.
    #[derive(Clone, Copy)]
    enum Filters {
      /// Applies them and includes them in the answer.
      Echo,
      /// Grants the pinhole without them in the answer.
      Ignore,
      /// Refuses a request that carries them with this result code.
      Refuse(u8),
    }

    fn filtering_answer(request: &[u8], filters: Filters) -> Option<Vec<u8>> {
      if request.len() < 60 || request[0] != 2 {
        return None;
      }
      let has_filters = request.len() > 60;
      if let (true, Filters::Refuse(code)) = (has_filters, filters) {
        // An error answer copies the request (RFC 6887 §8.2).
        let mut refusal = request.to_vec();
        refusal[1] |= 0x80;
        refusal[3] = code;
        return Some(refusal);
      }
      let mut answer = pinhole_answer(&request[..60], 0, EXTERNAL_V6, 1200)?;
      if let Filters::Echo = filters {
        answer.extend_from_slice(&request[60..]);
      }
      Some(answer)
    }

    async fn wait_for_requests(router: &FakeRouter, count: usize) {
      tokio::time::timeout(Duration::from_secs(5), async {
        while router.requests().len() < count {
          tokio::task::yield_now().await;
        }
      })
      .await
      .unwrap();
    }

    fn pinhole_answer(request: &[u8], result: u8, external: Ipv6Addr, lifetime: u32) -> Option<Vec<u8>> {
      (request.len() == 60 && request[0] == 2).then(|| {
        let mut answer = [0u8; 60];
        answer[0] = 2;
        answer[1] = 0x81;
        answer[3] = result;
        let lifetime = if request[4..8] == [0; 4] { 0 } else { lifetime };
        answer[4..8].copy_from_slice(&lifetime.to_be_bytes());
        answer[24..36].copy_from_slice(&request[24..36]);
        answer[36] = 17;
        answer[40..42].copy_from_slice(&request[40..42]);
        answer[42..44].copy_from_slice(&request[40..42]);
        answer[44..60].copy_from_slice(&external.octets());
        answer.to_vec()
      })
    }
  }

  #[test]
  fn retries_back_off_up_to_fifteen_minutes() {
    assert_eq!(retry_wait(0), Duration::from_secs(60));
    assert_eq!(retry_wait(1), Duration::from_secs(120));
    assert_eq!(retry_wait(10), Duration::from_secs(900));
  }

  type Answer = Box<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

  /// Answers requests on loopback as a router would, and records them.
  struct FakeRouter {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<Vec<u8>>>>,
  }

  struct FakeRouterBuilder {
    answer: Answer,
    noise: Vec<Vec<u8>>,
    bind: SocketAddr,
  }

  impl FakeRouter {
    fn start(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static) -> FakeRouterBuilder {
      FakeRouterBuilder {
        answer: Box::new(answer),
        noise: Vec::new(),
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
      }
    }

    /// A router on IPv6 loopback, as the IPv6 default router is asked for a pinhole.
    fn start_v6(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static) -> FakeRouterBuilder {
      FakeRouterBuilder {
        bind: SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
        ..Self::start(answer)
      }
    }

    fn network(&self) -> LocalNetwork {
      LocalNetwork {
        gateway: self.address,
        local_ip: self.address.ip(),
      }
    }

    fn requests(&self) -> Vec<Vec<u8>> {
      self.requests.lock().unwrap().clone()
    }
  }

  impl FakeRouterBuilder {
    fn with_noise(mut self, noise: Vec<Vec<u8>>) -> Self {
      self.noise = noise;
      self
    }
  }

  impl std::future::IntoFuture for FakeRouterBuilder {
    type Output = FakeRouter;
    type IntoFuture = Pin<Box<dyn Future<Output = FakeRouter> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
      Box::pin(async move {
        let socket = UdpSocket::bind(self.bind).await.unwrap();
        let address = socket.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        tokio::spawn(async move {
          let mut buffer = [0u8; 1500];
          loop {
            let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
            let request = buffer[..length].to_vec();
            recorded.lock().unwrap().push(request.clone());
            for noise in &self.noise {
              socket.send_to(noise, from).await.unwrap();
            }
            if let Some(answer) = (self.answer)(&request) {
              socket.send_to(&answer, from).await.unwrap();
            }
          }
        });
        FakeRouter { address, requests }
      })
    }
  }

  fn public(port: u16) -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(PUBLIC, port))
  }

  fn map_answer(internal: u16, external: u16, lifetime: u32) -> [u8; 16] {
    let mut answer = [0u8; 16];
    answer[1] = 129;
    answer[8..10].copy_from_slice(&internal.to_be_bytes());
    answer[10..12].copy_from_slice(&external.to_be_bytes());
    answer[12..16].copy_from_slice(&lifetime.to_be_bytes());
    answer
  }

  fn external_answer(ip: Ipv4Addr) -> [u8; 12] {
    let mut answer = [0u8; 12];
    answer[1] = 128;
    answer[8..12].copy_from_slice(&ip.octets());
    answer
  }
}
