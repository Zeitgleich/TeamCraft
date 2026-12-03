//! Managing the workspace: new spaces and channels, the channel browser, and channel and space
//! settings (rename, picture and color, categories, privacy conversion, archive). Browsing spaces and
//! inviting people live in `space_invites`. The core and server decide what the user may do; these
//! dialogs only collect the choices.

use leptos::prelude::*;
use leptos::task::spawn_local;
use teamcraft_client_api::actions::{
  BrowsableChannel, BrowseJoin, CategoryChoice, CategoryInfo, ChannelChanges, NewChannel, NewSpace,
  SpaceChanges,
};
use teamcraft_client_api::model::{
  AppointerAuthority, ChannelMember, ChannelRole, ChannelRolesReview, RoleKeyMark,
};
use teamcraft_client_api::role_review::{
  RoleReviewRefusal, RoleReviewRow, dropped_role_names, has_review_changed, review_asker_names,
  role_review_refusal, role_review_rows,
};
use teamcraft_client_api::role_rules::{
  RoleTarget, SpaceStanding, assignable_roles, can_manage_channel_roles,
};
use teamcraft_proto::channel_name::{ChannelNameError, checked_channel_name};
use teamcraft_proto::{CategoryId, ErrorCode, HistoryPolicy, IdempotencyKey, Permission};
use wasm_bindgen::JsCast;

use crate::anchor_marks::{self, delete_name_note};
use crate::channel_access::ChannelAccess;
use crate::channel_policy::{ChannelPolicyHub, check_retention_field, parse_retention};
use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::channel_integrations::ChannelIntegrations;
use crate::components::composer_commands::left_text;
use crate::components::icons::{Icon, IconName};
use crate::components::image_crop_dialog::{
  CropTarget, CropUpload, ImageCropDialog, allow_image_drop, dropped_file,
};
use crate::components::join_requests::ChannelJoinRequests;
use crate::components::modal::Modal;
use crate::components::pending_button::PendingButton;
use crate::components::roster_banner::{current_standing, unsigned_reason};
use crate::components::section_tabs::{Section, SectionTabs};
use crate::components::space_deletion_list::SpaceDeletionList;
use crate::components::space_tile::SpaceTile;
use crate::components::strict_channel::ChannelStrictSection;
use crate::feedback::{PendingAction, failure_message};
use crate::form_errors::{FieldError, FieldErrors, FormErrors};
use crate::i18n::{I18n, use_i18n};
use crate::image_crop::check_pick;
use crate::model::{
  ConversationId, ConversationKind, JoinPolicy, Space, SpaceId, SpaceMember, SpaceRole, SpaceRoster, User,
  UserId, hue_from_hex,
};
use crate::reactive::SetIfAlive;
use crate::space_images::{ImageOwner, use_space_images};
use crate::state::{AppState, Overlay, use_app_state};

/// What the color picker shows for a space without a color of its own.
const DEFAULT_SPACE_COLOR: &str = "#3b5fa0";
const NEW_CATEGORY_ID: &str = "ss-new-category";
const RETENTION_FORM_ID: &str = "cs-retention";
const RETENTION_DAYS_ID: &str = "cs-retention-days";
const RETENTION_MESSAGES_ID: &str = "cs-retention-messages";

/// The color picker's state: untouched, a picked color, or back to the derived default.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ColorChoice {
  Unchanged,
  Set(String),
  Default,
}

/// Which picture the settings preview shows: the store's, or the result of an upload or removal
/// that the store hasn't caught up with yet.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ShownImage {
  FromStore,
  Uploaded(String),
  Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageStatus {
  Idle,
  Busy,
  /// The i18n key of the message.
  Failed(&'static str),
  /// A neutral note (the i18n key), e.g. that the demo keeps no pictures.
  Note(&'static str),
}

/// How the history choice of a new channel is picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryChoice {
  WorkspaceDefault,
  FromJoin,
  Full,
}

impl HistoryChoice {
  fn policy(self) -> Option<HistoryPolicy> {
    match self {
      Self::WorkspaceDefault => None,
      Self::FromJoin => Some(HistoryPolicy::FromJoin),
      Self::Full => Some(HistoryPolicy::Full),
    }
  }

  fn from_value(value: &str) -> Self {
    match value {
      "from_join" => Self::FromJoin,
      "full" => Self::Full,
      _ => Self::WorkspaceDefault,
    }
  }
}

impl ColorChoice {
  /// The `maybe_color` of the update: nothing, the color, or an empty string that clears it.
  fn change(self) -> Option<String> {
    match self {
      Self::Unchanged => None,
      Self::Set(hex) => hue_from_hex(&hex).map(|_| hex),
      Self::Default => Some(String::new()),
    }
  }
}

impl ShownImage {
  fn after(maybe_image: &Option<teamcraft_proto::SpaceImage>) -> Self {
    match maybe_image {
      Some(image) => Self::Uploaded(image.version.clone()),
      None => Self::Removed,
    }
  }

  fn version(&self, maybe_stored: Option<&str>) -> Option<String> {
    match self {
      Self::FromStore => maybe_stored.map(str::to_owned),
      Self::Uploaded(version) => Some(version.clone()),
      Self::Removed => None,
    }
  }
}

/// Dialog frame: title, close button, scrolling body.
#[component]
pub(crate) fn Dialog(
  title_key: &'static str,
  #[prop(optional, into)] class: &'static str,
  children: Children,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  view! {
    <Modal labelled_by="ws-dialog-title" class=class>
      <header class="modal-head">
        <h2 id="ws-dialog-title">{move || i18n.t(title_key)}</h2>
        <button type="button" class="icon-btn" aria-label=move || i18n.t("close") title=move || i18n.t("close") on:click=move |_| state.close_overlay()>
          <Icon name=IconName::Close />
        </button>
      </header>
      <div class="modal-body">{children()}</div>
    </Modal>
  }
}

/// The error of a required name field: none once it has text.
fn name_errors(i18n: I18n, field_id: &'static str, name: &str) -> FieldErrors {
  let mut found = FieldErrors::new();
  if name.trim().is_empty() {
    found.push(field_id, i18n.t("form-error-name"));
  }
  found
}

/// A channel's name keeps the rules every client checks (e2ee.md §4.6.5): no bidi, control or
/// invisible characters. The core brings it to NFC; a name that breaks them is said at the field.
fn channel_name_errors(i18n: I18n, field_id: &'static str, name: &str) -> FieldErrors {
  let mut found = FieldErrors::new();
  let maybe_key = match checked_channel_name(name) {
    Ok(_) => None,
    Err(ChannelNameError::Empty) => Some("form-error-name"),
    Err(ChannelNameError::BidiControl) => Some("channel-name-error-bidi"),
    Err(ChannelNameError::ControlCharacter) => Some("channel-name-error-control"),
    Err(ChannelNameError::InvisibleCharacter) => Some("channel-name-error-invisible"),
  };
  if let Some(key) = maybe_key {
    found.push(field_id, i18n.t(key));
  }
  found
}

fn non_empty(text: &str) -> Option<String> {
  let trimmed = text.trim();
  (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[component]
pub fn NewSpaceDialog() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let name = RwSignal::new(String::new());
  let description = RwSignal::new(String::new());
  let is_open = RwSignal::new(true);
  let errors = FormErrors::new();
  Effect::new(move |_| errors.follow(name_errors(i18n, "space-name", &name.get())));
  // One key per opened dialog: every submit of it is the same user action.
  let key = IdempotencyKey::random();
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let Some(name) = non_empty(&name.get_untracked()) else {
      errors.refuse("space-new-form", name_errors(i18n, "space-name", ""));
      return;
    };
    state.close_overlay();
    state.create_space(NewSpace {
      name,
      maybe_description: non_empty(&description.get_untracked()),
      is_open: is_open.get_untracked(),
      maybe_idempotency_key: Some(key),
    });
  };
  view! {
    <Dialog title_key="space-new-title" class="modal-small">
      <form id="space-new-form" on:submit=submit>
        <label for="space-name">{move || i18n.t("space-name")}</label>
        <input id="space-name" class="input" data-autofocus aria-required="true" maxlength="80"
          aria-invalid=errors.invalid("space-name") aria-describedby=errors.described("space-name")
          prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
        <FieldError errors=errors field="space-name" />
        <label for="space-description">{move || i18n.t("space-description")}</label>
        <textarea id="space-description" class="input" rows="2" prop:value=move || description.get() on:input=move |ev| description.set(event_target_value(&ev))></textarea>
        <label class="check-row">
          <input type="checkbox" prop:checked=move || is_open.get() on:change=move |ev| is_open.set(event_target_checked(&ev)) />
          <span>{move || i18n.t("space-open")}</span>
        </label>
        <footer class="modal-foot">
          <span class="grow"></span>
          <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
          <button type="submit" class="btn btn-primary">{move || i18n.t("create")}</button>
        </footer>
      </form>
    </Dialog>
  }
}

#[component]
pub fn NewChannelDialog(space: SpaceId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let name = RwSignal::new(String::new());
  let topic = RwSignal::new(String::new());
  let is_private = RwSignal::new(false);
  let is_integration = RwSignal::new(false);
  let category = RwSignal::new(String::new());
  let history = RwSignal::new(HistoryChoice::WorkspaceDefault);
  let categories = Memo::new(move |_| state.read(|backend| backend.categories(space)));
  let errors = FormErrors::new();
  Effect::new(move |_| errors.follow(channel_name_errors(i18n, "channel-name", &name.get())));
  // One key per opened dialog: every submit of it is the same user action.
  let key = IdempotencyKey::random();
  let submit = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let found = channel_name_errors(i18n, "channel-name", &name.get_untracked());
    if !found.is_empty() {
      errors.refuse("channel-new-form", found);
      return;
    }
    let Some(name) = non_empty(&name.get_untracked()) else {
      return;
    };
    let maybe_category = category
      .get_untracked()
      .parse::<CategoryId>()
      .ok()
      .filter(|_| !category.get_untracked().is_empty());
    state.close_overlay();
    state.create_channel(NewChannel {
      space,
      name,
      // A log channel carries machine output and stays private.
      is_private: is_private.get_untracked() || is_integration.get_untracked(),
      maybe_topic: non_empty(&topic.get_untracked()),
      maybe_category,
      maybe_history: history.get_untracked().policy(),
      is_integration: is_integration.get_untracked(),
      maybe_idempotency_key: Some(key),
    });
  };
  view! {
    <Dialog title_key="channel-new-title" class="modal-small">
      <form id="channel-new-form" on:submit=submit>
        <label for="channel-name">{move || i18n.t("channel-name")}</label>
        <input id="channel-name" class="input" data-autofocus aria-required="true" maxlength="80"
          aria-invalid=errors.invalid("channel-name") aria-describedby=errors.described("channel-name")
          prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
        <FieldError errors=errors field="channel-name" />
        <label for="channel-topic">{move || i18n.t("channel-topic")}</label>
        <input id="channel-topic" class="input" maxlength="250" prop:value=move || topic.get() on:input=move |ev| topic.set(event_target_value(&ev)) />
        <label for="channel-kind">{move || i18n.t("channel-kind")}</label>
        <select id="channel-kind" class="input" on:change=move |ev| is_integration.set(event_target_value(&ev) == "log")>
          <option value="normal">{move || i18n.t("channel-mode-normal")}</option>
          <option value="log">{move || i18n.t("channel-mode-log")}</option>
        </select>
        <p class="hint">{move || if is_integration.get() { i18n.t("channel-mode-log-hint") } else { i18n.t("channel-mode-normal-hint") }}</p>
        <label class="check-row">
          <input type="checkbox" prop:checked=move || is_private.get() || is_integration.get() prop:disabled=move || is_integration.get() on:change=move |ev| is_private.set(event_target_checked(&ev)) />
          <span>{move || i18n.t("channel-private")}</span>
        </label>
        <label for="channel-category">{move || i18n.t("channel-category")}</label>
        <select id="channel-category" class="input" on:change=move |ev| category.set(event_target_value(&ev))>
          <option value="">{move || i18n.t("channel-uncategorized")}</option>
          <For each=move || categories.get() key=|category| category.id let:category>
            <option value=category.id.to_string() translate="no">{category.name.clone()}</option>
          </For>
        </select>
        <label for="channel-history">{move || i18n.t("channel-history")}</label>
        <select id="channel-history" class="input" on:change=move |ev| history.set(HistoryChoice::from_value(&event_target_value(&ev)))>
          <option value="">{move || i18n.t("history-default")}</option>
          <option value="from_join">{move || i18n.t("history-from-join")}</option>
          <option value="full">{move || i18n.t("history-full")}</option>
        </select>
        <footer class="modal-foot">
          <span class="grow"></span>
          <button type="button" class="btn" on:click=move |_| state.close_overlay()>{move || i18n.t("cancel")}</button>
          <button type="submit" class="btn btn-primary">{move || i18n.t("create")}</button>
        </footer>
      </form>
    </Dialog>
  }
}

