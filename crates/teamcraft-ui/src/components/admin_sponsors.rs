//! Giving guests a new sponsor in the admin console (admin.md §3.2.2, issue #212): one row per space
//! and former sponsor with a choice of who takes over. The guests overview, "Deactivate" and "Delete
//! account" show the same rows.

use std::collections::HashMap;

use leptos::prelude::*;
use teamcraft_proto::{
  GuestHandoverSelection, GuestSponsorshipResponse, HandOverGuestsRequest, SpaceId, SponsorCandidateResponse,
  UserId,
};

use crate::components::admin_console::ListCutNotice;
use crate::components::admin_save::refusal_text;
use crate::components::guest_notice::sponsored_text;
use crate::components::pending_button::PendingButton;
use crate::components::workspace_dialogs::Dialog;
use crate::feedback::PendingAction;
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::use_i18n;
use crate::state::{AppState, Overlay, use_app_state};

const DEACTIVATE_FORM_ID: &str = "deactivate-user-form";
const LEFT_BEHIND_FORM_ID: &str = "left-behind-guests";

/// Handovers ready to send.
pub type Handovers = Vec<(SpaceId, HandOverGuestsRequest)>;

/// Guests of one space that get one new sponsor together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoverGroup {
  /// The `<select>`'s element id, unique on the page.
  pub field_id: String,
  pub space: SpaceId,
  pub space_name: String,
  pub selection: GuestHandoverSelection,
  /// Whose guests they were, where that differs from row to row.
  pub maybe_previous: Option<String>,
  pub guest_count: u32,
  pub invitation_count: u32,
  pub can_hand_over: bool,
}

/// Whether a row may be left without a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoverChoice {
  Required,
  /// These guests stay without a sponsor until somebody names one.
  Optional,
}

/// The rows' choices and errors: `Copy`, owned by the form that shows them.
#[derive(Clone, Copy)]
pub struct HandoverForm {
  picks: RwSignal<HashMap<String, String>>,
  errors: FormErrors,
  choice: HandoverChoice,
  /// Not offered: whose account is about to go.
  maybe_leaving: Option<UserId>,
}

impl HandoverGroup {
  /// Everything one sponsor is responsible for in a space. `prefix` keeps the field ids of two
  /// lists on one page apart.
  pub fn of_sponsorship(prefix: &str, entry: GuestSponsorshipResponse) -> Self {
    let maybe_sponsor = entry.maybe_sponsor.as_ref().map(|sponsor| sponsor.id);
    let from = maybe_sponsor.map_or_else(|| "none".to_owned(), |sponsor| sponsor.to_string());
    Self {
      field_id: format!("{prefix}-{}-{from}", entry.space_id),
      space: entry.space_id,
      space_name: entry.space_name,
      selection: GuestHandoverSelection::AllOf {
        maybe_sponsor_user_id: maybe_sponsor,
      },
      maybe_previous: entry
        .maybe_sponsor
        .filter(|sponsor| !sponsor.is_deleted)
        .map(|sponsor| sponsor.display_name),
      guest_count: entry.guest_count,
      invitation_count: entry.invitation_count,
      can_hand_over: entry.can_hand_over,
    }
  }
}

impl HandoverForm {
  pub fn new(choice: HandoverChoice, maybe_leaving: Option<UserId>) -> Self {
    Self {
      picks: RwSignal::new(HashMap::new()),
      errors: FormErrors::new(),
      choice,
      maybe_leaving,
    }
  }

  /// The chosen handovers, or `None` after showing what is missing inside `container_id`.
  pub fn submit(
    &self,
    state: AppState,
    container_id: &'static str,
    groups: &[HandoverGroup],
    message: String,
  ) -> Option<Handovers> {
    match self.decide(state, groups, &message) {
      Ok(handovers) => Some(handovers),
      Err(found) => {
        self.errors.refuse(container_id, found);
        None
      },
    }
  }

