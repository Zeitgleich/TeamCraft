//! Domain separation for signatures and AEAD associated data.
//!
//! Every signed or authenticated byte string is `len(label) || label || body`, with a distinct label
//! per purpose, so a value produced for one purpose never verifies for another.
//!
//! The device key signs both TeamCraft structures and MLS messages (e2ee.md §2). MLS signs
//! `SignContent { label = "MLS 1.0 " + label, content }` (RFC 9420 §5.1.2); our labels all start
//! with `TeamCraft-v1 `, so the two encodings differ right after the length prefix and can't collide.

pub(crate) const DEVICE_CERTIFICATE: &str = "TeamCraft-v1 device certificate";
pub(crate) const IDENTITY_FINGERPRINT: &str = "TeamCraft-v1 identity fingerprint";
pub(crate) const MESSAGE_AAD: &str = "TeamCraft-v1 message";
pub(crate) const MESSAGE_SIGNATURE: &str = "TeamCraft-v1 message signature";
/// Associated data of an ephemeral signal sealed with a content key (e2ee.md §4.11, who has a page open).
pub(crate) const EPHEMERAL_AAD: &str = "TeamCraft-v1 ephemeral signal";
pub(crate) const EPHEMERAL_SIGNATURE: &str = "TeamCraft-v1 ephemeral signal signature";
pub(crate) const ATTACHMENT_AAD: &str = "TeamCraft-v1 attachment chunk";
pub(crate) const KEY_BAG_AAD: &str = "TeamCraft-v1 key bag";
pub(crate) const BACKUP_KEY_WRAP_AAD: &str = "TeamCraft-v1 backup key wrap";
/// HKDF info of the key a passkey's PRF output wraps the backup key with (e2ee.md §6.2.1).
pub(crate) const PASSKEY_PRF_KDF: &str = "TeamCraft-v1 passkey prf backup key wrap";
/// HPKE info of a backup key sealed to one of the user's devices after a rotation (e2ee.md §6.6).
pub(crate) const BACKUP_KEY_HANDOFF: &str = "TeamCraft-v1 backup key handoff";
/// The identity key's signature on such a hand-off.
pub(crate) const BACKUP_KEY_HANDOFF_SIGNATURE: &str = "TeamCraft-v1 backup key handoff signature";
/// HKDF info of the key that a recovery kit's key wraps the backup key with (e2ee.md §6.5.2).
pub(crate) const RECOVERY_KEY_WRAP_KDF: &str = "TeamCraft-v1 recovery key backup key wrap";
/// Hash input label of a recovery key's checksum (e2ee.md §6.5.1).
pub(crate) const RECOVERY_KEY_CHECKSUM: &str = "TeamCraft-v1 recovery key checksum";
pub(crate) const ACCOUNT_SECRET_AAD: &str = "TeamCraft-v1 account secret";
pub(crate) const ACCOUNT_SECRET_KEY: &str = "TeamCraft-v1 account secret key";
pub(crate) const RECOVERY_REQUEST_FINGERPRINT: &str = "TeamCraft-v1 recovery request fingerprint";
pub(crate) const MEMBERSHIP_CHANGE: &str = "TeamCraft-v1 membership change";
pub(crate) const REJOIN_REQUEST: &str = "TeamCraft-v1 rejoin request";
pub(crate) const PUSH_WAKEUP_AAD: &str = "TeamCraft-v1 push wake-up";
pub(crate) const PUSH_SUBSCRIPTION_CHANGE: &str = "TeamCraft-v1 push subscription change";
pub(crate) const PUSH_SUBSCRIPTION_CHANGE_KEY: &str = "TeamCraft-v1 push subscription change key";
pub(crate) const PUSH_GATEWAY_REQUEST: &str = "TeamCraft-v1 push gateway request";
pub(crate) const PUSH_GATEWAY_SERVER_ID: &str = "TeamCraft-v1 push gateway server id";
pub(crate) const PUSH_GATEWAY_BOUND_TOKEN: &str = "TeamCraft-v1 push gateway bound token";
pub(crate) const WORKSPACE_LOG: &str = "TeamCraft-v1 workspace log";
pub(crate) const ORG_RECOVERY_WRAP: &str = "TeamCraft-v1 org recovery wrap";
pub(crate) const ORG_RECOVERY_SEAL: &str = "TeamCraft-v1 org recovery seal";
pub(crate) const RENDEZVOUS_INITIATOR_AUTH: &str = "TeamCraft-v1 rendezvous initiator auth";
pub(crate) const RENDEZVOUS_RESPONDER_AUTH: &str = "TeamCraft-v1 rendezvous responder auth";
pub(crate) const RENDEZVOUS_INITIATOR_TRANSPORT: &str = "TeamCraft-v1 rendezvous initiator transport";
pub(crate) const RENDEZVOUS_RESPONDER_TRANSPORT: &str = "TeamCraft-v1 rendezvous responder transport";
pub(crate) const RENDEZVOUS_PATH_HASH: &str = "TeamCraft-v1 rendezvous path hash";
pub(crate) const RENDEZVOUS_COMMITMENT: &str = "TeamCraft-v1 rendezvous key commitment";
pub(crate) const LOCAL_STORE_LOOKUP_KEY: &str = "TeamCraft-v1 local store lookup key";
pub(crate) const LOCAL_STORE_LOOKUP: &str = "TeamCraft-v1 local store lookup";
pub(crate) const LOCAL_STORE_RECORD: &str = "TeamCraft-v1 local store record";
/// HKDF info of the persistent media cache's root key, derived from the local database key.
pub(crate) const MEDIA_CACHE_ROOT_KEY: &str = "TeamCraft-v1 media cache root key";
/// HKDF info of the SQLCipher salt kept outside the database file (e2ee.md §9.2: the iOS store's
/// plaintext header), derived from the local database key.
pub(crate) const SQLCIPHER_FILE_SALT: &str = "TeamCraft-v1 sqlcipher file salt";
/// HKDF info of the browser's SQLite database key (store plan S6), derived from the local database
/// key, so the encrypted SQLite file and the sealed records under the same database key never share
/// a key while both exist.
pub(crate) const LOCAL_STORE_SQL_KEY: &str = "TeamCraft-v1 local store sql key";
/// Associated data of the desktop's sealed file of local secrets (e2ee.md §9).
pub(crate) const LOCAL_SECRETS_FILE: &str = "TeamCraft-v1 local secrets file";
/// Associated data of a sealed file's key kept on disk, sealed under a device key (e2ee.md §8.3:
/// a call recording a crash left behind).
pub(crate) const SEALED_STREAM_KEY_WRAP: &str = "TeamCraft-v1 sealed stream key wrap";
/// Associated data of a meeting guest's sealed session in the browser (meetings.md, "Guests in the
/// browser"): its key is in the address fragment only.
pub(crate) const GUEST_RESUME: &str = "TeamCraft-v1 guest resume";
pub(crate) const SHARE_LINK_KEY_WRAP: &str = "TeamCraft-v1 share link key wrap";
pub(crate) const SHARE_LINK_NAME: &str = "TeamCraft-v1 share link name";
pub(crate) const SERVER_SETTING_KEY: &str = "TeamCraft-v1 server setting key";
pub(crate) const SERVER_SETTING_AAD: &str = "TeamCraft-v1 server setting";
/// MLS exporter label (RFC 9420 §8.5) for the content key of an epoch.
pub(crate) const EPOCH_CONTENT_KEY: &str = "TeamCraft-v1 epoch content key";
pub(crate) const DEVICE_LIST: &str = "TeamCraft-v1 device list";
/// HPKE info of content keys sealed to one member device.
pub(crate) const SEALED_CONTENT_KEYS: &str = "TeamCraft-v1 sealed content keys";
pub(crate) const WORKSPACE_LOG_HASH: &str = "TeamCraft-v1 workspace log entry hash";
/// Hash input label of an imported message's client message ID (e2ee.md §4.10).
pub(crate) const IMPORTED_MESSAGE_ID: &str = "TeamCraft-v1 imported message";
/// The organizer's signature on who may let guests into a meeting (e2ee.md §4.6, "Meeting guests").
pub(crate) const MEETING_ADMITTERS: &str = "TeamCraft-v1 meeting admitters";
/// Hash input label of a channel's name in its anchor (e2ee.md §4.6.5).
pub(crate) const CHANNEL_NAME: &str = "TeamCraft-v1 channel name";
/// Hash input label of a channel anchor's properties, the value of the next one's `prev_hash`.
pub(crate) const CHANNEL_PROPERTIES: &str = "TeamCraft-v1 channel properties";
/// Hash input label of a channel anchor's founding, the pin devices keep (e2ee.md §4.6.5).
pub(crate) const CHANNEL_ANCHOR_PIN: &str = "TeamCraft-v1 channel anchor pin";
/// The organizer's signature on who hosts a meeting (e2ee.md §4.6, "Meeting hosts").
pub(crate) const MEETING_HOSTS: &str = "TeamCraft-v1 meeting hosts";
/// Hash input label of a host list, the value the next list's `previous` holds (#1864).
pub(crate) const MEETING_HOSTS_HASH: &str = "TeamCraft-v1 meeting hosts hash";
/// Hash input label of a strict channel's roles change, the value of the next one's `prev_hash`
/// (e2ee.md §4.6.2).
pub(crate) const STRICT_ROLES: &str = "TeamCraft-v1 strict roles";
/// A device's signed answer that it is ready for strict channels (e2ee.md §4.6.2, step 2).
pub(crate) const STRICT_READY: &str = "TeamCraft-v1 strict ready";
/// Signature label of a call recording notice, signed with the device's DAVE key (e2ee.md §8.3).
pub(crate) const CALL_RECORDING_NOTICE: &str = "TeamCraft-v1 call recording notice";
/// Signature label of a participant's answer to a recording that asks for consent, signed with
/// the participant's DAVE key (e2ee.md §8.3, issue #2115).
pub(crate) const CALL_RECORDING_CONSENT: &str = "TeamCraft-v1 call recording consent";
/// MLS exporter label of the direct path key of a call's DAVE epoch (e2ee.md §8.4).
pub(crate) const DIRECT_PATH_EXPORTER: &str = "TeamCraft-v1 direct path";
/// HKDF `info` of the key that seals direct path offers, from the exported secret.
pub(crate) const DIRECT_PATH_OFFER_KEY: &str = "TeamCraft-v1 direct path offer key";
/// Associated data of a sealed direct path offer.
pub(crate) const DIRECT_PATH_OFFER: &str = "TeamCraft-v1 direct path offer";
/// MLS exporter label of the in-call signal key of a call's DAVE epoch (e2ee.md §8.5).
pub(crate) const CALL_SIGNAL_EXPORTER: &str = "TeamCraft-v1 call signal";
/// HKDF `info` of the key that seals in-call signals, from the exported secret.
pub(crate) const CALL_SIGNAL_KEY: &str = "TeamCraft-v1 call signal key";
/// Associated data of a sealed in-call signal (reaction, raised hand).
pub(crate) const CALL_SIGNAL: &str = "TeamCraft-v1 call signal seal";
/// Associated data of an anonymous poll's ballot (e2ee.md §4.12.1).
pub(crate) const POLL_BALLOT: &str = "TeamCraft-v1 poll ballot";
/// Associated data of a sealed calendar object or tombstone (e2ee.md §4.15).
pub(crate) const CALENDAR_OBJECT_AAD: &str = "TeamCraft-v1 calendar object";
/// The writing device's signature on a sealed calendar object or tombstone.
pub(crate) const CALENDAR_OBJECT_SIGNATURE: &str = "TeamCraft-v1 calendar object signature";
/// HMAC input label of an occurrence override's opaque key (e2ee.md §4.15).
pub(crate) const CALENDAR_OCCURRENCE_KEY: &str = "TeamCraft-v1 calendar occurrence key";
/// A device's signature on a personal calendar's protection switch (docs/calendar.md §5.1).
pub(crate) const CALENDAR_PROTECTION_SWITCH: &str = "TeamCraft-v1 calendar protection switch";
/// A space admin's signature on a team calendar's protection change (docs/calendar.md §5.1).
pub(crate) const CALENDAR_PROTECTION_CHANGE: &str = "TeamCraft-v1 calendar protection change";
/// A member's signature on a team calendar's anchor: its space, group and name (e2ee.md §4.15).
pub(crate) const TEAM_CALENDAR_ANCHOR: &str = "TeamCraft-v1 team calendar anchor";
/// Hash input label of a team calendar's name in its anchor.
pub(crate) const TEAM_CALENDAR_NAME: &str = "TeamCraft-v1 team calendar name";
/// Associated data of a personal calendar's sealed name and colour.
pub(crate) const CALENDAR_DETAILS_AAD: &str = "TeamCraft-v1 calendar details";
/// The owner's device signature on a personal calendar's sealed details.
pub(crate) const CALENDAR_DETAILS_SIGNATURE: &str = "TeamCraft-v1 calendar details signature";
/// The owner's device signature on who a personal calendar is shared with (docs/calendar.md §5.4).
pub(crate) const CALENDAR_SHARE_ACCESS: &str = "TeamCraft-v1 calendar share access";
/// Hash input label of the event ID a series split starts (docs/calendar.md §10.2).
pub(crate) const CALENDAR_SPLIT_EVENT: &str = "TeamCraft-v1 calendar split event";

