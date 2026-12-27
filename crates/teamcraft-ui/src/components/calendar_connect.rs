//! Calendars in other apps (docs/calendar.md §7.2, §10.6), one dialog for two entries:
//!
//! - "Use in another app…" on a calendar shares it with other apps: a one-time notice (remembered in
//!   the synced settings), then the switch to readable with the name apps show for it. Once it is
//!   shared, a user who has an app connection for every shared calendar is told it will appear
//!   there; anyone else goes on to make one.
//! - "Connect a calendar app…" makes an app password, shown once with the server address, the
//!   username, a QR code for phones and short hints per app. It reaches every shared calendar, also
//!   those shared later, unless the user picks "Only these calendars". From "Use in another app…"
//!   a read-only subscribe link for that calendar can be chosen instead when the policy allows.

use leptos::prelude::*;
use std::sync::Arc;

use teamcraft_client_api::calendar::access::{
  CaldavStanding, ConnectCalendar, ConnectPlan, ConnectProblem, app_password_request, connect_addresses,
  connect_plan, has_app_connection, shared_name, subscribe_link_request, subscribe_url, with_notices_seen,
};
use teamcraft_client_api::calendar::view::{CalendarCommand, CalendarScope};
use teamcraft_proto::{
  CalendarAccessKind, CalendarAccessMode, CalendarAccessReach, CalendarId, CreatedCalendarAccessResponse,
};

use crate::calendar_access::{CalendarAccessHub, use_calendar_access};
use crate::components::copy_button::CopyButton;
use crate::components::icons::{Icon, IconName};
use crate::components::modal::Modal;
use crate::components::security_ui::QrImage;
use crate::components::space_invites::web_origin;
use crate::feedback::PendingAction;
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::{I18n, use_i18n};
use crate::state::{AppState, use_app_state};

const FORM_ID: &str = "cal-connect-form";
const NAME_ID: &str = "cal-connect-name";
const CALENDARS_ID: &str = "cal-connect-calendars";

/// What the dialog makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Making {
  AppPassword,
  SubscribeLink,
}

/// Which calendars a new app password reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
  AllShared,
  OnlyChosen,
}

/// What the dialog shows once the server made it: the secret, never again.
#[derive(Clone)]
struct Made {
  kind: CalendarAccessKind,
  name: String,
  secret: String,
  username: String,
  path: String,
  calendars: Vec<CalendarId>,
}

/// Where the dialog is.
#[derive(Clone)]
enum Step {
  /// "Use in another app…" on a calendar that can't be shared: why.
  CannotShare,
  /// "Calendar apps need the server to read this calendar", before it is shared.
  Notice,
  /// The switch is sent; the dialog goes on once the calendar reads as shared.
  Sharing,
  /// The calendar is shared: looking whether an app connection shows it already.
  Checking,
  /// It will appear in the connected apps; nothing else to do.
  Shared,
  /// "Connect a calendar app": the form.
  Form,
  Made(Made),
}

#[component]
pub fn CalendarConnectDialog(maybe_calendar: Option<CalendarId>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let plan = Memo::new(move |_| {
    let calendars = state.read(|backend| backend.calendars());
    let rules = state.read(|backend| backend.calendar_access_rules());
    let settings = state.read(|backend| backend.personal_calendar_settings());
    connect_plan(&calendars, &rules, &settings, None)
  });
  let first = plan.with_untracked(|plan| first_step(plan, maybe_calendar));
  let step = RwSignal::new(first);
  let maybe_hub = use_calendar_access();
  let title = move || {
    let key = match step.get() {
      Step::Made(_) => "calendar-connect-made-title",
      Step::Form => "calendar-connect-title",
      _ => "calendar-connect-one-title",
    };
    i18n.t(key)
  };
  view! {
    <Modal labelled_by="cal-connect-title" class="modal-wide cal-connect-modal">
      <header class="modal-head">
        <h2 id="cal-connect-title">{title}</h2>
        <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
          <Icon name=IconName::Close />
        </button>
      </header>
      {move || match maybe_hub {
        Some(hub) => view! { <ConnectSteps plan=plan hub=hub step=step maybe_calendar=maybe_calendar /> }.into_any(),
        None => view! {
          <div class="modal-body"><p>{move || i18n.t("calendar-connect-unavailable")}</p></div>
        }
        .into_any(),
      }}
    </Modal>
  }
}

