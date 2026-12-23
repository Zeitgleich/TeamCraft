//! Giving guests a new sponsor when theirs leaves (admin.md §3.2.2, issue #212). Nothing here moves
//! an expiry, so nobody gets a guest to stay longer by handing them over.

use std::collections::{HashMap, HashSet};

use serde_json::json;
use teamcraft_db::{
  GuestHandover, GuestHandoverOrder, GuestSelection, SpaceMember, SponsorCandidate, SponsorshipsOf,
};
use teamcraft_proto::{
  AcknowledgeSponsorshipsRequest, GatewayEvent, GuestHandoverSelection, GuestSponsorshipResponse,
  HandOverGuestsRequest, HandOverGuestsResponse, ListGuestSponsorshipsQuery, ListGuestSponsorshipsResponse,
  ListSponsorCandidatesResponse, MAX_HANDOVER_GUESTS, NewSponsorshipResponse, Permission, Role, SpaceId,
  SpaceRole, SponsorCandidateResponse, Target, UserId, is_allowed,
};
use tracing::warn;

use super::access::{SpaceAccess, allows, is_guest, load_space, require, space_target};
use super::audit::{self, Target as AuditTarget};
use super::convert::{offset_date_time, unix_millis, user_summary};
use super::guests::users_by_id;
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::meetings::ical::Method;
use crate::meetings::mailer::OutgoingMail;
use crate::state::AppState;

/// Sponsorships one answer lists; the console says when there are more.
const SPONSORSHIPS_LIMIT: usize = 200;
/// People one answer offers as a sponsor.
const CANDIDATES_LIMIT: usize = 500;

/// Gives guests a new sponsor: for whoever manages the space's members.
pub async fn hand_over(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
  request: HandOverGuestsRequest,
) -> Result<HandOverGuestsResponse, ApiError> {
  require_naming_sponsors(state, caller, space).await?;
  let sponsor = request.sponsor_user_id;
  let selection = guest_selection(request.selection, sponsor)?;
  let candidate = state
    .database
    .sponsor_candidates(space, Some(sponsor))
    .await?
    .into_iter()
    .next()
    .filter(|candidate| may_sponsor(state, space, candidate))
    .ok_or(ApiError::CannotSponsorGuests)?;
  let order = GuestHandoverOrder {
    space,
    sponsor,
    sponsor_role: candidate.space_role,
    selection,
    is_own_doing: sponsor == caller.user.id,
  };
  let (guests, invitation_count, has_unseen) = match state.database.hand_over_guests(&order).await? {
    GuestHandover::Done {
      guests,
      invitation_count,
      has_unseen,
    } => (guests, invitation_count, has_unseen),
    GuestHandover::SponsorNotEligible => return Err(ApiError::CannotSponsorGuests),
    GuestHandover::Changed => return Err(ApiError::GuestSponsorChanged),
  };
  let response = HandOverGuestsResponse {
    guest_count: count(guests.len()),
    invitation_count: count(invitation_count),
  };
  // A retry: everybody was told the first time.
  if guests.is_empty() && invitation_count == 0 {
    return Ok(response);
  }

  let maybe_from = match &order.selection {
    GuestSelection::AllOf(maybe_from) => *maybe_from,
    GuestSelection::Selected(_) => None,
  };
  audit::record(
    state,
    Some(caller.user.id),
    "guest_sponsor_changed",
    Some(AuditTarget::new("space", space)),
    &json!({
      "sponsor_user_id": sponsor.to_string(),
      "from": previous_sponsors(&order.selection, &guests),
      "user_ids": guests.iter().map(ToString::to_string).collect::<Vec<_>>(),
      "invitation_count": invitation_count,
    }),
  )
  .await?;
  let members = state.database.list_space_members(space).await?;
  state.hub.publish(
    handover_audience(&members, sponsor, maybe_from),
    &GatewayEvent::GuestTermsUpdate,
  );
  if !order.is_own_doing && !has_unseen {
    let state = state.clone();
    // The answer doesn't wait for the mail server; the notice in the app stands either way.
    tokio::spawn(async move {
      if let Err(error) = mail_new_sponsor(&state, sponsor).await {
        warn!(%error, user_id = %sponsor, "mailing a new sponsor failed");
      }
    });
  }
  Ok(response)
}

