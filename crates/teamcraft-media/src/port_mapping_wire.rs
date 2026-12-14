//! The router protocols that map a UDP port for the direct path (#127, ARCHITECTURE.md §6.7,
//! "Endpoint discovery"), as bytes: NAT-PMP (RFC 6886) and PCP (RFC 6887), requests built and
//! answers read, without I/O. `crate::port_mapping` sends them.
//!
//! PCP serves both families: an IPv4 mapping through the NAT, and on IPv6, where there is no NAT, a
//! pinhole through the router's firewall for the own address (RFC 6887 §11.1, "IPv6 firewall").
//! Once the other device's candidates are known, the pinhole's MAP request carries FILTER options
//! (RFC 6887 §13.3) that narrow it to them (#2752); a router that refuses them gets the plain MAP.
//!
//! A router's answer is untrusted input: anything on the local network can answer from the
//! gateway's address. An answer is taken only when it is exactly the answer to the request (version,
//! opcode, protocol, internal port, PCP's nonce), says success, and names an external address that
//! the other device could reach (a global address of the request's family, a port that isn't 0);
//! its lifetime is clamped. Everything else is an error, never a panic.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV6};
use std::time::Duration;

use thiserror::Error;

/// The port NAT-PMP and PCP servers listen on, at the default gateway (RFC 6886 §3.1, RFC 6887 §19.1).
pub const GATEWAY_PORT: u16 = 5351;
/// The largest answer read; a PCP message is at most 1100 bytes (RFC 6887 §7).
pub const MAX_ANSWER_BYTES: usize = 1100;
/// A mapping the router grants for less than this is useless for a call: it is refused.
pub const MIN_LIFETIME: Duration = Duration::from_secs(30);
/// A longer lifetime a router grants is taken as this: the mapping is renewed at half of it anyway.
pub const MAX_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// The length of a PCP nonce (RFC 6887 §11.1).
pub const PCP_NONCE_BYTES: usize = 12;
/// The most remote peers a pinhole is narrowed to: the other device's IPv6 candidates (an offer
/// carries at most 8 candidates). The request stays far below PCP's 1100 bytes.
pub const MAX_PCP_FILTERS: usize = 8;

const NAT_PMP_VERSION: u8 = 0;
const NAT_PMP_OP_EXTERNAL_ADDRESS: u8 = 0;
const NAT_PMP_OP_MAP_UDP: u8 = 1;
const NAT_PMP_ANSWER_BIT: u8 = 128;
const NAT_PMP_EXTERNAL_ANSWER_LEN: usize = 12;
const NAT_PMP_MAP_ANSWER_LEN: usize = 16;
const PCP_VERSION: u8 = 2;
const PCP_OP_MAP: u8 = 1;
const PCP_ANSWER_BIT: u8 = 0x80;
const PCP_MAP_LEN: usize = 60;
const PCP_OPTION_HEADER_LEN: usize = 4;
const PCP_OPTION_FILTER: u8 = 3;
/// The FILTER option's data: reserved, prefix length, remote port, remote address (RFC 6887 §13.3).
const PCP_FILTER_DATA_LEN: u16 = 20;
/// A FILTER option's prefix length for one remote address.
const PCP_FILTER_ONE_ADDRESS: u8 = 128;
/// A FILTER option's prefix length 0 removes the filters the mapping had (RFC 6887 §13.3).
const PCP_FILTER_CLEAR: u8 = 0;
/// The result codes with which a router says it won't narrow a mapping (RFC 6887 §7.4):
/// UNSUPP_OPTION, MALFORMED_OPTION and EXCESSIVE_REMOTE_PEERS.
const PCP_FILTER_REFUSALS: [u16; 3] = [5, 6, 13];
const UDP_PROTOCOL: u8 = 17;

/// A mapping a router granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantedMapping {
  /// The external port, and for PCP the external address (of the request's family).
  pub external_port: u16,
  pub maybe_external_ip: Option<IpAddr>,
  /// Clamped to [`MAX_LIFETIME`].
  pub lifetime: Duration,
  /// Whom the router lets in through it.
  pub scope: RemoteScope,
}

/// Whom the router lets in through a mapping or pinhole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteScope {
  /// Any remote address: the mapping's usual meaning, and a pinhole whose router ignored or
  /// refused the filters.
  Anyone,
  /// Only the remote addresses and ports the request's FILTER options named: the router confirmed
  /// each of them in its answer.
  OnlyPeers,
}

/// Why a router's answer isn't taken.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MappingAnswerError {
  #[error("the answer has {0} bytes")]
  Length(usize),
  #[error("the answer is of version {0}")]
  Version(u8),
  #[error("the answer is to another request (opcode {0})")]
  Opcode(u8),
  #[error("the router refused: result code {0}")]
  Refused(u16),
  #[error("the answer is to another mapping")]
  OtherMapping,
  #[error("the external address can't be reached from outside")]
  UnusableExternal,
  #[error("the mapping lasts too short: {0:?}")]
  TooShort(Duration),
}

/// NAT-PMP's request for the external address (RFC 6886 §3.2).
pub fn nat_pmp_external_address_request() -> [u8; 2] {
  [NAT_PMP_VERSION, NAT_PMP_OP_EXTERNAL_ADDRESS]
}

