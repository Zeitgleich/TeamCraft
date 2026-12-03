//! "Connect a calendar app" (docs/calendar.md §7.2, §10.6): the user names the device, the app makes
//! a new app password for the user's calendars and shows it once with the server address, the
//! username, a QR code for phones and short hints per app. An encrypted calendar the user may switch
//! is made readable for it, after a one-time notice per calendar (remembered in the synced
//! settings); the password is made once the switch is through. Calendars the policy keeps from
//! calendar apps are left out with the reason. Opened from the calendar list: for every calendar, or
//! for one ("Use in another app…"), where a read-only subscribe link can be chosen when the policy
//! allows.

use leptos::prelude::*;
use std::sync::Arc;

use teamcraft_client_api::calendar::access::{
  CaldavStanding, ConnectCalendar, ConnectPlan, ConnectProblem, app_password_request, connect_addresses,
  connect_plan, subscribe_link_request, subscribe_url, with_notices_seen,
};
use teamcraft_client_api::calendar::view::{CalendarCommand, CalendarScope};
use teamcraft_proto::{CalendarAccessKind, CalendarAccessMode, CalendarId, CreatedCalendarAccessResponse};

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

#[component]
pub fn CalendarConnectDialog(maybe_calendar: Option<CalendarId>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let plan = Memo::new(move |_| {
    let calendars = state.read(|backend| backend.calendars());
    let rules = state.read(|backend| backend.calendar_access_rules());
    let settings = state.read(|backend| backend.personal_calendar_settings());
    connect_plan(&calendars, &rules, &settings, maybe_calendar)
  });
  let step = RwSignal::new(Step::Form);
  let maybe_hub = use_calendar_access();
  let title = move || {
    let key = match step.get() {
      Step::Made(_) => "calendar-connect-made-title",
      Step::Notice(_) => "calendar-connect-notice-title",
      _ if maybe_calendar.is_some() => "calendar-connect-one-title",
      _ => "calendar-connect-title",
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
        Some(hub) => view! { <ConnectSteps plan=plan hub=hub step=step is_one=maybe_calendar.is_some() /> }.into_any(),
        None => view! {
          <div class="modal-body"><p>{move || i18n.t("calendar-connect-unavailable")}</p></div>
        }
        .into_any(),
      }}
    </Modal>
  }
}

/// Where the dialog is: the form, the one-time notice, switching calendars and making the
/// password, or the password shown once.
#[derive(Clone)]
enum Step {
  Form,
  /// "Calendar apps need the server to read this calendar", for the request waiting behind it.
  Notice(Arc<Request>),
  /// The calendars are switched to readable; the request goes once every one of them is.
  Switching(Arc<Request>),
  Made(Made),
}

#[component]
fn ConnectSteps(
  plan: Memo<ConnectPlan>,
  hub: CalendarAccessHub,
  step: RwSignal<Step>,
  is_one: bool,
) -> impl IntoView {
  let state = use_app_state();
  let switching = PendingAction::new();
  let making = PendingAction::new();
  // Makes the password once every calendar it reaches is readable (the calendar list moves when
  // the switch is through; no polling).
  Effect::new(move |_| {
    let Step::Switching(request) = step.get() else {
      return;
    };
    if !plan.with(ConnectPlan::is_ready) || switching.is_pending() || making.is_pending() {
      return;
    }
    let request = Arc::clone(&request);
    making.spawn(async move {
      let result = send(hub, &request).await;
      match result {
        Ok(made) => {
          let _ = step.try_set(Step::Made(made));
          Ok(())
        },
        Err(failure) => {
          let _ = step.try_set(Step::Form);
          Err(failure)
        },
      }
    });
  });
  // The notices are confirmed (or there were none): remember them and switch the calendars.
  let go = Callback::new(move |request: Arc<Request>| {
    let current = plan.get_untracked();
    if current.is_ready() {
      step.set(Step::Switching(request));
      return;
    }
    let settings = state.read(|backend| backend.personal_calendar_settings());
    let seen = with_notices_seen(&settings, &current);
    let to_switch: Vec<CalendarId> = current.to_switch().map(|calendar| calendar.calendar_id).collect();
    step.set(Step::Switching(request));
    switching.run_or_else(
      move || {
        state.write(|backend| {
          if seen != settings {
            backend.calendar_command(CalendarCommand::SetSettings { settings: seen });
          }
          for calendar in to_switch {
            backend.calendar_command(CalendarCommand::SetProtection {
              calendar,
              is_readable: true,
            });
          }
        })
      },
      move |_| {
        let _ = step.try_set(Step::Form);
      },
    );
  });
  move || match step.get() {
    Step::Form => view! { <ConnectForm plan=plan step=step go=go is_one=is_one /> }.into_any(),
    Step::Notice(request) => view! { <NoticeView plan=plan request=request step=step go=go /> }.into_any(),
    Step::Switching(_) => view! { <SwitchingView plan=plan step=step /> }.into_any(),
    Step::Made(made) => view! { <MadeView made=made /> }.into_any(),
  }
}