/// Where the dialog starts: the form for "Connect a calendar app"; for "Use in another app…" the
/// notice, the switch right away (notice seen before), the check for a connection (shared
/// already), or why it can't be shared.
fn first_step(plan: &ConnectPlan, maybe_calendar: Option<CalendarId>) -> Step {
  let Some(id) = maybe_calendar else {
    return Step::Form;
  };
  match plan.calendars.iter().find(|calendar| calendar.calendar_id == id) {
    Some(calendar) if calendar.is_shared() => Step::Checking,
    Some(calendar) if calendar.is_to_switch() && calendar.needs_notice => Step::Notice,
    Some(calendar) if calendar.is_to_switch() => Step::Sharing,
    _ => Step::CannotShare,
  }
}

#[component]
fn ConnectSteps(
  plan: Memo<ConnectPlan>,
  hub: CalendarAccessHub,
  step: RwSignal<Step>,
  maybe_calendar: Option<CalendarId>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let sharing = PendingAction::new();
  let checking = PendingAction::new();
  let maybe_target = Memo::new(move |_| {
    maybe_calendar.and_then(|id| {
      plan.with(|plan| {
        plan
          .calendars
          .iter()
          .find(|calendar| calendar.calendar_id == id)
          .cloned()
      })
    })
  });
  let is_target_shared =
    Memo::new(move |_| maybe_target.with(|target| target.as_ref().is_some_and(ConnectCalendar::is_shared)));
  let is_sharing = Memo::new(move |_| matches!(step.get(), Step::Sharing));
  let is_checking = Memo::new(move |_| matches!(step.get(), Step::Checking));
  // Shares the calendar: the settings with its notice seen, then the switch with the name apps show.
  let share = Callback::new(move |()| {
    let Some(target) = maybe_target.get_untracked() else {
      return;
    };
    let settings = state.read(|backend| backend.personal_calendar_settings());
    let seen = plan.with_untracked(|plan| with_notices_seen(&settings, &only(plan, target.calendar_id)));
    let maybe_shared_name = shared_name(&target, &i18n.t("calendar-default-name"));
    step.set(Step::Sharing);
    sharing.run_or_else(
      move || {
        state.write(|backend| {
          if seen != settings {
            backend.calendar_command(CalendarCommand::SetSettings { settings: seen });
          }
          backend.calendar_command(CalendarCommand::SetProtection {
            calendar: target.calendar_id,
            is_readable: true,
            maybe_shared_name,
          });
        })
      },
      move |_| {
        let _ = step.try_set(Step::Notice);
      },
    );
  });
  // Opened with the notice seen before: shares right away, once mounted (tracks nothing).
  Effect::new(move |_| {
    untrack(|| {
      if matches!(step.get(), Step::Sharing) && !sharing.is_pending() {
        share.run(());
      }
    });
  });
  // Once the calendar reads as shared (the calendar list moves; no polling), looks whether an app
  // connection shows it already. Reads only the two flags, so its own writes don't wake it.
  Effect::new(move |_| {
    if is_sharing.get() && is_target_shared.get() && !sharing.is_pending() {
      untrack(|| step.set(Step::Checking));
    }
  });
  Effect::new(move |_| {
    if !is_checking.get() {
      return;
    }
    untrack(|| {
      checking.spawn(async move {
        match hub.list().await {
          Ok(list) => {
            let next = if has_app_connection(&list.tokens) {
              Step::Shared
            } else {
              Step::Form
            };
            let _ = step.try_set(next);
            Ok(())
          },
          Err(error) => {
            // The calendar is shared; making a connection is still the way on.
            let _ = step.try_set(Step::Form);
            Err(error.to_failure())
          },
        }
      });
    });
  });
  let target_label = move || {
    maybe_target
      .get()
      .map(|target| connect_calendar_label(state, i18n, &target))
      .unwrap_or_default()
  };
  move || {
    match step.get() {
    Step::CannotShare => view! { <CannotShareView plan=plan target=maybe_target /> }.into_any(),
    Step::Notice => view! { <NoticeView target=maybe_target share=share /> }.into_any(),
    Step::Sharing | Step::Checking => view! {
      <div class="modal-body cal-connect">
        <p role="status"><span class="spinner" aria-hidden="true"></span>" "{move || i18n.t("calendar-connect-switching")}</p>
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
      </footer>
    }
    .into_any(),
    Step::Shared => view! {
      <div class="modal-body cal-connect">
        <p role="status">{move || i18n.t_with("calendar-connect-shared", &[("name", target_label().as_str())])}</p>
      </div>
      <footer class="modal-foot">
        <button type="button" class="btn" on:click=move |_| step.set(Step::Form)>{move || i18n.t("calendar-connect-another")}</button>
        <span class="grow"></span>
        <button type="button" class="btn btn-primary" data-autofocus on:click=move |_| state.close_overlay()>{move || i18n.t("calendar-connect-done")}</button>
      </footer>
    }
    .into_any(),
    Step::Form => view! { <ConnectForm plan=plan hub=hub step=step maybe_target=maybe_target /> }.into_any(),
    Step::Made(made) => view! { <MadeView made=made plan=plan /> }.into_any(),
  }
  }
}