/// NAT-PMP's request to map the UDP `internal_port`, preferably to the same external port; a zero
/// `lifetime` removes it (RFC 6886 §3.3, §3.4).
pub fn nat_pmp_map_request(internal_port: u16, lifetime: Duration) -> [u8; 12] {
  let suggested = if lifetime.is_zero() { 0 } else { internal_port };
  let mut request = [0u8; 12];
  request[0] = NAT_PMP_VERSION;
  request[1] = NAT_PMP_OP_MAP_UDP;
  request[4..6].copy_from_slice(&internal_port.to_be_bytes());
  request[6..8].copy_from_slice(&suggested.to_be_bytes());
  request[8..12].copy_from_slice(&lifetime_secs(lifetime).to_be_bytes());
  request
}

/// Reads NAT-PMP's answer with the external address.
pub fn read_nat_pmp_external_address(answer: &[u8]) -> Result<Ipv4Addr, MappingAnswerError> {
  let fields = nat_pmp_header(answer, NAT_PMP_OP_EXTERNAL_ADDRESS, NAT_PMP_EXTERNAL_ANSWER_LEN)?;
  let ip = Ipv4Addr::new(fields[8], fields[9], fields[10], fields[11]);
  if !is_reachable_external(ip) {
    return Err(MappingAnswerError::UnusableExternal);
  }
  Ok(ip)
}

/// Reads NAT-PMP's answer to [`nat_pmp_map_request`] for `internal_port`.
pub fn read_nat_pmp_map(answer: &[u8], internal_port: u16) -> Result<GrantedMapping, MappingAnswerError> {
  let fields = nat_pmp_header(answer, NAT_PMP_OP_MAP_UDP, NAT_PMP_MAP_ANSWER_LEN)?;
  if be_u16(&fields[8..10]) != internal_port {
    return Err(MappingAnswerError::OtherMapping);
  }
  let external_port = be_u16(&fields[10..12]);
  let lifetime = Duration::from_secs(u64::from(be_u32(&fields[12..16])));
  granted(external_port, None, lifetime, RemoteScope::Anyone)
}

/// PCP's MAP request for the UDP `internal_port` of `client_ip`, preferably to the same external
/// port; a zero `lifetime` removes it (RFC 6887 §7.1, §11.1). The nonce ties the answer to it. For
/// an IPv6 `client_ip` it asks for a firewall pinhole: the external address is the own one, or
/// whatever the router translates it to.
///
/// `peers` narrows a pinhole to those remote addresses and ports (at most [`MAX_PCP_FILTERS`]):
/// a FILTER option that clears the filters the mapping had, then one per peer (RFC 6887 §13.3), so
/// a new set replaces the old one in a single request, without a moment open to anyone. They are
/// left out of an IPv4 mapping and of a removal (a FILTER with lifetime 0 is MALFORMED_OPTION).
pub fn pcp_map_request(
  client_ip: IpAddr,
  internal_port: u16,
  lifetime: Duration,
  nonce: &[u8; PCP_NONCE_BYTES],
  peers: &[SocketAddrV6],
) -> Vec<u8> {
  let suggested = if lifetime.is_zero() { 0 } else { internal_port };
  let peers = pcp_filters_of(client_ip, lifetime, peers);
  let filters_len = if peers.is_empty() {
    0
  } else {
    (peers.len() + 1) * (PCP_OPTION_HEADER_LEN + usize::from(PCP_FILTER_DATA_LEN))
  };
  let mut request = vec![0u8; PCP_MAP_LEN];
  request.reserve_exact(filters_len);
  request[0] = PCP_VERSION;
  request[1] = PCP_OP_MAP;
  request[4..8].copy_from_slice(&lifetime_secs(lifetime).to_be_bytes());
  request[8..24].copy_from_slice(&pcp_address(client_ip).octets());
  request[24..36].copy_from_slice(nonce);
  request[36] = UDP_PROTOCOL;
  request[40..42].copy_from_slice(&internal_port.to_be_bytes());
  request[42..44].copy_from_slice(&suggested.to_be_bytes());
  // No suggested external address: the unspecified address of the client's family (RFC 6887
  // §11.1).
  let unspecified = match client_ip {
    IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
  };
  request[44..60].copy_from_slice(&pcp_address(unspecified).octets());
  if !peers.is_empty() {
    push_pcp_filter(&mut request, PCP_FILTER_CLEAR, 0, Ipv6Addr::UNSPECIFIED);
    for peer in peers {
      push_pcp_filter(&mut request, PCP_FILTER_ONE_ADDRESS, peer.port(), *peer.ip());
    }
  }
  request
}

/// Whether a router's refusal of a narrowed MAP request means it won't take the FILTER options
/// (unsupported, malformed to it, or more peers than it holds): the plain MAP is asked instead.
pub fn is_filter_refusal(result: u16) -> bool {
  PCP_FILTER_REFUSALS.contains(&result)
}

