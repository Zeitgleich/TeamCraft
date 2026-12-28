//! Device identities, for the calls whose keys are bound to the devices.

// clippy.toml only relaxes these lints inside #[test] functions; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::Arc;

use rand_core::OsRng;
use teamcraft_crypto::identity::{DeviceKeyPair, IdentityKeyPair, VerifiedDevice};
use teamcraft_crypto::ids::{DeviceId as CryptoDeviceId, UserId as CryptoUserId};
use teamcraft_media::call_auth::{CallBindingSigner, CallKeyAuthenticator, DeviceCallKeyAuthenticator};
use teamcraft_proto::DeviceId;

use super::client::id_of;

/// A device of a call and the identity of its user that certifies it.
pub struct TestDevice {
  pub device: u64,
  pub user: CryptoUserId,
  pub identity: IdentityKeyPair,
  pub key_pair: DeviceKeyPair,
}

/// What a device signs its call keys with, and the certified devices it trusts.
pub type SignerAndTrust = (Arc<dyn CallBindingSigner>, HashMap<DeviceId, VerifiedDevice>);

impl TestDevice {
  /// A device with new keys, of a user with a new identity.
  pub fn generate(user: u64, device: u64) -> Self {
    let user = CryptoUserId::new(user);
    Self {
      device,
      user,
      identity: IdentityKeyPair::generate(&mut OsRng),
      key_pair: DeviceKeyPair::generate(user, CryptoDeviceId::new(device), &mut OsRng),
    }
  }
}

/// New devices with these numbers, each of a user of its own.
pub fn one_per_user<const N: usize>(devices: [u64; N]) -> [TestDevice; N] {
  devices.map(|device| TestDevice::generate(1000 + device, device))
}

/// Each device's signer, with the certificates of all of `devices` as what it trusts.
pub fn signers(devices: impl IntoIterator<Item = TestDevice>) -> HashMap<u64, SignerAndTrust> {
  let mut key_pairs = Vec::new();
  let mut verified = HashMap::new();
  for entry in devices {
    let public_keys = entry.key_pair.public_keys();
    let certificate = entry.identity.certify_device(entry.user, &public_keys).unwrap();
    verified.insert(
      id_of::<DeviceId>(entry.device),
      certificate.verify(&entry.identity.public_key()).unwrap(),
    );
    key_pairs.push((entry.device, entry.key_pair));
  }
  key_pairs
    .into_iter()
    .map(|(device, key_pair)| {
      let signer: Arc<dyn CallBindingSigner> = Arc::new(key_pair);
      (device, (signer, verified.clone()))
    })
    .collect()
}

/// Each device's authenticator, which accepts the call keys of all of `devices`.
pub fn authenticators(
  devices: impl IntoIterator<Item = TestDevice>,
) -> HashMap<u64, Arc<dyn CallKeyAuthenticator>> {
  signers(devices)
    .into_iter()
    .map(|(device, (signer, verified))| {
      let authenticator: Arc<dyn CallKeyAuthenticator> =
        Arc::new(DeviceCallKeyAuthenticator::new(signer, verified));
      (device, authenticator)
    })
    .collect()
}
