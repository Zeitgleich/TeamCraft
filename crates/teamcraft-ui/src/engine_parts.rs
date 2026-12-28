//! Which parts of the browser's core run in split modules of their own (`areas.rs`, #1413, #2412).
//!
//! `web_core` runs what every page's core needs. What only a member's places of the app ask for
//! (the workspace dialogs, the settings, the console, share links, the calendars) goes through here
//! to the module that has its engine code, which loads with the first request. Those modules hold no
//! view: the desktop app's page opens the places without them, as its core runs in the shell. The
//! guest build (#2571) has none of them and refuses what they would run.

use teamcraft_client_api::remote::{ChatAction, ChatAnswer, ChatQuery};
use teamcraft_core::CoreError;
use teamcraft_core::ui_backend::{CommandPart, CoreChatBackend, CoreCommand};
use teamcraft_core::upkeep::Upkeep;

use crate::web_core::{Store, WebClient, describe_failure};
#[cfg(feature = "member")]
use {leptos::wasm_split::SplitLoaderError, teamcraft_core::api::ApiError};

/// Runs a command the UI adapter queued: the shared ones here, the others in the engine module of the
/// place of the app they come from (`CommandPart`, `areas.rs`, #1413), which loads with the first
/// command that needs it. The modules hold no view (#2412): the core's worker loads no UI for a
/// command, and the desktop app's page no engine for a view.
#[cfg(feature = "member")]
pub(crate) async fn run_command(client: &mut WebClient, command: CoreCommand) -> Result<(), CoreError> {
  let running = match command.part() {
    CommandPart::Shared => return client.run_shared_command(command).await,
    CommandPart::Workspace => crate::areas::workspace_command(client, command).await,
    CommandPart::Admin => crate::areas::admin_command(client, command).await,
    CommandPart::Settings => crate::areas::settings_command(client, command).await,
    CommandPart::Dialogs => crate::areas::dialogs_command(client, command).await,
    CommandPart::Member => crate::areas::member_command(client, command).await,
    CommandPart::Calendar => crate::areas::calendar_command(client, command).await,
  };
  match running {
    Ok(running) => running.await,
    Err(error) => Err(part_not_loaded(&error)),
  }
}

/// The guest build (#2571) runs the shared commands only: the others come from a member's places
/// of the app, which a meeting guest's page doesn't have, and their code isn't in the build.
#[cfg(not(feature = "member"))]
pub(crate) async fn run_command(client: &mut WebClient, command: CoreCommand) -> Result<(), CoreError> {
  match command.part() {
    CommandPart::Shared => client.run_shared_command(command).await,
    part => {
      tracing::warn!(?part, "a member's command on a meeting guest's page");
      Err(CoreError::MemberOnly)
    },
  }
}

/// Runs a chat action that needs the client itself (`engine_action_part`): the shared ones here, the
/// others in the engine module of the place of the app they come from, like [`run_command`].
#[cfg(feature = "member")]
pub(crate) async fn run_engine_action(
  client: &mut WebClient,
  part: CommandPart,
  action: ChatAction,
) -> Result<(), CoreError> {
  let running = match part {
    CommandPart::Workspace => crate::areas::workspace_action(client, action).await,
    CommandPart::Settings => crate::areas::settings_action(client, action).await,
    CommandPart::Admin => crate::areas::admin_action(client, action).await,
    // The last three have no such action; the core refuses one.
    CommandPart::Shared | CommandPart::Dialogs | CommandPart::Member | CommandPart::Calendar => {
      return client.run_shared_action(action).await;
    },
  };
  match running {
    Ok(running) => running.await,
    Err(error) => Err(part_not_loaded(&error)),
  }
}

