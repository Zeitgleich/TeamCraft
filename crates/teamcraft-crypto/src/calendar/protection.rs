//! Who decides a calendar's protection, as state the server can't withhold or roll back
//! (docs/calendar.md §5.1, crypto review points 1 and 2).
//!
//! - **Personal calendars** have no group: a switch is a [`ProtectionSwitch`] signed by one of the
//!   owner's devices with a counter. Devices keep the highest counter they saw and never accept a
//!   lower one ([`accept_protection_switch`]).
//! - **Team calendars** keep their protection in the `space_members` group's context, in the
//!   extension [`CALENDAR_PROTECTIONS_EXTENSION_TYPE`] ([`TeamCalendarProtections`]), changed only
//!   by a commit that carries a space admin's [`SignedTeamProtectionChange`] in its authenticated
//!   data. Every member of an epoch holds the same context, so the server can't keep one device on
//!   an older value without forking the group. The commit rules are
//!   [`crate::mls::ConversationGroup`]'s; this module holds the encoding, signing and the pure
//!   checks.

use tls_codec::{DeserializeBytes as _, Serialize as _, TlsDeserializeBytes, TlsSerialize, TlsSize};

use super::{CalendarCryptoError, CalendarProtection, CalendarScope};
use crate::channel_anchor::ANCHORING_WINDOW_EPOCHS;
use crate::domain;
use crate::identity::{
  DeviceKeyPair, DeviceSigningPublicKey, Ed25519Signature, SignedDeviceCertificate, VerifiedDevice,
};
use crate::ids::{CalendarId, ConversationId, DeviceId, UserId};
use crate::membership::{IdentityDirectory, MembershipError};

/// The private-use group context extension type of team calendars' protections (RFC 9420 §17.3),
/// after `0xF7C0` (strict roles) and `0xF7C1` (the anchor).
pub const CALENDAR_PROTECTIONS_EXTENSION_TYPE: u16 = 0xF7C2;
/// Marks a commit's authenticated data as a [`SignedTeamProtectionChange`].
pub const CALENDAR_PROTECTION_AAD_MAGIC: &[u8] = b"TCCP";
/// Longest signed switch record of a personal calendar the server keeps
/// (`MAX_CALENDAR_PROTECTION_RECORD_BYTES` in the wire types).
const MAX_SWITCH_BYTES: usize = 4 * 1024;
/// Most team calendars one context lists: a space holds at most a few dozen (a setting with a
/// default of 20), so this only bounds what a hostile commit can make members parse.
const MAX_TEAM_PROTECTIONS: usize = 1024;
const SWITCH_VERSION: u8 = 1;
const TEAM_CHANGE_VERSION: u8 = 1;

/// A personal calendar's protection as one of the owner's devices set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct ProtectionSwitch {
  pub calendar_id: CalendarId,
  pub owner: UserId,
  pub protection: CalendarProtection,
  /// One above the counter the device saw: the request's `counter`.
  pub counter: u64,
  /// The signer's clock: shown, never decided on.
  pub signed_at_ms: u64,
}

/// A [`ProtectionSwitch`] with the owner's device signature: the request's `signed_record`.
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct SignedProtectionSwitch {
  version: u8,
  switch: ProtectionSwitch,
  signer_device_id: DeviceId,
  signature: Ed25519Signature,
}

/// How a verified switch relates to what the device saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectionAdvance {
  /// A higher counter: take it.
  Newer,
  /// The switch the device already holds.
  Same,
}

/// The instance rule `calendar_caldav` of the signed policy (docs/calendar.md §5.1, D3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaldavPolicy {
  Forbidden,
  Allowed,
  TeamCalendarsOnly,
}

/// The verified `calendar_caldav` rule a device holds, with the policy version it is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldCaldavPolicy {
  pub version: u64,
  pub policy: CaldavPolicy,
}

/// The protections of a space's team calendars, as the `space_members` group's context holds them:
/// sorted by calendar, one entry each. A calendar without an entry is `Encrypted` at counter 0.
#[derive(Clone, Debug, Default, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct TeamCalendarProtections {
  pub(super) entries: Vec<TeamCalendarProtection>,
}