/// Who can be named as a sponsor in the space, for those who may name one.
pub async fn candidates(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
) -> Result<ListSponsorCandidatesResponse, ApiError> {
  require_naming_sponsors(state, caller, space).await?;
  let mut candidates: Vec<SponsorCandidateResponse> = state
    .database
    .sponsor_candidates(space, None)
    .await?
    .into_iter()
    .filter(|candidate| may_sponsor(state, space, candidate))
    .map(|candidate| SponsorCandidateResponse {
      user_id: candidate.user,
      display_name: candidate.display_name,
    })
    .collect();
  let has_more = candidates.len() > CANDIDATES_LIMIT;
  candidates.truncate(CANDIDATES_LIMIT);
  Ok(ListSponsorCandidatesResponse { candidates, has_more })
}

/// What one person is responsible for, before their account goes (for whoever manages accounts), or
/// what nobody is responsible for any more (for whoever sees the guests overview).
pub async fn list(
  state: &AppState,
  caller: &AuthenticatedUser,
  query: ListGuestSponsorshipsQuery,
) -> Result<ListGuestSponsorshipsResponse, ApiError> {
  let of = match query.maybe_sponsor_id {
    Some(sponsor) => {
      if !allows(state, caller, &Permission::ManageUsers, &Target::Instance) {
        require(state, caller, Permission::ManageWorkspace, &Target::Instance)?;
      }
      SponsorshipsOf::Sponsor(sponsor)
    },
    None => {
      require(state, caller, Permission::ManageWorkspace, &Target::Instance)?;
      SponsorshipsOf::Gone
    },
  };
  let limit = i64::try_from(SPONSORSHIPS_LIMIT + 1).unwrap_or(i64::MAX);
  let mut rows = state.database.list_guest_sponsorships(of, limit).await?;
  let has_more = rows.len() > SPONSORSHIPS_LIMIT;
  rows.truncate(SPONSORSHIPS_LIMIT);
  let people = users_by_id(state, rows.iter().filter_map(|row| row.maybe_sponsor)).await?;
  let mut rights: HashMap<SpaceId, bool> = HashMap::new();
  for space in rows.iter().map(|row| row.space).collect::<HashSet<_>>() {
    let maybe_role = state.database.space_role(space, caller.user.id).await?;
    let target = space_target(Some(space), maybe_role);
    rights.insert(space, may_name_sponsors(state, caller, &target));
  }
  let sponsorships = rows
    .into_iter()
    .map(|row| GuestSponsorshipResponse {
      space_id: row.space,
      space_name: row.space_name,
      maybe_sponsor: row
        .maybe_sponsor
        .and_then(|sponsor| people.get(&sponsor))
        .map(|sponsor| user_summary(state, sponsor)),
      guest_count: count(row.guest_count),
      invitation_count: count(row.invitation_count),
      can_hand_over: rights.get(&row.space).copied().unwrap_or(false),
    })
    .collect();
  Ok(ListGuestSponsorshipsResponse {
    sponsorships,
    has_more,
  })
}