/// All public channels of a space, joined or not; for workspace admins also the private ones they
/// may join by themselves (admin.md §2.4), marked private.
#[component]
pub fn BrowseChannelsDialog(space: SpaceId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let filter = RwSignal::new(String::new());
  let show_archived = RwSignal::new(false);
  let channels = Memo::new(move |_| {
    let needle = filter.get().trim().to_lowercase();
    let mut list = state.read(|backend| backend.browse_channels(space));
    list.retain(|channel| {
      (show_archived.get() || !channel.is_archived)
        && (needle.is_empty() || channel.name.to_lowercase().contains(&needle))
    });
    list.sort_by_key(|channel| channel.name.to_lowercase());
    list
  });
  view! {
    <Dialog title_key="browse-title">
      <label class="visually-hidden" for="browse-filter">{move || i18n.t("browse-filter")}</label>
      <input id="browse-filter" class="input" data-autofocus placeholder=move || i18n.t("browse-filter") prop:value=move || filter.get() on:input=move |ev| filter.set(event_target_value(&ev)) />
      <label class="check-row">
        <input type="checkbox" prop:checked=move || show_archived.get() on:change=move |ev| show_archived.set(event_target_checked(&ev)) />
        <span>{move || i18n.t("browse-archived")}</span>
      </label>
      {move || {
        let has_private = channels.with(|list| list.iter().any(|channel| channel.join != BrowseJoin::Open));
        has_private
          .then(|| unsigned_reason(i18n, state))
          .flatten()
          .map(|reason| view! { <p class="auth-alert" role="status">{reason}</p> })
      }}
      <ul class="browse-list">
        <For each=move || channels.get() key=|channel| (channel.conversation, channel.is_member, channel.is_archived) let:channel>
          <BrowseRow channel=channel />
        </For>
        <Show when=move || channels.get().is_empty() fallback=|| ()>
          <li class="empty-state">{move || i18n.t("browse-empty")}</li>
        </Show>
      </ul>
    </Dialog>
  }
}

#[component]
fn BrowseRow(channel: BrowsableChannel) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = channel.conversation;
  let is_private = channel.join != BrowseJoin::Open;
  view! {
    <li class="browse-row">
      <div class="browse-text">
        <span class="browse-name" translate="no">
          <Icon name=if is_private { IconName::Lock } else { IconName::Hash } />
          {channel.name.clone()}
        </span>
        {is_private.then(|| view! { <span class="badge">{move || i18n.t("badge-private")}</span> })}
        {(channel.has_external_people && state.shows_guest_markers()).then(|| view! { <span class="badge badge-guest">{move || i18n.t("badge-external")}</span> })}
        {channel.is_archived.then(|| view! { <span class="badge">{move || i18n.t("badge-archived")}</span> })}
        <span class="browse-topic" translate="no">{channel.topic.clone()}</span>
      </div>
      {if channel.is_member {
        view! {
          <button class="btn btn-small" on:click=move |_| { state.open_conversation(id); state.close_overlay(); }>{move || i18n.t("browse-open")}</button>
          <button class="btn btn-small" on:click=move |_| state.leave_with_undo(id, left_text(state, i18n, id), false)>{move || i18n.t("browse-leave")}</button>
        }
        .into_any()
      } else {
        match channel.join {
          BrowseJoin::Open => view! {
            <button class="btn btn-small btn-primary" prop:disabled=channel.is_archived on:click=move |_| state.write(|backend| backend.join_channel(id))>
              {move || i18n.t("browse-join")}
            </button>
          }
          .into_any(),
          // Members see the join (admin.md §2.4); their apps let the admin in only with a signed,
          // fresh role.
          BrowseJoin::AsAdmin => view! {
            <button
              class="btn btn-small btn-primary"
              title=move || i18n.t("browse-join-admin-hint")
              prop:disabled=move || current_standing(state).is_unsigned()
              on:click=move |_| {
                state.write(|backend| backend.admin_add_self(id));
                state.close_overlay();
              }
            >
              {move || i18n.t("browse-join-admin")}
            </button>
          }
          .into_any(),
          // The owners decide (admin.md §2.4); their apps add the admin, members see it.
          BrowseJoin::NeedsApproval => {
            let pending = PendingAction::new();
            view! {
              <PendingButton
                pending=pending
                class="btn btn-small btn-primary"
                is_disabled=Signal::derive(move || current_standing(state).is_unsigned())
                on_click=move |_| pending.run(|| state.write(|backend| backend.request_admin_join(id)))
              >
                <span title=move || i18n.t("browse-join-ask-hint")>{move || i18n.t("browse-join-ask")}</span>
              </PendingButton>
            }
            .into_any()
          },
          BrowseJoin::Requested => {
            let pending = PendingAction::new();
            view! {
              <span class="badge" title=move || i18n.t("browse-join-requested-hint")>{move || i18n.t("browse-join-requested")}</span>
              <PendingButton
                pending=pending
                class="btn btn-small"
                on_click=move |_| pending.run(|| state.write(|backend| backend.withdraw_admin_join(id)))
              >
                {move || i18n.t("browse-join-withdraw")}
              </PendingButton>
            }
            .into_any()
          },
        }
      }}
    </li>
  }
}

/// The sections of the channel settings.
const CHANNEL_GENERAL: Section = Section::new("general", "settings-section-general");
const CHANNEL_MEMBERS: Section = Section::new("members", "settings-section-members");
const CHANNEL_PRIVACY: Section = Section::new("privacy", "settings-section-privacy");
const CHANNEL_INTEGRATIONS: Section = Section::new("integrations", "settings-section-integrations");
const CHANNEL_ADVANCED: Section = Section::new("advanced", "settings-section-advanced");

/// Settings of one channel in sections: general, members, privacy and retention, advanced. Each
/// section saves on its own.
#[component]
pub fn ChannelSettingsDialog(
  conversation: ConversationId,
  /// The section to open on ("members" from the member list).
  #[prop(optional)]
  maybe_section: Option<&'static str>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let info = state.read(|backend| backend.conversation(conversation));
  let Some(info) = info else {
    return view! { <Dialog title_key="channel-settings-title"><p>{move || i18n.t("channel-missing")}</p></Dialog> }.into_any();
  };
  // Everything under "Advanced" is an action (category, moving, archiving): without the rights
  // for any of them the section isn't offered.
  let access = ChannelAccess::new(state, conversation);
  let can_manage_space = info.maybe_space.is_some_and(|space| {
    state
      .read(|backend| backend.spaces())
      .iter()
      .any(|found| found.id == space && found.can_manage_space)
  });
  let has_advanced = can_manage_space
    || untrack(|| access.can(&Permission::ManageChannelProperties) || access.can(&Permission::DeleteChannel));
  let sections = channel_settings_sections(info.kind, has_advanced);
  let first = maybe_section
    .and_then(|slug| sections.iter().copied().find(|section| section.slug == slug))
    .unwrap_or(sections[0]);
  let selected = RwSignal::new(first);
  let title = info.name.clone();
  view! {
    <Dialog title_key="channel-settings-title" class="modal-settings">
      <p class="muted-text settings-subject" translate="no">{format!("#{title}")}</p>
      <SectionTabs id_prefix="cs" label_key="channel-settings-title" sections=sections selected=selected let:section>
        {
          let info = info.clone();
          match section.slug {
            "members" => view! { <ChannelMembers conversation=conversation /> }.into_any(),
            "privacy" => view! { <ChannelPrivacy conversation=conversation is_private=matches!(info.kind, ConversationKind::Private) /> }.into_any(),
            "integrations" => view! { <ChannelIntegrations conversation=conversation /> }.into_any(),
            "advanced" => view! { <ChannelAdvanced conversation=conversation space=info.maybe_space /> }.into_any(),
            _ => view! { <ChannelGeneral conversation=conversation name=info.name.clone() topic=info.topic.clone() /> }.into_any(),
          }
        }
      </SectionTabs>
    </Dialog>
  }
  .into_any()
}

/// The sections of a conversation's settings. Name, topic, privacy, bots, the log mode and the
/// advanced ones are channel properties: the server refuses them for DMs and group DMs (#648),
/// which keep their members only. The advanced section holds only actions and is left out for
/// people who may take none of them (issue #691); the others show what is set to everybody.
fn channel_settings_sections(kind: ConversationKind, has_advanced: bool) -> Vec<Section> {
  if kind.is_direct_like() {
    vec![CHANNEL_MEMBERS]
  } else {
    let mut sections = vec![
      CHANNEL_GENERAL,
      CHANNEL_MEMBERS,
      CHANNEL_PRIVACY,
      CHANNEL_INTEGRATIONS,
    ];
    if has_advanced {
      sections.push(CHANNEL_ADVANCED);
    }
    sections
  }
}

/// Name and topic, saved together.
#[component]
fn ChannelGeneral(conversation: ConversationId, name: String, topic: String) -> impl IntoView {
  let state = use_app_state();
  let access = ChannelAccess::new(state, conversation);
  // Name, topic and picture are channel properties (`manage_channel_properties`); everybody else
  // reads them.
  let can_edit = Memo::new(move |_| access.can(&Permission::ManageChannelProperties));
  let can_change_picture = move || can_edit.get();
  let i18n = use_i18n();
  let name = RwSignal::new(name);
  let topic = RwSignal::new(topic);
  let pending = PendingAction::new();
  let has_saved = RwSignal::new(false);
  let errors = FormErrors::new();
  Effect::new(move |_| errors.follow(channel_name_errors(i18n, "cs-name", &name.get())));
  // The name members' apps hold may differ from the server's (e2ee.md §4.6.5): marked at the field.
  Effect::new(move |_| state.write(|backend| backend.refresh_channel_anchor(conversation)));
  let is_name_stale = Memo::new(move |_| {
    anchor_marks::is_name_stale(
      state
        .read(|backend| backend.channel_anchor_marks(conversation))
        .as_ref(),
    )
  });
  let save = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let found = channel_name_errors(i18n, "cs-name", &name.get_untracked());
    if !found.is_empty() {
      errors.refuse("channel-general-form", found);
      return;
    }
    has_saved.set(true);
    pending.run_with(
      || {
        state.write(|backend| {
          backend.update_channel(
            conversation,
            ChannelChanges {
              maybe_name: non_empty(&name.get_untracked()),
              maybe_topic: Some(topic.get_untracked().trim().to_owned()),
              ..ChannelChanges::default()
            },
          )
        })
      },
      // The server refuses a name that breaks the rules (another client's): at the field.
      move |maybe_failure| {
        if let Some(failure) = maybe_failure {
          errors.refuse_server(
            "channel-general-form",
            failure,
            &[(ErrorCode::InvalidChannelName, "cs-name")],
            i18n.t("channel-name-error-refused"),
          );
        }
      },
    );
  };
  view! {
    <Show when=move || !can_edit.get() fallback=|| ()>
      <p class="hint">{move || i18n.t("channel-settings-read-only")}</p>
    </Show>
    <form id="channel-general-form" class="settings-form" on:submit=save>
      <fieldset class="plain-fieldset" prop:disabled=move || !can_edit.get()>
        <label for="cs-name">{move || i18n.t("channel-name")}</label>
        <input id="cs-name" class="input" data-autofocus aria-required="true" maxlength="80"
          aria-invalid=errors.invalid("cs-name") aria-describedby=errors.described("cs-name")
          prop:value=move || name.get() on:input=move |ev| { has_saved.set(false); name.set(event_target_value(&ev)) } />
        <FieldError errors=errors field="cs-name" />
        <Show when=move || is_name_stale.get() fallback=|| ()>
          <p class="hint field-note-warn" role="note">
            <Icon name=IconName::Alert />
            <span>{move || i18n.t("channel-name-stale-hint")}</span>
          </p>
        </Show>
        <label for="cs-topic">{move || i18n.t("channel-topic")}</label>
        <input id="cs-topic" class="input" maxlength="250" prop:value=move || topic.get() on:input=move |ev| { has_saved.set(false); topic.set(event_target_value(&ev)) } />
      </fieldset>
      <Show when=move || can_edit.get() fallback=|| ()>
        <SaveFooter pending=pending has_saved=has_saved />
      </Show>
    </form>
    <Show when=can_change_picture fallback=|| ()>
      <ChannelImageSection conversation=conversation />
    </Show>
  }
}

/// The section's save button, and "Saved" once the core confirmed (a failure shows as a toast).
#[component]
pub(crate) fn SaveFooter(pending: PendingAction, has_saved: RwSignal<bool>) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <div class="modal-foot">
      <span role="status" class="muted-text">
        {move || (has_saved.get() && !pending.is_pending() && pending.maybe_failure().is_none()).then(|| i18n.t("settings-saved"))}
      </span>
      <span class="grow"></span>
      <button type="submit" class="btn btn-primary" prop:disabled=move || pending.is_pending() aria-busy=move || pending.is_pending().then_some("true")>
        <Show when=move || pending.is_pending() fallback=|| ()>
          <span class="spinner" role="status" aria-label=move || i18n.t("action-running")></span>
        </Show>
        {move || i18n.t("save")}
      </button>
    </div>
  }
}

