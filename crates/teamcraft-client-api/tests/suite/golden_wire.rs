//! The golden JSON files of the core's payloads (`golden/`), which the Android and iOS wire tests
//! read too: what the phones decode (`answers/`, `payloads/`, `calendar/`) and what they send
//! (`actions/`, `queries/`, `calendar_commands/`). `rules/` holds cases for a rule the phones keep a
//! copy of: the tests of every app run them.
//!
//! Every file is read as its type and written again; a difference means the wire format changed or
//! the file is out of date. `newer/` holds answers of a newer core, with fields and variants this
//! version doesn't know, which only have to decode.

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use teamcraft_client_api::calendar::access::{ConnectAddresses, ConnectPlan};
use teamcraft_client_api::calendar::busy::FreeBusyView;
use teamcraft_client_api::calendar::colleagues::{ColleagueCalendars, ColleaguesQuery};
use teamcraft_client_api::calendar::find_time::FindTimeGrid;
use teamcraft_client_api::calendar::reminder_draft::ReminderRules;
use teamcraft_client_api::calendar::repeat::RepeatView;
use teamcraft_client_api::calendar::view::{
  CalendarChangeNotice, CalendarCommand, CalendarRange, CalendarView, ConflictNotice, DraftProblem,
  EntryDetailsView, OccurrenceView, RangeQuery,
};
use teamcraft_client_api::message_blocks::BlockRow;
use teamcraft_client_api::model::Message;
use teamcraft_client_api::remote::{
  AppSnapshot, ChatAction, ChatAnswer, ChatPreviews, ChatQuery, MessageTail, NamedSearchResults,
};
use teamcraft_proto::ListCalendarOffersResponse;

/// Set to rewrite the files that are out of date.
const UPDATE: &str = "UPDATE_GOLDEN";

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// One list of `rules/message_blocks.json`, with the days of UTC.
#[derive(Deserialize, Serialize)]
struct BlockCase {
  name: String,
  /// Oldest first.
  messages: Vec<Message>,
  /// For each message whether it goes under the name of the one before.
  continues: Vec<bool>,
}

#[test]
fn the_actions_the_apps_send_are_current() {
  check_all("actions", |_, path| check::<ChatAction>(path));
}

#[test]
fn the_queries_the_apps_send_are_current() {
  check_all("queries", |_, path| check::<ChatQuery>(path));
}

#[test]
fn the_calendar_commands_the_apps_send_are_current() {
  check_all("calendar_commands", |_, path| check::<CalendarCommand>(path));
}

#[test]
fn the_answers_are_current() {
  check_all("answers", |_, path| check::<ChatAnswer>(path));
}

#[test]
fn the_payloads_are_current() {
  check_all("payloads", |name, path| match name {
    "chat_snapshot" => check::<AppSnapshot>(path),
    "chat_previews" => check::<ChatPreviews>(path),
    "message_tail" => check::<MessageTail>(path),
    "named_search_results" => check::<NamedSearchResults>(path),
    _ => Err(unlisted(name)),
  });
}

#[test]
fn the_calendar_payloads_are_current() {
  check_all("calendar", |name, path| match name {
    "calendar_offers" => check::<ListCalendarOffersResponse>(path),
    "calendars" => check::<Vec<CalendarView>>(path),
    "change_notices" => check::<Vec<CalendarChangeNotice>>(path),
    "colleague_calendars" => check::<ColleagueCalendars>(path),
    "colleagues_query" => check::<ColleaguesQuery>(path),
    "conflicts" => check::<Vec<ConflictNotice>>(path),
    "connect_addresses" => check::<ConnectAddresses>(path),
    "connect_plan" => check::<ConnectPlan>(path),
    "draft_problems" => check::<Vec<DraftProblem>>(path),
    "entry_details" => check::<EntryDetailsView>(path),
    "find_time_grid" => check::<FindTimeGrid>(path),
    "free_busy" => check::<FreeBusyView>(path),
    "range" => check::<CalendarRange>(path),
    "range_query" => check::<RangeQuery>(path),
    "reminder_rules" => check::<ReminderRules>(path),
    "repeat_view" => check::<RepeatView>(path),
    "tasks" => check::<Vec<OccurrenceView>>(path),
    _ => Err(unlisted(name)),
  });
}