#[component]
fn ConnectForm(
  plan: Memo<ConnectPlan>,
  step: RwSignal<Step>,
  go: Callback<Arc<Request>>,
  is_one: bool,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let errors = FormErrors::new();
  let name = RwSignal::new(String::new());
  let is_read_only = RwSignal::new(false);
  let making = RwSignal::new(Making::AppPassword);
  let can_link =
    move || is_one && plan.with(|plan| plan.allows_subscribe_links && plan.reached().next().is_some());
  let is_forbidden = move || plan.with(|plan| plan.is_caldav_forbidden);
  let check = move || -> Result<Request, FieldErrors> {
    let default_name = i18n.t("calendar-default-name");
    let plan = plan.get_untracked();
    let result = match making.get_untracked() {
      Making::SubscribeLink => plan
        .reached()
        .next()
        .map(|calendar| {
          subscribe_link_request(&name.get_untracked(), calendar, &default_name).map(Request::Link)
        })
        .unwrap_or(Err(vec![ConnectProblem::NoCalendars])),
      Making::AppPassword => {
        let mode = if is_read_only.get_untracked() {
          CalendarAccessMode::Read
        } else {
          CalendarAccessMode::ReadWrite
        };
        app_password_request(&name.get_untracked(), mode, &plan, &default_name).map(Request::Password)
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
    if plan.with_untracked(|plan| plan.needing_notice().next().is_some()) {
      step.set(Step::Notice(request));
    } else {
      go.run(request);
    }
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
      </Show>
      <div
        class="field cal-connect-calendars"
        id=CALENDARS_ID
        role="group"
        tabindex="-1"
        aria-labelledby="cal-connect-calendars-label"
        aria-invalid=errors.invalid(CALENDARS_ID)
        aria-describedby=errors.described(CALENDARS_ID)
      >
        <span class="field-label" id="cal-connect-calendars-label">{move || i18n.t("calendar-connect-calendars")}</span>
        <CalendarGroups plan=plan />
        <FieldError errors=errors field=CALENDARS_ID />
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
        <button type="submit" class="btn btn-primary" prop:disabled=is_forbidden>
          {move || i18n.t(if making.get() == Making::SubscribeLink { "calendar-connect-make-link" } else { "calendar-connect-make" })}
        </button>
      </footer>
    </form>
  }
}

/// The calendars the password reaches, those switched to readable for it, and those it can't
/// reach with the reason.
#[component]
fn CalendarGroups(plan: Memo<ConnectPlan>) -> impl IntoView {
  let i18n = use_i18n();
  let group = move |pick: fn(&ConnectCalendar) -> bool| {
    Memo::new(move |_| {
      plan.with(|plan| {
        plan
          .calendars
          .iter()
          .filter(|calendar| pick(calendar))
          .cloned()
          .collect::<Vec<_>>()
      })
    })
  };
  let included = group(|calendar| calendar.standing == CaldavStanding::Included);
  let switched = group(ConnectCalendar::is_to_switch);
  let left_out =
    group(|calendar| !calendar.is_reached() && matches!(calendar.standing, CaldavStanding::Encrypted { .. }));
  let not_allowed = group(|calendar| calendar.standing == CaldavStanding::NotAllowed);
  let list = move |calendars: Memo<Vec<ConnectCalendar>>, icon: IconName, is_left_out: bool| {
    view! {
      <ul class="cal-connect-list" class:is-left-out=is_left_out>
        <For each=move || calendars.get() key=|calendar| calendar.calendar_id let:calendar>
          <li><Icon name=icon /><CalendarName calendar=calendar /></li>
        </For>
      </ul>
    }
  };
  view! {
    <Show when=move || included.with(Vec::is_empty) && switched.with(Vec::is_empty) fallback=|| ()>
      <p class="muted-text small">{move || i18n.t("calendar-connect-none-included")}</p>
    </Show>
    {list(included, IconName::Check, false)}
    <Show when=move || !switched.with(Vec::is_empty) fallback=|| ()>
      <p class="small cal-connect-left-out">
        <Icon name=IconName::Eye />
        <span>{move || i18n.t("calendar-connect-switched")}</span>
      </p>
      {list(switched, IconName::Check, false)}
    </Show>
    <Show when=move || !left_out.with(Vec::is_empty) fallback=|| ()>
      <p class="small cal-connect-left-out">
        <Icon name=IconName::Lock />
        <span>{move || i18n.t("calendar-connect-encrypted")}</span>
      </p>
      {list(left_out, IconName::Lock, true)}
    </Show>
    <Show when=move || !not_allowed.with(Vec::is_empty) fallback=|| ()>
      <p class="small cal-connect-left-out">
        <Icon name=IconName::Shield />
        <span>{move || i18n.t("calendar-connect-not-allowed")}</span>
      </p>
      {list(not_allowed, IconName::Shield, true)}
    </Show>
  }
}

/// The one-time notice per encrypted calendar (docs/calendar.md §7.2): it becomes readable by the
/// server from now on; for a team calendar, for everyone in it. The facts of §5.1 under "More".
#[component]
fn NoticeView(
  plan: Memo<ConnectPlan>,
  request: Arc<Request>,
  step: RwSignal<Step>,
  go: Callback<Arc<Request>>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let calendars: Vec<ConnectCalendar> = plan.with_untracked(|plan| plan.needing_notice().cloned().collect());
  let request = StoredValue::new(request);
  view! {
    <div class="modal-body cal-connect" role="alertdialog" aria-labelledby="cal-connect-title">
      {calendars
        .into_iter()
        .map(|calendar| {
          let is_team = calendar.scope != CalendarScope::Personal;
          let name = connect_calendar_label(state, i18n, &calendar);
          view! {
            <div class="cal-connect-notice">
              <p>{move || i18n.t_with("calendar-connect-notice", &[("name", name.as_str())])}</p>
              {is_team.then(|| view! { <p>{move || i18n.t("calendar-connect-notice-team")}</p> })}
            </div>
          }
        })
        .collect_view()}
      <details class="cal-connect-more">
        <summary>{move || i18n.t("calendar-connect-notice-more")}</summary>
        <p class="small">{move || i18n.t("calendar-readable-consequences")}</p>
      </details>
    </div>
    <footer class="modal-foot">
      <span class="grow"></span>
      <button type="button" class="btn" on:click=move |_| step.set(Step::Form)>{move || i18n.t("calendar-connect-back")}</button>
      <button type="button" class="btn btn-primary" data-autofocus on:click=move |_| go.run(request.get_value())>
        {move || i18n.t("calendar-connect-notice-confirm")}
      </button>
    </footer>
  }
}

/// While the calendars are switched and the password is made: what is happening, and a way back.
#[component]
fn SwitchingView(plan: Memo<ConnectPlan>, step: RwSignal<Step>) -> impl IntoView {
  let i18n = use_i18n();
  let key = move || {
    if plan.with(ConnectPlan::is_ready) {
      "calendar-connect-making"
    } else {
      "calendar-connect-switching"
    }
  };
  view! {
    <div class="modal-body cal-connect">
      <p role="status"><span class="spinner" aria-hidden="true"></span>" "{move || i18n.t(key())}</p>
    </div>
    <footer class="modal-foot">
      <span class="grow"></span>
      <button type="button" class="btn" on:click=move |_| step.set(Step::Form)>{move || i18n.t("cancel")}</button>
    </footer>
  }
}

/// Sends the request: the password or link, with its secret.
async fn send(hub: CalendarAccessHub, request: &Request) -> Result<Made, crate::feedback::ActionFailure> {
  let (created, calendars) = match request {
    Request::Password(request) => {
      let calendars = request.calendars.iter().map(|scope| scope.calendar_id).collect();
      (hub.create_app_password(request).await, calendars)
    },
    Request::Link(request) => (
      hub.create_subscribe_link(request).await,
      vec![request.calendar.calendar_id],
    ),
  };
  created
    .map(|created| Made::of(created, calendars))
    .map_err(|error| error.to_failure())
}

#[component]
fn CalendarName(calendar: ConnectCalendar) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let text = connect_calendar_label(state, i18n, &calendar);
  view! { <span class="grow" translate="no">{text}</span> }
}

/// The password, shown once, with what each app needs.
#[component]
fn MadeView(made: Made) -> impl IntoView {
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
      let name = state
        .read(|backend| backend.calendars())
        .into_iter()
        .find(|calendar| calendar.id == url.calendar_id)
        .map(|calendar| crate::components::calendar_view::calendar_label(state, i18n, &calendar))
        .unwrap_or_default();
      (name, url.url.clone())
    })
    .collect();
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
