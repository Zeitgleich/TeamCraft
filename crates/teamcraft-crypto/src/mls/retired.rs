//! Members whose identity key an admin's reset replaced (e2ee.md §6.7).
//!
//! A device pins a person's new key once it is vouched for, but the person's old devices stay in
//! each group until the commit that removes them, and an entry from before that commit is still to
//! be judged by the key it was made under. So as long as a group holds a leaf a retired key
//! certified, that key speaks for the person in that group, and in no other, and only for the
//! devices already in it: it brings no other one in, such as a stolen one revoked before the
//! reset. With the removal it speaks nowhere, and only the new key brings the person back.

use std::collections::BTreeMap;

use openmls::prelude::Member;

use super::{MlsError, credential};
use crate::channel_anchor::{Judged, Standing};
use crate::identity::{IdentityPublicKey, VerifiedDevice};
use crate::ids::UserId;
use crate::membership::IdentityDirectory;

/// A directory as one group sees it.
pub(super) struct GroupDirectory<'a, D> {
  inner: &'a D,
  /// Every person of whom the group still holds such a leaf.
  held: BTreeMap<UserId, HeldKey>,
}

/// A retired key and what it still speaks for in one group.
struct HeldKey {
  key: IdentityPublicKey,
  /// The signing keys of the devices it certified that are in the group.
  leaves: Vec<Vec<u8>>,
}

impl<'a, D: IdentityDirectory> GroupDirectory<'a, D> {
  pub(super) fn new(inner: &'a D, members: impl Iterator<Item = Member>) -> Result<Self, MlsError> {
    let mut held: BTreeMap<UserId, HeldKey> = BTreeMap::new();
    for leaf in members {
      let certificate = credential::decode(&leaf.credential)?;
      let user = certificate.unverified().user_id;
      if let Some(known) = held.get_mut(&user) {
        if certificate.verify(&known.key).is_ok() {
          known.leaves.push(leaf.signature_key);
        }
        continue;
      }
      let maybe_retired = inner
        .retired_identities(user)
        .into_iter()
        .find(|key| certificate.verify(key).is_ok());
      if let Some(key) = maybe_retired {
        let leaves = vec![leaf.signature_key];
        held.insert(user, HeldKey { key, leaves });
      }
    }
    Ok(Self { inner, held })
  }
}

impl<D: IdentityDirectory> IdentityDirectory for GroupDirectory<'_, D> {
  fn pinned_identity(&self, user_id: UserId) -> Option<IdentityPublicKey> {
    self
      .held
      .get(&user_id)
      .map(|held| held.key)
      .or_else(|| self.inner.pinned_identity(user_id))
  }

  fn retired_identities(&self, user_id: UserId) -> Vec<IdentityPublicKey> {
    self.inner.retired_identities(user_id)
  }

  /// The newest device list is the new key's and says nothing about the old devices: those in the
  /// group stay until their removal, any other is as good as revoked.
  fn is_active_device(&self, device: &VerifiedDevice) -> bool {
    match self.held.get(&device.user_id()) {
      Some(held) => held
        .leaves
        .iter()
        .any(|signing_key| device.ensure_signing_key(signing_key).is_ok()),
      None => self.inner.is_active_device(device),
    }
  }

  fn is_listed_device(&self, device: &VerifiedDevice) -> bool {
    !self.held.contains_key(&device.user_id()) && self.inner.is_listed_device(device)
  }

  fn is_guest(&self, user_id: UserId) -> bool {
    self.inner.is_guest(user_id)
  }

  fn device_listing(&self, device: &VerifiedDevice, list_version: u64, judged: Judged) -> Standing {
    if self.held.contains_key(&device.user_id()) {
      return Standing::Unknown;
    }
    self.inner.device_listing(device, list_version, judged)
  }
}