/// One team calendar's protection in the context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct TeamCalendarProtection {
  pub calendar_id: CalendarId,
  pub protection: CalendarProtection,
  /// One up per change.
  pub counter: u64,
  /// While readable: who made it so (any vouched member may, docs/calendar.md §5.1), who may also
  /// switch it back besides the admins.
  pub maybe_readable_by: Option<UserId>,
  /// While readable: the signer's clock when they made it so; shown, never decided on.
  pub readable_since_ms: u64,
}

/// A team calendar's protection change, signed by a member's device: to readable by any member the
/// roster vouches for, back to encrypted by an admin or the member who made it readable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct TeamProtectionChange {
  /// The members group (`space_members` or `workspace_members`).
  pub conversation_id: ConversationId,
  /// The scope its anchor names.
  pub scope: CalendarScope,
  pub calendar_id: CalendarId,
  pub protection: CalendarProtection,
  /// One above the context's counter for the calendar.
  pub counter: u64,
  /// The epoch the signer saw; accepted up to [`ANCHORING_WINDOW_EPOCHS`] later.
  pub signed_for_epoch: u64,
  /// The version of the signed workspace policy whose `calendar_caldav` the signer judged by
  /// (crypto review 2, point 3): members holding an older one read the policy before judging.
  pub policy_version: u64,
  /// The version of the signed roster that made the signer an admin, as the signer held it: the
  /// signer is judged as of this version (like an anchor's), so a member holding a newer roster
  /// doesn't refuse what the others accept.
  pub roster_version: u64,
  /// The signer's clock: shown ("made readable by A at …"), never decided on.
  pub signed_at_ms: u64,
}

/// A [`TeamProtectionChange`] with its signer's certificate and device signature: the
/// authenticated data of the commit that makes it (after [`CALENDAR_PROTECTION_AAD_MAGIC`]).
#[derive(Clone, Debug, PartialEq, Eq, TlsSerialize, TlsDeserializeBytes, TlsSize)]
pub struct SignedTeamProtectionChange {
  version: u8,
  change: TeamProtectionChange,
  signer: SignedDeviceCertificate,
  signature: Ed25519Signature,
}

impl ProtectionSwitch {
  /// Signs the switch with one of the owner's devices.
  pub fn sign(self, device: &DeviceKeyPair) -> Result<SignedProtectionSwitch, CalendarCryptoError> {
    if device.user_id() != self.owner {
      return Err(CalendarCryptoError::WrongOwner);
    }
    let signature = device.sign_labeled(
      domain::CALENDAR_PROTECTION_SWITCH,
      &switch_body(SWITCH_VERSION, &self, device.device_id())?,
    );
    Ok(SignedProtectionSwitch {
      version: SWITCH_VERSION,
      switch: self,
      signer_device_id: device.device_id(),
      signature,
    })
  }
}

impl SignedProtectionSwitch {
  pub fn to_bytes(&self) -> Result<Vec<u8>, CalendarCryptoError> {
    Ok(self.tls_serialize_detached()?)
  }

  /// Parses a record within the server's size limit.
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalendarCryptoError> {
    if bytes.len() > MAX_SWITCH_BYTES {
      return Err(CalendarCryptoError::RecordTooLarge {
        size: bytes.len(),
        max: MAX_SWITCH_BYTES,
      });
    }
    let signed = Self::tls_deserialize_exact_bytes(bytes)?;
    if signed.version != SWITCH_VERSION {
      return Err(CalendarCryptoError::UnsupportedVersion(signed.version));
    }
    Ok(signed)
  }

  /// The claimed switch; don't act on it before [`Self::verify`].
  pub fn unverified(&self) -> &ProtectionSwitch {
    &self.switch
  }

  /// The owner's device that claims to have signed it: whose verified certificate to look up.
  pub fn signer_device_id(&self) -> DeviceId {
    self.signer_device_id
  }