/// Why "Use in another app…" can't share this calendar.
#[component]
fn CannotShareView(plan: Memo<ConnectPlan>, target: Memo<Option<ConnectCalendar>>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let key = move || {
    if plan.with(|plan| plan.is_caldav_forbidden) {
      return "calendar-connect-forbidden";
    }
    match target.get().map(|target| target.standing) {
      Some(CaldavStanding::SharedWithPeople) => "calendar-connect-shared-with-people",
      Some(CaldavStanding::NotAllowed) => "calendar-share-not-allowed",
      Some(CaldavStanding::Encrypted { .. }) => "calendar-share-not-yours",
      _ => "calendar-connect-unavailable",
    }
  };
  view! {
    <div class="modal-body cal-connect">
      <p class="cal-connect-note" role="note">
        <Icon name=IconName::Lock />
        <span>{move || i18n.t(key())}</span>
      </p>
    </div>
    <footer class="modal-foot">
      <span class="grow"></span>
      <button type="button" class="btn btn-primary" data-autofocus on:click=move |_| state.close_overlay()>{move || i18n.t("calendar-connect-done")}</button>
    </footer>
  }
}

/// The one-time notice (docs/calendar.md §7.2): the calendar becomes readable by the server from
/// now on; for a team calendar, for everyone in it. The facts of §5.1 under "More".
#[component]
fn NoticeView(target: Memo<Option<ConnectCalendar>>, share: Callback<()>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let Some(calendar) = target.get_untracked() else {
    return ().into_any();
  };
  let is_team = calendar.scope != CalendarScope::Personal;
  let name = connect_calendar_label(state, i18n, &calendar);
  view! {
    <div class="modal-body cal-connect" role="alertdialog" aria-labelledby="cal-connect-title">
      <div class="cal-connect-notice">
        <p>{move || i18n.t_with("calendar-connect-notice", &[("name", name.as_str())])}</p>
        {is_team.then(|| view! { <p>{move || i18n.t("calendar-connect-notice-team")}</p> })}
      </div>
      <details class="cal-connect-more">
        <summary>{move || i18n.t("calendar-connect-notice-more")}</summary>
        <p class="small">{move || i18n.t("calendar-readable-consequences")}</p>
      </details>
    </div>
    <footer class="modal-foot">
      <span class="grow"></span>
      <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
      <button type="button" class="btn btn-primary" data-autofocus on:click=move |_| share.run(())>
        {move || i18n.t("calendar-connect-notice-confirm")}
      </button>
    </footer>
  }
  .into_any()
}

