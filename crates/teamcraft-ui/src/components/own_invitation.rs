//! "Send by e-mail" on a meeting the user organizes (docs/meetings.md, "Invitations from your own
//! mail"): the invitation written by the one invitation builder the server's mail uses
//! (`teamcraft_client_api::calendar::invitation`), with the meeting's shared guest link as this
//! device verified it, handed to the user's own mail program so replies stay in their mailbox.
//!
//! - Web: the Web Share API with the `.ics` file where the browser can share files, else a
//!   `mailto:` link and the `.ics` file downloaded next to it.
//! - Desktop: a `mailto:` link (it can't attach a file) and the `.ics` file saved next to it.
//!
//! "Send by e-mail" and "Copy invitation text" mark the recipients first, so the server never
//! mails them a second invitation, an update or a cancellation; "Download .ics" marks nobody.

use leptos::prelude::*;
use teamcraft_client_api::calendar::invitation::{
  INVITATION_FILE_NAME, InvitationMethod, InvitationTexts, MeetingInvitation, e_mail_invitees, mailto_url,
};
use teamcraft_proto::{MeetingId, MeetingInvitationResponse, MeetingResponse};
use wasm_bindgen::JsCast;

use crate::clock::now_ms;
use crate::components::icons::{Icon, IconName};
use crate::components::meetings_view::verified_fragment;
use crate::components::pending_button::PendingButton;
use crate::feedback::{ActionFailure, PendingAction};
use crate::i18n::{I18n, use_i18n};
use crate::meetings::{MeetingsHub, with_verifier};
use crate::state::{AppState, use_app_state};

/// The value of the recipient choice that sends to every e-mail invitee in one mail.
const ALL_RECIPIENTS: &str = "";
/// How long the object URL of a downloaded `.ics` file lives.
const OBJECT_URL_LIFETIME: std::time::Duration = std::time::Duration::from_secs(60);

/// What the user does with the invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handoff {
  /// Opens the mail program with it.
  Mail,
  /// Copies the plain invitation text.
  CopyText,
  /// Saves the `.ics` file.
  Download,
}

/// The actions of a meeting the user organizes that has e-mail invitees: whom to (all, or one of
/// them) and "Send by e-mail", "Copy invitation text", "Download .ics".
#[component]
pub fn OwnInvitationActions(meeting: MeetingResponse) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let hub = expect_context::<MeetingsHub>();
  let recipients = e_mail_invitees(&meeting);
  let is_cancelled = meeting.status == teamcraft_proto::MeetingStatus::Cancelled;
  let meeting = StoredValue::new(meeting);
  let chosen = RwSignal::new(ALL_RECIPIENTS.to_owned());
  let (mailing, copying, saving) = (PendingAction::new(), PendingAction::new(), PendingAction::new());
  let run = move |pending: PendingAction, handoff: Handoff| {
    let meeting = meeting.get_value();
    let chosen = chosen.get_untracked();
    pending.spawn(async move { hand_off(state, hub, i18n, meeting, chosen, handoff).await });
  };
  let select_id = format!("own-invitation-to-{}", meeting.with_value(|meeting| meeting.id));
  let send_key = if is_cancelled {
    "meetings-send-cancellation"
  } else {
    "meetings-send-by-email"
  };

  view! {
    <div class="meeting-own-invitation" role="group" aria-label=move || i18n.t("meetings-own-mail")>
      <div class="field">
        <label for=select_id.clone()>{move || i18n.t("meetings-own-mail-to")}</label>
        <select
          id=select_id
          class="input"
          on:change=move |ev| chosen.set(event_target_value(&ev))
        >
          <option value=ALL_RECIPIENTS selected=true>{move || i18n.t("meetings-own-mail-all")}</option>
          {recipients
            .into_iter()
            .map(|address| view! { <option value=address.clone() translate="no">{address.clone()}</option> })
            .collect_view()}
        </select>
      </div>
      <div class="meeting-actions">
        <PendingButton pending=mailing class="btn" on_click=move |_| run(mailing, Handoff::Mail)>
          <Icon name=IconName::Send />
          <span>{move || i18n.t(send_key)}</span>
        </PendingButton>
        <PendingButton pending=copying class="btn btn-quiet" on_click=move |_| run(copying, Handoff::CopyText)>
          <Icon name=IconName::Copy />
          <span>{move || i18n.t("meetings-copy-invitation")}</span>
        </PendingButton>
        <PendingButton pending=saving class="btn btn-quiet" on_click=move |_| run(saving, Handoff::Download)>
          <Icon name=IconName::Download />
          <span>{move || i18n.t("meetings-download-ics")}</span>
        </PendingButton>
      </div>
      <p class="muted-text small">{move || i18n.t("meetings-own-mail-hint")}</p>
    </div>
  }
}

/// Writes the invitation and hands it off.
async fn hand_off(
  state: AppState,
  hub: MeetingsHub,
  i18n: I18n,
  meeting: MeetingResponse,
  chosen: String,
  handoff: Handoff,
) -> Result<(), ActionFailure> {
  let Some(fragment) = verified_fragment(state, hub, meeting.conversation_id, meeting.id).await else {
    return Err(ActionFailure::other(
      "the organizer's key isn't verified on this device",
    ));
  };
  let parts = hub
    .client()
    .invitation(meeting.id)
    .await
    .map_err(|error| error.to_failure())?;
  let recipients: Vec<String> = if chosen.is_empty() {
    Vec::new()
  } else {
    vec![chosen]
  };
  let invitation = MeetingInvitation::for_own_mail(
    &meeting,
    &parts,
    &with_verifier(&meeting.join_url, &fragment),
    &recipients,
    texts(i18n, &parts),
    now_ms(),
  )
  .map_err(|error| ActionFailure::other(error.to_string()))?;
  if handoff != Handoff::Download {
    mark_sent(hub, meeting.id, invitation.recipients()).await?;
  }
  let subject = subject(i18n, &invitation, &parts);
  match handoff {
    Handoff::Mail => mail(&invitation, &subject).await,
    Handoff::CopyText => {
      let text = format!("{subject}\n\n{}", invitation.plain_body(None));
      if crate::components::message_actions::copy_text(&text).await {
        state.show_brief_toast(i18n.t("meetings-invitation-copied"));
        Ok(())
      } else {
        Err(ActionFailure::other("copying failed"))
      }
    },
    Handoff::Download => save_ics(&invitation.to_ics()),
  }
}