/// Guests the caller became responsible for and hasn't acknowledged.
pub(super) async fn list_new(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<Vec<NewSponsorshipResponse>, ApiError> {
  let rows = state.database.list_new_sponsorships(caller.user.id).await?;
  Ok(
    rows
      .into_iter()
      .map(|row| NewSponsorshipResponse {
        space_id: row.space,
        space_name: row.space_name,
        guest_count: count(row.guest_count),
        invitation_count: count(row.invitation_count),
        handed_over_at: unix_millis(row.handed_over_at),
      })
      .collect(),
  )
}

/// Closes that notice, on the caller's other devices too.
pub async fn acknowledge(
  state: &AppState,
  caller: &AuthenticatedUser,
  request: AcknowledgeSponsorshipsRequest,
) -> Result<(), ApiError> {
  let through = offset_date_time(request.through)
    .ok_or_else(|| ApiError::InvalidRequest("through must be a point in time".into()))?;
  if state
    .database
    .acknowledge_sponsorships(caller.user.id, through)
    .await?
  {
    state
      .hub
      .publish([caller.user.id], &GatewayEvent::GuestTermsUpdate);
  }
  Ok(())
}

async fn require_naming_sponsors(
  state: &AppState,
  caller: &AuthenticatedUser,
  space: SpaceId,
) -> Result<SpaceAccess, ApiError> {
  let access = load_space(state, caller, space).await?;
  if may_name_sponsors(state, caller, &access.target()) {
    Ok(access)
  } else {
    Err(ApiError::Forbidden(
      "you may not choose the sponsor of guests here".into(),
    ))
  }
}

/// The same people who extend guests without a limit (`guests::extension_right`): never a guest,
/// whatever the scheme says.
fn may_name_sponsors(state: &AppState, caller: &AuthenticatedUser, target: &Target) -> bool {
  !is_guest(caller) && allows(state, caller, &Permission::ManageSpaceMembers, target)
}

/// A sponsor must be somebody who could have invited the guest themself.
fn may_sponsor(state: &AppState, space: SpaceId, candidate: &SponsorCandidate) -> bool {
  let role = match candidate.maybe_instance_role.clone().map(Role::from) {
    Some(Role::Unknown(_)) | None => Role::Member,
    Some(role) => role,
  };
  let is_guest = role == Role::Guest || candidate.space_role == SpaceRole::Guest;
  let target = space_target(Some(space), Some(candidate.space_role.clone()));
  let scheme = state.scheme.for_space(Some(space));
  !is_guest && is_allowed(&scheme, &role, &Permission::InviteGuest, &target)
}

fn guest_selection(selection: GuestHandoverSelection, sponsor: UserId) -> Result<GuestSelection, ApiError> {
  match selection {
    GuestHandoverSelection::AllOf {
      maybe_sponsor_user_id,
    } if maybe_sponsor_user_id == Some(sponsor) => Err(ApiError::InvalidRequest(
      "the new sponsor must be somebody else".into(),
    )),
    GuestHandoverSelection::AllOf {
      maybe_sponsor_user_id,
    } => Ok(GuestSelection::AllOf(maybe_sponsor_user_id)),
    GuestHandoverSelection::Selected { guests } => {
      let unique: HashSet<UserId> = guests.iter().map(|guest| guest.user_id).collect();
      if guests.is_empty() || guests.len() > MAX_HANDOVER_GUESTS || unique.len() != guests.len() {
        return Err(ApiError::InvalidRequest(format!(
          "name 1 to {MAX_HANDOVER_GUESTS} guests, each once"
        )));
      }
      Ok(GuestSelection::Selected(
        guests
          .into_iter()
          .map(|guest| (guest.user_id, guest.maybe_sponsor_user_id))
          .collect(),
      ))
    },
    GuestHandoverSelection::Unknown => Err(ApiError::InvalidRequest("unknown selection".into())),
  }
}

/// Whose guests they were, for the audit log.
fn previous_sponsors(selection: &GuestSelection, changed: &[UserId]) -> Vec<String> {
  let previous: HashSet<UserId> = match selection {
    GuestSelection::AllOf(maybe_from) => maybe_from.iter().copied().collect(),
    GuestSelection::Selected(guests) => guests
      .iter()
      .filter(|(guest, _)| changed.contains(guest))
      .filter_map(|(_, maybe_sponsor)| *maybe_sponsor)
      .collect(),
  };
  let mut previous: Vec<String> = previous.iter().map(ToString::to_string).collect();
  previous.sort();
  previous
}

/// The space's admins, the new sponsor, and the old one if still in the space. The guests aren't
/// told: nothing they see changes.
fn handover_audience(members: &[SpaceMember], sponsor: UserId, maybe_from: Option<UserId>) -> Vec<UserId> {
  members
    .iter()
    .filter(|member| {
      member.role == SpaceRole::SpaceAdmin || member.user.id == sponsor || Some(member.user.id) == maybe_from
    })
    .map(|member| member.user.id)
    .collect()
}

/// One mail, naming no guest and no space, like the notices before an expiry.
async fn mail_new_sponsor(state: &AppState, sponsor: UserId) -> Result<(), ApiError> {
  let emails = state.database.get_user_emails(&[sponsor]).await?;
  let Some(address) = emails.get(&sponsor) else {
    return Ok(());
  };
  let settings = state.settings.get();
  let brands = state.brands.current();
  let brand = brands.for_email(address);
  let Some(mailer) = state.mailer_for(brand) else {
    return Ok(());
  };
  let url = brand.base_url(&settings.mail.public_base_url);
  let mail = OutgoingMail {
    to_address: address.clone(),
    maybe_to_name: None,
    subject: settings.guests.handover_subject.clone(),
    text: settings.guests.handover_body.replace("{url}", &url),
    method: Method::Request,
    ics: String::new(),
    maybe_html: None,
    maybe_from_name: None,
    maybe_from_address: None,
  }
  .as_brand(brand);
  if let Err(error) = mailer.send(&mail).await {
    warn!(%error, user_id = %sponsor, "mailing a new sponsor failed");
  }
  Ok(())
}

fn count(value: impl TryInto<u32>) -> u32 {
  value.try_into().unwrap_or(u32::MAX)
}