#[component]
fn ConnectForm(
  plan: Memo<ConnectPlan>,
  hub: CalendarAccessHub,
  step: RwSignal<Step>,
  maybe_target: Memo<Option<ConnectCalendar>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let errors = FormErrors::new();
  let making_it = PendingAction::new();
  let name = RwSignal::new(String::new());
  let is_read_only = RwSignal::new(false);
  let making = RwSignal::new(Making::AppPassword);
  let reach = RwSignal::new(Reach::AllShared);
  let chosen = RwSignal::new(Vec::<CalendarId>::new());
  let shared = Memo::new(move |_| plan.with(|plan| plan.shared().cloned().collect::<Vec<_>>()));
  let can_link = move || {
    plan.with(|plan| plan.allows_subscribe_links)
      && maybe_target.with(|target| target.as_ref().is_some_and(ConnectCalendar::is_shared))
  };
  let is_forbidden = move || plan.with(|plan| plan.is_caldav_forbidden);
  let check = move || -> Result<Request, FieldErrors> {
    let result = match making.get_untracked() {
      Making::SubscribeLink => maybe_target
        .get_untracked()
        .map(|target| subscribe_link_request(&name.get_untracked(), &target).map(Request::Link))
        .unwrap_or(Err(vec![ConnectProblem::NoCalendars])),
      Making::AppPassword => {
        let mode = if is_read_only.get_untracked() {
          CalendarAccessMode::Read
        } else {
          CalendarAccessMode::ReadWrite
        };
        let picked = chosen.get_untracked();
        let maybe_only = (reach.get_untracked() == Reach::OnlyChosen).then_some(picked.as_slice());
        plan.with_untracked(|plan| {
          app_password_request(&name.get_untracked(), mode, maybe_only, plan).map(Request::Password)
        })
      },
    };
    result.map_err(|problems| field_errors(i18n, &problems))
  };
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let request = match check() {
      Ok(request) => Arc::new(request),
      Err(found) => {
        errors.refuse(FORM_ID, found);
        return;
      },
    };
    errors.clear();
    let shared_now: Vec<CalendarId> = shared
      .get_untracked()
      .iter()
      .map(|calendar| calendar.calendar_id)
      .collect();
    making_it.spawn(async move {
      let made = send(hub, &request, shared_now).await?;
      let _ = step.try_set(Step::Made(made));
      Ok(())
    });
  };
  let toggle = move |id: CalendarId| {
    chosen.update(|chosen| {
      if let Some(index) = chosen.iter().position(|known| *known == id) {
        chosen.remove(index);
      } else {
        chosen.push(id);
      }
    });
    errors.follow(check().err().unwrap_or_default());
  };
  view! {
    <form id=FORM_ID class="modal-body cal-connect" novalidate on:submit=submit>
      <p>{move || i18n.t("calendar-connect-intro")}</p>
      <Show when=is_forbidden fallback=|| ()>
        <p class="cal-connect-note" role="note">
          <Icon name=IconName::Lock />
          <span>{move || i18n.t("calendar-connect-forbidden")}</span>
        </p>
      </Show>
      <div class="field">
        <label for=NAME_ID>{move || i18n.t("calendar-connect-name")}</label>
        <input
          id=NAME_ID
          class="input"
          data-autofocus
          autocomplete="off"
          maxlength=teamcraft_proto::MAX_CALENDAR_ACCESS_NAME_CHARS.to_string()
          placeholder=move || i18n.t("calendar-connect-name-example")
          prop:disabled=is_forbidden
          aria-invalid=errors.invalid(NAME_ID)
          aria-describedby=errors.described(NAME_ID)
          prop:value=move || name.get()
          on:input=move |ev| {
            name.set(event_target_value(&ev));
            errors.follow(check().err().unwrap_or_default());
          }
        />
        <FieldError errors=errors field=NAME_ID />
        <p class="muted-text small">{move || i18n.t("calendar-connect-name-hint")}</p>
      </div>
      <Show when=can_link fallback=|| ()>
        <fieldset class="field cal-connect-choice">
          <legend>{move || i18n.t("calendar-connect-kind")}</legend>
          <label class="radio">
            <input type="radio" name="cal-connect-kind" prop:checked=move || making.get() == Making::AppPassword on:change=move |_| making.set(Making::AppPassword) />
            <span>{move || i18n.t("calendar-connect-kind-password")}</span>
          </label>
          <label class="radio">
            <input type="radio" name="cal-connect-kind" prop:checked=move || making.get() == Making::SubscribeLink on:change=move |_| making.set(Making::SubscribeLink) />
            <span>{move || i18n.t("calendar-connect-kind-link")}</span>
          </label>
          <Show when=move || making.get() == Making::SubscribeLink fallback=|| ()>
            <p class="muted-text small" role="note">{move || i18n.t("calendar-connect-link-warning")}</p>
          </Show>
        </fieldset>
      </Show>
      <Show when=move || making.get() == Making::AppPassword && !is_forbidden() fallback=|| ()>
        <fieldset class="field cal-connect-choice">
          <legend>{move || i18n.t("calendar-connect-access")}</legend>
          <label class="radio">
            <input type="radio" name="cal-connect-mode" prop:checked=move || !is_read_only.get() on:change=move |_| is_read_only.set(false) />
            <span>{move || i18n.t("calendar-connect-read-write")}</span>
          </label>
          <label class="radio">
            <input type="radio" name="cal-connect-mode" prop:checked=move || is_read_only.get() on:change=move |_| is_read_only.set(true) />
            <span>{move || i18n.t("calendar-connect-read-only")}</span>
          </label>
        </fieldset>
        <fieldset
          class="field cal-connect-choice cal-connect-calendars"
          id=CALENDARS_ID
          tabindex="-1"
          aria-invalid=errors.invalid(CALENDARS_ID)
          aria-describedby=errors.described(CALENDARS_ID)
        >
          <legend>{move || i18n.t("calendar-connect-calendars")}</legend>
          <label class="radio">
            <input type="radio" name="cal-connect-reach" prop:checked=move || reach.get() == Reach::AllShared on:change=move |_| { reach.set(Reach::AllShared); errors.follow(check().err().unwrap_or_default()); } />
            <span>{move || i18n.t("calendar-connect-reach-all")}</span>
          </label>
          <p class="muted-text small cal-connect-indent">{move || i18n.t("calendar-connect-reach-all-hint")}</p>
          <label class="radio">
            <input type="radio" name="cal-connect-reach" prop:disabled=move || shared.with(Vec::is_empty) prop:checked=move || reach.get() == Reach::OnlyChosen on:change=move |_| reach.set(Reach::OnlyChosen) />
            <span>{move || i18n.t("calendar-connect-reach-only")}</span>
          </label>
          <ul class="cal-connect-list cal-connect-indent">
            <For each=move || shared.get() key=|calendar| calendar.calendar_id let:calendar>
              {
                let id = calendar.calendar_id;
                let label = connect_calendar_label(state, i18n, &calendar);
                view! {
                  <li>
                    <label class="checkbox">
                      <input
                        type="checkbox"
                        prop:disabled=move || reach.get() != Reach::OnlyChosen
                        prop:checked=move || reach.get() == Reach::AllShared || chosen.with(|chosen| chosen.contains(&id))
                        on:change=move |_| toggle(id)
                      />
                      <span class="grow" translate="no">{label}</span>
                    </label>
                  </li>
                }
              }
            </For>
          </ul>
          <p class="muted-text small">
            {move || i18n.t(if shared.with(Vec::is_empty) { "calendar-connect-none-shared" } else { "calendar-connect-add-hint" })}
          </p>
          <FieldError errors=errors field=CALENDARS_ID />
        </fieldset>
      </Show>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
        <button type="submit" class="btn btn-primary" prop:disabled=move || is_forbidden() || making_it.is_pending()>
          {move || i18n.t(if making.get() == Making::SubscribeLink { "calendar-connect-make-link" } else { "calendar-connect-make" })}
        </button>
      </footer>
    </form>
  }
}