  /// Checks the record is for `calendar_id` of `owner` and signed by `signer_key`, the signing key
  /// of the owner's device [`Self::signer_device_id`] from its verified certificate (and on the
  /// owner's signed device list: the caller's check).
  pub fn verify(
    &self,
    calendar_id: CalendarId,
    owner: UserId,
    signer_key: &DeviceSigningPublicKey,
  ) -> Result<&ProtectionSwitch, CalendarCryptoError> {
    if self.switch.calendar_id != calendar_id {
      return Err(CalendarCryptoError::WrongRecordCalendar {
        expected: calendar_id,
        actual: self.switch.calendar_id,
      });
    }
    if self.switch.owner != owner {
      return Err(CalendarCryptoError::WrongOwner);
    }
    signer_key
      .verify_labeled(
        domain::CALENDAR_PROTECTION_SWITCH,
        &switch_body(self.version, &self.switch, self.signer_device_id)?,
        &self.signature,
      )
      .map_err(|_| CalendarCryptoError::InvalidSignature)?;
    Ok(&self.switch)
  }
}

/// Whether a verified switch may replace what the device saw (`maybe_seen`: the highest counter it
/// accepted, with its protection). A lower counter is a rollback; the same counter with the other
/// protection is a fork the server made, refused.
pub fn accept_protection_switch(
  switch: &ProtectionSwitch,
  maybe_seen: Option<(u64, CalendarProtection)>,
) -> Result<ProtectionAdvance, CalendarCryptoError> {
  match maybe_seen {
    None => Ok(ProtectionAdvance::Newer),
    Some((seen, _)) if switch.counter > seen => Ok(ProtectionAdvance::Newer),
    Some((seen, protection)) if switch.counter == seen => {
      if switch.protection == protection {
        Ok(ProtectionAdvance::Same)
      } else {
        Err(CalendarCryptoError::CounterConflict(seen))
      }
    },
    Some((seen, _)) => Err(CalendarCryptoError::CounterRolledBack {
      seen,
      offered: switch.counter,
    }),
  }
}

fn switch_body(
  version: u8,
  switch: &ProtectionSwitch,
  signer_device_id: DeviceId,
) -> Result<Vec<u8>, CalendarCryptoError> {
  let mut body = vec![version];
  body.extend_from_slice(&switch.tls_serialize_detached()?);
  body.extend_from_slice(&signer_device_id.tls_serialize_detached()?);
  Ok(body)
}

impl CaldavPolicy {
  /// Whether a calendar of this kind may be made server-readable. Switching back to encrypted is
  /// always allowed.
  pub fn allows(self, protection: CalendarProtection, is_team: bool) -> bool {
    match (protection, self) {
      (CalendarProtection::Encrypted, _) | (CalendarProtection::ServerReadable, Self::Allowed) => true,
      (CalendarProtection::ServerReadable, Self::TeamCalendarsOnly) => is_team,
      (CalendarProtection::ServerReadable, Self::Forbidden) => false,
    }
  }
}

impl TeamCalendarProtections {
  /// Parses the extension's content: complete, sorted, one entry per calendar.
  pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalendarCryptoError> {
    let parsed = Self::tls_deserialize_exact_bytes(bytes)?;
    let is_sorted = parsed
      .entries
      .windows(2)
      .all(|pair| pair[0].calendar_id < pair[1].calendar_id);
    if !is_sorted || parsed.entries.len() > MAX_TEAM_PROTECTIONS {
      return Err(CalendarCryptoError::Malformed);
    }
    Ok(parsed)
  }

  pub fn to_bytes(&self) -> Result<Vec<u8>, CalendarCryptoError> {
    Ok(self.tls_serialize_detached()?)
  }

  /// The calendar's protection: `Encrypted` at counter 0 until a change names it.
  pub fn get(&self, calendar_id: CalendarId) -> TeamCalendarProtection {
    self
      .entries
      .iter()
      .find(|entry| entry.calendar_id == calendar_id)
      .copied()
      .unwrap_or(TeamCalendarProtection {
        calendar_id,
        protection: CalendarProtection::Encrypted,
        counter: 0,
        maybe_readable_by: None,
        readable_since_ms: 0,
      })
  }

  pub fn entries(&self) -> &[TeamCalendarProtection] {
    &self.entries
  }

