//! All TeamCraft cryptography: identity and device keys, conversation content keys, attachment
//! encryption, the key bag and its backup wrappers, and MLS groups for key distribution.
//!
//! The design is described in `docs/e2ee.md`; `README.md` in this crate maps every module to its
//! section. No other crate implements cryptography (`.claude/rules/security.md`).

pub mod account;
pub mod attachment;
pub mod attestation;
pub mod backup;
pub mod backup_handoff;
pub mod calendar;
pub mod call_binding;
pub mod call_recording;
pub mod call_signal;
pub mod change_digest;
pub mod channel_anchor;
pub mod checksum;
pub mod content_key;
pub mod device_list;
pub mod direct_path;
pub mod dpop;
pub mod ephemeral;
pub mod fingerprint;
pub mod formats;
pub mod guest_link;
pub mod guest_resume;
pub mod identity;
pub mod ids;
pub mod key_bag;
pub mod local_store;
pub mod meeting_admitters;
pub mod meeting_hosts;
pub mod meeting_link;
pub mod membership;
pub mod message;
pub mod mls;
pub mod org_recovery;
pub mod poll_ballot;
pub mod push;
pub mod push_gateway;
pub mod recovery_key;
pub mod rendezvous;
pub mod sealed_stream;
pub mod secret;
pub mod secret_file;
pub mod server_secret;
pub mod service_key;
pub mod share_link;
pub mod source_token;
pub mod strict_roles;
pub mod webhook;
pub mod workspace;

mod aead;
mod domain;
mod padding;