/// Reads PCP's answer to [`pcp_map_request`] for `client_ip` and the same `peers`: the external
/// address must be of the same family. The pinhole counts as narrowed only when the answer's
/// options confirm a filter for each peer (a router includes the options it processed, RFC 6887
/// §7.3); other options, and options that don't parse, leave it open to anyone.
pub fn read_pcp_map(
  answer: &[u8],
  client_ip: IpAddr,
  internal_port: u16,
  nonce: &[u8; PCP_NONCE_BYTES],
  peers: &[SocketAddrV6],
) -> Result<GrantedMapping, MappingAnswerError> {
  if answer.len() < PCP_MAP_LEN || answer.len() > MAX_ANSWER_BYTES || !answer.len().is_multiple_of(4) {
    return Err(MappingAnswerError::Length(answer.len()));
  }
  if answer[0] != PCP_VERSION {
    return Err(MappingAnswerError::Version(answer[0]));
  }
  if answer[1] != PCP_ANSWER_BIT | PCP_OP_MAP {
    return Err(MappingAnswerError::Opcode(answer[1]));
  }
  // The nonce before the result: an error answer carries the request's MAP fields too (RFC 6887
  // §11.1), so only the router that read the request can refuse it. A refusal from anybody else on
  // the link would otherwise end the attempt and start the backoff.
  let is_ours =
    answer[24..36] == nonce[..] && answer[36] == UDP_PROTOCOL && be_u16(&answer[40..42]) == internal_port;
  if !is_ours {
    return Err(MappingAnswerError::OtherMapping);
  }
  let result = answer[3];
  if result != 0 {
    return Err(MappingAnswerError::Refused(u16::from(result)));
  }
  let lifetime = Duration::from_secs(u64::from(be_u32(&answer[4..8])));
  let external_port = be_u16(&answer[42..44]);
  let mut external = [0u8; 16];
  external.copy_from_slice(&answer[44..60]);
  let external = Ipv6Addr::from(external);
  let external_ip = match (client_ip, external.to_ipv4_mapped()) {
    (IpAddr::V4(_), Some(ip)) => IpAddr::V4(ip),
    (IpAddr::V6(_), None) => IpAddr::V6(external),
    _ => return Err(MappingAnswerError::UnusableExternal),
  };
  let peers = pcp_filters_of(client_ip, lifetime, peers);
  let scope = if !peers.is_empty() && confirms_filters(&answer[PCP_MAP_LEN..], peers) {
    RemoteScope::OnlyPeers
  } else {
    RemoteScope::Anyone
  };
  granted(external_port, Some(external_ip), lifetime, scope)
}

/// An external IPv4 address another device can reach: not private, shared (carrier-grade NAT,
/// RFC 6598), loopback, link-local, multicast, broadcast, unspecified or reserved. A router behind
/// another NAT answers with an address of the outer NAT's inside, which is useless as a candidate.
pub fn is_reachable_external(ip: Ipv4Addr) -> bool {
  let [first, second, ..] = ip.octets();
  let is_shared = first == 100 && (64..128).contains(&second);
  let is_reserved = first == 0 || first >= 240;
  !(ip.is_private()
    || is_shared
    || is_reserved
    || ip.is_loopback()
    || ip.is_link_local()
    || ip.is_multicast()
    || ip.is_broadcast()
    || ip.is_unspecified())
}

/// An IPv6 address another device can reach: global unicast (2000::/3). That leaves out
/// link-local, unique local (a pinhole on a network the other device isn't in), loopback,
/// multicast, unspecified, and IPv4-mapped or -compatible addresses.
pub fn is_reachable_external_v6(ip: Ipv6Addr) -> bool {
  (ip.segments()[0] & 0xe000) == 0x2000
}

/// The peers a request names in FILTER options: only for an IPv6 pinhole that isn't removed.
fn pcp_filters_of(client_ip: IpAddr, lifetime: Duration, peers: &[SocketAddrV6]) -> &[SocketAddrV6] {
  if client_ip.is_ipv4() || lifetime.is_zero() {
    return &[];
  }
  &peers[..peers.len().min(MAX_PCP_FILTERS)]
}

/// Appends a FILTER option (RFC 6887 §7.3, §13.3); 24 bytes, no padding.
fn push_pcp_filter(request: &mut Vec<u8>, prefix_length: u8, port: u16, ip: Ipv6Addr) {
  request.extend_from_slice(&[PCP_OPTION_FILTER, 0]);
  request.extend_from_slice(&PCP_FILTER_DATA_LEN.to_be_bytes());
  request.extend_from_slice(&[0, prefix_length]);
  request.extend_from_slice(&port.to_be_bytes());
  request.extend_from_slice(&ip.octets());
}

/// Whether `options` (an answer's bytes after the MAP fields) hold a FILTER for each of `peers`.
/// Options that run past the end confirm nothing.
fn confirms_filters(options: &[u8], peers: &[SocketAddrV6]) -> bool {
  let mut confirmed = [false; MAX_PCP_FILTERS];
  let mut rest = options;
  while !rest.is_empty() {
    let Some(header) = rest.get(..PCP_OPTION_HEADER_LEN) else {
      return false;
    };
    let length = usize::from(be_u16(&header[2..4]));
    let padded = length.next_multiple_of(4);
    let Some(data) = rest.get(PCP_OPTION_HEADER_LEN..PCP_OPTION_HEADER_LEN + padded) else {
      return false;
    };
    if header[0] == PCP_OPTION_FILTER
      && length == usize::from(PCP_FILTER_DATA_LEN)
      && data[1] == PCP_FILTER_ONE_ADDRESS
    {
      let port = be_u16(&data[2..4]);
      let mut ip = [0u8; 16];
      ip.copy_from_slice(&data[4..20]);
      let ip = Ipv6Addr::from(ip);
      for (index, peer) in peers.iter().enumerate() {
        if *peer.ip() == ip && peer.port() == port {
          confirmed[index] = true;
        }
      }
    }
    rest = &rest[PCP_OPTION_HEADER_LEN + padded..];
  }
  confirmed[..peers.len()].iter().all(|is_confirmed| *is_confirmed)
}

