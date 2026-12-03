//! Invitations the organizer sends from their own mail program (docs/meetings.md, "Invitations
//! from your own mail"): the core writes the calendar object and the bodies with the one invitation
//! builder the server's mail uses (`teamcraft_client_api::calendar::invitation`), with the
//! meeting's shared guest link as this device verified it; the app hands them to the mail program
//! (Android share intent, iOS share sheet or mail composer).
//!
//! Before the hand-off the app marks the invitees as mailed by the organizer
//! ([`Engine::mark_meeting_invitations_sent`]), so the server never sends them a second invitation,
//! an update or a cancellation. A hand-off the user then abandons keeps the mark: the invitee is the
//! organizer's to mail from then on, and the app offers "Send by e-mail" again.

use teamcraft_client_api::calendar::invitation::{
  INVITATION_FILE_NAME, INVITATION_MEDIA_TYPE, InvitationMethod, InvitationTexts, MeetingInvitation,
};
use teamcraft_core::clock::{Clock as _, SystemClock};
use teamcraft_proto::{MarkInvitationsSentRequest, MeetingId, MeetingInvitationResponse};

use crate::bridge::{from_json, to_json};
use crate::engine::{Engine, parse_id};
use crate::error::TeamCraftError;

/// The wording of the invitation in the organizer's language, from the app's strings; the brand
/// name is put into `meeting_heading` by the core ("{brand} meeting").
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OwnInvitationTexts {
  /// BCP 47 tag of the app's language, e.g. `de`.
  pub language: String,
  /// "{brand} meeting" with the placeholder `{brand}`.
  pub meeting_heading: String,
  /// "Join:".
  pub join_label: String,
  /// "Need help?".
  pub help_label: String,
  /// "For organizers: Meeting options".
  pub options_label: String,
}

/// An invitation ready for the mail program.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OwnMeetingInvitation {
  /// The addresses it goes to.
  pub recipients: Vec<String>,
  /// The meeting is cancelled: this is the cancellation.
  pub is_cancellation: bool,
  /// The meeting changed since it was first sent (a higher `SEQUENCE`): an updated invitation.
  pub is_update: bool,
  /// The plain mail body.
  pub text: String,
  /// The same body as HTML, for a mail composer that takes it.
  pub html: String,
  /// The calendar object, attached as [`Self::file_name`].
  pub ics: String,
  /// `invite.ics`.
  pub file_name: String,
  /// `text/calendar; method=REQUEST` (or `CANCEL`).
  pub media_type: String,
}

impl Engine {
  /// The invitation of the meeting `meeting_id` (organizer only) to `recipients`, addresses of
  /// its e-mail invitees (all of them when empty).
  pub(crate) async fn own_meeting_invitation(
    &mut self,
    meeting_id: &str,
    recipients: &[String],
    texts: OwnInvitationTexts,
  ) -> Result<OwnMeetingInvitation, TeamCraftError> {
    let id: MeetingId = parse_id(meeting_id)?;
    let meeting = self.meeting(meeting_id).await?;
    let fragment = self.verified_fragment(&meeting).await?;
    let join_url = teamcraft_client_api::meeting_links::with_verifier(&meeting.join_url, &fragment);
    let parts: MeetingInvitationResponse = from_json(
      &self
        .api_request("GET", &format!("/meetings/{id}/invitation"), None)
        .await?,
    )?;
    let texts = InvitationTexts {
      language: texts.language,
      meeting_heading: texts.meeting_heading.replace("{brand}", &parts.brand_name),
      join_label: texts.join_label,
      help_label: texts.help_label,
      options_label: texts.options_label,
    };
    let invitation = MeetingInvitation::for_own_mail(
      &meeting,
      &parts,
      &join_url,
      recipients,
      texts,
      SystemClock.now_ms(),
    )
    .map_err(|error| TeamCraftError::InvalidInput(error.to_string()))?;
    let method = match invitation.method {
      InvitationMethod::Request => "REQUEST",
      InvitationMethod::Cancel => "CANCEL",
    };
    Ok(OwnMeetingInvitation {
      recipients: invitation.recipients(),
      is_cancellation: invitation.method == InvitationMethod::Cancel,
      is_update: invitation.method == InvitationMethod::Request && invitation.sequence > 0,
      text: invitation.plain_body(None),
      html: invitation.html_body(None),
      ics: invitation.to_ics(),
      file_name: INVITATION_FILE_NAME.to_owned(),
      media_type: format!("{INVITATION_MEDIA_TYPE}; method={method}"),
    })
  }

  /// Marks `emails` (e-mail invitees of the meeting) as mailed by the organizer: the server mails
  /// them nothing more.
  pub(crate) async fn mark_meeting_invitations_sent(
    &mut self,
    meeting_id: &str,
    emails: Vec<String>,
  ) -> Result<(), TeamCraftError> {
    let id: MeetingId = parse_id(meeting_id)?;
    self
      .api_request(
        "POST",
        &format!("/meetings/{id}/invitations/sent"),
        Some(to_json(&MarkInvitationsSentRequest { emails })?),
      )
      .await
      .map(|_| ())
  }
}