#[test]
fn answers_of_a_newer_core_decode() {
  check_all("newer", |_, path| read::<ChatAnswer>(path).map(|_| ()));
}

/// The phones run the same cases against their copies of the rule.
#[test]
fn messages_stand_under_one_name_as_the_apps_agreed() {
  check_all("rules", |name, path| match name {
    "message_blocks" => check::<Vec<BlockCase>>(path).and_then(|()| check_blocks(path)),
    _ => Err(unlisted(name)),
  });
}

fn check_blocks(path: &Path) -> Result<(), String> {
  let (_, cases) = read::<Vec<BlockCase>>(path)?;
  let wrong: Vec<String> = cases
    .iter()
    .filter_map(|case| {
      let rows: Vec<BlockRow<'_>> = case
        .messages
        .iter()
        .map(|message| BlockRow::of(message, message.sent_at.div_euclid(DAY_MS)))
        .collect();
      let continues: Vec<bool> = (0..rows.len())
        .map(|index| index > 0 && rows[index].continues(&rows[index - 1]))
        .collect();
      (continues != case.continues).then(|| format!("{}: {continues:?}", case.name))
    })
    .collect();
  if wrong.is_empty() {
    Ok(())
  } else {
    Err(wrong.join(", "))
  }
}

/// Checks every file of `golden/<directory>` and reports all that fail at once.
fn check_all(directory: &str, check_one: impl Fn(&str, &Path) -> Result<(), String>) {
  let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("golden")
    .join(directory);
  let mut paths: Vec<PathBuf> = fs::read_dir(&directory)
    .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
    .map(|entry| entry.map(|entry| entry.path()))
    .collect::<Result<_, _>>()
    .unwrap_or_else(|error| panic!("{}: {error}", directory.display()));
  paths.sort();
  assert!(!paths.is_empty(), "{} has no files", directory.display());
  let failures: Vec<String> = paths
    .iter()
    .filter_map(|path| {
      let name = path.file_stem().unwrap_or_default().to_string_lossy();
      check_one(&name, path)
        .err()
        .map(|error| format!("{}: {error}", path.display()))
    })
    .collect();
  assert!(
    failures.is_empty(),
    "golden files are out of date; after a deliberate change of the wire format run \
     `{UPDATE}=1 cargo test -p teamcraft-client-api --test suite`, check the diff and update the \
     Android and iOS wire types:\n{}",
    failures.join("\n")
  );
}

/// The file must be exactly what its type writes.
fn check<T: DeserializeOwned + Serialize>(path: &Path) -> Result<(), String> {
  let (golden, parsed) = read::<T>(path)?;
  let written = serde_json::to_value(parsed).map_err(|error| error.to_string())?;
  if written == golden {
    return Ok(());
  }
  if std::env::var_os(UPDATE).is_some() {
    let text = serde_json::to_string_pretty(&written).map_err(|error| error.to_string())?;
    return fs::write(path, text + "\n").map_err(|error| error.to_string());
  }
  let mut differences = Vec::new();
  describe_differences("$", &golden, &written, &mut differences);
  Err(differences.join(", "))
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<(Value, T), String> {
  let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
  let golden: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
  let parsed = serde_json::from_value(golden.clone()).map_err(|error| error.to_string())?;
  Ok((golden, parsed))
}

/// Which members the type dropped, added or changed, by their path.
fn describe_differences(path: &str, golden: &Value, written: &Value, found: &mut Vec<String>) {
  match (golden, written) {
    (Value::Object(golden), Value::Object(written)) => {
      for (key, value) in golden {
        match written.get(key) {
          Some(other) => describe_differences(&format!("{path}.{key}"), value, other, found),
          None => found.push(format!("{path}.{key} is not written")),
        }
      }
      for (key, value) in written.iter().filter(|(key, _)| !golden.contains_key(*key)) {
        found.push(format!("{path}.{key} is missing in the file ({value})"));
      }
    },
    (Value::Array(golden), Value::Array(written)) if golden.len() == written.len() => {
      for (index, (value, other)) in golden.iter().zip(written).enumerate() {
        describe_differences(&format!("{path}[{index}]"), value, other, found);
      }
    },
    _ if golden != written => found.push(format!("{path} is {written}, the file has {golden}")),
    _ => {},
  }
}

fn unlisted(name: &str) -> String {
  format!("no type is listed for `{name}` in golden_wire.rs")
}