/// The channel's members with "Add people" on top, a role per person and a removal (confirmed
/// first).
#[component]
fn ChannelMembers(conversation: ConversationId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let members = Memo::new(move |_| {
    let ids = state
      .read(|backend| backend.conversation(conversation))
      .map(|info| info.member_ids)
      .unwrap_or_default();
    let mut users: Vec<User> =
      state.read(|backend| ids.into_iter().filter_map(|id| backend.user(id)).collect());
    users.sort_by_key(|user| user.display_name.to_lowercase());
    users
  });
  let roles = Memo::new(move |_| state.read(|backend| backend.channel_roles(conversation)));
  let admin_count = Memo::new(move |_| {
    roles.with(|list| {
      list
        .iter()
        .filter(|member| member.role == ChannelRole::Admin)
        .count()
    })
  });
  let access = ChannelAccess::new(state, conversation);
  let actor = access.actor;
  let scheme = access.scheme;
  // Who is in the channel's space decides who can be given a role; the list loads in the background.
  let maybe_space = Memo::new(move |_| {
    state
      .read(|backend| backend.conversation(conversation))
      .and_then(|info| info.maybe_space)
  });
  Effect::new(move |_| {
    if let Some(space) = maybe_space.get() {
      state.write(|backend| backend.refresh_space_roster(space));
    }
  });
  let space_roster = Memo::new(move |_| match maybe_space.get() {
    Some(space) => state.read(|backend| backend.space_members(space)),
    None => SpaceRoster::Loading,
  });
  let can_manage_roles =
    Memo::new(move |_| scheme.with(|scheme| actor.with(|actor| can_manage_channel_roles(scheme, actor))));
  // The members and the signed roles are read afresh while the section is open (e2ee.md §4.6.1).
  let refreshing = PendingAction::new();
  Effect::new(move |_| refreshing.run(|| state.write(|backend| backend.refresh_channel_roles(conversation))));
  let roles_review = Memo::new(move |_| {
    roles.track();
    state.read(|backend| backend.channel_roles_review(conversation))
  });
  // Only whether there is a review decides the panel: one re-created whenever the review changes
  // (members loaded, a key checked) would close the list the admin just opened.
  let has_roles_review = Memo::new(move |_| roles_review.with(Option::is_some));
  let anchor_fork_key = Memo::new(move |_| {
    state
      .read(|backend| backend.channel_anchor_marks(conversation))
      .and_then(|marks| anchor_marks::fork_note_key(&marks))
  });
  let has_role_alarm = Memo::new(move |_| {
    state
      .read(|backend| backend.channel_role_alarms())
      .contains(&conversation)
  });
  view! {
    <div class="settings-row">
      <span class="muted-text">{move || i18n.t_count("members-count", members.with(Vec::len))}</span>
      <span class="grow"></span>
      <Show when=move || access.can_add_members() fallback=|| ()>
        <button type="button" class="btn btn-primary" on:click=move |_| state.overlay.set(Overlay::AddToChannel(conversation))>
          <Icon name=IconName::UserPlus />
          {move || i18n.t("channel-add-people")}
        </button>
      </Show>
    </div>
    <p class="hint">{move || if can_manage_roles.get() { i18n.t("channel-roles-hint") } else { i18n.t("channel-roles-read-only") }}</p>
    <Show when=move || has_role_alarm.get() fallback=|| ()>
      <p class="hint" role="status">{move || i18n.t("channel-roles-alarm")}</p>
    </Show>
    // Only in a workspace admin's look at the roles (e2ee.md §4.6.5): their devices saw two sides
    // of the channel's anchor, which then grants nothing.
    <Show when=move || has_roles_review.get() fallback=|| ()>
      {move || anchor_fork_key.get().map(|key| view! { <p class="hint" role="status">{move || i18n.t(key)}</p> })}
    </Show>
    <Show when=move || has_roles_review.get() fallback=|| ()>
      <ChannelRolesReviewPanel conversation=conversation roles=roles users=members review=roles_review refreshing=refreshing />
    </Show>
    <ChannelJoinRequests conversation=conversation />
    <ul class="settings-member-list">
      <For each=move || members.get() key=|user| user.id let:user>
        <ChannelMemberRow conversation=conversation user=user roles=roles access=access space_roster=space_roster admin_count=admin_count />
      </For>
    </ul>
  }
}

/// A workspace admin's look at a channel's roles where this device can't vouch for them or the
/// server lists one nobody confirmed. It asks nothing of them: it is there when they open the
/// members. Confirming counts for every role listed on every member's device, so it is the whole
/// list as they see it (e2ee.md §4.6.1). The list is the server's word and names are its directory's,
/// so what this device's snapshot doesn't have is marked, somebody who would lose a role is named,
/// and somebody without a name can't be confirmed, nor a key this device can't check. What is
/// confirmed is the list as it stood when they opened it: if it moved since, they look again.
#[component]
fn ChannelRolesReviewPanel(
  conversation: ConversationId,
  roles: Memo<Vec<ChannelMember>>,
  users: Memo<Vec<User>>,
  review: Memo<Option<ChannelRolesReview>>,
  refreshing: PendingAction,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_reviewing = RwSignal::new(false);
  let signing = PendingAction::new();
  let live_rows = Memo::new(move |_| {
    let (snapshot, marks) = review.with(|maybe| {
      maybe
        .as_ref()
        .map(|found| (found.snapshot.clone(), found.key_marks.clone()))
        .unwrap_or_default()
    });
    roles.with(|list| users.with(|known| role_review_rows(list, known, &snapshot, &marks)))
  });
  let live_cursor = Memo::new(move |_| review.with(|maybe| maybe.as_ref().map(|found| found.log_cursor)));
  // The list and the log as they stood when the admin opened it: that's what they confirm.
  let shown_rows = RwSignal::new(Vec::<RoleReviewRow>::new());
  let shown_cursor = RwSignal::new(None::<u64>);
  let open_review = move || {
    shown_rows.set(live_rows.get_untracked());
    shown_cursor.set(live_cursor.get_untracked());
    is_reviewing.set(true);
  };
  let refusal =
    Memo::new(move |_| shown_rows.with(|list| role_review_refusal(list).map(RoleReviewRefusal::i18n_key)));
  let has_changed_since = Memo::new(move |_| {
    is_reviewing.get()
      && shown_rows.with(|shown| {
        live_rows.with(|live| has_review_changed(shown_cursor.get(), shown, live_cursor.get(), live))
      })
  });
  let has_new = Memo::new(move |_| shown_rows.with(|list| list.iter().any(|row| row.is_new)));
  // A device that knows no roles can't say whom a confirmed list takes one from.
  let knows_no_roles =
    Memo::new(move |_| review.with(|maybe| maybe.as_ref().is_some_and(|found| found.snapshot.is_empty())));
  let has_changed_key =
    Memo::new(move |_| shown_rows.with(|list| list.iter().any(|row| row.key_mark == RoleKeyMark::Changed)));
  // Who this device has a role for and the list doesn't name: confirming takes it from them.
  let dropped = Memo::new(move |_| {
    let snapshot = review.with(|maybe| {
      maybe
        .as_ref()
        .map(|found| found.snapshot.clone())
        .unwrap_or_default()
    });
    let names = shown_rows.with(|list| {
      users.with(|known| dropped_role_names(list, known, &snapshot, &i18n.t("channel-roles-review-unknown")))
    });
    names.join(", ")
  });
  // Members whose devices asked for a look (issue #1264): their word, so the panel names them.
  let askers = Memo::new(move |_| {
    let asked_by = review.with(|maybe| {
      maybe
        .as_ref()
        .map(|found| found.review_asked_by.clone())
        .unwrap_or_default()
    });
    users
      .with(|known| review_asker_names(&asked_by, known, &i18n.t("channel-roles-review-unknown")))
      .join(", ")
  });
  // The button that opened the list is gone: the focus goes with the content.
  let list_ref = NodeRef::<leptos::html::Ul>::new();
  Effect::new(move |_| {
    if let Some(list) = list_ref.get() {
      let _ = list.focus();
    }
  });
  view! {
    <section class="role-review" aria-labelledby="role-review-title">
      <h4 id="role-review-title" class="join-requests-title">{move || i18n.t("channel-roles-review-title")}</h4>
      <p class="hint">
        {move || {
          let needs_a_look = review.with(|maybe| maybe.as_ref().is_some_and(|found| found.needs_a_look));
          i18n.t(if needs_a_look { "channel-roles-review-hint" } else { "channel-roles-review-hint-quiet" })
        }}
      </p>
      <Show when=move || askers.with(|names| !names.is_empty()) fallback=|| ()>
        <p class="hint">{move || i18n.t_with("channel-roles-review-asked", &[("names", askers.get().as_str())])}</p>
      </Show>
      <Show
        when=move || is_reviewing.get()
        fallback=move || view! {
          // Only once this device has looked: a list opened before the members and the keys are in
          // would say "can't check" for everybody, then that the roles changed, though nobody changed them.
          <Show when=move || !refreshing.is_pending() fallback=|| ()>
            <div class="role-review-actions">
              <button type="button" class="btn btn-small" on:click=move |_| open_review()>
                {move || i18n.t("channel-roles-review-action")}
              </button>
            </div>
          </Show>
        }
      >
        <ul class="settings-member-list role-review-list" tabindex="-1" node_ref=list_ref>
          <For each=move || shown_rows.get() key=|row| row.clone() let:row>
            <li class="settings-member">
              {match row.maybe_name.clone() {
                Some(name) => view! { <bdi class="member-name" translate="no">{name}</bdi> }.into_any(),
                None => view! { <span class="member-name muted-text">{move || i18n.t("channel-roles-review-unknown")}</span> }.into_any(),
              }}
              <span class="grow"></span>
              {row.is_new.then(|| view! {
                <span class="badge badge-warn">{move || i18n.t("channel-roles-review-new")}</span>
              })}
              {match row.key_mark {
                RoleKeyMark::Checked => None,
                RoleKeyMark::Changed => Some(view! { <span class="badge badge-warn">{move || i18n.t("channel-roles-review-key-changed")}</span> }.into_any()),
                RoleKeyMark::Uncheckable => Some(view! { <span class="badge badge-warn">{move || i18n.t("channel-roles-review-key-uncheckable")}</span> }.into_any()),
              }}
              <span class="badge">{move || i18n.t(channel_role_key(&row.role))}</span>
            </li>
          </For>
        </ul>
        <Show when=move || has_new.get() fallback=|| ()>
          <p class="hint">{move || i18n.t("channel-roles-review-new-hint")}</p>
        </Show>
        <Show when=move || knows_no_roles.get() fallback=|| ()>
          <p class="hint">{move || i18n.t("channel-roles-review-knows-none")}</p>
        </Show>
        <Show when=move || has_changed_key.get() fallback=|| ()>
          <p class="hint">{move || i18n.t("channel-roles-review-key-changed-hint")}</p>
        </Show>
        <Show when=move || dropped.with(|names| !names.is_empty()) fallback=|| ()>
          <p class="hint">{move || i18n.t_with("channel-roles-review-dropped", &[("names", dropped.get().as_str())])}</p>
        </Show>
        {move || refusal.get().map(|key| view! { <p role="alert" class="hint">{move || i18n.t(key)}</p> })}
        <Show when=move || has_changed_since.get() fallback=|| ()>
          <p role="alert" class="hint">{move || i18n.t("channel-roles-review-changed")}</p>
        </Show>
        <div class="role-review-actions">
          <PendingButton
            class="btn btn-small btn-primary"
            pending=signing
            is_disabled=Signal::derive(move || refusal.get().is_some() || has_changed_since.get())
            on_click=move |_| {
              let Some(at_cursor) = shown_cursor.get_untracked() else {
                return;
              };
              let reviewed: Vec<_> = shown_rows.with_untracked(|list| {
                list.iter().map(|row| (row.user, row.role.clone())).collect()
              });
              signing.run(move || {
                state.write(|backend| backend.sign_reviewed_channel_roles(conversation, reviewed, at_cursor))
              });
            }
          >
            {move || i18n.t("channel-roles-review-confirm")}
          </PendingButton>
          <Show when=move || has_changed_since.get() fallback=|| ()>
            <button type="button" class="btn btn-small" on:click=move |_| open_review()>{move || i18n.t("channel-roles-review-action")}</button>
          </Show>
          <button type="button" class="btn btn-small" on:click=move |_| is_reviewing.set(false)>{move || i18n.t("cancel")}</button>
        </div>
        <FailureNote pending=signing />
      </Show>
    </section>
  }
}

