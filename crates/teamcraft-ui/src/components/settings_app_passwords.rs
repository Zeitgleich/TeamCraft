//! Settings > Devices > App passwords (docs/calendar.md §7.2): the passwords and subscribe links
//! the user made for calendar apps, with their name, what they reach ("All shared calendars" or the
//! chosen ones), when they were made and last used;
//! each can be revoked after a confirm. New ones are made in the calendar ("Connect a calendar
//! app…"); a secret is never shown again here.

use leptos::prelude::*;
use leptos::task::spawn_local;
use teamcraft_proto::{
  CalendarAccessKind, CalendarAccessReach, CalendarAccessResponse, ListCalendarAccessResponse,
};

use crate::calendar_access::{CalendarAccessHub, use_calendar_access};
use crate::clock::{format_date, format_relative, now_ms};
use crate::components::calendar_view::calendar_label;
use crate::components::icons::{Icon, IconName};
use crate::components::pending_button::PendingButton;
use crate::components::settings_rows::{SettingsCard, row_id};
use crate::feedback::PendingAction;
use crate::i18n::use_i18n;
use crate::reactive::SetIfAlive;
use crate::state::{Overlay, use_app_state};

/// Where the list stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Listing {
  Loading,
  Loaded(ListCalendarAccessResponse),
  Failed,
}

#[component]
pub fn AppPasswordsCard() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let Some(hub) = use_calendar_access() else {
    return ().into_any();
  };
  let listing = RwSignal::new(Listing::Loading);
  let attempt = RwSignal::new(0_u32);
  // Read when the section opens, after every change made here, and on "Try again": no polling.
  Effect::new(move |_| {
    hub.version.track();
    attempt.track();
    spawn_local(async move {
      let next = match hub.list().await {
        Ok(list) => Listing::Loaded(list),
        Err(error) => {
          tracing::warn!(%error, "the app passwords couldn't be listed");
          Listing::Failed
        },
      };
      listing.set_if_alive(next);
    });
  });
  view! {
    <SettingsCard heading="settings-app-passwords" hint="settings-app-passwords-hint">
      <div id=row_id("settings-app-passwords")>
        {move || match listing.get() {
          Listing::Loading => view! {
            <p class="set-empty" role="status"><span class="spinner" aria-hidden="true"></span>{move || i18n.t("settings-app-passwords-loading")}</p>
          }
          .into_any(),
          Listing::Failed => view! {
            <p class="set-empty" role="alert">
              <span>{move || i18n.t("settings-app-passwords-failed")}</span>
              " "
              <button type="button" class="link-btn" on:click=move |_| attempt.update(|attempt| *attempt += 1)>{move || i18n.t("calendar-retry")}</button>
            </p>
          }
          .into_any(),
          Listing::Loaded(list) if list.tokens.is_empty() => view! {
            <p class="set-empty">{move || i18n.t("settings-app-passwords-empty")}</p>
          }
          .into_any(),
          Listing::Loaded(list) => view! {
            <ul class="set-devices set-app-passwords">
              {list.tokens.into_iter().map(|token| view! { <AppPasswordItem hub=hub token=token /> }).collect_view()}
            </ul>
          }
          .into_any(),
        }}
      </div>
      <div class="set-card-actions">
        <button type="button" class="btn" on:click=move |_| state.overlay.set(Overlay::CalendarConnect(None))>
          <Icon name=IconName::Plus />
          <span>{move || i18n.t("calendar-connect-entry")}</span>
        </button>
      </div>
    </SettingsCard>
  }
  .into_any()
}

#[component]
fn AppPasswordItem(hub: CalendarAccessHub, token: CalendarAccessResponse) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_confirming = RwSignal::new(false);
  let pending = PendingAction::new();
  let id = token.id;
  let is_link = token.kind == CalendarAccessKind::SubscribeLink;
  let kind_key = if is_link {
    "settings-app-passwords-link"
  } else {
    "settings-app-passwords-password"
  };
  let is_all_shared = token.reach == CalendarAccessReach::AllShared;
  let chosen = token.reach.selected().to_vec();
  let calendar_count = chosen.len();
  // The chosen calendars by the names this app shows; one it doesn't know any more is left out.
  let calendars = move || {
    let known = state.read(|backend| backend.calendars());
    chosen
      .iter()
      .filter_map(|id| known.iter().find(|calendar| calendar.id == *id))
      .map(|calendar| calendar_label(state, i18n, calendar))
      .collect::<Vec<_>>()
      .join(", ")
  };
  let created = token.created_at.0;
  let maybe_last_used = token.maybe_last_used_at.map(|at| at.0);
  let locale = move || i18n.locale().tag();
  let label_id = format!("app-password-{id}");
  let labelled_by = label_id.clone();
  let name = token.name.clone();
  let revoke = move |_| {
    pending.spawn(async move { hub.revoke(id).await.map_err(|error| error.to_failure()) });
  };
  view! {
    <li class="set-device" aria-labelledby=labelled_by>
      <span class="set-device-icon" aria-hidden="true"><Icon name=if is_link { IconName::Link } else { IconName::Key } /></span>
      <div class="set-device-text">
        <span class="set-device-name" id=label_id translate="no">{token.name}</span>
        <span class="set-row-hint">
          {move || i18n.t(kind_key)}
          " · "
          {move || if is_all_shared {
            i18n.t("settings-app-passwords-all-shared")
          } else {
            i18n.t_count("settings-app-passwords-calendars", calendar_count)
          }}
          {move || {
            let names = calendars();
            (!is_all_shared && !names.is_empty()).then(|| view! { <span translate="no">{format!(": {names}")}</span> })
          }}
        </span>
        <span class="set-row-hint">
          {move || i18n.t_with("settings-app-passwords-created", &[("when", &format_date(created, locale()))])}
          " · "
          {move || match maybe_last_used {
            Some(at) => i18n.t_with("settings-app-passwords-last-used", &[("when", &format_relative(at, now_ms(), locale()))]),
            None => i18n.t("settings-app-passwords-never-used"),
          }}
        </span>
      </div>
      <div class="set-device-actions">
        <Show when=move || !is_confirming.get() fallback=|| ()>
          <button type="button" class="btn btn-small btn-danger-quiet" on:click=move |_| is_confirming.set(true)>
            {move || i18n.t("settings-app-passwords-revoke")}
          </button>
        </Show>
      </div>
        <Show when=move || is_confirming.get() fallback=|| ()>
          <div class="set-confirm" role="alertdialog" aria-labelledby=format!("app-password-revoke-{id}")>
            <p id=format!("app-password-revoke-{id}")>{
              let name = name.clone();
              move || i18n.t_with("settings-app-passwords-revoke-question", &[("name", name.as_str())])
            }</p>
            <div class="set-confirm-actions">
              <button type="button" class="btn btn-small" data-autofocus on:click=move |_| is_confirming.set(false)>{move || i18n.t("cancel")}</button>
              <PendingButton pending=pending class="btn btn-small btn-danger" on_click=revoke>
                {move || i18n.t("settings-app-passwords-revoke")}
              </PendingButton>
            </div>
          </div>
        </Show>
    </li>
  }
}