/// Sends the request: the password or link, with its secret. An app password for every shared
/// calendar shows the addresses of those shared now.
async fn send(
  hub: CalendarAccessHub,
  request: &Request,
  shared_now: Vec<CalendarId>,
) -> Result<Made, crate::feedback::ActionFailure> {
  let (created, calendars) = match request {
    Request::Password(request) => {
      let calendars = match &request.reach {
        CalendarAccessReach::AllShared => shared_now,
        reach => reach.selected().to_vec(),
      };
      (hub.create_app_password(request).await, calendars)
    },
    Request::Link(request) => (
      hub.create_subscribe_link(request).await,
      vec![request.calendar_id],
    ),
  };
  created
    .map(|created| Made::of(created, calendars))
    .map_err(|error| error.to_failure())
}

/// The password, shown once, with what each app needs.
#[component]
fn MadeView(made: Made, plan: Memo<ConnectPlan>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let origin = web_origin().unwrap_or_default();
  let is_link = made.kind == CalendarAccessKind::SubscribeLink;
  let me = state.me().id;
  let addresses = connect_addresses(&origin, &made.path, &made.username, me, &made.calendars);
  let link = subscribe_url(&origin, &made.path);
  let secret = made.secret.clone();
  let calendar_names: Vec<(String, String)> = addresses
    .calendar_urls
    .iter()
    .map(|url| {
      let name = plan
        .with_untracked(|plan| {
          plan
            .calendars
            .iter()
            .find(|calendar| calendar.calendar_id == url.calendar_id)
            .cloned()
        })
        .map(|calendar| connect_calendar_label(state, i18n, &calendar))
        .unwrap_or_default();
      (name, url.url.clone())
    })
    .collect();
  let has_urls = !calendar_names.is_empty();
  let name = made.name.clone();
  view! {
    <div class="modal-body cal-connect cal-connect-made">
      <p class="cal-connect-once" role="note">
        <Icon name=IconName::Alert />
        <span>{move || i18n.t_with(if is_link { "calendar-connect-link-once" } else { "calendar-connect-once" }, &[("name", name.as_str())])}</span>
      </p>
      {if is_link {
        view! {
          <SecretRow label_key="calendar-connect-link" value=link is_secret=true />
          <p class="muted-text small">{move || i18n.t("calendar-connect-link-warning")}</p>
        }
        .into_any()
      } else {
        let setup = addresses.maybe_setup_uri.clone();
        view! {
          <SecretRow label_key="calendar-connect-server" value=addresses.server_url.clone() is_secret=false />
          <SecretRow label_key="calendar-connect-username" value=made.username.clone() is_secret=false />
          <SecretRow label_key="calendar-connect-password" value=secret is_secret=true />
          {setup.map(|uri| view! {
            <div class="cal-connect-qr">
              <div class="link-qr"><QrImage data=uri /></div>
              <p class="muted-text small">{move || i18n.t("calendar-connect-qr-hint")}</p>
            </div>
          })}
          {has_urls.then(|| view! {
            <details class="cal-connect-urls">
              <summary>{move || i18n.t("calendar-connect-calendar-urls")}</summary>
              {calendar_names
                .into_iter()
                .map(|(name, url)| view! {
                  <div class="cal-connect-url">
                    <span class="small" translate="no">{name}</span>
                    <SecretRow label_key="calendar-connect-calendar-url" value=url is_secret=false />
                  </div>
                })
                .collect_view()}
            </details>
          })}
          <section class="cal-connect-hints" aria-labelledby="cal-connect-hints-title">
            <h3 id="cal-connect-hints-title" class="small">{move || i18n.t("calendar-connect-hints")}</h3>
            <ul class="small">
              <li>{move || i18n.t("calendar-connect-hint-thunderbird")}</li>
              <li>{move || i18n.t("calendar-connect-hint-apple")}</li>
              <li>{move || i18n.t("calendar-connect-hint-davx5")}</li>
              <li>{move || i18n.t("calendar-connect-hint-outlook")}</li>
            </ul>
          </section>
        }
        .into_any()
      }}
    </div>
    <footer class="modal-foot">
      <span class="grow"></span>
      <button type="button" class="btn btn-primary" on:click=move |_| state.close_overlay()>{move || i18n.t("calendar-connect-done")}</button>
    </footer>
  }
}