#[component]
fn ChannelMemberRow(
  conversation: ConversationId,
  user: User,
  roles: Memo<Vec<ChannelMember>>,
  access: ChannelAccess,
  space_roster: Memo<SpaceRoster>,
  admin_count: Memo<usize>,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = user.id;
  let is_me = id == state.me().id;
  let is_confirming = RwSignal::new(false);
  let pending = PendingAction::new();
  // Who appointed the role, only where the verified role log says so (e2ee.md §4.6.1).
  let appointer = Memo::new(move |_| {
    roles.with(|list| {
      list
        .iter()
        .find(|member| member.user == id)
        .and_then(|member| member.maybe_appointer)
    })
  });
  let name = user.display_name.clone();
  let is_guest = user.is_guest;
  // Until the member list is loaded the role is unknown: nothing is offered.
  let role = Memo::new(move |_| {
    roles.with(|list| {
      list
        .iter()
        .find(|member| member.user == id)
        .map(|member| member.role.clone())
    })
  });
  let options = Memo::new(move |_| match role.get() {
    Some(current) => access.scheme.with(|scheme| {
      access.actor.with(|actor| {
        assignable_roles(
          scheme,
          actor,
          &RoleTarget {
            is_guest,
            space: space_standing(&space_roster.get(), id),
            is_self: is_me,
            current,
          },
          admin_count.get(),
        )
      })
    }),
    None => Vec::new(),
  });
  view! {
    <li class="settings-member">
      <Avatar user=user.clone() size=AvatarSize::Small show_presence=true />
      <span class="member-name" translate="no">{user.display_name.clone()}</span>
      {(user.is_guest && state.shows_guest_markers()).then(|| view! { <span class="badge badge-guest">{move || i18n.t("badge-guest")}</span> })}
      {is_me.then(|| view! { <span class="muted-text">{move || i18n.t("settings-member-you")}</span> })}
      <span class="grow"></span>
      {move || match (role.get(), options.get()) {
        (Some(current), options) if !options.is_empty() => {
          let name = name.clone();
          view! {
            <RoleSelect
              id=format!("cs-role-{id}")
              label_key="channel-role"
              name=name
              current=(channel_role_value(&current), channel_role_key(&current))
              options=options.iter().map(|option| (channel_role_value(option), channel_role_key(option))).collect()
              pending=pending
              on_confirm=Callback::new(move |value: String| {
                let role = channel_role_from_value(&value);
                state.write(|backend| backend.set_channel_role(conversation, id, role));
              })
            />
          }
          .into_any()
        },
        // Others' roles are shown as a plain badge; "member" is the default and says nothing.
        (Some(current), _) if current != ChannelRole::Member => {
          view! { <span class="badge">{move || i18n.t(channel_role_key(&current))}</span> }.into_any()
        },
        _ => ().into_any(),
      }}
      {move || appointer.get().map(|appointer| {
        // The signer and the authority are verified; the name is the server's directory's, so it
        // is its own isolated element and never part of the sentence (docs/admin.md, 2.5).
        let appointer_name = state.read(|backend| backend.user(appointer.user)).map(|found| found.display_name);
        match appointer_name {
          Some(name) => view! {
            <span class="muted-text">
              {move || i18n.t("channel-role-appointed-by")}
              " "
              <bdi translate="no">{name}</bdi>
              " "
              {move || i18n.t(appointer_authority_key(appointer.authority))}
            </span>
          }
          .into_any(),
          None => view! {
            <span class="muted-text">{move || i18n.t(appointer_unnamed_key(appointer.authority))}</span>
          }
          .into_any(),
        }
      })}
      {(!is_me).then(|| view! {
        <Show
          when=move || is_confirming.get()
          // Removing takes `manage_members`, removing a moderator or an admin the right to manage
          // roles too: nobody else gets the button.
          fallback=move || role.with(|role| access.can_remove_member(role.as_ref())).then(|| view! {
            <button type="button" class="btn btn-small" prop:disabled=move || pending.is_pending() on:click=move |_| is_confirming.set(true)>
              {move || i18n.t("settings-member-remove")}
            </button>
          })
        >
          <span role="alert" class="muted-text">{
            let name = user.display_name.clone();
            move || i18n.t_with("settings-member-remove-confirm", &[("name", &name)])
          }</span>
          <button
            type="button"
            class="btn btn-small btn-danger"
            on:click=move |_| {
              is_confirming.set(false);
              // The removal goes through the encryption group (e2ee.md §4.6); refusals show as a toast.
              pending.run(|| state.write(|backend| backend.remove_member(conversation, id)));
            }
          >
            {move || i18n.t("confirm")}
          </button>
          <button type="button" class="btn btn-small" on:click=move |_| is_confirming.set(false)>{move || i18n.t("cancel")}</button>
        </Show>
      })}
      <FailureNote pending=pending />
    </li>
  }
}

/// The text for the authority after the signer's name: a workspace admin's signature is told apart
/// from a channel admin's.
fn appointer_authority_key(authority: AppointerAuthority) -> &'static str {
  match authority {
    AppointerAuthority::WorkspaceOwner => "channel-role-appointer-owner",
    AppointerAuthority::WorkspaceAdmin => "channel-role-appointer-workspace-admin",
    AppointerAuthority::ChannelAdmin => "channel-role-appointer-channel-admin",
  }
}

/// The whole line when the signer's name isn't known (they left the directory): only what they were.
fn appointer_unnamed_key(authority: AppointerAuthority) -> &'static str {
  match authority {
    AppointerAuthority::WorkspaceOwner => "channel-role-appointed-by-owner-unnamed",
    AppointerAuthority::WorkspaceAdmin => "channel-role-appointed-by-workspace-admin-unnamed",
    AppointerAuthority::ChannelAdmin => "channel-role-appointed-by-channel-admin-unnamed",
  }
}

/// A role select that asks before it changes anything: picking a role shows "Change X to Y?" with
/// confirm and cancel, the select is disabled while the change runs, and a refusal puts the old role
/// back (and shows the error through `pending`).
#[component]
fn RoleSelect(
  id: String,
  label_key: &'static str,
  /// The person's name, for the confirmation.
  name: String,
  /// The `<option>` value and i18n key of the current role.
  current: (String, &'static str),
  /// `(value, i18n key)` of every role on offer, the current one included.
  options: Vec<(String, &'static str)>,
  pending: PendingAction,
  /// Starts the change for the confirmed value; runs inside `pending`.
  on_confirm: Callback<String>,
) -> impl IntoView {
  let i18n = use_i18n();
  let (current, current_key) = current;
  let shown = RwSignal::new(current.clone());
  let maybe_proposed = RwSignal::new(None::<String>);
  // The current role is always selectable, so the select shows it even if it can't be chosen again.
  let mut all_options = options.clone();
  if !all_options.iter().any(|(value, _)| *value == current) {
    all_options.push((current.clone(), current_key));
  }
  let keys = StoredValue::new(all_options.clone());
  let label_of = move |value: &str| {
    keys
      .with_value(|list| {
        list
          .iter()
          .find(|(candidate, _)| candidate == value)
          .map(|(_, key)| *key)
      })
      .map(|key| i18n.t(key))
      .unwrap_or_default()
  };
  // Also runs when a refusal arrives after the row is gone, so it only touches live signals.
  let cancel = {
    let current = current.clone();
    move || {
      let _ = maybe_proposed.try_set(None);
      let _ = shown.try_set(current.clone());
    }
  };
  view! {
    <label class="visually-hidden" for=id.clone()>{move || i18n.t(label_key)}</label>
    <select
      id=id
      class="input input-small"
      prop:value=move || shown.get()
      prop:disabled=move || pending.is_pending()
      on:change={
        let current = current.clone();
        move |ev| {
          let value = event_target_value(&ev);
          shown.set(value.clone());
          maybe_proposed.set((value != current).then_some(value));
        }
      }
    >
      {all_options
        .into_iter()
        .map(|(value, key)| view! { <option value=value>{move || i18n.t(key)}</option> })
        .collect_view()}
    </select>
    {move || {
      maybe_proposed
        .get()
        .map(|proposed| {
          let name = name.clone();
          let role_name = label_of(&proposed);
          let revert = cancel.clone();
          let revert_on_failure = cancel.clone();
          view! {
            <span role="alert" class="muted-text">{i18n.t_with("role-change-confirm", &[("name", &name), ("role", &role_name)])}</span>
            <button
              type="button"
              class="btn btn-small btn-primary"
              prop:disabled=move || pending.is_pending()
              on:click=move |_| {
                maybe_proposed.set(None);
                let value = proposed.clone();
                let revert_on_failure = revert_on_failure.clone();
                // A refusal (the last admin, a missing permission) puts the old role back.
                pending.run_or_else(
                  || on_confirm.run(value),
                  move |_| revert_on_failure(),
                );
              }
            >
              {move || i18n.t("confirm")}
            </button>
            <button type="button" class="btn btn-small" on:click=move |_| revert()>{move || i18n.t("cancel")}</button>
          }
        })
    }}
  }
}

/// Where a person stands in the channel's space according to the space's member list.
fn space_standing(roster: &SpaceRoster, user: UserId) -> SpaceStanding {
  match roster {
    SpaceRoster::Loaded(members) => match members.iter().find(|member| member.user == user) {
      Some(member) if member.is_guest || member.role == SpaceRole::Guest => SpaceStanding::Guest,
      Some(_) => SpaceStanding::Member,
      None => SpaceStanding::NotMember,
    },
    SpaceRoster::Loading | SpaceRoster::Hidden => SpaceStanding::Unknown,
  }
}

/// The `<option>` value of a channel role.
fn channel_role_value(role: &ChannelRole) -> String {
  match role {
    ChannelRole::Admin => "admin",
    ChannelRole::Moderator => "moderator",
    ChannelRole::Member | ChannelRole::Unknown(_) => "member",
  }
  .to_owned()
}

fn channel_role_from_value(value: &str) -> ChannelRole {
  match value {
    "admin" => ChannelRole::Admin,
    "moderator" => ChannelRole::Moderator,
    _ => ChannelRole::Member,
  }
}

/// The i18n key of a channel role.
fn channel_role_key(role: &ChannelRole) -> &'static str {
  match role {
    ChannelRole::Admin => "channel-role-admin",
    ChannelRole::Moderator => "channel-role-moderator",
    ChannelRole::Member | ChannelRole::Unknown(_) => "channel-role-member",
  }
}

/// The `<option>` value of a role in the role select.
fn role_value(role: &SpaceRole) -> String {
  match role {
    SpaceRole::SpaceAdmin => "space_admin",
    SpaceRole::Guest => "guest",
    SpaceRole::Member | SpaceRole::Unknown(_) => "member",
  }
  .to_owned()
}

/// Public or private (with a confirmation), and how long messages are kept.
#[component]
fn ChannelPrivacy(conversation: ConversationId, is_private: bool) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let access = ChannelAccess::new(state, conversation);
  // A strict channel turns strict off before it is made public (e2ee.md §4.6.2): not offered.
  let is_strict = Memo::new(move |_| {
    state
      .read(|backend| backend.strict_channel(conversation))
      .is_some_and(|strict| strict.is_strict)
  });
  let can_convert = Memo::new(move |_| access.can(&Permission::ConvertChannelPrivacy) && !is_strict.get());
  let is_confirming_privacy = RwSignal::new(false);
  let pending = PendingAction::new();
  // Closes once the core confirmed the conversion; a refusal stays in the dialog.
  let convert = move |_| {
    pending.run_and_then(
      || {
        state.write(|backend| {
          backend.update_channel(
            conversation,
            ChannelChanges {
              maybe_is_private: Some(!is_private),
              ..ChannelChanges::default()
            },
          )
        })
      },
      move || state.close_overlay(),
    );
  };
  view! {
    <h3>{move || i18n.t("channel-privacy")}</h3>
    <p class="hint">{move || if is_private { i18n.t("channel-privacy-hint-private") } else { i18n.t("channel-privacy-hint-public") }}</p>
    <Show
      when=move || is_confirming_privacy.get()
      fallback=move || can_convert.get().then(|| view! { <button type="button" class="btn" on:click=move |_| is_confirming_privacy.set(true)>{move || if is_private { i18n.t("channel-make-public") } else { i18n.t("channel-make-private") }}</button> })
    >
      <p role="alert">{move || if is_private { i18n.t("channel-make-public-confirm") } else { i18n.t("channel-make-private-confirm") }}</p>
      <div class="inline-actions">
        <button type="button" class="btn btn-primary" prop:disabled=move || pending.is_pending() on:click=convert>{move || i18n.t("confirm")}</button>
        <button type="button" class="btn" on:click=move |_| is_confirming_privacy.set(false)>{move || i18n.t("cancel")}</button>
      </div>
      <FailureNote pending=pending />
    </Show>
    <Show when=move || is_private && is_strict.get() fallback=|| ()>
      <p class="hint">{move || i18n.t("channel-strict-public-hint")}</p>
    </Show>
    <Show when=move || is_private fallback=|| ()>
      <ChannelStrictSection conversation=conversation />
    </Show>
    <ChannelRetention conversation=conversation can_edit=Signal::derive(move || access.can(&Permission::ManageChannelProperties)) />
  }
}

