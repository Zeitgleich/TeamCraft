//! Turning on notifications in the browser (issue #532): a banner after sign-in while the browser
//! has not been asked yet, and the allow flow it shares with Settings → Notifications → "This
//! device". Browsers (Safari above all) only show their permission prompt from a click, so the
//! request always runs from a button, never on load, and is started inside the click handler itself
//! (before any `await`), or Safari and Chrome refuse it without a prompt (#893). The banner always
//! says what came of it, including the refusal without a prompt of a private window. The desktop
//! app shows its own banner (`desktop_notify`, #895).

use leptos::prelude::*;

use crate::auth::tauri;
use crate::clock::now_ms;
use crate::components::icons::{Icon, IconName};
use crate::components::pending_button::PendingButton;
use crate::feedback::{ActionFailure, FailureKind, PendingAction};
use crate::i18n::use_i18n;
use crate::model::UserId;
use crate::reactive::SetIfAlive;
use crate::session::SessionControl;
use crate::settings::{load_string, store_string};
use crate::state::use_app_state;

/// Storage key prefix of "this browser is subscribed to Web Push"; the user ID follows.
const PUSH_KEY_PREFIX: &str = "teamcraft.web_push.";
/// Storage key prefix of when the user last said "Not now"; the user ID follows.
pub(crate) const SNOOZED_KEY_PREFIX: &str = "teamcraft.notification_prompt.";
/// How long "Not now" hides the banner before it asks once more.
pub(crate) const SNOOZE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// How long the confirmation "Notifications are on" stays before the banner goes.
const CONFIRMATION_MS: u64 = 4_000;
/// A `denied` faster than this came from the browser itself, not from a person reading a prompt:
/// private windows refuse at once without showing one (#893).
const PROMPTLESS_REPLY_MS: i64 = 500;

/// What came of the user's click on "Turn on".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllowOutcome {
  /// Allowed in the browser and subscribed to Web Push.
  On,
  /// The browser says no (the user declined, or blocked notifications for this site before).
  Blocked,
  /// The browser said no at once without showing a prompt: a private window, where notifications
  /// are not available, or a browser setting that blocks every site.
  Refused,
  /// The browser showed no prompt and the question is still open (a quieter permission UI behind
  /// the address bar's bell, or a browser that blocks prompts).
  NoPrompt,
}

/// Asks above the app to turn on notifications, while this browser's permission is undecided and
/// the browser can receive Web Push and the user has not said "Not now" in the last [`SNOOZE_MS`].
#[component]
pub fn NotificationPrompt() -> impl IntoView {
  let i18n = use_i18n();
  let me = use_app_state().me().id;
  // Read here, inside the reactive owner: the spawned future has no context to find it in.
  let maybe_session = crate::session::use_session();
  let snoozed_key = format!("{SNOOZED_KEY_PREFIX}{me}");
  let maybe_snoozed_at = load_string(&snoozed_key).and_then(|at| at.parse().ok());
  let is_shown = RwSignal::new(
    !tauri::is_available()
      && is_offered(
        tauri::notification_permission().as_deref(),
        tauri::has_web_push(),
        maybe_snoozed_at,
        now_ms(),
      ),
  );
  // What the last click came to, shown in the banner in place of the question.
  let maybe_outcome = RwSignal::new(None::<AllowOutcome>);
  let allowing = PendingAction::new();
  let allow = move |_| {
    // Started here, inside the click: the browser only prompts for a request made in this task.
    let request = tauri::request_notification_permission();
    allowing.spawn(async move {
      // A failed subscription is reported (toast); the banner stays so the user can try again.
      let outcome = allow_notifications(me, maybe_session, request).await?;
      maybe_outcome.set_if_alive(Some(outcome));
      if outcome == AllowOutcome::On {
        set_timeout(
          move || {
            let _ = is_shown.try_set(false);
          },
          std::time::Duration::from_millis(CONFIRMATION_MS),
        );
      }
      Ok(())
    });
  };
  let later = move |_| {
    store_string(&snoozed_key, &now_ms().to_string());
    is_shown.set(false);
  };
  let close = move |_| is_shown.set(false);
  move || {
    is_shown.get().then(|| {
      let outcome = maybe_outcome.get();
      let text = move || i18n.t(outcome_text_key(outcome));
      // The question stays (to try again) unless the browser said no or it worked.
      let asks_again = matches!(outcome, None | Some(AllowOutcome::NoPrompt));
      view! {
        <div class="update-banner is-offer" role="status">
          <Icon name=IconName::Bell />
          <span>{text}</span>
          {asks_again.then(|| view! {
            <PendingButton pending=allowing class="btn btn-primary btn-small" on_click=allow>
              {move || i18n.t("notif-prompt-allow")}
            </PendingButton>
            <button class="btn btn-small" on:click=later.clone()>
              {move || i18n.t("notif-prompt-later")}
            </button>
          })}
          {matches!(outcome, Some(AllowOutcome::Blocked | AllowOutcome::Refused)).then(|| view! {
            <button class="btn btn-small" on:click=close>
              {move || i18n.t("notif-prompt-close")}
            </button>
          })}
        </div>
      }
    })
  }
}