/// Returns `len(label) || label || body`.
pub(crate) fn labeled(label: &str, body: &[u8]) -> Vec<u8> {
  // Invariant: all labels are compile-time constants shorter than 256 bytes (checked in tests).
  let label_len = u8::try_from(label.len()).unwrap_or(u8::MAX);
  let mut out = Vec::with_capacity(1 + label.len() + body.len());
  out.push(label_len);
  out.extend_from_slice(label.as_bytes());
  out.extend_from_slice(body);
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  const ALL_LABELS: [&str; 75] = [
    DEVICE_CERTIFICATE,
    IDENTITY_FINGERPRINT,
    MESSAGE_AAD,
    MESSAGE_SIGNATURE,
    EPHEMERAL_AAD,
    EPHEMERAL_SIGNATURE,
    ATTACHMENT_AAD,
    KEY_BAG_AAD,
    BACKUP_KEY_WRAP_AAD,
    PASSKEY_PRF_KDF,
    RECOVERY_KEY_WRAP_KDF,
    RECOVERY_KEY_CHECKSUM,
    MEMBERSHIP_CHANGE,
    REJOIN_REQUEST,
    PUSH_WAKEUP_AAD,
    PUSH_SUBSCRIPTION_CHANGE,
    PUSH_SUBSCRIPTION_CHANGE_KEY,
    PUSH_GATEWAY_REQUEST,
    PUSH_GATEWAY_SERVER_ID,
    PUSH_GATEWAY_BOUND_TOKEN,
    WORKSPACE_LOG,
    ORG_RECOVERY_WRAP,
    ORG_RECOVERY_SEAL,
    RENDEZVOUS_INITIATOR_AUTH,
    RENDEZVOUS_RESPONDER_AUTH,
    RENDEZVOUS_INITIATOR_TRANSPORT,
    RENDEZVOUS_RESPONDER_TRANSPORT,
    RENDEZVOUS_PATH_HASH,
    RENDEZVOUS_COMMITMENT,
    EPOCH_CONTENT_KEY,
    DEVICE_LIST,
    IMPORTED_MESSAGE_ID,
    WORKSPACE_LOG_HASH,
    LOCAL_STORE_LOOKUP_KEY,
    LOCAL_STORE_LOOKUP,
    LOCAL_STORE_RECORD,
    MEDIA_CACHE_ROOT_KEY,
    SQLCIPHER_FILE_SALT,
    LOCAL_STORE_SQL_KEY,
    LOCAL_SECRETS_FILE,
    SEALED_STREAM_KEY_WRAP,
    GUEST_RESUME,
    SHARE_LINK_KEY_WRAP,
    SHARE_LINK_NAME,
    SERVER_SETTING_KEY,
    SERVER_SETTING_AAD,
    SEALED_CONTENT_KEYS,
    MEETING_ADMITTERS,
    CHANNEL_NAME,
    CHANNEL_PROPERTIES,
    CHANNEL_ANCHOR_PIN,
    MEETING_HOSTS,
    MEETING_HOSTS_HASH,
    STRICT_ROLES,
    STRICT_READY,
    CALL_RECORDING_NOTICE,
    CALL_RECORDING_CONSENT,
    DIRECT_PATH_EXPORTER,
    DIRECT_PATH_OFFER_KEY,
    DIRECT_PATH_OFFER,
    CALL_SIGNAL_EXPORTER,
    CALL_SIGNAL_KEY,
    CALL_SIGNAL,
    POLL_BALLOT,
    CALENDAR_OBJECT_AAD,
    CALENDAR_OBJECT_SIGNATURE,
    CALENDAR_OCCURRENCE_KEY,
    CALENDAR_PROTECTION_SWITCH,
    CALENDAR_PROTECTION_CHANGE,
    TEAM_CALENDAR_ANCHOR,
    TEAM_CALENDAR_NAME,
    CALENDAR_DETAILS_AAD,
    CALENDAR_DETAILS_SIGNATURE,
    CALENDAR_SHARE_ACCESS,
    CALENDAR_SPLIT_EVENT,
  ];

  #[test]
  fn labels_are_short_distinct_and_not_mls() {
    for (index, label) in ALL_LABELS.iter().enumerate() {
      assert!(label.len() < 64, "{label} too long for a one-byte length");
      assert!(label.starts_with("TeamCraft-v1 "));
      assert!(!label.starts_with("MLS 1.0 "));
      for other in &ALL_LABELS[index + 1..] {
        assert_ne!(label, other);
      }
    }
  }

  #[test]
  fn labeled_prefixes_length_and_label() {
    let out = labeled("TeamCraft-v1 x", b"body");
    assert_eq!(out[0] as usize, "TeamCraft-v1 x".len());
    assert_eq!(&out[1..15], b"TeamCraft-v1 x");
    assert_eq!(&out[15..], b"body");
  }
}
