//! A team calendar's signed anchor and a personal calendar's sealed name (e2ee.md §4.15).
//!
//! - **Anchor.** The device that creates a team calendar signs it right after the server made it
//!   (the anchor names the calendar's ID, which only the server's answer gives): its space, its
//!   members group and its name. A rename signs the next version. Readers keep only team calendars
//!   whose anchor verifies against what the server lists, signed by a member the roster vouches
//!   for, and never at a lower version than they saw: the server can't invent, move or rename one.
//!   A crash between the creation and the anchor is finished by the creator's device later
//!   (the pending record). A whole-team calendar's anchor names the workspace instead of a space
//!   and must be signed by a workspace owner or admin (docs/calendar.md §4.2a); every anchor
//!   carries the calendar's edit rule (§4.2b), so it changes only with a new version.
//! - **Details.** A personal calendar is created with an empty plain name and then gets its name
//!   and colour sealed under its own key ring.

use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use teamcraft_crypto::calendar::{
  CalendarEditRule as CalendarEditRuleCrypto, DeviceListing, SealedObject, SealingKey,
  SignedTeamCalendarAnchor, TeamCalendarProperties, calendar_details_writer, check_details_version,
  open_calendar_details, seal_calendar_details, team_calendar_name_hash,
};
use teamcraft_crypto::content_key::ContentKeyId;
use teamcraft_proto::{
  Base64Bytes, CalendarDetails, CalendarEditRule, CalendarId, CalendarKind, CalendarResponse,
  SealedCalendarPayload, UpdateCalendarRequest,
};

use super::{Client, MembersScope};
use crate::api::ServerApi;
use crate::calendar_store::{OpenedDetails, StoredCalendar};
use crate::convert;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

/// Team calendars this device created and hasn't anchored yet, in [`Table::SyncState`].
const PENDING_ANCHOR_PREFIX: &str = "team-calendar-anchor/";

/// How a team calendar's anchor was judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AnchorVerdict {
  /// Verified at this version, with the edit rule it signs.
  Verified {
    version: u64,
    edit_rule: CalendarEditRule,
  },
  /// No anchor, or one that doesn't verify (yet): the calendar isn't shown.
  Refused(String),
}

/// What this device still has to sign for a team calendar it created.
#[derive(Debug, Serialize, Deserialize)]
struct PendingAnchor {
  calendar: CalendarId,
}

/// The plaintext of a personal calendar's sealed details.
#[derive(Serialize, Deserialize)]
struct DetailsPlain {
  name: String,
  #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
  maybe_color: Option<String>,
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Signs and sets the anchor of a team calendar this device just created (version 1), noting it
  /// first so a crash in between is finished on a later read of the list. Returns the server's
  /// record with the anchor.
  pub(super) async fn anchor_created_team_calendar(
    &mut self,
    created: CalendarResponse,
  ) -> Result<CalendarResponse, CoreError> {
    records::put_json(
      &self.store,
      Table::SyncState,
      &pending_key(created.id),
      &PendingAnchor { calendar: created.id },
    )?;
    self.finish_pending_anchor(created).await
  }

  /// The anchor for a team calendar's (new) `name` at `version`, as this device signs it.
  pub(super) fn sign_team_anchor(
    &self,
    calendar: &CalendarResponse,
    name: &str,
    edit_rule: &CalendarEditRule,
    version: u64,
  ) -> Result<Base64Bytes, CoreError> {
    let (Some(scope), Some(group)) = (
      MembersScope::of_calendar(calendar),
      calendar.maybe_conversation_id,
    ) else {
      return Err(CoreError::InvalidRequest(
        "a team calendar without a scope or members group can't be anchored".into(),
      ));
    };
    let anchor = SignedTeamCalendarAnchor::sign(
      TeamCalendarProperties {
        calendar_id: convert::calendar(calendar.id),
        scope: scope.crypto(),
        conversation_id: convert::conversation(group),
        name_hash: team_calendar_name_hash(name),
        edit_rule: edit_rule_crypto(edit_rule)?,
        version,
      },
      u64::try_from(self.now_ms()).unwrap_or(0),
      &self.account.device,
      self.account.certificate.clone(),
    )
    .map_err(teamcraft_crypto::mls::MlsError::from)?;
    Ok(Base64Bytes::new(
      anchor.to_bytes().map_err(teamcraft_crypto::mls::MlsError::from)?,
    ))
  }