  fn decide(
    &self,
    state: AppState,
    groups: &[HandoverGroup],
    message: &str,
  ) -> Result<Handovers, FieldErrors> {
    self.picks.with_untracked(|picks| {
      chosen_handovers(groups, picks, self.choice, message, &|space| {
        self.candidates(state, space).unwrap_or_default()
      })
    })
  }

  /// Who is offered in a space; `None` while the list loads or couldn't be read.
  fn candidates(&self, state: AppState, space: SpaceId) -> Option<Vec<SponsorCandidateResponse>> {
    let mut listed = state
      .read(|backend| backend.sponsor_candidates(space))?
      .ok()?
      .candidates;
    listed.retain(|candidate| Some(candidate.user_id) != self.maybe_leaving);
    Some(listed)
  }
}

/// What the picks ask for, or an error at each row without a usable choice. A pick that isn't
/// offered any more (the person left meanwhile) is none, also where a choice is optional.
fn chosen_handovers(
  groups: &[HandoverGroup],
  picks: &HashMap<String, String>,
  choice: HandoverChoice,
  message: &str,
  candidates: &dyn Fn(SpaceId) -> Vec<SponsorCandidateResponse>,
) -> Result<Handovers, FieldErrors> {
  let mut handovers = Vec::new();
  let mut found = FieldErrors::default();
  for group in groups {
    let picked = picks.get(&group.field_id).map_or("", String::as_str);
    if picked.is_empty() && choice == HandoverChoice::Optional {
      continue;
    }
    let maybe_sponsor = candidates(group.space)
      .into_iter()
      .find(|candidate| group.can_hand_over && candidate.user_id.to_string() == picked);
    match maybe_sponsor {
      Some(sponsor) => handovers.push((
        group.space,
        HandOverGuestsRequest {
          sponsor_user_id: sponsor.user_id,
          selection: group.selection.clone(),
        },
      )),
      None => found.push(group.field_id.clone(), message),
    }
  }
  if found.is_empty() {
    Ok(handovers)
  } else {
    Err(found)
  }
}

/// The rows of `groups`, one choice each.
#[component]
pub fn HandoverRows(#[prop(into)] groups: Signal<Vec<HandoverGroup>>, form: HandoverForm) -> impl IntoView {
  view! {
    <ul class="last-admin-list">
      <For
        each=move || groups.get()
        key=|group| (group.field_id.clone(), group.guest_count, group.invitation_count, group.can_hand_over)
        let:group
      >
        <HandoverRow group=group groups=groups form=form />
      </For>
    </ul>
  }
}

