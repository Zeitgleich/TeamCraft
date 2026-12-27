//! "Add shared calendar" (docs/calendar.md §5.4): the calendars colleagues offer to everyone in the
//! team. Adding one asks the owner's devices for it, which can take until one of them is online; the
//! row says so until then, and the request can be taken back.

use leptos::prelude::*;
use leptos::task::spawn_local;
use teamcraft_proto::{CalendarId, CalendarOffer};

use crate::calendar_offers::{CalendarOffersHub, use_calendar_offers};
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::calendar_share::level_key;
use crate::components::pending_button::PendingButton;
use crate::components::workspace_dialogs::Dialog;
use crate::feedback::{PendingAction, failure_message};
use crate::i18n::use_i18n;
use crate::model::PresenceStatus;
use crate::reactive::{SetIfAlive, UpdateIfAlive};
use crate::server_backend::user_from_summary;
use crate::state::use_app_state;

/// How the newest read of the offers went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
  Running,
  Done,
  Failed,
}

/// Where the user stands with an offered calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
  Offered,
  Requested,
  /// Among the user's calendars.
  Added,
}

#[component]
pub fn CalendarOffersDialog() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let Some(hub) = use_calendar_offers() else {
    return ().into_any();
  };
  let offers = RwSignal::new(Vec::<CalendarOffer>::new());
  let next_page = RwSignal::new(None::<CalendarId>);
  let reading = RwSignal::new(Reading::Running);
  // Read when the dialog opens and per "Show more" or "Try again": no polling.
  let read = move || {
    reading.set(Reading::Running);
    let maybe_after = next_page.get_untracked();
    spawn_local(async move {
      match hub.list(maybe_after).await {
        Ok(page) => {
          offers.update_if_alive(|offers| offers.extend(page.offers));
          next_page.set_if_alive(page.maybe_next_after);
          reading.set_if_alive(Reading::Done);
        },
        Err(error) => {
          tracing::warn!(%error, "the offered calendars couldn't be listed");
          reading.set_if_alive(Reading::Failed);
        },
      }
    });
  };
  read();
  view! {
    <Dialog title_key="calendar-offers-title">
      <div class="modal-body">
        <p class="muted-text">{move || i18n.t("calendar-offers-hint")}</p>
        <ul class="settings-member-list" aria-label=move || i18n.t("calendar-offers-title")>
          <For each=move || offers.get() key=|offer| offer.calendar_id let:offer>
            <OfferRow hub=hub offer=offer />
          </For>
        </ul>
        {move || match reading.get() {
          Reading::Running => view! {
            <p class="hint" role="status"><span class="spinner" aria-hidden="true"></span>" "{move || i18n.t("calendar-offers-loading")}</p>
          }
          .into_any(),
          Reading::Failed => view! {
            <p class="field-error" role="alert">
              {move || i18n.t("calendar-offers-failed")}
              " "
              <button type="button" class="link-btn" on:click=move |_| read()>{move || i18n.t("calendar-retry")}</button>
            </p>
          }
          .into_any(),
          Reading::Done if next_page.with(Option::is_some) => view! {
            <button type="button" class="link-btn" on:click=move |_| read()>{move || i18n.t("calendar-offers-more")}</button>
          }
          .into_any(),
          Reading::Done if offers.with(Vec::is_empty) => view! {
            <p class="hint" role="status">{move || i18n.t("calendar-offers-empty")}</p>
          }
          .into_any(),
          Reading::Done => ().into_any(),
        }}
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("close")}</button>
      </footer>
    </Dialog>
  }
  .into_any()
}

/// A calendar by its owner's name: its own is sealed for the people who have it.
#[component]
fn OfferRow(hub: CalendarOffersHub, offer: CalendarOffer) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = offer.calendar_id;
  let owner = user_from_summary(&offer.owner, PresenceStatus::Offline);
  let name = StoredValue::new(owner.display_name.clone());
  let level_key = level_key(&offer.level);
  let is_requested = RwSignal::new(offer.is_requested);
  let pending = PendingAction::new();
  let standing = Memo::new(move |_| {
    let is_added = state.read(|backend| backend.calendars().iter().any(|calendar| calendar.id == id));
    match (is_added, is_requested.get()) {
      (true, _) => Standing::Added,
      (false, true) => Standing::Requested,
      (false, false) => Standing::Offered,
    }
  });
  let change = move |wants_it: bool| {
    pending.spawn(async move {
      let sent = if wants_it {
        hub.request(id).await
      } else {
        hub.cancel(id).await
      };
      sent.map_err(|error| error.to_failure())?;
      is_requested.set_if_alive(wants_it);
      Ok(())
    });
  };
  let label = move |key: &'static str| name.with_value(|name| i18n.t_with(key, &[("name", name)]));
  view! {
    <li class="settings-member cal-share-person">
      <Avatar user=owner size=AvatarSize::Small />
      <span class="member-name cal-share-name" title=name.get_value()>
        <span translate="no">{name.get_value()}</span>
        <span class="muted-text small">{move || format!(" · {}", i18n.t(level_key))}</span>
      </span>
      {move || match standing.get() {
        Standing::Offered => view! {
          <PendingButton
            pending=pending
            class="btn btn-small"
            attr:aria-label=move || label("calendar-offers-add-of")
            on_click=move |_| change(true)
          >
            {move || i18n.t("calendar-offers-add")}
          </PendingButton>
        }
        .into_any(),
        Standing::Requested => view! {
          <PendingButton
            pending=pending
            class="btn btn-small"
            attr:aria-label=move || label("calendar-offers-cancel-of")
            on_click=move |_| change(false)
          >
            {move || i18n.t("cancel")}
          </PendingButton>
        }
        .into_any(),
        Standing::Added => view! { <span class="muted-text small">{move || i18n.t("calendar-offers-added")}</span> }.into_any(),
      }}
      <p class="settings-member-note hint" role="status">
        {move || (standing.get() == Standing::Requested).then(|| i18n.t("calendar-offers-requested"))}
      </p>
      {move || pending.maybe_failure().map(|failure| view! {
        <p class="field-error settings-member-note" role="alert">{failure_message(i18n, &failure)}</p>
      })}
    </li>
  }
}