/// A value to copy into the app: the address, the username, the password.
#[component]
fn SecretRow(label_key: &'static str, value: String, is_secret: bool) -> impl IntoView {
  let i18n = use_i18n();
  let shown = value.clone();
  view! {
    <div class="cal-connect-value">
      <span class="field-label">{move || i18n.t(label_key)}</span>
      <div class="cal-connect-value-line">
        <code class="grow" class:is-secret=is_secret translate="no">{shown}</code>
        <CopyButton text=Signal::derive(move || value.clone()) />
      </div>
    </div>
  }
}

/// A body to send.
#[derive(Debug)]
enum Request {
  Password(teamcraft_proto::CreateCalendarAppPasswordRequest),
  Link(teamcraft_proto::CreateCalendarSubscribeLinkRequest),
}

impl Made {
  fn of(created: CreatedCalendarAccessResponse, calendars: Vec<CalendarId>) -> Self {
    Self {
      kind: created.access.kind.clone(),
      name: created.access.name.clone(),
      secret: created.secret.expose().to_owned(),
      username: created.username,
      path: created.path,
      calendars,
    }
  }
}

/// The plan narrowed to one calendar (its notice is the one confirmed).
fn only(plan: &ConnectPlan, id: CalendarId) -> ConnectPlan {
  ConnectPlan {
    calendars: plan
      .calendars
      .iter()
      .filter(|calendar| calendar.calendar_id == id)
      .cloned()
      .collect(),
    ..plan.clone()
  }
}

/// The name of a calendar in the dialog: the default one's word, a team calendar with its space.
fn connect_calendar_label(state: AppState, i18n: I18n, calendar: &ConnectCalendar) -> String {
  let name = if calendar.name.trim().is_empty() {
    i18n.t("calendar-default-name")
  } else {
    calendar.name.clone()
  };
  match calendar.scope {
    CalendarScope::Team { space_id } => state
      .read(|backend| backend.spaces())
      .into_iter()
      .find(|space| space.id == space_id)
      .map(|space| format!("{name} · {}", space.name))
      .unwrap_or(name),
    _ => name,
  }
}

/// The problems at their fields, in the form's order.
fn field_errors(i18n: I18n, problems: &[ConnectProblem]) -> FieldErrors {
  let mut found = FieldErrors::new();
  for problem in problems {
    let (field, key) = match problem {
      ConnectProblem::NameMissing => (NAME_ID, "calendar-connect-error-name"),
      ConnectProblem::NameTooLong => (NAME_ID, "calendar-connect-error-name-long"),
      ConnectProblem::NoCalendars => (CALENDARS_ID, "calendar-connect-error-calendars"),
    };
    found.push(field, i18n.t(key));
  }
  found
}