#[component]
fn HandoverRow(
  group: HandoverGroup,
  groups: Signal<Vec<HandoverGroup>>,
  form: HandoverForm,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let HandoverForm { picks, errors, .. } = form;
  let space = group.space;
  let field_id = group.field_id.clone();
  let hint_id = format!("{field_id}-hint");
  let can_hand_over = group.can_hand_over;
  // Asked for only where the choice is this admin's.
  let listed = Memo::new(move |_| {
    can_hand_over
      .then(|| state.read(|backend| backend.sponsor_candidates(space)))
      .flatten()
  });
  let candidates = Memo::new(move |_| {
    listed.track();
    can_hand_over
      .then(|| form.candidates(state, space))
      .flatten()
      .unwrap_or_default()
  });
  let hint = {
    let previous = group.maybe_previous.clone();
    let (guests, invitations) = (group.guest_count, group.invitation_count);
    move || {
      let mut parts = vec![sponsored_text(i18n, guests, invitations)];
      if let Some(name) = &previous {
        parts.push(i18n.t_with("admin-sponsor-previous", &[("name", name)]));
      }
      let maybe_note = match listed.get() {
        _ if !can_hand_over => Some(i18n.t("admin-sponsor-not-allowed")),
        None => Some(i18n.t("admin-sponsor-loading")),
        Some(Err(detail)) => Some(refusal_text(i18n, Some(detail))),
        Some(Ok(_)) if candidates.with(Vec::is_empty) => Some(i18n.t("admin-sponsor-nobody")),
        Some(Ok(list)) => list.has_more.then(|| i18n.t("admin-sponsor-cut")),
      };
      parts.extend(maybe_note);
      parts.join(" · ")
    }
  };
  let described = {
    let hint_id = hint_id.clone();
    let error = errors.described(field_id.clone());
    move || match error() {
      Some(error_id) => format!("{error_id} {hint_id}"),
      None => hint_id.clone(),
    }
  };
  let picked = {
    let field_id = field_id.clone();
    move || picks.with(|picks| picks.get(&field_id).cloned().unwrap_or_default())
  };
  let on_change = {
    let field_id = field_id.clone();
    move |event| {
      let value = event_target_value(&event);
      picks.update(|picks| drop(picks.insert(field_id.clone(), value)));
      let message = i18n.t("admin-sponsor-choose-error");
      let found = form
        .decide(state, &groups.get_untracked(), &message)
        .err()
        .unwrap_or_default();
      errors.follow(found);
    }
  };
  let empty_key = match form.choice {
    HandoverChoice::Required => "admin-sponsor-choose",
    HandoverChoice::Optional => "admin-sponsor-later",
  };
  view! {
    <li class="last-admin-row handover-row">
      <label for=field_id.clone() class="last-admin-name" translate="no">{group.space_name.clone()}</label>
      <p id=hint_id class="muted-text small">{hint}</p>
      <select
        id=field_id.clone()
        class="input"
        prop:disabled=move || candidates.with(Vec::is_empty)
        aria-invalid=errors.invalid(field_id.clone())
        aria-describedby=described
        on:change=on_change
      >
        <option value="">{move || i18n.t(empty_key)}</option>
        <For each=move || candidates.get() key=|candidate| candidate.user_id let:candidate>
          {
            let value = candidate.user_id.to_string();
            let is_picked = {
              let (picked, value) = (picked.clone(), value.clone());
              move || picked() == value
            };
            view! {
              <option value=value prop:selected=is_picked translate="no">{candidate.display_name.clone()}</option>
            }
          }
        </For>
      </select>
      <FieldError errors=errors field=field_id />
    </li>
  }
}

/// "Alex is responsible for guests", in the dialogs that take an account away: who takes over, by
/// space. Nothing while the person sponsors nobody.
#[component]
pub fn LeavingSponsor(
  user: UserId,
  name: String,
  groups: Signal<Vec<HandoverGroup>>,
  form: HandoverForm,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let answer = Memo::new(move |_| state.read(|backend| backend.guest_sponsorships(Some(user))));
  let has_more =
    Signal::derive(move || answer.with(|answer| matches!(answer, Some(Ok(list)) if list.has_more)));
  view! {
    {move || match answer.get() {
      None => view! { <p class="muted-text small" role="status">{i18n.t("admin-sponsor-checking")}</p> }.into_any(),
      // An account can still go: its guests show up without a sponsor.
      Some(Err(detail)) => view! {
        <p class="auth-alert" role="alert">
          {i18n.t("admin-sponsor-unknown")} " " {refusal_text(i18n, Some(detail))}
        </p>
      }
      .into_any(),
      Some(Ok(_)) => ().into_any(),
    }}
    <Show when=move || !groups.with(Vec::is_empty) fallback=|| ()>
      <section class="last-admin-channels" aria-labelledby="leaving-sponsor-title">
        <h4 id="leaving-sponsor-title" class="detail-heading">
          {
            let name = name.clone();
            move || i18n.t_with("admin-sponsor-leaving-title", &[("name", &name)])
          }
        </h4>
        <p class="muted-text small">{move || i18n.t("admin-sponsor-leaving-hint")}</p>
        <HandoverRows groups=groups form=form />
        <ListCutNotice is_cut=has_more />
      </section>
    </Show>
  }
}