/// Category, moving to another space and archiving (confirmed first).
#[component]
fn ChannelAdvanced(conversation: ConversationId, space: Option<SpaceId>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  // Category and archiving are channel properties; moving takes managing both spaces.
  let access = ChannelAccess::new(state, conversation);
  let can_edit = Memo::new(move |_| access.can(&Permission::ManageChannelProperties));
  let is_confirming_archive = RwSignal::new(false);
  let category_pending = PendingAction::new();
  let has_saved_category = RwSignal::new(false);
  let archive_pending = PendingAction::new();
  let categories = Memo::new(move |_| {
    space
      .map(|space| state.read(|backend| backend.categories(space)))
      .unwrap_or_default()
  });
  let change_category = move |ev: leptos::ev::Event| {
    let value = event_target_value(&ev);
    let choice = match value.parse::<CategoryId>() {
      Ok(category) if !value.is_empty() => CategoryChoice::Category { category },
      _ => CategoryChoice::Uncategorized,
    };
    has_saved_category.set(true);
    category_pending.run(|| {
      state.write(|backend| {
        backend.update_channel(
          conversation,
          ChannelChanges {
            maybe_category: Some(choice),
            ..ChannelChanges::default()
          },
        )
      })
    });
  };
  let is_archived = Memo::new(move |_| {
    state
      .read(|backend| backend.conversation(conversation))
      .is_some_and(|found| found.is_archived)
  });
  let archive = move |_| {
    let is_archiving = !is_archived.get_untracked();
    archive_pending.run_and_then(
      || {
        state.write(|backend| {
          backend.update_channel(
            conversation,
            ChannelChanges {
              maybe_is_archived: Some(is_archiving),
              ..ChannelChanges::default()
            },
          )
        })
      },
      move || state.close_overlay(),
    );
  };
  view! {
    {space.is_some().then(|| view! {
      <Show when=move || can_edit.get() fallback=|| ()>
        <div class="field">
          <label for="cs-category">{move || i18n.t("channel-move-category")}</label>
          <select id="cs-category" class="input" prop:disabled=move || category_pending.is_pending() on:change=change_category>
            <option value="">{move || i18n.t("channel-uncategorized")}</option>
            <For each=move || categories.get() key=|category| category.id let:category>
              <option value=category.id.to_string() translate="no">{category.name.clone()}</option>
            </For>
          </select>
          <SavedNote pending=category_pending has_saved=has_saved_category />
        </div>
      </Show>
    })}
    <MoveChannel conversation=conversation current_space=space />
    <Show when=move || can_edit.get() fallback=|| ()>
      <h3>{move || i18n.t("channel-archive")}</h3>
      <p class="hint">{move || i18n.t(if is_archived.get() { "channel-restore-hint" } else { "channel-archive-hint" })}</p>
      <Show
        when=move || is_confirming_archive.get()
        fallback=move || view! { <button type="button" class="btn btn-danger" on:click=move |_| is_confirming_archive.set(true)>{move || i18n.t(if is_archived.get() { "channel-restore-action" } else { "channel-archive-action" })}</button> }
      >
        <p role="alert">{move || i18n.t(if is_archived.get() { "channel-restore-confirm" } else { "channel-archive-confirm" })}</p>
        <div class="inline-actions">
          <button type="button" class="btn btn-danger" prop:disabled=move || archive_pending.is_pending() on:click=archive>{move || i18n.t("confirm")}</button>
          <button type="button" class="btn" on:click=move |_| is_confirming_archive.set(false)>{move || i18n.t("cancel")}</button>
        </div>
        <FailureNote pending=archive_pending />
      </Show>
    </Show>
    <Show when=move || access.can(&Permission::DeleteChannel) fallback=|| ()>
      <DeleteChannelSection conversation=conversation on_deleted=Callback::new(move |()| state.close_overlay()) />
    </Show>
  }
}

/// "Delete this channel" with its confirmation, which says what happens to whom. The server checks
/// `delete_channel` again; shown only to those who hold it.
#[component]
pub fn DeleteChannelSection(conversation: ConversationId, on_deleted: Callback<()>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let is_confirming = RwSignal::new(false);
  let pending = PendingAction::new();
  // Who last named the channel, verified again for the confirmation (e2ee.md §4.6.5).
  Effect::new(move |_| state.write(|backend| backend.refresh_channel_anchor(conversation)));
  let delete = move |_| {
    pending.run_and_then(
      || state.write(|backend| backend.delete_channel(conversation)),
      move || on_deleted.run(()),
    );
  };
  view! {
    <h3>{move || i18n.t("channel-delete")}</h3>
    <p class="hint">{move || i18n.t("channel-delete-hint")}</p>
    <Show
      when=move || is_confirming.get()
      fallback=move || view! { <button type="button" class="btn btn-danger" on:click=move |_| is_confirming.set(true)>{move || i18n.t("channel-delete-action")}</button> }
    >
      <p role="alert">{move || i18n.t("channel-delete-confirm")}</p>
      {move || delete_name_note_text(state, i18n, conversation).map(|note| view! { <p class="hint">{note}</p> })}
      <div class="inline-actions">
        <button type="button" class="btn btn-danger" prop:disabled=move || pending.is_pending() on:click=delete>{move || i18n.t("channel-delete-action")}</button>
        <button type="button" class="btn" on:click=move |_| is_confirming.set(false)>{move || i18n.t("cancel")}</button>
      </div>
      <FailureNote pending=pending />
    </Show>
  }
}

/// What a channel's deletion confirmation says about its name (e2ee.md §4.6.5, D5): that the name
/// shown isn't the one members' apps hold, or who last named it, and whether members' devices then
/// keep its messages for the retention. `None` when this device holds nothing verified.
pub(crate) fn delete_name_note_text(
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
) -> Option<String> {
  let marks = state.read(|backend| backend.channel_anchor_marks(conversation))?;
  let note = delete_name_note(&marks)?;
  Some(match note.maybe_user {
    Some(user) => {
      let name = state
        .read(|backend| backend.user(user))
        .map(|user| user.display_name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| i18n.t("channel-roles-review-unknown"));
      i18n.t_with(note.key, &[("name", &name)])
    },
    None => i18n.t(note.key),
  })
}

/// The failure of the last run of `pending`, in the dialog (it was shown as a toast too), so the
/// user can try again where they are.
#[component]
pub(crate) fn FailureNote(pending: PendingAction) -> impl IntoView {
  let i18n = use_i18n();
  move || {
    pending
      .maybe_failure()
      .map(|failure| view! { <p class="field-error" role="alert">{failure_message(i18n, &failure)}</p> })
  }
}

/// "Saved" once `pending` finished without a failure after the user changed something, the failure
/// otherwise.
#[component]
fn SavedNote(pending: PendingAction, has_saved: RwSignal<bool>) -> impl IntoView {
  let i18n = use_i18n();
  view! {
    <span role="status" class="muted-text small">
      {move || (has_saved.get() && !pending.is_pending() && pending.maybe_failure().is_none()).then(|| i18n.t("settings-saved"))}
    </span>
    <FailureNote pending=pending />
  }
}

/// Moves the channel to another space. Members, history and encryption stay as they are.
#[component]
fn MoveChannel(conversation: ConversationId, current_space: Option<SpaceId>) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let targets = Memo::new(move |_| {
    state
      .read(|backend| backend.spaces())
      .into_iter()
      .filter(|space| Some(space.id) != current_space && space.can_manage_space)
      .collect::<Vec<_>>()
  });
  // The server asks for `manage_space_properties` in the space the channel leaves and in the one
  // it enters.
  let can_leave_space = Memo::new(move |_| {
    current_space.is_some_and(|current| {
      state
        .read(|backend| backend.spaces())
        .iter()
        .any(|space| space.id == current && space.can_manage_space)
    })
  });
  let chosen = RwSignal::new(String::new());
  let is_confirming = RwSignal::new(false);
  let pending = PendingAction::new();
  let move_now = move |_| {
    if let Ok(space) = chosen.get_untracked().parse::<SpaceId>() {
      // Closes once the server moved it; a refusal (members not in the new space) stays here.
      pending.run_and_then(
        || {
          state.write(|backend| {
            backend.update_channel(
              conversation,
              ChannelChanges {
                maybe_space: Some(space),
                ..ChannelChanges::default()
              },
            )
          })
        },
        move || state.close_overlay(),
      );
    }
  };

  view! {
    <Show when=move || can_leave_space.get() && !targets.get().is_empty() fallback=|| ()>
      <h3>{move || i18n.t("channel-move-space")}</h3>
      <p class="hint">{move || i18n.t("channel-move-space-hint")}</p>
      <div class="inline-form">
        <select
          class="input"
          aria-label=move || i18n.t("channel-move-space")
          on:change=move |ev| {
            chosen.set(event_target_value(&ev));
            is_confirming.set(false);
          }
        >
          <option value="">{move || i18n.t("channel-move-space-choose")}</option>
          <For each=move || targets.get() key=|space| space.id let:space>
            <option value=space.id.to_string() translate="no">{space.name.clone()}</option>
          </For>
        </select>
        <button class="btn" prop:disabled=move || chosen.get().is_empty() || is_confirming.get() on:click=move |_| is_confirming.set(true)>
          {move || i18n.t("channel-move-space-action")}
        </button>
      </div>
      <Show when=move || is_confirming.get() fallback=|| ()>
        <p role="alert">{move || i18n.t("channel-move-space-confirm")}</p>
        <div class="inline-actions">
          <button class="btn btn-primary" prop:disabled=move || pending.is_pending() on:click=move_now>{move || i18n.t("confirm")}</button>
          <button class="btn" on:click=move |_| is_confirming.set(false)>{move || i18n.t("cancel")}</button>
        </div>
        <FailureNote pending=pending />
      </Show>
    </Show>
  }
}

/// How long the channel keeps its messages, within the limit the administrators set. The server
/// decides who may change it and refuses values above the limit.
#[component]
fn ChannelRetention(conversation: ConversationId, can_edit: Signal<bool>) -> impl IntoView {
  let i18n = use_i18n();
  let Some(hub) = use_context::<ChannelPolicyHub>() else {
    return ().into_any();
  };
  let status = RwSignal::new(None::<teamcraft_proto::RetentionStatusResponse>);
  let days = RwSignal::new(String::new());
  let messages = RwSignal::new(String::new());
  let errors = FormErrors::new();
  // A refusal of the server, which belongs to no single field: shown next to Save.
  let maybe_error = RwSignal::new(None::<&'static str>);
  let is_saved = RwSignal::new(false);
  let field_errors = move || {
    let mut found = FieldErrors::new();
    for (id, text) in [
      (RETENTION_DAYS_ID, days.get()),
      (RETENTION_MESSAGES_ID, messages.get()),
    ] {
      if let Some(error) = check_retention_field(&text) {
        found.push(id, i18n.t(error.message_key()));
      }
    }
    found
  };
  Effect::new(move |_| errors.follow(field_errors()));
  spawn_local(async move {
    if let Ok(loaded) = hub.retention(conversation).await {
      days.set_if_alive(
        loaded
          .own
          .maybe_max_age_days
          .map(|value| value.to_string())
          .unwrap_or_default(),
      );
      messages.set_if_alive(
        loaded
          .own
          .maybe_max_messages
          .map(|value| value.to_string())
          .unwrap_or_default(),
      );
      status.set_if_alive(Some(loaded));
    }
  });
  let save = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    is_saved.set(false);
    maybe_error.set(None);
    let Ok(setting) = parse_retention(&days.get_untracked(), &messages.get_untracked()) else {
      errors.refuse(RETENTION_FORM_ID, untrack(field_errors));
      return;
    };
    errors.clear();
    spawn_local(async move {
      match hub.set_retention(conversation, setting).await {
        Ok(saved) => {
          status.set_if_alive(Some(saved));
          is_saved.set_if_alive(true);
        },
        Err(error) => {
          tracing::warn!(%error, "could not save the channel retention");
          maybe_error.set_if_alive(Some("retention-error-refused"));
        },
      }
    });
  };
  let describe = move |setting: teamcraft_proto::RetentionSetting| match (
    setting.maybe_max_age_days,
    setting.maybe_max_messages,
  ) {
    (None, None) => i18n.t("retention-unlimited"),
    (Some(age), None) => i18n.t_with("retention-summary-days", &[("days", &age.to_string())]),
    (None, Some(count)) => i18n.t_with("retention-summary-messages", &[("count", &count.to_string())]),
    (Some(age), Some(count)) => i18n.t_with(
      "retention-summary-both",
      &[("days", &age.to_string()), ("count", &count.to_string())],
    ),
  };

  view! {
    <Show when=move || status.get().is_some() fallback=|| ()>
      <h3>{move || i18n.t("retention-channel-title")}</h3>
      <p class="hint">{move || i18n.t("retention-channel-hint")}</p>
      <form id=RETENTION_FORM_ID on:submit=save>
        <fieldset class="plain-fieldset" prop:disabled=move || !can_edit.get()>
          <label for=RETENTION_DAYS_ID>{move || i18n.t("retention-days")}</label>
          <input id=RETENTION_DAYS_ID class="input" inputmode="numeric" prop:value=move || days.get()
            aria-invalid=errors.invalid(RETENTION_DAYS_ID) aria-describedby=errors.described(RETENTION_DAYS_ID)
            on:input=move |ev| days.set(event_target_value(&ev)) />
          <FieldError errors=errors field=RETENTION_DAYS_ID />
          <label for=RETENTION_MESSAGES_ID>{move || i18n.t("retention-messages")}</label>
          <input id=RETENTION_MESSAGES_ID class="input" inputmode="numeric" prop:value=move || messages.get()
            aria-invalid=errors.invalid(RETENTION_MESSAGES_ID) aria-describedby=errors.described(RETENTION_MESSAGES_ID)
            on:input=move |ev| messages.set(event_target_value(&ev)) />
          <FieldError errors=errors field=RETENTION_MESSAGES_ID />
        </fieldset>
        <p class="muted-text small">
          {move || status.get().map(|current| {
            i18n.t_with("retention-channel-effective", &[("value", &describe(current.effective))])
          })}
          " "
          {move || status.get().map(|current| {
            let limit = current.limit;
            (limit != teamcraft_proto::RetentionSetting::default()).then(|| {
              i18n.t_with("retention-channel-limit", &[("value", &describe(limit))])
            })
          })}
        </p>
        <p role="alert" class="warn-text">{move || maybe_error.get().map(|key| i18n.t(key))}</p>
        <p role="status">{move || is_saved.get().then(|| i18n.t("retention-channel-saved"))}</p>
        <Show when=move || can_edit.get() fallback=|| ()>
          <div class="modal-foot">
            <span class="grow"></span>
            <button type="submit" class="btn">{move || i18n.t("save")}</button>
          </div>
        </Show>
      </form>
    </Show>
  }
  .into_any()
}