/// The invitation's wording in the app's language, with the brand's name.
fn texts(i18n: I18n, parts: &MeetingInvitationResponse) -> InvitationTexts {
  InvitationTexts {
    language: i18n.locale().tag().to_owned(),
    meeting_heading: i18n.t_with("meetings-invitation-heading", &[("brand", &parts.brand_name)]),
    join_label: i18n.t("meetings-invitation-join"),
    help_label: i18n.t("meetings-invitation-help"),
    options_label: i18n.t("meetings-invitation-options"),
  }
}

/// "Invitation: A", "Updated invitation: A" once the meeting changed, "Cancelled: A".
fn subject(i18n: I18n, invitation: &MeetingInvitation, parts: &MeetingInvitationResponse) -> String {
  let key = match invitation.method {
    InvitationMethod::Cancel => "meetings-mail-subject-cancelled",
    InvitationMethod::Request if parts.sequence > 0 => "meetings-mail-subject-updated",
    InvitationMethod::Request => "meetings-mail-subject",
  };
  i18n.t_with(key, &[("title", &invitation.title)])
}

async fn mark_sent(hub: MeetingsHub, meeting: MeetingId, emails: Vec<String>) -> Result<(), ActionFailure> {
  hub
    .client()
    .mark_invitations_sent(meeting, emails)
    .await
    .map(|_| ())
    .map_err(|error| error.to_failure())
}

/// Shares the invitation with its file where the browser can; else opens the mail program with
/// the text and saves the file next to it.
async fn mail(invitation: &MeetingInvitation, subject: &str) -> Result<(), ActionFailure> {
  let text = invitation.plain_body(None);
  let ics = invitation.to_ics();
  if !crate::auth::tauri::is_available() && share_file(subject, &text, &ics).await {
    return Ok(());
  }
  save_ics(&ics)?;
  crate::external_links::open(&mailto_url(&invitation.recipients(), subject, &text));
  Ok(())
}

/// The Web Share API with the `.ics` file (`navigator.canShare({files})`); `false` where the
/// browser can't share files or the user closed the sheet.
async fn share_file(subject: &str, text: &str, ics: &str) -> bool {
  let Some(window) = web_sys::window() else {
    return false;
  };
  let navigator = window.navigator();
  let Ok(file) = ics_file(ics) else {
    return false;
  };
  let data = js_sys::Object::new();
  let files = js_sys::Array::of1(&file);
  let is_set = [
    js_sys::Reflect::set(&data, &"files".into(), &files),
    js_sys::Reflect::set(&data, &"title".into(), &subject.into()),
    js_sys::Reflect::set(&data, &"text".into(), &text.into()),
  ]
  .iter()
  .all(Result::is_ok);
  let call = |name: &str| {
    js_sys::Reflect::get(&navigator, &name.into())
      .ok()
      .and_then(|function| function.dyn_into::<js_sys::Function>().ok())
  };
  let (Some(can_share), Some(share)) = (call("canShare"), call("share")) else {
    return false;
  };
  let can = can_share
    .call1(&navigator, &data)
    .is_ok_and(|answer| answer.as_bool() == Some(true));
  if !is_set || !can {
    return false;
  }
  let Ok(promise) = share.call1(&navigator, &data) else {
    return false;
  };
  let Ok(promise) = promise.dyn_into::<js_sys::Promise>() else {
    return false;
  };
  // A closed sheet rejects: the user chose not to share, nothing else is offered then.
  drop(wasm_bindgen_futures::JsFuture::from(promise).await);
  true
}

fn ics_file(ics: &str) -> Result<web_sys::File, wasm_bindgen::JsValue> {
  let parts = js_sys::Array::of1(&ics.into());
  let options = web_sys::FilePropertyBag::new();
  options.set_type("text/calendar;method=REQUEST;charset=utf-8");
  web_sys::File::new_with_str_sequence_and_options(&parts, INVITATION_FILE_NAME, &options)
}

/// Saves the `.ics` file (a download in the browser and the desktop app).
fn save_ics(ics: &str) -> Result<(), ActionFailure> {
  let failure = |error: wasm_bindgen::JsValue| ActionFailure::other(format!("{error:?}"));
  let file = ics_file(ics).map_err(failure)?;
  let url = web_sys::Url::create_object_url_with_blob(&file).map_err(failure)?;
  let document = web_sys::window()
    .and_then(|window| window.document())
    .ok_or_else(|| ActionFailure::other("no document"))?;
  let anchor: web_sys::HtmlAnchorElement = document
    .create_element("a")
    .map_err(failure)?
    .dyn_into()
    .map_err(|_| ActionFailure::other("not an anchor"))?;
  anchor.set_href(&url);
  anchor.set_download(INVITATION_FILE_NAME);
  anchor.set_rel("noopener");
  anchor.click();
  set_timeout(
    move || drop(web_sys::Url::revoke_object_url(&url)),
    OBJECT_URL_LIFETIME,
  );
  Ok(())
}