  /// Judges a team calendar's anchor against what the server lists: it verifies, names this
  /// calendar, space, group and name, its signer is a member the roster vouches for, and its
  /// version isn't below `maybe_floor` (the highest this device saw).
  pub(super) async fn judge_team_anchor(
    &mut self,
    calendar: &CalendarResponse,
    maybe_floor: Option<u64>,
  ) -> Result<AnchorVerdict, CoreError> {
    let Some(bytes) = &calendar.maybe_anchor else {
      return Ok(AnchorVerdict::Refused("no anchor".into()));
    };
    let anchor = match SignedTeamCalendarAnchor::from_bytes(bytes.as_slice()) {
      Ok(anchor) => anchor,
      Err(error) => return Ok(AnchorVerdict::Refused(error.to_string())),
    };
    let Some(scope) = MembersScope::of_calendar(calendar) else {
      return Ok(AnchorVerdict::Refused("a team calendar without a scope".into()));
    };
    let name = match &calendar.details {
      CalendarDetails::Plain { name, .. } => name.clone(),
      _ => {
        return Ok(AnchorVerdict::Refused(
          "a team calendar without a plain name".into(),
        ));
      },
    };
    let claimed = *anchor.unverified();
    let Ok(signer) = convert::user_from_crypto(anchor.signer_user()) else {
      return Ok(AnchorVerdict::Refused("a malformed signer".into()));
    };
    let directory = self.pin_identities([signer]).await?;
    let verified = match anchor.verify(&directory) {
      Ok(verified) => verified,
      Err(error) => return Ok(AnchorVerdict::Refused(error.to_string())),
    };
    if let Err(error) = verified.properties.check(
      convert::calendar(calendar.id),
      scope.crypto(),
      calendar.maybe_conversation_id.map(convert::conversation),
      &name,
    ) {
      return Ok(AnchorVerdict::Refused(error.to_string()));
    }
    let workspace = self.workspace()?;
    if !workspace.vouches_for_member(signer) {
      return Ok(AnchorVerdict::Refused(
        "signed by somebody the roster doesn't vouch for".into(),
      ));
    }
    // A whole-team calendar is the workspace admins' (docs/calendar.md §4.2a): the signed roster
    // carries that role, unlike a space admin's.
    if scope == MembersScope::Workspace && !workspace.is_admin(signer) {
      return Ok(AnchorVerdict::Refused(
        "a whole-team calendar signed by somebody who isn't a workspace owner or admin".into(),
      ));
    }
    if maybe_floor.is_some_and(|floor| claimed.version < floor) {
      return Ok(AnchorVerdict::Refused(
        "an older anchor than this device saw".into(),
      ));
    }
    Ok(AnchorVerdict::Verified {
      version: claimed.version,
      edit_rule: match claimed.edit_rule {
        CalendarEditRuleCrypto::Everyone => CalendarEditRule::Everyone,
        CalendarEditRuleCrypto::CreatorAndAdmins => CalendarEditRule::CreatorAndAdmins,
      },
    })
  }

  /// For a team calendar the server lists without a valid anchor: if this device created it and
  /// hasn't anchored it yet, it does now. `None` otherwise.
  pub(super) async fn finish_own_anchor(
    &mut self,
    calendar: &CalendarResponse,
  ) -> Result<Option<CalendarResponse>, CoreError> {
    let maybe_pending: Option<PendingAnchor> =
      records::get_json(&self.store, Table::SyncState, &pending_key(calendar.id))?;
    if maybe_pending.is_none() {
      return Ok(None);
    }
    self.finish_pending_anchor(calendar.clone()).await.map(Some)
  }

  async fn finish_pending_anchor(
    &mut self,
    calendar: CalendarResponse,
  ) -> Result<CalendarResponse, CoreError> {
    let name = match &calendar.details {
      CalendarDetails::Plain { name, .. } => name.clone(),
      _ => String::new(),
    };
    let request = UpdateCalendarRequest {
      expected_version: calendar.version,
      maybe_details: None,
      maybe_anchor: Some(self.sign_team_anchor(&calendar, &name, &calendar.edit_rule, 1)?),
      maybe_edit_rule: None,
      maybe_is_archived: None,
      maybe_dav_name: None,
    };
    let anchored = self.api.update_calendar(calendar.id, &request).await?;
    self.store.delete(Table::SyncState, &pending_key(calendar.id))?;
    Ok(anchored)
  }