/// Mutes the whole space: its channels stop notifying unless they have a setting of their own.
#[component]
fn SpaceMute(space: SpaceId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = space.to_string();
  let is_muted = {
    let id = id.clone();
    move || {
      state
        .settings
        .prefs
        .with(|prefs| prefs.notifications.is_space_muted(&id))
    }
  };
  view! {
    <h3>{move || i18n.t("space-notifications")}</h3>
    <label class="checkbox settings-check">
      <input
        type="checkbox"
        prop:checked=is_muted.clone()
        on:change=move |ev| {
          let muted = event_target_checked(&ev);
          state.settings.prefs.update(|prefs| {
            prefs.notifications.set_space(&id, crate::components::sidebar::space_mute_entry(muted))
          });
        }
      />
      <span>
        {move || i18n.t("space-mute-label")}
        <small class="muted-text">{move || i18n.t("space-mute-hint")}</small>
      </span>
    </label>
  }
}

/// The sections of the space settings.
const SPACE_OVERVIEW: Section = Section::new("overview", "settings-section-overview");
const SPACE_MEMBERS: Section = Section::new("members", "settings-section-members");
const SPACE_CHANNELS: Section = Section::new("channels", "settings-section-channels");
const SPACE_NOTIFICATIONS: Section = Section::new("notifications", "settings-section-notifications");
const SPACE_ADVANCED: Section = Section::new("advanced", "settings-section-advanced");

/// Settings of a space in sections: overview, members, channels and categories, notifications,
/// advanced. Each section saves on its own; what the user may not change is read-only with a hint.
#[component]
pub fn SpaceSettingsDialog(space: SpaceId) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let maybe_current = state
    .read(|backend| backend.spaces())
    .into_iter()
    .find(|candidate| candidate.id == space);
  let Some(current) = maybe_current else {
    return view! { <Dialog title_key="space-settings-title"><p>{move || i18n.t("space-missing")}</p></Dialog> }.into_any();
  };
  let sections = vec![
    SPACE_OVERVIEW,
    SPACE_MEMBERS,
    SPACE_CHANNELS,
    SPACE_NOTIFICATIONS,
    SPACE_ADVANCED,
  ];
  let selected = RwSignal::new(SPACE_OVERVIEW);
  let name = current.name.clone();
  view! {
    <Dialog title_key="space-settings-title" class="modal-settings">
      <p class="muted-text settings-subject" translate="no">{name}</p>
      <SpaceSettingsSections space=current sections=sections selected=selected />
    </Dialog>
  }
  .into_any()
}

#[component]
fn SpaceSettingsSections(space: Space, sections: Vec<Section>, selected: RwSignal<Section>) -> impl IntoView {
  view! {
    <SectionTabs id_prefix="ss" label_key="space-settings-title" sections=sections selected=selected let:section>
      {
        let space = space.clone();
        match section.slug {
          "members" => view! { <SpaceMembersSection space=space /> }.into_any(),
          "channels" => view! { <SpaceChannelsSection space=space /> }.into_any(),
          "notifications" => view! { <SpaceMute space=space.id /> }.into_any(),
          "advanced" => view! { <SpaceAdvanced space=space /> }.into_any(),
          _ => view! { <SpaceOverview space=space /> }.into_any(),
        }
      }
    </SectionTabs>
  }
}

/// Picture, name, description, color and who may join.
#[component]
fn SpaceOverview(space: Space) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = space.id;
  let can_edit = space.can_manage_space;
  let name = RwSignal::new(space.name.clone());
  let description = RwSignal::new(space.maybe_description.clone().unwrap_or_default());
  let color = RwSignal::new(ColorChoice::Unchanged);
  let is_open = RwSignal::new(space.join_policy == JoinPolicy::Open);
  let was_open = is_open.get_untracked();
  let picker_value = space
    .maybe_color
    .clone()
    .filter(|color| hue_from_hex(color).is_some())
    .unwrap_or_else(|| DEFAULT_SPACE_COLOR.to_owned());
  let pending = PendingAction::new();
  let has_saved = RwSignal::new(false);
  let save = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    has_saved.set(true);
    let open_now = is_open.get_untracked();
    pending.run(|| {
      state.write(|backend| {
        backend.update_space(
          id,
          SpaceChanges {
            maybe_name: non_empty(&name.get_untracked()),
            // An empty description clears it.
            maybe_description: Some(description.get_untracked().trim().to_owned()),
            maybe_color: color.get_untracked().change(),
            maybe_is_open: (open_now != was_open).then_some(open_now),
            ..SpaceChanges::default()
          },
        )
      })
    });
  };
  let edited = move || has_saved.set(false);
  view! {
    {(!can_edit).then(|| view! { <p class="hint">{move || i18n.t("space-settings-read-only")}</p> })}
    {can_edit.then(|| view! { <SpaceImageSection space=id /> })}
    <form class="settings-form" on:submit=save>
      <fieldset class="plain-fieldset" prop:disabled=!can_edit>
        <label for="ss-name">{move || i18n.t("space-name")}</label>
        <input id="ss-name" class="input" required maxlength="80" prop:value=move || name.get() on:input=move |ev| { edited(); name.set(event_target_value(&ev)) } />
        <label for="ss-description">{move || i18n.t("space-description")}</label>
        <textarea id="ss-description" class="input" rows="2" prop:value=move || description.get() on:input=move |ev| { edited(); description.set(event_target_value(&ev)) }></textarea>
        <label for="ss-color">{move || i18n.t("space-color")}</label>
        <div class="inline-form">
          <input
            id="ss-color"
            type="color"
            class="color-input"
            prop:value=move || match color.get() {
              ColorChoice::Set(hex) => hex,
              ColorChoice::Unchanged | ColorChoice::Default => picker_value.clone(),
            }
            on:input=move |ev| { edited(); color.set(ColorChoice::Set(event_target_value(&ev))) }
          />
          <button type="button" class="btn btn-small" on:click=move |_| { edited(); color.set(ColorChoice::Default) }>
            {move || i18n.t("space-color-reset")}
          </button>
        </div>
        <fieldset class="radio-group">
          <legend>{move || i18n.t("space-join-policy")}</legend>
          <label class="check-row radio-explained">
            <input type="radio" name="ss-join" prop:checked=move || is_open.get() on:change=move |_| { edited(); is_open.set(true) } />
            <span>
              <strong>{move || i18n.t("space-join-open")}</strong>
              <small class="muted-text">{move || i18n.t("space-join-open-hint")}</small>
            </span>
          </label>
          <label class="check-row radio-explained">
            <input type="radio" name="ss-join" prop:checked=move || !is_open.get() on:change=move |_| { edited(); is_open.set(false) } />
            <span>
              <strong>{move || i18n.t("space-join-invite-only")}</strong>
              <small class="muted-text">{move || i18n.t("space-join-invite-only-hint")}</small>
            </span>
          </label>
        </fieldset>
      </fieldset>
      {can_edit.then(|| view! { <SaveFooter pending=pending has_saved=has_saved /> })}
    </form>
  }
}

/// The space's members with search, roles and removal, inviting, and pending invitations.
#[component]
fn SpaceMembersSection(space: Space) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = space.id;
  let can_manage = space.can_add_members;
  // The link of an open space is something everyone in it can pass on.
  let can_invite = space.can_add_members || space.can_invite_guests || space.join_policy == JoinPolicy::Open;
  // Guests never see the member list; for everybody else it loads afresh when the section opens.
  let is_guest = state.read(|backend| backend.my_role()) == teamcraft_proto::Role::Guest;
  let loading = PendingAction::new();
  let load = move || loading.run(|| state.write(|backend| backend.refresh_space_roster(id)));
  if !is_guest {
    load();
  }
  let filter = RwSignal::new(String::new());
  let roster = Memo::new(move |_| {
    let needle = filter.get().trim().to_lowercase();
    match state.read(|backend| backend.space_members(id)) {
      SpaceRoster::Loaded(mut list) => {
        list.retain(|member| needle.is_empty() || member.display_name.to_lowercase().contains(&needle));
        SpaceRoster::Loaded(list)
      },
      other => other,
    }
  });
  let invites = Memo::new(move |_| state.read(|backend| backend.space_invites(id)));
  // People removed from the space whom its calendars' encryption group still holds until an owner's
  // or admin's device takes them out (e2ee.md §4.15).
  let pending_removals = Memo::new(move |_| {
    state.read(|backend| {
      backend
        .space_pending_removals(id)
        .into_iter()
        .map(|user| {
          backend
            .user(user)
            .map_or_else(|| user.to_string(), |user| user.display_name)
        })
        .collect::<Vec<_>>()
    })
  });
  view! {
    <div class="settings-row">
      <label class="visually-hidden" for="ss-member-filter">{move || i18n.t("space-members-filter")}</label>
      <input id="ss-member-filter" class="input grow" autocomplete="off" placeholder=move || i18n.t("space-members-filter") prop:value=move || filter.get() on:input=move |ev| filter.set(event_target_value(&ev)) />
      {can_invite.then(|| view! {
        <button type="button" class="btn btn-primary" on:click=move |_| state.overlay.set(Overlay::InvitePeople(id))>
          <Icon name=IconName::UserPlus />
          {move || i18n.t("invite-title")}
        </button>
      })}
    </div>
    {(!can_manage && !is_guest).then(|| view! { <p class="hint">{move || i18n.t("space-members-read-only")}</p> })}
    {move || match roster.get() {
      _ if is_guest => view! { <p class="hint">{move || i18n.t("space-members-hidden")}</p> }.into_any(),
      SpaceRoster::Hidden => view! { <p class="hint">{move || i18n.t("space-members-hidden")}</p> }.into_any(),
      // Offline or refused: say so and offer to try again instead of loading forever.
      SpaceRoster::Loading if loading.maybe_failure().is_some() => view! {
        <FailureNote pending=loading />
        <button type="button" class="btn btn-small" on:click=move |_| load()>{move || i18n.t("data-retry")}</button>
      }.into_any(),
      SpaceRoster::Loading => view! { <p class="muted-text" role="status">{move || i18n.t("space-members-loading")}</p> }.into_any(),
      SpaceRoster::Loaded(list) => view! {
        <p class="muted-text">{i18n.t_count("members-count", list.len())}</p>
        <ul class="settings-member-list">
          {list.into_iter().map(|member| view! { <SpaceMemberRow space=id member=member can_manage=can_manage /> }).collect_view()}
        </ul>
      }.into_any(),
    }}
    <Show when=move || !is_guest && !pending_removals.with(Vec::is_empty) fallback=|| ()>
      <h3>{move || i18n.t("space-removals-pending")}</h3>
      <p class="hint">{move || i18n.t("space-removals-pending-hint")}</p>
      <ul class="settings-member-list">
        {move || pending_removals.get().into_iter().map(|name| view! {
          <li class="settings-member">
            <Icon name=IconName::Clock />
            <span class="member-name" translate="no">{name}</span>
          </li>
        }).collect_view()}
      </ul>
    </Show>
    <Show when=move || !invites.with(Vec::is_empty) fallback=|| ()>
      <h3>{move || i18n.t("space-invites-pending")}</h3>
      <ul class="settings-member-list">
        <For each=move || invites.get() key=|invite| invite.id let:invite>
          <li class="settings-member">
            <Icon name=IconName::Send />
            <span class="member-name" translate="no">{invite.email.clone()}</span>
            <span class="muted-text">{
              let role = invite.role.clone();
              move || i18n.t(role_key(&role))
            }</span>
            <span class="grow"></span>
            {can_manage.then(|| {
              let invite_id = invite.id;
              let can_resend = invite.mail.can_resend();
              view! {
                {can_resend.then(|| view! {
                  <button type="button" class="btn btn-small" on:click=move |_| state.write(|backend| backend.resend_space_invite(id, invite_id))>
                    {move || i18n.t("space-invite-resend")}
                  </button>
                })}
                <button type="button" class="btn btn-small" on:click=move |_| state.write(|backend| backend.revoke_space_invite(id, invite_id))>
                  {move || i18n.t("space-invite-revoke")}
                </button>
              }
            })}
            {invite.mail.is_missing().then(|| view! {
              <p class="field-error settings-member-note" role="status">{move || i18n.t("space-invite-mail-unsent")}</p>
            })}
          </li>
        </For>
      </ul>
    </Show>
  }
}

