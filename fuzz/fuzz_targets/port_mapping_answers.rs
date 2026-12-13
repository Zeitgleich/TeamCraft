//! Routers' answers to port mapping requests (#127, NAT-PMP and PCP, PCP for an IPv4 mapping and
//! an IPv6 pinhole): anything on the local network can send them, so reading must never panic, and
//! whatever is taken must be a usable mapping of the request's family.
#![no_main]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use libfuzzer_sys::fuzz_target;
use teamcraft_media::port_mapping_wire::{
  GrantedMapping, MAX_LIFETIME, MIN_LIFETIME, is_reachable_external, is_reachable_external_v6,
  read_nat_pmp_external_address, read_nat_pmp_map, read_pcp_map,
};

const PORT: u16 = 40_000;
const NONCE: [u8; 12] = [7; 12];
const CLIENT_V4: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));
const CLIENT_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 0x20));

fuzz_target!(|data: &[u8]| {
  if let Ok(ip) = read_nat_pmp_external_address(data) {
    assert!(is_reachable_external(ip));
  }
  if let Ok(granted) = read_nat_pmp_map(data, PORT) {
    assert_usable(&granted);
    assert!(granted.maybe_external_ip.is_none());
  }
  if let Ok(granted) = read_pcp_map(data, CLIENT_V4, PORT, &NONCE) {
    assert_usable(&granted);
    assert!(matches!(granted.maybe_external_ip, Some(IpAddr::V4(ip)) if is_reachable_external(ip)));
  }
  if let Ok(granted) = read_pcp_map(data, CLIENT_V6, PORT, &NONCE) {
    assert_usable(&granted);
    assert!(matches!(granted.maybe_external_ip, Some(IpAddr::V6(ip)) if is_reachable_external_v6(ip)));
  }
});

fn assert_usable(granted: &GrantedMapping) {
  assert_ne!(granted.external_port, 0);
  assert!((MIN_LIFETIME..=MAX_LIFETIME).contains(&granted.lifetime));
}