/// The banner's text: the question, or what came of the click.
fn outcome_text_key(maybe_outcome: Option<AllowOutcome>) -> &'static str {
  match maybe_outcome {
    None => "notif-prompt-text",
    Some(AllowOutcome::On) => "notif-prompt-on",
    Some(AllowOutcome::Blocked) => "notif-prompt-blocked",
    Some(AllowOutcome::NoPrompt) => "notif-prompt-no-prompt",
    Some(AllowOutcome::Refused) => "notif-prompt-refused",
  }
}

/// Waits for the browser's answer to `request` (started by the caller inside its click handler),
/// then subscribes this browser to Web Push where it was allowed, so notifications also arrive
/// with no page open. Says what came of it; callers read the new permission from
/// [`tauri::notification_permission`].
pub async fn allow_notifications(
  me: UserId,
  maybe_session: Option<SessionControl>,
  request: tauri::NotificationPermissionRequest,
) -> Result<AllowOutcome, ActionFailure> {
  let answer = request.answer().await;
  if let Some(outcome) = permission_outcome(&answer) {
    return Ok(outcome);
  }
  let Some(session) = maybe_session else {
    return Err(ActionFailure::new(
      FailureKind::Other,
      "no session to subscribe to push with",
    ));
  };
  crate::remote_backend::enable_web_push(session.authenticator().as_ref())
    .await
    .map_err(|error| ActionFailure::new(FailureKind::Other, error))?;
  store_string(&push_key(me), "1");
  Ok(AllowOutcome::On)
}

/// What the browser's answer says about a click: `None` where it is granted and the push
/// subscription is still to do.
fn permission_outcome(answer: &tauri::NotificationPermissionAnswer) -> Option<AllowOutcome> {
  match answer.maybe_permission.as_deref() {
    Some("granted") => None,
    Some("default") => Some(AllowOutcome::NoPrompt),
    // Asked just now and refused faster than anyone reads a prompt: none was shown.
    Some("denied")
      if answer
        .maybe_reply_after_ms
        .is_some_and(|after| after < PROMPTLESS_REPLY_MS) =>
    {
      Some(AllowOutcome::Refused)
    },
    // Denied, or a browser without notifications (then there is nothing to ask for).
    _ => Some(AllowOutcome::Blocked),
  }
}

/// Whether this browser is subscribed to Web Push for `me`.
pub fn is_push_on(me: UserId) -> bool {
  load_string(&push_key(me)).is_some()
}

fn push_key(me: UserId) -> String {
  format!("{PUSH_KEY_PREFIX}{me}")
}

/// The banner asks only while the browser's answer is open (`default`: never when granted, never
/// when denied, not where there are no notifications), the browser can receive Web Push (without
/// it turning them on can only fail) and "Not now" is older than [`SNOOZE_MS`].
fn is_offered(
  maybe_permission: Option<&str>,
  has_web_push: bool,
  maybe_snoozed_at: Option<i64>,
  now: i64,
) -> bool {
  maybe_permission == Some("default") && has_web_push && !is_snoozed(maybe_snoozed_at, now)
}