/// The i18n key of a space role.
fn role_key(role: &SpaceRole) -> &'static str {
  match role {
    SpaceRole::Guest => "space-role-guest",
    SpaceRole::SpaceAdmin => "space-role-admin",
    SpaceRole::Member | SpaceRole::Unknown(_) => "space-role-member",
  }
}

#[component]
fn SpaceMemberRow(space: SpaceId, member: SpaceMember, can_manage: bool) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let user = member.user;
  let is_me = user == state.me().id;
  let is_confirming = RwSignal::new(false);
  let pending = PendingAction::new();
  let maybe_avatar = state.read(|backend| backend.user(user));
  let name = member.display_name.clone();
  let role = member.role.clone();
  // Guest accounts stay guests; members and space admins can be switched. Bots are integrations:
  // no role, and they leave through the channels' integration settings (issue #764).
  let is_bot = member.is_bot;
  let can_change_role = can_manage && !is_me && !member.is_guest && !is_bot;
  view! {
    <li class="settings-member">
      {maybe_avatar.map(|user| view! { <Avatar user=user size=AvatarSize::Small show_presence=true /> })}
      <span class="member-name" translate="no">{member.display_name.clone()}</span>
      {is_me.then(|| view! { <span class="muted-text">{move || i18n.t("settings-member-you")}</span> })}
      <span class="grow"></span>
      {if is_bot {
        view! {
          <span class="badge" title=move || i18n.t("space-member-integration-hint")>{move || i18n.t("space-member-integration")}</span>
        }.into_any()
      } else if can_change_role {
        view! {
          <RoleSelect
            id=format!("ss-role-{user}")
            label_key="space-role"
            name=name.clone()
            current=(role_value(&role), role_key(&role))
            options=vec![
              ("member".to_owned(), "space-role-member"),
              ("space_admin".to_owned(), "space-role-admin"),
            ]
            pending=pending
            on_confirm=Callback::new(move |value: String| {
              let role = if value == "space_admin" { SpaceRole::SpaceAdmin } else { SpaceRole::Member };
              state.write(|backend| backend.set_space_role(space, user, role));
            })
          />
        }.into_any()
      } else {
        let role = role.clone();
        view! { <span class="badge">{move || i18n.t(role_key(&role))}</span> }.into_any()
      }}
      {(can_manage && !is_me && !is_bot).then(|| view! {
        <Show
          when=move || is_confirming.get()
          fallback=move || view! {
            <button type="button" class="btn btn-small" prop:disabled=move || pending.is_pending() on:click=move |_| is_confirming.set(true)>
              {move || i18n.t("settings-member-remove")}
            </button>
          }
        >
          <span role="alert" class="muted-text">{
            let name = name.clone();
            move || i18n.t_with("space-member-remove-confirm", &[("name", &name)])
          }</span>
          <button
            type="button"
            class="btn btn-small btn-danger"
            on:click=move |_| {
              is_confirming.set(false);
              // The server also removes them from the space's channels; refusals show as a toast.
              pending.run(|| state.write(|backend| backend.remove_space_member(space, user)));
            }
          >
            {move || i18n.t("confirm")}
          </button>
          <button type="button" class="btn btn-small" on:click=move |_| is_confirming.set(false)>{move || i18n.t("cancel")}</button>
        </Show>
      })}
    </li>
  }
}

/// The space's channels with their category, and the categories (create, rename, delete inline).
#[component]
fn SpaceChannelsSection(space: Space) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = space.id;
  let can_edit = space.can_manage_space;
  let new_category = RwSignal::new(String::new());
  let errors = FormErrors::new();
  Effect::new(move |_| errors.follow(name_errors(i18n, NEW_CATEGORY_ID, &new_category.get())));
  let categories = Memo::new(move |_| state.read(|backend| backend.categories(id)));
  // Every channel of the space, joined or not, as the channel browser lists them.
  let channels = Memo::new(move |_| {
    let mut list = state.read(|backend| backend.browse_channels(id));
    list.retain(|channel| !channel.is_archived);
    list.sort_by_key(|channel| channel.name.to_lowercase());
    list
  });
  let add_category = move |ev: leptos::ev::SubmitEvent| {
    ev.prevent_default();
    let Some(category) = non_empty(&new_category.get_untracked()) else {
      errors.refuse("ss-new-category-form", name_errors(i18n, NEW_CATEGORY_ID, ""));
      return;
    };
    state.write(|backend| backend.create_category(id, &category));
    errors.clear();
    new_category.set(String::new());
  };
  view! {
    <h3>{move || i18n.t("space-categories")}</h3>
    <p class="hint">{move || i18n.t("space-categories-hint")}</p>
    <ul class="category-list">
      <For each=move || categories.get() key=|category| (category.id, category.name.clone()) let:category>
        <CategoryRow space=id category=category />
      </For>
    </ul>
    {can_edit.then(|| view! {
      <form id="ss-new-category-form" class="inline-form" on:submit=add_category>
        <label class="visually-hidden" for=NEW_CATEGORY_ID>{move || i18n.t("space-category-new")}</label>
        <input id=NEW_CATEGORY_ID class="input" placeholder=move || i18n.t("space-category-new")
          aria-invalid=errors.invalid(NEW_CATEGORY_ID) aria-describedby=errors.described(NEW_CATEGORY_ID)
          prop:value=move || new_category.get() on:input=move |ev| new_category.set(event_target_value(&ev)) />
        <button type="submit" class="btn btn-small">
          <Icon name=IconName::Plus />
          {move || i18n.t("create")}
        </button>
      </form>
      <FieldError errors=errors field=NEW_CATEGORY_ID />
    })}
    <h3>{move || i18n.t("space-channels")}</h3>
    <ul class="settings-member-list">
      <For each=move || channels.get() key=|channel| (channel.conversation, channel.maybe_category) let:browsed>
        <ChannelCategoryRow channel=browsed categories=categories can_edit=can_edit />
      </For>
    </ul>
  }
}

/// A channel of the space with its category; the select puts the old category back on a refusal.
#[component]
fn ChannelCategoryRow(
  channel: BrowsableChannel,
  categories: Memo<Vec<CategoryInfo>>,
  can_edit: bool,
) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = channel.conversation;
  let shown = RwSignal::new(
    channel
      .maybe_category
      .map(|category| category.to_string())
      .unwrap_or_default(),
  );
  let pending = PendingAction::new();
  let change = move |ev: leptos::ev::Event| {
    let previous = shown.get_untracked();
    let value = event_target_value(&ev);
    let choice = match value.parse::<CategoryId>() {
      Ok(category) if !value.is_empty() => CategoryChoice::Category { category },
      _ => CategoryChoice::Uncategorized,
    };
    shown.set(value);
    pending.run_or_else(
      || {
        state.write(|backend| {
          backend.update_channel(
            id,
            ChannelChanges {
              maybe_category: Some(choice),
              ..ChannelChanges::default()
            },
          )
        })
      },
      move |_| {
        let _ = shown.try_set(previous);
      },
    );
  };
  view! {
    <li class="settings-member">
      <Icon name=IconName::Hash />
      <span class="member-name" translate="no">{channel.name.clone()}</span>
      <span class="grow"></span>
      <label class="visually-hidden" for=format!("ss-cat-{id}")>{move || i18n.t("channel-move-category")}</label>
      <select
        id=format!("ss-cat-{id}")
        class="input input-small"
        prop:value=move || shown.get()
        prop:disabled=move || !can_edit || pending.is_pending()
        on:change=change
      >
        <option value="">{move || i18n.t("channel-uncategorized")}</option>
        {move || categories.get().into_iter().map(|category| {
          view! { <option value=category.id.to_string() translate="no">{category.name.clone()}</option> }
        }).collect_view()}
      </select>
      <FailureNote pending=pending />
    </li>
  }
}

/// Archiving and deleting, at the bottom and confirmed first.
#[component]
fn SpaceAdvanced(space: Space) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = space.id;
  let can_delete = space.can_delete_space;
  let channel_count = space.deleted_channel_count;
  let is_confirming_delete = RwSignal::new(false);
  let delete_pending = PendingAction::new();
  let delete = move |_| {
    delete_pending.run_and_then(
      || state.write(|backend| backend.delete_space(id)),
      move || state.close_overlay(),
    );
  };
  let is_confirming = RwSignal::new(false);
  let pending = PendingAction::new();
  let archive = move |_| {
    pending.run_and_then(
      || {
        state.write(|backend| {
          backend.update_space(
            id,
            SpaceChanges {
              maybe_is_archived: Some(true),
              ..SpaceChanges::default()
            },
          )
        })
      },
      move || state.close_overlay(),
    );
  };
  view! {
    <h3>{move || i18n.t("channel-archive")}</h3>
    <p class="hint">{move || i18n.t("space-archive-hint")}</p>
    {if space.can_manage_space {
      view! {
        <Show
          when=move || is_confirming.get()
          fallback=move || view! { <button type="button" class="btn btn-danger" on:click=move |_| is_confirming.set(true)>{move || i18n.t("space-archive-action")}</button> }
        >
          <p role="alert">{move || i18n.t("space-archive-confirm")}</p>
          <div class="inline-actions">
            <button type="button" class="btn btn-danger" prop:disabled=move || pending.is_pending() on:click=archive>{move || i18n.t("confirm")}</button>
            <button type="button" class="btn" on:click=move |_| is_confirming.set(false)>{move || i18n.t("cancel")}</button>
          </div>
          <FailureNote pending=pending />
        </Show>
      }.into_any()
    } else {
      view! { <p class="hint">{move || i18n.t("space-settings-read-only")}</p> }.into_any()
    }}
    {can_delete.then(|| view! {
      <h3>{move || i18n.t("channel-delete")}</h3>
      <p class="hint">{move || i18n.t("space-delete-hint")}</p>
      <Show
        when=move || is_confirming_delete.get()
        fallback=move || view! { <button type="button" class="btn btn-danger" on:click=move |_| is_confirming_delete.set(true)>{move || i18n.t("space-delete-action")}</button> }
      >
        <p role="alert">{move || i18n.t_with("space-delete-confirm", &[("count", &channel_count.to_string())])}</p>
        <SpaceDeletionList space=id />
        <div class="inline-actions">
          <button type="button" class="btn btn-danger" prop:disabled=move || delete_pending.is_pending() on:click=delete>{move || i18n.t("space-delete-action")}</button>
          <button type="button" class="btn" on:click=move |_| is_confirming_delete.set(false)>{move || i18n.t("cancel")}</button>
        </div>
        <FailureNote pending=delete_pending />
      </Show>
    })}
  }
}

/// The space's picture, see [`PictureSection`].
#[component]
fn SpaceImageSection(space: SpaceId) -> impl IntoView {
  let state = use_app_state();
  let current = Signal::derive(move || {
    state
      .read(|backend| backend.spaces())
      .into_iter()
      .find(|candidate| candidate.id == space)
  });
  view! {
    <PictureSection
      owner=ImageOwner::Space(space)
      target=CropTarget::SpacePicture
      heading_key="space-image"
      hint_key="space-image-hint"
      stored_version=Signal::derive(move || current.get().and_then(|space| space.maybe_image_version))
      preview=Callback::new(move |maybe_version: Option<String>| {
        current
          .get()
          .map(|mut space| {
            space.maybe_image_version = maybe_version;
            view! { <span class="space-image-preview"><SpaceTile space=space /></span> }.into_any()
          })
          .unwrap_or_else(|| ().into_any())
      })
    />
  }
}

