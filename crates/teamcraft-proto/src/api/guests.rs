//! Guest lifecycle (PLAN.md §12, issue #212): notices before a guest's membership ends, extending
//! it, and the admin console's overview. The expiry is the server's record, like the membership it
//! ends: nothing here is signed (admin.md §3.2.2).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{SpaceId, UnixMillis, UserId, UserSummary, wire_enum::wire_enum};

/// Body of `POST /api/v1/spaces/{space_id}/guests/{user_id}/extend`. An absolute time, so a retry
/// after a lost response doesn't extend twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExtendGuestRequest {
  pub expires_at: UnixMillis,
}

/// A guest membership ending soon, as `GET /api/v1/guests/expiring` lists it for the sponsor, the
/// space's admins and the guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExpiringGuestResponse {
  pub space_id: SpaceId,
  pub space_name: String,
  pub user: UserSummary,
  pub expires_at: UnixMillis,
  /// It's the caller's own membership: the notice speaks to them.
  pub is_own: bool,
  /// What the caller may extend this membership to; empty: nothing. Never the guest themself.
  #[serde(default)]
  pub extend_offers: Vec<GuestExtendOffer>,
}

/// One way to extend a guest. The server decides them, so that all apps offer the same and what is
/// offered is accepted. Stable through the day, so a list read again doesn't count as changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GuestExtendOffer {
  /// What to send as `expires_at`.
  pub until: UnixMillis,
  /// By this many days; absent: as far as the caller's limit goes, which is less than the days on
  /// offer, so the apps name the date.
  #[serde(rename = "days", default, skip_serializing_if = "Option::is_none")]
  pub maybe_days: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListExpiringGuestsResponse {
  pub guests: Vec<ExpiringGuestResponse>,
  /// Guests somebody made the caller responsible for, until the caller closes the notice.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub new_sponsorships: Vec<NewSponsorshipResponse>,
}

/// The caller is the new sponsor of guests in a space (admin.md §3.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewSponsorshipResponse {
  pub space_id: SpaceId,
  pub space_name: String,
  pub guest_count: u32,
  /// Open guest invitations.
  pub invitation_count: u32,
  /// The latest handover this counts.
  pub handed_over_at: UnixMillis,
}

/// Body of `POST /api/v1/guests/new-sponsorships/acknowledge`: closes the notice about everything
/// handed over up to `through`, on all of the caller's devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AcknowledgeSponsorshipsRequest {
  pub through: UnixMillis,
}

/// The most guests one [`GuestHandoverSelection::Selected`] may name.
pub const MAX_HANDOVER_GUESTS: usize = 200;

/// Body of `POST /api/v1/spaces/{space_id}/guests/sponsor`: gives guests of the space a new
/// sponsor. All of it or nothing; a retry changes nothing. No expiry moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HandOverGuestsRequest {
  pub sponsor_user_id: UserId,
  pub selection: GuestHandoverSelection,
}

/// Which guests get the new sponsor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuestHandoverSelection {
  /// Every guest of one sponsor in the space, and the open guest invitations they sent.
  AllOf {
    /// Absent: the guests without a sponsor.
    #[serde(rename = "sponsor_user_id", default, skip_serializing_if = "Option::is_none")]
    maybe_sponsor_user_id: Option<UserId>,
  },
  /// These guests, at most [`MAX_HANDOVER_GUESTS`].
  Selected { guests: Vec<SelectedGuest> },
  /// From a newer client; refused.
  #[serde(other)]
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SelectedGuest {
  pub user_id: UserId,
  /// The sponsor the caller saw. If somebody changed it since, the request is refused
  /// (`guest_sponsor_changed`), so two admins don't overwrite each other.
  #[serde(rename = "sponsor_user_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sponsor_user_id: Option<UserId>,
}

/// What this request changed: nothing for a retry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HandOverGuestsResponse {
  pub guest_count: u32,
  pub invitation_count: u32,
}

/// Query of `GET /api/v1/admin/guest-sponsorships`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListGuestSponsorshipsQuery {
  /// What this person is responsible for. Absent: what nobody is, because the sponsor is
  /// deactivated or deleted or there never was one.
  #[serde(rename = "sponsor_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sponsor_id: Option<UserId>,
}

/// The guests and open guest invitations of one sponsor in one space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GuestSponsorshipResponse {
  pub space_id: SpaceId,
  pub space_name: String,
  #[serde(rename = "sponsor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sponsor: Option<UserSummary>,
  pub guest_count: u32,
  pub invitation_count: u32,
  /// Whether the caller may give them to somebody else.
  pub can_hand_over: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListGuestSponsorshipsResponse {
  pub sponsorships: Vec<GuestSponsorshipResponse>,
  pub has_more: bool,
}