/// The guest build (#2571) has none of a member's places of the app, nor their engine operations.
#[cfg(not(feature = "member"))]
pub(crate) async fn run_engine_action(
  client: &mut WebClient,
  part: CommandPart,
  action: ChatAction,
) -> Result<(), CoreError> {
  match part {
    CommandPart::Shared => client.run_shared_action(action).await,
    part => {
      tracing::warn!(?part, "a member's operation on a meeting guest's page");
      Err(CoreError::MemberOnly)
    },
  }
}

/// A member's page's rounds of the upkeep after the shared ones: the member rounds, then the
/// calendars'. Whether the store may have changed.
#[cfg(feature = "member")]
pub(crate) async fn member_rounds(upkeep: &mut Upkeep, client: &mut WebClient, is_changed: bool) -> bool {
  let is_changed = is_changed | run_member_rounds(upkeep, client).await;
  is_changed | run_calendar_round(upkeep, client).await
}

/// The guest build (#2571) runs no member's page, nor the code of its rounds.
#[cfg(not(feature = "member"))]
pub(crate) async fn member_rounds(_upkeep: &mut Upkeep, _client: &mut WebClient, is_changed: bool) -> bool {
  is_changed
}

/// What the member-only rounds of the upkeep run on (`areas::member_rounds`).
#[cfg(feature = "member")]
pub(crate) struct MemberRoundsTurn<'a> {
  pub(crate) upkeep: &'a mut Upkeep,
  pub(crate) client: &'a mut WebClient,
}

/// The upkeep's member-only rounds, after every tick of a member's page: their code is in the
/// browser core's module (`engine`), which runs already when this is called; a guest's page never
/// calls it.
#[cfg(feature = "member")]
async fn run_member_rounds(upkeep: &mut Upkeep, client: &mut WebClient) -> bool {
  match crate::areas::member_rounds(MemberRoundsTurn { upkeep, client }).await {
    Ok(running) => running.await,
    Err(error) => {
      // The core runs from the same module, so it is loaded; the rounds stay due either way.
      tracing::warn!(%error, "the browser core's module did not load: member rounds wait");
      false
    },
  }
}

/// The upkeep's calendar round (docs/calendar.md §11), after the member rounds of a member's page:
/// its code is in the calendars' module (`calendar_engine`), which loads here, after the page's
/// start, and not with either first visit. While it can't load (offline before it was cached, a
/// deploy in between) the calendars wait and the round runs on a later tick.
#[cfg(feature = "member")]
async fn run_calendar_round(upkeep: &mut Upkeep, client: &mut WebClient) -> bool {
  match crate::areas::calendar_round(MemberRoundsTurn { upkeep, client }).await {
    Ok(running) => running.await,
    Err(error) => {
      tracing::debug!(%error, "the calendars' module did not load: the calendar round waits");
      false
    },
  }
}

/// A query of the calendars ([`ChatQuery::answer_calendar`]), answered in the calendars' module
/// (`calendar_engine`): only a member's calendar screens and reminders ask.
#[cfg(feature = "member")]
pub(crate) async fn answer_calendar(
  backend: &CoreChatBackend<Store>,
  query: ChatQuery,
) -> Result<ChatAnswer, String> {
  crate::areas::calendar_query(backend, query)
    .await
    .map_err(|error| describe_failure(part_not_loaded(&error)))
}

/// The guest build (#2571): a meeting guest has no calendars, nor their code.
#[cfg(not(feature = "member"))]
pub(crate) async fn answer_calendar(
  _backend: &CoreChatBackend<Store>,
  _query: ChatQuery,
) -> Result<ChatAnswer, String> {
  Err(describe_failure(CoreError::MemberOnly))
}

/// The chunk with the code of a request did not load: offline before it was ever cached, or a
/// deploy in between. Said as a network failure, which the request was: trying again later helps.
#[cfg(feature = "member")]
pub(crate) fn part_not_loaded(error: &SplitLoaderError) -> CoreError {
  tracing::warn!(%error, "the part of the app that runs a request did not load");
  CoreError::Api(ApiError::Network(format!(
    "a part of the app did not load: {error}"
  )))
}
