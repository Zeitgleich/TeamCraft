//! Meetings: iCalendar rendering for the invitation mails and the settings the service needs.
//! The business logic is in `services::meetings`; the calendars meetings show up in are the
//! apps' (docs/calendar.md §6.1).

pub mod guest;
pub mod guest_scope;
pub mod ical;
pub mod mailer;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use secrecy::ExposeSecret;
use subtle::ConstantTimeEq;
use teamcraft_proto::{MeetingId, UserId};
use time::OffsetDateTime;
use url::Url;

use crate::config::MeetingsConfig;
use crate::runtime::Slot;
use guest::{GuestTokenError, GuestTokens};
use mailer::Mailer;

/// Configuration and backends of the meeting feature.
pub struct MeetingService {
  base_url: String,
  /// Host part of the public base URL; names the iCalendar UIDs.
  host: String,
  organizer_fallback_address: String,
  mailer: Arc<Slot<dyn Mailer>>,
  tokens: GuestTokens,
  guest_grace: Duration,
  max_shared_link_guests: u32,
  /// Since when each admitted guest has been neither in the meeting's call nor connected, as the
  /// guest sweep saw it (docs/meetings.md, "Guests in the browser"). Kept in memory on purpose:
  /// after a restart every guest's time starts anew, so a restart never ends a guest.
  guest_absence: Mutex<HashMap<UserId, OffsetDateTime>>,
  /// Token of the inbox handler that forwards RSVP e-mail; `None` disables that endpoint.
  maybe_inbox_token: Option<Vec<u8>>,
}

/// The external systems a meeting service talks to; may be empty, and admins can replace it while
/// the server runs (admin.md §6).
#[derive(Default)]
pub struct MeetingBackends {
  pub mailer: Arc<Slot<dyn Mailer>>,
}

/// Why the meeting feature can't be set up from the configuration.
#[derive(Debug, thiserror::Error)]
pub enum MeetingsSetupError {
  #[error("meetings.public_base_url is not an absolute http(s) URL: {0}")]
  InvalidBaseUrl(String),
  #[error("meetings.guest_token_secret is unusable: {0}")]
  GuestTokenSecret(#[from] GuestTokenError),
}

impl MeetingBackends {
  /// Backends that start out as given.
  pub fn fixed(maybe_mailer: Option<Arc<dyn Mailer>>) -> Self {
    Self {
      mailer: Arc::new(Slot::new(maybe_mailer)),
    }
  }
}

impl MeetingService {
  /// The public base URL of this server, without trailing slash.
  pub fn base_url(&self) -> &str {
    &self.base_url
  }

  pub fn new(config: &MeetingsConfig, backends: MeetingBackends) -> Result<Self, MeetingsSetupError> {
    let url = Url::parse(&config.public_base_url)
      .map_err(|error| MeetingsSetupError::InvalidBaseUrl(error.to_string()))?;
    let host = match (url.scheme(), url.host_str()) {
      ("http" | "https", Some(host)) => host.to_owned(),
      _ => return Err(MeetingsSetupError::InvalidBaseUrl(config.public_base_url.clone())),
    };
    Ok(Self {
      base_url: config.public_base_url.trim_end_matches('/').to_owned(),
      host,
      organizer_fallback_address: config.organizer_fallback_address.clone(),
      mailer: backends.mailer,
      tokens: GuestTokens::new(&config.guest_token_secret)?,
      guest_grace: Duration::from_secs(config.guest_grace_secs),
      max_shared_link_guests: config.max_shared_link_guests,
      guest_absence: Mutex::new(HashMap::new()),
      maybe_inbox_token: config
        .maybe_inbox_token
        .as_ref()
        .map(|token| token.expose_secret().as_bytes().to_vec()),
    })
  }

  /// A meeting link on the service's base without its fragment: `handle` is the meeting's link
  /// token (docs/meetings.md, "Links").
  pub fn join_url(&self, handle: &str) -> String {
    format!("{}/meeting/{handle}", self.base_url)
  }

  /// The iCalendar UID of a meeting.
  pub fn uid(&self, meeting: MeetingId) -> String {
    format!("{meeting}@{}", self.host)
  }

  pub fn organizer_fallback_address(&self) -> &str {
    &self.organizer_fallback_address
  }

  pub fn mailer(&self) -> Option<Arc<dyn Mailer>> {
    self.mailer.get()
  }

  pub fn tokens(&self) -> &GuestTokens {
    &self.tokens
  }

  /// How long after the end of a meeting guests may still use their link and session.
  pub fn guest_grace(&self) -> Duration {
    self.guest_grace
  }

  /// Since when each admitted guest has been away, as the guest sweep keeps it.
  pub fn guest_absence(&self) -> MutexGuard<'_, HashMap<UserId, OffsetDateTime>> {
    // The map holds plain timestamps: a panic while it was locked leaves nothing half-done.
    self.guest_absence.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Most guests one shared guest link lets into the lobby.
  pub fn max_shared_link_guests(&self) -> u32 {
    self.max_shared_link_guests
  }

  /// Whether `presented` is the inbox handler's token (constant time); `None` if the endpoint is
  /// not configured.
  pub fn check_inbox_token(&self, presented: &[u8]) -> Option<bool> {
    self
      .maybe_inbox_token
      .as_deref()
      .map(|expected| bool::from(expected.ct_eq(presented)))
  }
}