/// PCP carries every address in 16 bytes, an IPv4 one IPv4-mapped (RFC 6887 §5).
fn pcp_address(ip: IpAddr) -> Ipv6Addr {
  match ip {
    IpAddr::V4(ip) => ip.to_ipv6_mapped(),
    IpAddr::V6(ip) => ip,
  }
}

/// Checks a NAT-PMP answer's length, version, opcode and result; returns it whole.
fn nat_pmp_header(answer: &[u8], opcode: u8, len: usize) -> Result<&[u8], MappingAnswerError> {
  // Version and opcode first: a PCP server answers a NAT-PMP request with its own, shorter error.
  let (Some(&version), Some(&answer_opcode)) = (answer.first(), answer.get(1)) else {
    return Err(MappingAnswerError::Length(answer.len()));
  };
  if version != NAT_PMP_VERSION {
    return Err(MappingAnswerError::Version(version));
  }
  if answer_opcode != NAT_PMP_ANSWER_BIT | opcode {
    return Err(MappingAnswerError::Opcode(answer_opcode));
  }
  if answer.len() < 4 {
    return Err(MappingAnswerError::Length(answer.len()));
  }
  let result = be_u16(&answer[2..4]);
  if result != 0 {
    return Err(MappingAnswerError::Refused(result));
  }
  if answer.len() != len {
    return Err(MappingAnswerError::Length(answer.len()));
  }
  Ok(answer)
}

fn granted(
  external_port: u16,
  maybe_external_ip: Option<IpAddr>,
  lifetime: Duration,
  scope: RemoteScope,
) -> Result<GrantedMapping, MappingAnswerError> {
  if external_port == 0 {
    return Err(MappingAnswerError::UnusableExternal);
  }
  let is_reachable = |ip: IpAddr| match ip {
    IpAddr::V4(ip) => is_reachable_external(ip),
    IpAddr::V6(ip) => is_reachable_external_v6(ip),
  };
  if maybe_external_ip.is_some_and(|ip| !is_reachable(ip)) {
    return Err(MappingAnswerError::UnusableExternal);
  }
  if lifetime < MIN_LIFETIME {
    return Err(MappingAnswerError::TooShort(lifetime));
  }
  Ok(GrantedMapping {
    external_port,
    maybe_external_ip,
    lifetime: lifetime.min(MAX_LIFETIME),
    scope,
  })
}

fn lifetime_secs(lifetime: Duration) -> u32 {
  u32::try_from(lifetime.as_secs()).unwrap_or(u32::MAX)
}