  /// Checks a change against this context in `epoch` of `conversation_id`, whose anchor names
  /// `scope`: the right group, the next counter, an actual switch, signed recently. Who signed it
  /// and the instance policy are the group's checks.
  pub fn check_change(
    &self,
    change: &TeamProtectionChange,
    conversation_id: ConversationId,
    scope: CalendarScope,
    epoch: u64,
  ) -> Result<(), CalendarCryptoError> {
    if change.conversation_id != conversation_id || change.scope != scope {
      return Err(CalendarCryptoError::Malformed);
    }
    let current = self.get(change.calendar_id);
    if change.counter != current.counter.saturating_add(1) {
      return Err(CalendarCryptoError::CounterRolledBack {
        seen: current.counter,
        offered: change.counter,
      });
    }
    if change.protection == current.protection {
      return Err(CalendarCryptoError::CounterConflict(current.counter));
    }
    let is_fresh =
      change.signed_for_epoch <= epoch && epoch - change.signed_for_epoch <= ANCHORING_WINDOW_EPOCHS;
    if !is_fresh {
      return Err(CalendarCryptoError::Malformed);
    }
    Ok(())
  }

  /// This context with the change applied, sorted.
  pub fn with_change(&self, change: &TeamProtectionChange, signer: UserId) -> Self {
    let mut entries: Vec<TeamCalendarProtection> = self
      .entries
      .iter()
      .filter(|entry| entry.calendar_id != change.calendar_id)
      .copied()
      .collect();
    let is_readable = change.protection == CalendarProtection::ServerReadable;
    entries.push(TeamCalendarProtection {
      calendar_id: change.calendar_id,
      protection: change.protection,
      counter: change.counter,
      maybe_readable_by: is_readable.then_some(signer),
      readable_since_ms: if is_readable { change.signed_at_ms } else { 0 },
    });
    entries.sort_by_key(|entry| entry.calendar_id);
    Self { entries }
  }
}

impl TeamProtectionChange {
  /// Signs the change with the space admin's device; `certificate` must be that device's.
  pub fn sign(
    self,
    device: &DeviceKeyPair,
    certificate: SignedDeviceCertificate,
  ) -> Result<SignedTeamProtectionChange, CalendarCryptoError> {
    let claimed = certificate.unverified();
    let own = device.public_keys();
    if claimed.user_id != device.user_id()
      || claimed.device_id != own.device_id
      || claimed.signing_key != own.signing_key
    {
      return Err(CalendarCryptoError::SignerMismatch);
    }
    let signature = device.sign_labeled(
      domain::CALENDAR_PROTECTION_CHANGE,
      &team_change_body(TEAM_CHANGE_VERSION, &self)?,
    );
    Ok(SignedTeamProtectionChange {
      version: TEAM_CHANGE_VERSION,
      change: self,
      signer: certificate,
      signature,
    })
  }
}

impl SignedTeamProtectionChange {
  pub fn to_bytes(&self) -> Result<Vec<u8>, CalendarCryptoError> {
    Ok(self.tls_serialize_detached()?)
  }

  pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalendarCryptoError> {
    let signed = Self::tls_deserialize_exact_bytes(bytes)?;
    if signed.version != TEAM_CHANGE_VERSION {
      return Err(CalendarCryptoError::UnsupportedVersion(signed.version));
    }
    Ok(signed)
  }

  /// The claimed change; don't act on it before [`Self::verify`].
  pub fn unverified(&self) -> &TeamProtectionChange {
    &self.change
  }

  /// The claimed signer.
  pub fn signer_user(&self) -> UserId {
    self.signer.unverified().user_id
  }

  /// Checks the signer's certificate against its pinned identity key and the device signature.
  /// Whether the signer is a space admin, and the policy, are the caller's.
  pub fn verify(&self, directory: &impl IdentityDirectory) -> Result<VerifiedDevice, MembershipError> {
    let signer_user = self.signer_user();
    let pinned = directory
      .pinned_identity(signer_user)
      .ok_or(MembershipError::UnknownSigner(signer_user))?;
    let device = self
      .signer
      .verify(&pinned)
      .map_err(MembershipError::InvalidSignerCertificate)?;
    let body = team_change_body(self.version, &self.change).map_err(|_| MembershipError::InvalidSignature)?;
    device
      .signing_key()
      .verify_labeled(domain::CALENDAR_PROTECTION_CHANGE, &body, &self.signature)
      .map_err(|_| MembershipError::InvalidSignature)?;
    Ok(device)
  }
}

fn team_change_body(version: u8, change: &TeamProtectionChange) -> Result<Vec<u8>, CalendarCryptoError> {
  let mut body = vec![version];
  body.extend_from_slice(&change.tls_serialize_detached()?);
  Ok(body)
}