/// What `user` is responsible for, as rows for [`LeavingSponsor`].
pub fn leaving_groups(state: AppState, user: UserId) -> Signal<Vec<HandoverGroup>> {
  Memo::new(
    move |_| match state.read(|backend| backend.guest_sponsorships(Some(user))) {
      Some(Ok(list)) => list
        .sponsorships
        .into_iter()
        .map(|entry| HandoverGroup {
          // The dialog is about one person: no need to name them in every row.
          maybe_previous: None,
          ..HandoverGroup::of_sponsorship("leaving-sponsor", entry)
        })
        .collect(),
      _ => Vec::new(),
    },
  )
  .into()
}

/// "Deactivate" for somebody who is responsible for guests: says so and offers to hand them over
/// first. The handovers and the deactivation are one step; after a refusal nobody is deactivated
/// and the dialog stays open.
#[component]
pub fn DeactivateSponsorDialog(user: UserId, name: String) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let pending = PendingAction::new();
  let form = HandoverForm::new(HandoverChoice::Optional, Some(user));
  state.read(|backend| backend.forget_guest_sponsorships(Some(user)));
  let groups = leaving_groups(state, user);
  let is_checking =
    Signal::derive(move || state.read(|backend| backend.guest_sponsorships(Some(user)).is_none()));
  let what_name = name.clone();
  view! {
    <Dialog title_key="admin-deactivate-title" class="modal-small">
      <div id=DEACTIVATE_FORM_ID>
        <p>{move || i18n.t_with("admin-deactivate-what", &[("name", &what_name)])}</p>
        <LeavingSponsor user=user name=name groups=groups form=form />
      </div>
      <footer class="modal-foot">
        <span class="grow"></span>
        <button type="button" class="btn" data-autofocus on:click=move |_| state.close_overlay()>
          {move || i18n.t("cancel")}
        </button>
        <PendingButton
          pending=pending
          class="btn btn-danger"
          is_disabled=is_checking
          on_click=move |_| {
            let message = i18n.t("admin-sponsor-choose-error");
            let Some(handovers) = form.submit(state, DEACTIVATE_FORM_ID, &groups.get_untracked(), message) else {
              return;
            };
            pending.run_with(
              || state.write(|backend| backend.hand_over_guests(handovers, Some(user))),
              move |maybe_failure| {
                if maybe_failure.is_some() {
                  // Some may be handed over now, or somebody else was faster: what is left.
                  state.try_read(|backend| backend.forget_guest_sponsorships(Some(user)));
                } else if state.overlay.try_get_untracked() == Some(Overlay::DeactivateUser(user)) {
                  state.close_overlay();
                }
              },
            );
          }
        >
          {move || i18n.t("admin-deactivate-confirm")}
        </PendingButton>
      </footer>
    </Dialog>
  }
}