  /// A personal calendar's name and colour sealed at `version` under its ring or, once it is shared,
  /// its group's key, signed by this device, as the details of a request.
  pub(super) fn seal_personal_details(
    &mut self,
    calendar: &StoredCalendar,
    name: &str,
    maybe_color: Option<String>,
    version: u64,
  ) -> Result<CalendarDetails, CoreError> {
    let missing = || CoreError::InvalidRequest("the calendar's keys aren't on this device".into());
    let id = convert::calendar(calendar.server.id);
    let maybe_group = match calendar.sealing_group() {
      Some(group) => Some((group, self.group_or_error(group)?.epoch())),
      None => None,
    };
    let bag = &self.account.key_bag;
    let key = match maybe_group {
      Some((group, epoch)) => SealingKey::Team {
        ring: bag.ring(convert::conversation(group)).ok_or_else(missing)?,
        epoch,
      },
      None => SealingKey::Personal(bag.calendar_ring(id).ok_or_else(missing)?),
    };
    let plain = serde_json::to_vec(&DetailsPlain {
      name: name.to_owned(),
      maybe_color,
    })
    .map_err(|error| CoreError::InvalidRequest(error.to_string()))?;
    let sealed = seal_calendar_details(key, id, &plain, version, &self.account.device, &mut OsRng)
      .map_err(teamcraft_crypto::mls::MlsError::from)?;
    Ok(CalendarDetails::Sealed(SealedCalendarPayload {
      content_key_id: Base64Bytes::new(sealed.content_key_id.as_bytes().to_vec()),
      maybe_mls_epoch: sealed.maybe_epoch,
      ciphertext: Base64Bytes::new(sealed.envelope),
    }))
  }

  /// Opens a personal calendar's sealed details: signed by a device of the owner on the owner's
  /// signed device list, at no lower version than this device showed before.
  /// `None` keeps what this device had: keys not here yet, a writer not listed (a removed device
  /// holding the ring key), an older version (a rollback), or anything that doesn't open.
  pub(super) async fn open_personal_details(
    &mut self,
    stored: &StoredCalendar,
  ) -> Result<Option<OpenedDetails>, CoreError> {
    let calendar = &stored.server;
    let CalendarDetails::Sealed(payload) = &calendar.details else {
      return Ok(None);
    };
    let is_sealed_in_group = payload.maybe_mls_epoch.is_some();
    if calendar.kind != CalendarKind::Personal
      || (stored.is_shared_personal() && !is_sealed_in_group && !stored.takes_unshared_objects())
    {
      return Ok(None);
    }
    // For a calendar shared with this user the owner its group names, never the server's word.
    let owner = match stored.sharing_state() {
      Some(state) => state.owner,
      None if stored.is_shared_with_me() => return Ok(None),
      None => self.account.user_id,
    };
    let Ok(key_id) = <[u8; 16]>::try_from(payload.content_key_id.as_slice()) else {
      return Ok(None);
    };
    let sealed = SealedObject {
      content_key_id: ContentKeyId::from_bytes(key_id),
      maybe_epoch: payload.maybe_mls_epoch,
      envelope: payload.ciphertext.as_slice().to_vec(),
    };
    let Ok(writer) = calendar_details_writer(&sealed) else {
      return Ok(None);
    };
    let Ok(writer_user) = convert::user_from_crypto(writer.user_id) else {
      return Ok(None);
    };
    let Ok(writer_device) = convert::device_from_crypto(writer.device_id) else {
      return Ok(None);
    };
    if writer_user != owner
      || self.calendar_owner_listing(writer_user, writer_device).await? != DeviceListing::Listed
    {
      tracing::warn!(calendar_id = %calendar.id, "a calendar's details from a device not on the owner's list are left out");
      return Ok(None);
    }
    let Some(writer_key) = self.calendar_writer_key(writer_user, writer_device).await? else {
      return Ok(None);
    };
    let Some(keys) = self.opening_keys(stored, is_sealed_in_group) else {
      return Ok(None);
    };
    let Ok(opened) = open_calendar_details(keys, convert::calendar(calendar.id), &sealed, &writer_key) else {
      return Ok(None);
    };
    let maybe_known = stored.maybe_opened_details.as_ref();
    if check_details_version(maybe_known.map(|known| known.version), &opened).is_err() {
      tracing::warn!(calendar_id = %calendar.id, "older calendar details than this device showed are left out");
      return Ok(None);
    }
    let Ok(details) = serde_json::from_slice::<DetailsPlain>(opened.body.expose_secret()) else {
      return Ok(None);
    };
    Ok(Some(OpenedDetails {
      name: details.name,
      maybe_color: details.maybe_color,
      version: opened.version,
    }))
  }
}

fn pending_key(calendar: CalendarId) -> String {
  format!("{PENDING_ANCHOR_PREFIX}{calendar}")
}

/// The anchor's form of an edit rule; one this version doesn't know isn't signed.
pub(super) fn edit_rule_crypto(rule: &CalendarEditRule) -> Result<CalendarEditRuleCrypto, CoreError> {
  match rule {
    CalendarEditRule::Everyone => Ok(CalendarEditRuleCrypto::Everyone),
    CalendarEditRule::CreatorAndAdmins => Ok(CalendarEditRuleCrypto::CreatorAndAdmins),
    CalendarEditRule::Unknown(other) => Err(CoreError::InvalidRequest(format!("unknown edit rule {other}"))),
  }
}