/// Who can be a sponsor in a space (`GET /api/v1/spaces/{space_id}/guests/sponsors`), by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListSponsorCandidatesResponse {
  pub candidates: Vec<SponsorCandidateResponse>,
  pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SponsorCandidateResponse {
  pub user_id: UserId,
  pub display_name: String,
}

wire_enum! {
  /// Which guests the admin console's overview shows.
  pub enum AdminGuestFilter {
    /// Within the longest notice lead time of the policy.
    ExpiringSoon => "expiring_soon",
    /// Nobody responsible: no sponsor, or a deactivated or deleted one.
    NoSponsor => "no_sponsor",
    /// No device ever registered.
    NeverSignedIn => "never_signed_in",
  }
}

/// Query of `GET /api/v1/admin/guests`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAdminGuestsQuery {
  #[serde(rename = "space_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_space_id: Option<SpaceId>,
  #[serde(rename = "sponsor_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sponsor_id: Option<UserId>,
  /// Only guests whose sponsor's name or username contains this text (case-insensitive).
  #[serde(rename = "sponsor_query", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sponsor_query: Option<String>,
  #[serde(rename = "filter", default, skip_serializing_if = "Option::is_none")]
  pub maybe_filter: Option<AdminGuestFilter>,
  #[serde(rename = "limit", default, skip_serializing_if = "Option::is_none")]
  pub maybe_limit: Option<u32>,
}

/// One guest membership in the overview: the same person in two spaces is two rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdminGuestResponse {
  pub user: UserSummary,
  pub space_id: SpaceId,
  pub space_name: String,
  #[serde(rename = "expires_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_expires_at: Option<UnixMillis>,
  #[serde(rename = "sponsor", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sponsor: Option<UserSummary>,
  pub has_signed_in: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListAdminGuestsResponse {
  pub guests: Vec<AdminGuestResponse>,
  pub has_more: bool,
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;
  use crate::GuestPolicy;

  #[test]
  fn the_filter_keeps_its_wire_names_and_unknown_ones() {
    assert_eq!(json!(AdminGuestFilter::NeverSignedIn), json!("never_signed_in"));
    let newer: AdminGuestFilter = serde_json::from_value(json!("newer")).unwrap();
    assert_eq!(newer, AdminGuestFilter::Unknown("newer".to_owned()));
  }

  #[test]
  fn a_handover_names_everything_of_a_sponsor_or_chosen_guests() {
    let all: HandOverGuestsRequest = serde_json::from_value(
      json!({"sponsor_user_id": "7", "selection": {"kind": "all_of", "sponsor_user_id": "8"}}),
    )
    .unwrap();
    assert_eq!(
      all.selection,
      GuestHandoverSelection::AllOf {
        maybe_sponsor_user_id: Some("8".parse().unwrap())
      }
    );
    let selected = GuestHandoverSelection::Selected {
      guests: vec![SelectedGuest {
        user_id: "9".parse().unwrap(),
        maybe_sponsor_user_id: None,
      }],
    };
    assert_eq!(
      serde_json::to_value(&selected).unwrap(),
      json!({"kind": "selected", "guests": [{"user_id": "9"}]})
    );
    let newer: GuestHandoverSelection =
      serde_json::from_value(json!({"kind": "by_domain", "domain": "example.com"})).unwrap();
    assert_eq!(newer, GuestHandoverSelection::Unknown);
  }

  #[test]
  fn an_older_server_names_no_new_sponsorships() {
    let list: ListExpiringGuestsResponse = serde_json::from_value(json!({"guests": []})).unwrap();
    assert!(list.new_sponsorships.is_empty());
    assert_eq!(serde_json::to_value(&list).unwrap(), json!({"guests": []}));
  }

  #[test]
  fn extending_is_an_absolute_time_on_the_wire() {
    let request = ExtendGuestRequest {
      expires_at: UnixMillis(1000),
    };
    assert_eq!(
      serde_json::to_value(&request).unwrap(),
      json!({"expires_at": 1000})
    );
  }

  #[test]
  fn a_policy_without_the_new_settings_keeps_its_bytes_and_gets_the_defaults() {
    let policy: GuestPolicy = serde_json::from_value(json!({})).unwrap();
    let bytes = serde_json::to_value(&policy).unwrap();
    assert!(bytes.get("expiry_notice_days").is_none());
    assert!(bytes.get("sponsor_extension_days").is_none());
    assert_eq!(policy.effective_notice_days(), vec![14, 3]);
    assert_eq!(policy.effective_sponsor_extension_days(), 120);
    let off: GuestPolicy =
      serde_json::from_value(json!({"expiry_notice_days": [], "sponsor_extension_days": 0})).unwrap();
    assert!(off.effective_notice_days().is_empty());
    assert_eq!(off.effective_sponsor_extension_days(), 0);
  }
}