/// Above the list of guests without a sponsor: everything former sponsors left behind, their open
/// invitations too, to hand over space by space.
#[component]
pub fn LeftBehindGuests() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let pending = PendingAction::new();
  let form = HandoverForm::new(HandoverChoice::Optional, None);
  let answer = Memo::new(move |_| state.read(|backend| backend.guest_sponsorships(None)));
  let groups: Signal<Vec<HandoverGroup>> = Memo::new(move |_| match answer.get() {
    Some(Ok(list)) => list
      .sponsorships
      .into_iter()
      .map(|entry| HandoverGroup::of_sponsorship("left-behind", entry))
      .collect(),
    _ => Vec::new(),
  })
  .into();
  let has_more =
    Signal::derive(move || answer.with(|answer| matches!(answer, Some(Ok(list)) if list.has_more)));
  let has_picks = Signal::derive(move || {
    form
      .picks
      .with(|picks| picks.values().any(|pick| !pick.is_empty()))
  });
  view! {
    <Show when=move || !groups.with(Vec::is_empty) fallback=|| ()>
      <section id=LEFT_BEHIND_FORM_ID class="last-admin-channels" aria-labelledby="left-behind-title">
        <h4 id="left-behind-title" class="detail-heading">{move || i18n.t("admin-sponsor-left-title")}</h4>
        <p class="muted-text small">{move || i18n.t("admin-sponsor-left-hint")}</p>
        <HandoverRows groups=groups form=form />
        <ListCutNotice is_cut=has_more />
        <div class="handover-actions">
          <PendingButton
            pending=pending
            class="btn btn-primary"
            is_disabled=Signal::derive(move || !has_picks.get())
            on_click=move |_| {
              let message = i18n.t("admin-sponsor-choose-error");
              let Some(handovers) = form.submit(state, LEFT_BEHIND_FORM_ID, &groups.get_untracked(), message) else {
                return;
              };
              pending.run_with(
                || state.write(|backend| backend.hand_over_guests(handovers, None)),
                move |maybe_failure| {
                  if maybe_failure.is_none() {
                    let _ = form.picks.try_update(HashMap::clear);
                  }
                  state.try_read(|backend| backend.forget_guest_sponsorships(None));
                },
              );
            }
          >
            {move || i18n.t("admin-sponsor-assign")}
          </PendingButton>
        </div>
      </section>
    </Show>
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_optional_row_without_a_choice_is_left_and_a_required_one_is_marked() {
    let groups = [group("a", 1, true), group("b", 2, true)];
    let picks = HashMap::from([("a".to_owned(), "11".to_owned())]);
    let chosen = decide(&groups, &picks, HandoverChoice::Optional).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].0, groups[0].space);
    assert_eq!(chosen[0].1.sponsor_user_id.to_string(), "11");
    assert_eq!(chosen[0].1.selection, groups[0].selection);

    let found = decide(&groups, &picks, HandoverChoice::Required).unwrap_err();
    assert_eq!(found.first_field(), Some("b"));
    assert!(!found.is_invalid("a"));
  }

  /// Dropping such a pick silently would deactivate the sponsor without the handover.
  #[test]
  fn a_choice_that_is_not_offered_any_more_is_an_error_even_where_optional() {
    let picks = HashMap::from([("a".to_owned(), "99".to_owned())]);
    assert!(decide(&[group("a", 1, true)], &picks, HandoverChoice::Optional).is_err());
    let picks = HashMap::from([("a".to_owned(), "11".to_owned())]);
    assert!(decide(&[group("a", 1, false)], &picks, HandoverChoice::Optional).is_err());
  }

  #[test]
  fn former_sponsors_of_one_space_have_rows_of_their_own() {
    let entry = |sponsor: serde_json::Value| -> GuestSponsorshipResponse {
      serde_json::from_value(serde_json::json!({
        "space_id": "1", "space_name": "Project A", "guest_count": 1, "invitation_count": 0,
        "can_hand_over": true, "sponsor": sponsor,
      }))
      .unwrap()
    };
    let nobody = HandoverGroup::of_sponsorship("left", entry(serde_json::Value::Null));
    let person = serde_json::json!({"id": "7", "display_name": "Alex", "kind": "member"});
    let former = HandoverGroup::of_sponsorship("left", entry(person));
    assert_ne!(nobody.field_id, former.field_id);
    assert_eq!(former.maybe_previous.as_deref(), Some("Alex"));
    assert_eq!(
      nobody.selection,
      GuestHandoverSelection::AllOf {
        maybe_sponsor_user_id: None
      }
    );
  }

  fn decide(
    groups: &[HandoverGroup],
    picks: &HashMap<String, String>,
    choice: HandoverChoice,
  ) -> Result<Handovers, FieldErrors> {
    chosen_handovers(groups, picks, choice, "choose", &|_| {
      vec![SponsorCandidateResponse {
        user_id: "11".parse().unwrap(),
        display_name: "Robin".into(),
      }]
    })
  }

  fn group(field_id: &str, space: i64, can_hand_over: bool) -> HandoverGroup {
    HandoverGroup {
      field_id: field_id.to_owned(),
      space: space.to_string().parse().unwrap(),
      space_name: "Project A".into(),
      selection: GuestHandoverSelection::AllOf {
        maybe_sponsor_user_id: None,
      },
      maybe_previous: None,
      guest_count: 1,
      invitation_count: 0,
      can_hand_over,
    }
  }
}