/// Whether "Not now" at `maybe_snoozed_at` is younger than [`SNOOZE_MS`] (one from a clock that was
/// ahead counts as young).
pub(crate) fn is_snoozed(maybe_snoozed_at: Option<i64>, now: i64) -> bool {
  maybe_snoozed_at.is_some_and(|snoozed_at| now.saturating_sub(snoozed_at) < SNOOZE_MS)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::{Locale, translate};

  const NOW: i64 = 1_792_540_800_000;

  #[test]
  fn asks_only_while_the_browser_has_not_been_answered() {
    assert!(is_offered(Some("default"), true, None, NOW));
    assert!(!is_offered(Some("granted"), true, None, NOW));
    assert!(!is_offered(Some("denied"), true, None, NOW));
    assert!(
      !is_offered(None, true, None, NOW),
      "no notifications in this browser"
    );
  }

  #[test]
  fn does_not_ask_where_web_push_is_missing() {
    assert!(
      !is_offered(Some("default"), false, None, NOW),
      "a private window without service worker or Push API"
    );
  }

  #[test]
  fn not_now_waits_a_week_before_asking_again() {
    assert!(!is_offered(Some("default"), true, Some(NOW - SNOOZE_MS + 1), NOW));
    assert!(is_offered(Some("default"), true, Some(NOW - SNOOZE_MS), NOW));
    assert!(
      !is_offered(Some("default"), true, Some(NOW + 60_000), NOW),
      "a snooze from a clock that was ahead still hides it"
    );
  }

  #[test]
  fn every_answer_of_the_browser_has_an_outcome_the_user_is_told() {
    assert_eq!(
      permission_outcome(&answer(Some("granted"), Some(3_000))),
      None,
      "subscribing is still to do"
    );
    assert_eq!(
      permission_outcome(&answer(Some("denied"), Some(3_000))),
      Some(AllowOutcome::Blocked)
    );
    assert_eq!(
      permission_outcome(&answer(Some("default"), Some(3_000))),
      Some(AllowOutcome::NoPrompt),
      "no prompt was shown"
    );
    assert_eq!(
      permission_outcome(&answer(None, None)),
      Some(AllowOutcome::Blocked)
    );
    let texts = [
      None,
      Some(AllowOutcome::On),
      Some(AllowOutcome::Blocked),
      Some(AllowOutcome::NoPrompt),
      Some(AllowOutcome::Refused),
    ]
    .map(outcome_text_key);
    assert_eq!(
      texts.len(),
      texts.iter().collect::<std::collections::HashSet<_>>().len()
    );
  }

  #[test]
  fn an_instant_denial_is_told_apart_from_a_blocked_site() {
    assert_eq!(
      permission_outcome(&answer(Some("denied"), Some(4))),
      Some(AllowOutcome::Refused),
      "a private window refuses without a prompt"
    );
    assert_eq!(
      permission_outcome(&answer(Some("denied"), Some(PROMPTLESS_REPLY_MS))),
      Some(AllowOutcome::Blocked),
      "a person read the prompt and declined"
    );
    assert_eq!(
      permission_outcome(&answer(Some("denied"), None)),
      Some(AllowOutcome::Blocked),
      "denied before, so nothing was asked"
    );
  }

  #[test]
  fn the_banner_is_translated() {
    for locale in [Locale::En, Locale::De] {
      for key in [
        "notif-prompt-text",
        "notif-prompt-allow",
        "notif-prompt-later",
        "notif-prompt-on",
        "notif-prompt-blocked",
        "notif-prompt-no-prompt",
        "notif-prompt-refused",
        "notif-prompt-close",
      ] {
        assert_ne!(translate(locale, key, None), key, "{locale:?} lacks {key}");
      }
    }
  }

  fn answer(
    maybe_permission: Option<&str>,
    maybe_reply_after_ms: Option<i64>,
  ) -> tauri::NotificationPermissionAnswer {
    tauri::NotificationPermissionAnswer {
      maybe_permission: maybe_permission.map(str::to_owned),
      maybe_reply_after_ms,
    }
  }
}