/// The channel's picture in the General section, see [`PictureSection`].
#[component]
fn ChannelImageSection(conversation: ConversationId) -> impl IntoView {
  let state = use_app_state();
  let maybe_hub = use_space_images();
  let stored_version = Signal::derive(move || {
    state
      .read(|backend| backend.conversation(conversation))
      .and_then(|info| info.maybe_image_version)
  });
  view! {
    <PictureSection
      owner=ImageOwner::Channel(conversation)
      target=CropTarget::ChannelPicture
      heading_key="channel-image"
      hint_key="channel-image-hint"
      stored_version=stored_version
      preview=Callback::new(move |maybe_version: Option<String>| {
        let maybe_url = maybe_hub.and_then(|hub| hub.image_url(ImageOwner::Channel(conversation), maybe_version.as_deref()));
        view! {
          <span class="space-image-preview channel-image-preview" aria-hidden="true">
            {match maybe_url {
              Some(src) => view! { <img class="space-image" src=src alt="" draggable="false" /> }.into_any(),
              None => view! { <Icon name=IconName::Hash /> }.into_any(),
            }}
          </span>
        }
        .into_any()
      })
    />
  }
}

/// A picture of a space or channel: preview, upload (cropped to a 256×256 square in the crop dialog
/// first) and remove.
#[component]
fn PictureSection(
  owner: ImageOwner,
  target: CropTarget,
  heading_key: &'static str,
  hint_key: &'static str,
  /// The version the store knows; the preview follows an upload until the store catches up.
  stored_version: Signal<Option<String>>,
  /// Draws the preview for a picture version (`None`: no picture).
  preview: Callback<Option<String>, AnyView>,
) -> impl IntoView {
  let i18n = use_i18n();
  // The demo backend has no server to keep pictures: the crop dialog still works, nothing is saved.
  let maybe_hub = use_space_images();
  let shown = RwSignal::new(ShownImage::FromStore);
  let status = RwSignal::new(ImageStatus::Idle);
  let version = Memo::new(move |_| shown.get().version(stored_version.get().as_deref()));
  let has_image = move || version.with(Option::is_some);

  let picked = RwSignal::new_local(None::<web_sys::File>);
  let open_crop = move |file: web_sys::File| {
    if let Err(error) = check_pick(&file.type_(), file.size()) {
      status.set(ImageStatus::Failed(error.i18n_key()));
      return;
    }
    status.set(ImageStatus::Idle);
    picked.set(Some(file));
  };
  let pick = move |ev: leptos::ev::Event| {
    let Some(input) = ev
      .target()
      .and_then(|target| target.dyn_into::<web_sys::HtmlInputElement>().ok())
    else {
      return;
    };
    let maybe_file = input.files().and_then(|files| files.item(0));
    input.set_value("");
    if let Some(file) = maybe_file {
      open_crop(file);
    }
  };
  let apply = Callback::new(move |png: Vec<u8>| -> CropUpload {
    Box::pin(async move {
      let Some(hub) = maybe_hub else {
        picked.set_if_alive(None);
        status.set_if_alive(ImageStatus::Note("space-image-demo"));
        return Ok(());
      };
      let updated = hub
        .upload(owner, png)
        .await
        .map_err(|failure| failure.to_failure())?;
      shown.set_if_alive(ShownImage::after(&updated));
      picked.set_if_alive(None);
      Ok(())
    })
  });
  let cancel_crop = Callback::new(move |()| picked.set(None));
  let remove = move |_| {
    let Some(hub) = maybe_hub else { return };
    status.set(ImageStatus::Busy);
    spawn_local(async move {
      match hub.remove(owner).await {
        Ok(updated) => {
          shown.set_if_alive(ShownImage::after(&updated));
          status.set_if_alive(ImageStatus::Idle);
        },
        Err(failure) => status.set_if_alive(ImageStatus::Failed(failure.i18n_key())),
      }
    });
  };

  view! {
    <h3>{move || i18n.t(heading_key)}</h3>
    <div class="space-image-row" on:dragover=allow_image_drop on:drop=move |ev| {
      if let Some(file) = dropped_file(&ev) {
        open_crop(file);
      }
    }>
      {move || preview.run(version.get())}
      <div class="space-image-actions">
        <label class="btn btn-small" class:disabled=move || status.get() == ImageStatus::Busy>
          {move || if has_image() { i18n.t("space-image-change") } else { i18n.t("space-image-upload") }}
          <input
            type="file"
            class="visually-hidden"
            accept="image/png,image/jpeg,image/webp"
            prop:disabled=move || status.get() == ImageStatus::Busy
            on:change=pick
          />
        </label>
        <Show when=has_image fallback=|| ()>
          <button type="button" class="btn btn-small" prop:disabled=move || status.get() == ImageStatus::Busy on:click=remove>
            {move || i18n.t("space-image-remove")}
          </button>
        </Show>
      </div>
    </div>
    <p class="hint">{move || i18n.t(hint_key)}</p>
    {move || match status.get() {
      ImageStatus::Idle => ().into_any(),
      ImageStatus::Busy => view! { <p class="hint" role="status">{move || i18n.t("space-image-uploading")}</p> }.into_any(),
      ImageStatus::Failed(key) => view! { <p class="field-error" role="alert">{move || i18n.t(key)}</p> }.into_any(),
      ImageStatus::Note(key) => view! { <p class="hint" role="status">{move || i18n.t(key)}</p> }.into_any(),
    }}
    {move || picked.get().map(|file| view! {
      <ImageCropDialog
        file=file
        target=target
        on_apply=apply
        on_cancel=cancel_crop
      />
    })}
  }
  .into_any()
}

#[component]
fn CategoryRow(space: SpaceId, category: CategoryInfo) -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let id = category.id;
  let name = RwSignal::new(category.name.clone());
  let original = category.name;
  let rename = move |_| {
    if let Some(new_name) = non_empty(&name.get_untracked()).filter(|new_name| *new_name != original) {
      state.write(|backend| backend.rename_category(space, id, &new_name));
    }
  };
  view! {
    <li class="category-row">
      <input class="input" aria-label=move || i18n.t("space-category-rename") prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) on:change=rename />
      <button class="icon-btn" aria-label=move || i18n.t("space-category-delete") title=move || i18n.t("space-category-delete") on:click=move |_| state.write(|backend| backend.delete_category(space, id))>
        <Icon name=IconName::Trash />
      </button>
    </li>
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_client_api::model::AppointerAuthority;

  use super::{appointer_authority_key, appointer_unnamed_key};

  const AUTHORITIES: [AppointerAuthority; 3] = [
    AppointerAuthority::WorkspaceOwner,
    AppointerAuthority::WorkspaceAdmin,
    AppointerAuthority::ChannelAdmin,
  ];

  #[test]
  fn a_workspace_admin_is_told_apart_from_a_channel_admin() {
    let keys: Vec<&str> = AUTHORITIES
      .into_iter()
      .flat_map(|authority| {
        [
          appointer_authority_key(authority),
          appointer_unnamed_key(authority),
        ]
      })
      .collect();
    let distinct: std::collections::HashSet<&&str> = keys.iter().collect();
    assert_eq!(distinct.len(), 6);
    assert!(appointer_authority_key(AppointerAuthority::WorkspaceAdmin).contains("workspace-admin"));
    assert!(appointer_unnamed_key(AppointerAuthority::ChannelAdmin).contains("channel-admin"));
  }

  mod role_review {
    #[test]
    fn every_review_text_is_there_in_every_language() {
      for lang in ["en", "de"] {
        let source =
          std::fs::read_to_string(format!("{}/i18n/{lang}/channels.ftl", env!("CARGO_MANIFEST_DIR")))
            .expect("the channels bundle");
        for key in [
          "channel-roles-review-title",
          "channel-roles-review-new",
          "channel-roles-review-new-hint",
          "channel-roles-review-unknown",
          "channel-roles-review-unknown-refused",
          "channel-roles-review-no-admin",
          "channel-roles-review-changed",
        ] {
          assert!(source.contains(&format!("\n{key} = ")), "{lang} lacks {key}");
        }
      }
    }
  }

  #[test]
  fn every_key_has_text_in_every_language() {
    for lang in ["en", "de"] {
      let source =
        std::fs::read_to_string(format!("{}/i18n/{lang}/channels.ftl", env!("CARGO_MANIFEST_DIR")))
          .expect("the channels bundle");
      let mut keys = vec!["channel-role-appointed-by"];
      for authority in AUTHORITIES {
        keys.push(appointer_authority_key(authority));
        keys.push(appointer_unnamed_key(authority));
      }
      for key in keys {
        assert!(source.contains(&format!("\n{key} = ")), "{lang} lacks {key}");
      }
    }
  }

  use teamcraft_proto::SpaceResponse;

  use super::*;

  #[test]
  fn dms_and_group_dms_have_no_channel_settings() {
    for kind in [ConversationKind::Direct, ConversationKind::Group] {
      assert_eq!(section_slugs(kind, true), ["members"], "{kind:?}");
    }
    for kind in [
      ConversationKind::Public,
      ConversationKind::Private,
      ConversationKind::Integration,
    ] {
      assert_eq!(
        section_slugs(kind, true),
        ["general", "members", "privacy", "integrations", "advanced"],
        "{kind:?}"
      );
    }
  }

  #[test]
  fn the_advanced_section_is_left_out_for_people_who_may_take_none_of_its_actions() {
    assert_eq!(
      section_slugs(ConversationKind::Public, false),
      ["general", "members", "privacy", "integrations"]
    );
  }

  #[test]
  fn history_choice_maps_to_policy() {
    assert_eq!(HistoryChoice::from_value("").policy(), None);
    assert_eq!(
      HistoryChoice::from_value("full").policy(),
      Some(HistoryPolicy::Full)
    );
    assert_eq!(
      HistoryChoice::from_value("from_join").policy(),
      Some(HistoryPolicy::FromJoin)
    );
  }

  #[test]
  fn a_persons_space_standing_follows_the_space_member_list() {
    let member = |user: u64, role: SpaceRole, is_guest: bool| SpaceMember {
      user: crate::model::id_from_raw(user),
      display_name: String::new(),
      is_guest,
      is_bot: false,
      role,
    };
    let roster = SpaceRoster::Loaded(vec![
      member(1, SpaceRole::Member, false),
      member(2, SpaceRole::Guest, true),
      member(3, SpaceRole::SpaceAdmin, false),
    ]);
    let standing = |user: u64| space_standing(&roster, crate::model::id_from_raw(user));
    assert_eq!(standing(1), SpaceStanding::Member);
    assert_eq!(standing(2), SpaceStanding::Guest);
    assert_eq!(standing(3), SpaceStanding::Member);
    assert_eq!(standing(4), SpaceStanding::NotMember);
    let unknown = crate::model::id_from_raw(1);
    assert_eq!(
      space_standing(&SpaceRoster::Loading, unknown),
      SpaceStanding::Unknown
    );
    assert_eq!(
      space_standing(&SpaceRoster::Hidden, unknown),
      SpaceStanding::Unknown
    );
  }

  #[test]
  fn blank_text_is_none() {
    assert_eq!(non_empty("  \n"), None);
    assert_eq!(non_empty(" a "), Some("a".to_owned()));
  }

  #[test]
  fn the_color_picker_sends_only_a_deliberate_change() {
    assert_eq!(ColorChoice::Unchanged.change(), None);
    assert_eq!(
      ColorChoice::Set("#2f6fed".into()).change(),
      Some("#2f6fed".into())
    );
    assert_eq!(ColorChoice::Set("javascript:".into()).change(), None);
    assert_eq!(ColorChoice::Default.change(), Some(String::new()));
  }

  #[test]
  fn the_preview_follows_an_upload_until_the_store_catches_up() {
    let mut response = space_response();
    assert_eq!(ShownImage::FromStore.version(Some("old")), Some("old".into()));
    assert_eq!(ShownImage::FromStore.version(None), None);

    response.maybe_image = Some(teamcraft_proto::SpaceImage {
      version: "new".into(),
      size_bytes: 10,
    });
    let uploaded = ShownImage::after(&response.maybe_image);
    assert_eq!(uploaded, ShownImage::Uploaded("new".into()));
    assert_eq!(uploaded.version(Some("old")), Some("new".into()));

    response.maybe_image = None;
    let removed = ShownImage::after(&response.maybe_image);
    assert_eq!(removed, ShownImage::Removed);
    assert_eq!(removed.version(Some("old")), None);
  }

  fn space_response() -> SpaceResponse {
    SpaceResponse {
      id: crate::model::id_from_raw(7),
      name: "Project A".into(),
      maybe_icon: None,
      maybe_color: None,
      maybe_description: None,
      maybe_image: None,
      join_policy: teamcraft_proto::JoinPolicy::InviteOnly,
      is_archived: false,
      maybe_brand_id: None,
      maybe_my_role: None,
      maybe_my_notifications: None,
      member_count: 1,
      can_add_members: true,
      can_invite_guests: true,
      can_manage_space: true,
      can_delete_space: false,
      deleted_channel_count: 0,
      can_create_channels: true,
    }
  }

  fn section_slugs(kind: ConversationKind, has_advanced: bool) -> Vec<&'static str> {
    channel_settings_sections(kind, has_advanced)
      .into_iter()
      .map(|section| section.slug)
      .collect()
  }
}