fn be_u16(bytes: &[u8]) -> u16 {
  u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be_u32(bytes: &[u8]) -> u32 {
  u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
  use super::*;

  const PORT: u16 = 40_000;
  const NONCE: [u8; PCP_NONCE_BYTES] = [9; PCP_NONCE_BYTES];
  const PUBLIC: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);
  const HOUR: Duration = Duration::from_secs(3600);

  mod nat_pmp {
    use super::*;

    #[test]
    fn requests_are_as_the_rfc_lays_them_out() {
      assert_eq!(nat_pmp_external_address_request(), [0, 0]);
      assert_eq!(
        nat_pmp_map_request(PORT, HOUR),
        [0, 1, 0, 0, 0x9c, 0x40, 0x9c, 0x40, 0, 0, 0x0e, 0x10]
      );
      // A removal suggests no external port and asks for no time.
      assert_eq!(
        nat_pmp_map_request(PORT, Duration::ZERO),
        [0, 1, 0, 0, 0x9c, 0x40, 0, 0, 0, 0, 0, 0]
      );
    }

    #[test]
    fn a_granted_mapping_is_read() {
      let answer = map_answer(0, PORT, 41_000, 3600);
      assert_eq!(
        read_nat_pmp_map(&answer, PORT),
        Ok(GrantedMapping {
          external_port: 41_000,
          maybe_external_ip: None,
          lifetime: HOUR,
          scope: RemoteScope::Anyone,
        })
      );
      assert_eq!(
        read_nat_pmp_external_address(&external_answer(PUBLIC)),
        Ok(PUBLIC)
      );
    }

    #[test]
    fn hostile_or_wrong_answers_are_refused() {
      assert_eq!(read_nat_pmp_map(&[], PORT), Err(MappingAnswerError::Length(0)));
      assert_eq!(read_nat_pmp_map(&[0], PORT), Err(MappingAnswerError::Length(1)));
      let good = map_answer(0, PORT, 41_000, 3600);
      assert_eq!(
        read_nat_pmp_map(&good[..15], PORT),
        Err(MappingAnswerError::Length(15))
      );
      let mut long = good.to_vec();
      long.push(0);
      assert_eq!(read_nat_pmp_map(&long, PORT), Err(MappingAnswerError::Length(17)));
      let mut version = good;
      version[0] = 2;
      assert_eq!(
        read_nat_pmp_map(&version, PORT),
        Err(MappingAnswerError::Version(2))
      );
      let mut request_echo = good;
      request_echo[1] = 1;
      assert_eq!(
        read_nat_pmp_map(&request_echo, PORT),
        Err(MappingAnswerError::Opcode(1))
      );
      assert_eq!(
        read_nat_pmp_map(&map_answer(2, PORT, 41_000, 3600), PORT),
        Err(MappingAnswerError::Refused(2))
      );
      assert_eq!(
        read_nat_pmp_map(&map_answer(0, PORT + 1, 41_000, 3600), PORT),
        Err(MappingAnswerError::OtherMapping)
      );
      assert_eq!(
        read_nat_pmp_map(&map_answer(0, PORT, 0, 3600), PORT),
        Err(MappingAnswerError::UnusableExternal)
      );
      assert_eq!(
        read_nat_pmp_map(&map_answer(0, PORT, 41_000, 5), PORT),
        Err(MappingAnswerError::TooShort(Duration::from_secs(5)))
      );
    }

    #[test]
    fn a_long_lifetime_is_clamped() {
      let granted = read_nat_pmp_map(&map_answer(0, PORT, 41_000, u32::MAX), PORT).unwrap();
      assert_eq!(granted.lifetime, MAX_LIFETIME);
    }

    #[test]
    fn an_external_address_inside_another_nat_is_useless() {
      for ip in [
        Ipv4Addr::new(10, 0, 0, 1),
        Ipv4Addr::new(192, 168, 1, 1),
        Ipv4Addr::new(100, 64, 0, 1),
        Ipv4Addr::new(100, 127, 255, 1),
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::BROADCAST,
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(169, 254, 0, 1),
        Ipv4Addr::new(250, 0, 0, 1),
      ] {
        assert_eq!(
          read_nat_pmp_external_address(&external_answer(ip)),
          Err(MappingAnswerError::UnusableExternal),
          "{ip}"
        );
      }
      assert!(is_reachable_external(Ipv4Addr::new(100, 128, 0, 1)));
    }

    #[test]
    fn a_pcp_servers_unsupported_version_answer_is_no_panic() {
      // A PCP-only router answers a version 0 request with a PCP header and UNSUPP_VERSION.
      let mut answer = [0u8; 24];
      answer[0] = 2;
      answer[1] = 0x80;
      answer[3] = 1;
      assert_eq!(
        read_nat_pmp_external_address(&answer),
        Err(MappingAnswerError::Version(2))
      );
    }

    fn map_answer(result: u16, internal: u16, external: u16, lifetime: u32) -> [u8; 16] {
      let mut answer = [0u8; 16];
      answer[1] = 129;
      answer[2..4].copy_from_slice(&result.to_be_bytes());
      answer[4..8].copy_from_slice(&77u32.to_be_bytes());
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

  mod pcp {
    use super::*;

    const CLIENT: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));
    const CLIENT_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 0x20));
    const GLOBAL_V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 0x20);

    #[test]
    fn the_request_is_as_the_rfc_lays_it_out() {
      let request = pcp_map_request(CLIENT, PORT, HOUR, &NONCE, &[]);
      assert_eq!(request[..4], [2, 1, 0, 0]);
      assert_eq!(request[4..8], 3600u32.to_be_bytes());
      assert_eq!(
        request[8..24],
        Ipv4Addr::new(192, 168, 1, 20).to_ipv6_mapped().octets()
      );
      assert_eq!(request[24..36], NONCE);
      assert_eq!(request[36], 17);
      assert_eq!(request[40..42], PORT.to_be_bytes());
      assert_eq!(request[42..44], PORT.to_be_bytes());
      assert_eq!(request[44..60], Ipv4Addr::UNSPECIFIED.to_ipv6_mapped().octets());
    }

    #[test]
    fn a_granted_mapping_is_read_with_its_address() {
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, 41_000, PUBLIC, 3600),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Ok(GrantedMapping {
          external_port: 41_000,
          maybe_external_ip: Some(IpAddr::V4(PUBLIC)),
          lifetime: HOUR,
          scope: RemoteScope::Anyone,
        })
      );
      // Options after the MAP fields are skipped.
      let mut with_option = answer(0, &NONCE, PORT, 41_000, PUBLIC, 3600).to_vec();
      with_option.extend_from_slice(&[0x80, 0, 0, 0]);
      assert!(read_pcp_map(&with_option, CLIENT, PORT, &NONCE, &[]).is_ok());
    }

    #[test]
    fn hostile_or_wrong_answers_are_refused() {
      let good = answer(0, &NONCE, PORT, 41_000, PUBLIC, 3600);
      assert_eq!(
        read_pcp_map(&[], CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::Length(0))
      );
      assert_eq!(
        read_pcp_map(&good[..59], CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::Length(59))
      );
      assert_eq!(
        read_pcp_map(&vec![0u8; 1104], CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::Length(1104))
      );
      let mut odd = good.to_vec();
      odd.push(0);
      assert_eq!(
        read_pcp_map(&odd, CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::Length(61))
      );
      let mut version = good;
      version[0] = 0;
      assert_eq!(
        read_pcp_map(&version, CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::Version(0))
      );
      let mut echo = good;
      echo[1] = 1;
      assert_eq!(
        read_pcp_map(&echo, CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::Opcode(1))
      );
      assert_eq!(
        read_pcp_map(
          &answer(8, &NONCE, PORT, 41_000, PUBLIC, 3600),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::Refused(8))
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &[1; 12], PORT, 41_000, PUBLIC, 3600),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::OtherMapping)
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT + 1, 41_000, PUBLIC, 3600),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::OtherMapping)
      );
      let mut tcp = good;
      tcp[36] = 6;
      assert_eq!(
        read_pcp_map(&tcp, CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::OtherMapping)
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, 41_000, Ipv4Addr::new(10, 1, 1, 1), 3600),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::UnusableExternal)
      );
      let mut ipv6 = good;
      ipv6[44..60].copy_from_slice(&"2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
      assert_eq!(
        read_pcp_map(&ipv6, CLIENT, PORT, &NONCE, &[]),
        Err(MappingAnswerError::UnusableExternal)
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, 41_000, PUBLIC, 1),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::TooShort(Duration::from_secs(1)))
      );
    }

    #[test]
    fn the_ipv6_pinhole_request_names_the_own_address() {
      let request = pcp_map_request(CLIENT_V6, PORT, HOUR, &NONCE, &[]);
      assert_eq!(request[..4], [2, 1, 0, 0]);
      assert_eq!(request[8..24], GLOBAL_V6.octets());
      assert_eq!(request[40..42], PORT.to_be_bytes());
      assert_eq!(request[42..44], PORT.to_be_bytes());
      // No suggested external address: `::`, not the IPv4-mapped form.
      assert_eq!(request[44..60], [0; 16]);
      let removal = pcp_map_request(CLIENT_V6, PORT, Duration::ZERO, &NONCE, &[]);
      assert_eq!(removal[4..8], [0; 4]);
      assert_eq!(removal[42..44], [0; 2]);
    }

    #[test]
    fn a_granted_pinhole_is_read_with_its_address() {
      let external = Ipv6Addr::new(0x2001, 0xdb8, 9, 9, 0, 0, 0, 1);
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, PORT, external, 3600),
          CLIENT_V6,
          PORT,
          &NONCE,
          &[]
        ),
        Ok(GrantedMapping {
          external_port: PORT,
          maybe_external_ip: Some(IpAddr::V6(external)),
          lifetime: HOUR,
          scope: RemoteScope::Anyone,
        })
      );
    }

    #[test]
    fn a_pinhole_answer_with_an_address_nobody_reaches_is_refused() {
      for external in [
        "fe80::1",
        "fd00::1",
        "fc00::1",
        "::1",
        "::",
        "ff02::1",
        "::ffff:198.51.100.7",
        "::198.51.100.7",
        "100::1",
        "4000::1",
      ] {
        let external: Ipv6Addr = external.parse().unwrap();
        assert_eq!(
          read_pcp_map(
            &answer(0, &NONCE, PORT, PORT, external, 3600),
            CLIENT_V6,
            PORT,
            &NONCE,
            &[]
          ),
          Err(MappingAnswerError::UnusableExternal),
          "{external}"
        );
      }
    }

    #[test]
    fn a_pinhole_answer_of_the_other_family_is_refused() {
      // An IPv4 answer to an IPv6 request, and the other way round: neither is the mapping asked for.
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, PORT, PUBLIC, 3600),
          CLIENT_V6,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::UnusableExternal)
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 3600),
          CLIENT,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::UnusableExternal)
      );
    }

    #[test]
    fn hostile_pinhole_answers_are_refused() {
      let good = answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 3600);
      let mut other_nonce = good;
      other_nonce[24] ^= 1;
      assert_eq!(
        read_pcp_map(&other_nonce, CLIENT_V6, PORT, &NONCE, &[]),
        Err(MappingAnswerError::OtherMapping)
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, 0, GLOBAL_V6, 3600),
          CLIENT_V6,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::UnusableExternal)
      );
      assert_eq!(
        read_pcp_map(
          &answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 29),
          CLIENT_V6,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::TooShort(Duration::from_secs(29)))
      );
      // NO_RESOURCES and the like: refused, no pinhole.
      assert_eq!(
        read_pcp_map(
          &answer(8, &NONCE, PORT, PORT, GLOBAL_V6, 3600),
          CLIENT_V6,
          PORT,
          &NONCE,
          &[]
        ),
        Err(MappingAnswerError::Refused(8))
      );
      let clamped = read_pcp_map(
        &answer(0, &NONCE, PORT, PORT, GLOBAL_V6, u32::MAX),
        CLIENT_V6,
        PORT,
        &NONCE,
        &[],
      )
      .unwrap();
      assert_eq!(clamped.lifetime, MAX_LIFETIME);
    }

    #[test]
    fn a_refusal_without_the_nonce_is_not_the_routers() {
      // A host on the link that spoofs the gateway can't end the attempt with a refusal: without
      // the request's nonce it is somebody else's answer, skipped.
      for client in [CLIENT, CLIENT_V6] {
        assert_eq!(
          read_pcp_map(
            &answer(2, &[1; 12], PORT, 0, PUBLIC, 0),
            client,
            PORT,
            &NONCE,
            &[]
          ),
          Err(MappingAnswerError::OtherMapping)
        );
        assert_eq!(
          read_pcp_map(
            &answer(2, &NONCE, PORT + 1, 0, PUBLIC, 0),
            client,
            PORT,
            &NONCE,
            &[]
          ),
          Err(MappingAnswerError::OtherMapping)
        );
        assert_eq!(
          read_pcp_map(&answer(2, &NONCE, PORT, 0, PUBLIC, 0), client, PORT, &NONCE, &[]),
          Err(MappingAnswerError::Refused(2))
        );
      }
    }

    #[test]
    fn random_bytes_never_panic() {
      let mut state = 0x2545_f491_4f6c_dd1du64;
      for len in 0..200 {
        let bytes: Vec<u8> = (0..len)
          .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
          })
          .collect();
        let _ = read_pcp_map(&bytes, CLIENT, PORT, &NONCE, &[]);
        let _ = read_pcp_map(&bytes, CLIENT_V6, PORT, &NONCE, &[]);
        let _ = read_nat_pmp_map(&bytes, PORT);
        let _ = read_nat_pmp_external_address(&bytes);
      }
    }

    pub(super) fn answer(
      result: u8,
      nonce: &[u8; PCP_NONCE_BYTES],
      internal: u16,
      external: u16,
      ip: impl Into<IpAddr>,
      lifetime: u32,
    ) -> [u8; 60] {
      let mut answer = [0u8; 60];
      answer[0] = 2;
      answer[1] = 0x81;
      answer[3] = result;
      answer[4..8].copy_from_slice(&lifetime.to_be_bytes());
      answer[24..36].copy_from_slice(nonce);
      answer[36] = 17;
      answer[40..42].copy_from_slice(&internal.to_be_bytes());
      answer[42..44].copy_from_slice(&external.to_be_bytes());
      answer[44..60].copy_from_slice(&pcp_address(ip.into()).octets());
      answer
    }
  }

  /// FILTER options that narrow an IPv6 pinhole to the other device (#2752, RFC 6887 §13.3).
  mod pcp_filter {
    use super::pcp::answer;
    use super::*;

    const CLIENT_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 0x20));
    const GLOBAL_V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 0x20);
    const PEER_A: SocketAddrV6 =
      SocketAddrV6::new(Ipv6Addr::new(0x2001, 0xdb8, 0xa, 0, 0, 0, 0, 1), 50_000, 0, 0);
    const PEER_B: SocketAddrV6 =
      SocketAddrV6::new(Ipv6Addr::new(0x2001, 0xdb8, 0xb, 0, 0, 0, 0, 2), 50_001, 0, 0);

    #[test]
    fn the_request_clears_the_old_filters_then_names_each_peer() {
      let request = pcp_map_request(CLIENT_V6, PORT, HOUR, &NONCE, &[PEER_A, PEER_B]);
      assert_eq!(request.len(), 60 + 3 * 24);
      assert_eq!(
        request[..60],
        pcp_map_request(CLIENT_V6, PORT, HOUR, &NONCE, &[])[..]
      );
      let clear = &request[60..84];
      assert_eq!(
        clear[..8],
        [3, 0, 0, 20, 0, 0, 0, 0],
        "prefix length 0 removes all filters"
      );
      assert_eq!(clear[8..], [0; 16]);
      for (option, peer) in request[84..].chunks(24).zip([PEER_A, PEER_B]) {
        assert_eq!(option[..4], [3, 0, 0, 20]);
        assert_eq!(option[4..6], [0, 128], "one address");
        assert_eq!(option[6..8], peer.port().to_be_bytes());
        assert_eq!(option[8..24], peer.ip().octets());
      }
    }

    #[test]
    fn a_removal_or_an_ipv4_mapping_carries_no_filters() {
      let removal = pcp_map_request(CLIENT_V6, PORT, Duration::ZERO, &NONCE, &[PEER_A]);
      assert_eq!(removal.len(), 60, "a FILTER with lifetime 0 is MALFORMED_OPTION");
      let ipv4 = pcp_map_request(
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
        PORT,
        HOUR,
        &NONCE,
        &[PEER_A],
      );
      assert_eq!(ipv4.len(), 60);
    }

    #[test]
    fn at_most_eight_peers_are_named() {
      let peers: Vec<SocketAddrV6> = (0..20)
        .map(|port| SocketAddrV6::new(*PEER_A.ip(), 1000 + port, 0, 0))
        .collect();
      let request = pcp_map_request(CLIENT_V6, PORT, HOUR, &NONCE, &peers);
      assert_eq!(request.len(), 60 + (MAX_PCP_FILTERS + 1) * 24);
      assert!(request.len() <= MAX_ANSWER_BYTES);
    }

    #[test]
    fn a_router_that_confirms_each_filter_narrowed_the_pinhole() {
      let peers = [PEER_A, PEER_B];
      let granted = read_pcp_map(&echoing(&peers), CLIENT_V6, PORT, &NONCE, &peers).unwrap();
      assert_eq!(granted.scope, RemoteScope::OnlyPeers);
      // Options it adds before them, and their padding, are skipped.
      let mut with_other = answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 3600).to_vec();
      with_other.extend_from_slice(&[0x80, 0, 0, 5, 1, 2, 3, 4, 5, 0, 0, 0]);
      with_other.extend_from_slice(&echoing(&peers)[60..]);
      let granted = read_pcp_map(&with_other, CLIENT_V6, PORT, &NONCE, &peers).unwrap();
      assert_eq!(granted.scope, RemoteScope::OnlyPeers);
    }

    #[test]
    fn a_pinhole_is_open_to_anyone_unless_every_filter_is_confirmed() {
      let peers = [PEER_A, PEER_B];
      // A router that ignored the options.
      let plain = answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 3600);
      assert_eq!(
        read_pcp_map(&plain, CLIENT_V6, PORT, &NONCE, &peers)
          .unwrap()
          .scope,
        RemoteScope::Anyone
      );
      // One peer confirmed, the other not.
      assert_eq!(
        read_pcp_map(&echoing(&[PEER_A]), CLIENT_V6, PORT, &NONCE, &peers)
          .unwrap()
          .scope,
        RemoteScope::Anyone
      );
      // A filter for another port, or for a wider prefix, isn't the one asked for.
      let other_port = SocketAddrV6::new(*PEER_A.ip(), 1, 0, 0);
      assert_eq!(
        read_pcp_map(&echoing(&[other_port]), CLIENT_V6, PORT, &NONCE, &[PEER_A])
          .unwrap()
          .scope,
        RemoteScope::Anyone
      );
      let mut wider = echoing(&[PEER_A]);
      wider[60 + 24 + 5] = 64;
      assert_eq!(
        read_pcp_map(&wider, CLIENT_V6, PORT, &NONCE, &[PEER_A])
          .unwrap()
          .scope,
        RemoteScope::Anyone
      );
      // Filters echoed without having been asked for narrow nothing the device knows of.
      assert_eq!(
        read_pcp_map(&echoing(&peers), CLIENT_V6, PORT, &NONCE, &[])
          .unwrap()
          .scope,
        RemoteScope::Anyone
      );
    }

    #[test]
    fn options_that_run_past_the_answer_confirm_nothing() {
      let peers = [PEER_A];
      let good = echoing(&peers);
      // The last option claims more bytes than there are (the answer stays a multiple of 4).
      let mut overlong = good.clone();
      let last = overlong.len() - 24;
      overlong[last + 2..last + 4].copy_from_slice(&0xfffcu16.to_be_bytes());
      assert_eq!(
        read_pcp_map(&overlong, CLIENT_V6, PORT, &NONCE, &peers)
          .unwrap()
          .scope,
        RemoteScope::Anyone
      );
      // A filter cut short.
      let mut cut = good[..good.len() - 4].to_vec();
      assert_eq!(
        read_pcp_map(&cut, CLIENT_V6, PORT, &NONCE, &peers).unwrap().scope,
        RemoteScope::Anyone
      );
      // A FILTER with a wrong length isn't read as one.
      cut = good.clone();
      cut[last + 3] = 16;
      assert_eq!(
        read_pcp_map(&cut, CLIENT_V6, PORT, &NONCE, &peers).unwrap().scope,
        RemoteScope::Anyone
      );
    }

    #[test]
    fn the_hostile_answer_checks_still_apply_to_a_narrowed_request() {
      let peers = [PEER_A];
      let mut other_nonce = echoing(&peers);
      other_nonce[24] ^= 1;
      assert_eq!(
        read_pcp_map(&other_nonce, CLIENT_V6, PORT, &NONCE, &peers),
        Err(MappingAnswerError::OtherMapping)
      );
      let mut link_local = echoing(&peers);
      link_local[44..60].copy_from_slice(&"fe80::1".parse::<Ipv6Addr>().unwrap().octets());
      assert_eq!(
        read_pcp_map(&link_local, CLIENT_V6, PORT, &NONCE, &peers),
        Err(MappingAnswerError::UnusableExternal)
      );
      let mut too_long = echoing(&peers);
      too_long.resize(1104, 0);
      assert_eq!(
        read_pcp_map(&too_long, CLIENT_V6, PORT, &NONCE, &peers),
        Err(MappingAnswerError::Length(1104))
      );
    }

    #[test]
    fn a_router_that_wont_filter_refuses_with_the_requests_nonce() {
      // An error answer is the request copied back with the result code (RFC 6887 §8.2).
      for code in [5, 6, 13] {
        let mut refusal = pcp_map_request(CLIENT_V6, PORT, HOUR, &NONCE, &[PEER_A]);
        refusal[1] |= 0x80;
        refusal[3] = code;
        assert_eq!(
          read_pcp_map(&refusal, CLIENT_V6, PORT, &NONCE, &[PEER_A]),
          Err(MappingAnswerError::Refused(u16::from(code)))
        );
        assert!(is_filter_refusal(u16::from(code)));
      }
      for code in [0, 1, 2, 3, 7, 8, 12] {
        assert!(!is_filter_refusal(code), "{code}");
      }
    }

    #[test]
    fn random_options_never_panic() {
      let mut state = 0x9e37_79b9_7f4a_7c15u64;
      let head = answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 3600);
      for len in 0..300 {
        let mut bytes = head.to_vec();
        bytes.extend((0..len).map(|_| {
          state ^= state << 13;
          state ^= state >> 7;
          state ^= state << 17;
          state.to_le_bytes()[0]
        }));
        let _ = read_pcp_map(&bytes, CLIENT_V6, PORT, &NONCE, &[PEER_A, PEER_B]);
      }
    }

    /// A router's success answer that confirms the clearing filter and one for each of `echoed`.
    fn echoing(echoed: &[SocketAddrV6]) -> Vec<u8> {
      let mut answer = answer(0, &NONCE, PORT, PORT, GLOBAL_V6, 3600).to_vec();
      let request = pcp_map_request(CLIENT_V6, PORT, HOUR, &NONCE, echoed);
      answer.extend_from_slice(&request[60..]);
      answer
    }
  }
}
