//! Calendars in other apps (docs/calendar.md §7.2, §10.6). "Use in another app…" shares one
//! calendar with other apps (readable by the server, after a one-time notice per calendar); an app
//! password made with "Connect a calendar app" reaches every shared calendar, also those shared
//! later, or only chosen ones. Here: where each calendar stands, the notices, the requests and the
//! addresses the apps show once. The same rules for every app (desktop, web, phones), so a calendar
//! is offered alike everywhere; the server and the other members' devices check again.

use serde::{Deserialize, Serialize};
use teamcraft_proto::{
  CALDAV_PATH, CalendarAccessKind, CalendarAccessMode, CalendarAccessReach, CalendarAccessResponse,
  CalendarCaldavPolicy, CalendarFreeBusyPolicy, CalendarId, CalendarSubscribeLinkPolicy,
  CreateCalendarAppPasswordRequest, CreateCalendarSubscribeLinkRequest, MAX_CALENDAR_ACCESS_NAME_CHARS,
  UserId, WorkspacePolicy,
};

use super::reminder_draft::ReminderRules;
use super::settings::CalendarSettings;
use super::view::{CalendarScope, CalendarView, ProtectionView};

/// The path of one calendar under the CalDAV root: `calendars/<user id>/<calendar id>/`.
const CALENDARS_DIR: &str = "calendars";

/// The verified policy's rules for CalDAV access (docs/calendar.md §5.1, §7.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarAccessRules {
  pub caldav: CalendarCaldavPolicy,
  pub subscribe_links: CalendarSubscribeLinkPolicy,
  /// Whether busy times are published (docs/calendar.md §6.3): colleagues' calendars say so
  /// when they are off.
  #[serde(default)]
  pub free_busy: CalendarFreeBusyPolicy,
  /// How many reminders an entry may have and whether "E-mail" is offered (docs/calendar.md §8):
  /// the policy, and what the server last said about sending mail to this user.
  #[serde(default)]
  pub reminders: ReminderRules,
}

/// Where one calendar stands for calendar apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "standing", rename_all = "snake_case")]
pub enum CaldavStanding {
  /// Shared with other apps (readable by the server): connected apps show it.
  Included,
  /// End-to-end encrypted. `can_make_readable`: the user may share it with other apps ("Use in
  /// another app…": the owner of a personal calendar, any member of a team or whole-team calendar)
  /// and the policy allows it.
  Encrypted { can_make_readable: bool },
  /// The policy keeps it from calendar apps (`calendar_caldav`).
  NotAllowed,
  /// The owner shares it with people, so it stays encrypted (docs/calendar.md §5.4).
  SharedWithPeople,
  #[serde(other)]
  Unknown,
}

/// One calendar as "Use in another app…" and "Connect a calendar app" see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectCalendar {
  pub calendar_id: CalendarId,
  /// The calendar's name; empty for the default one (the app's own word for it).
  pub name: String,
  pub scope: CalendarScope,
  pub standing: CaldavStanding,
  /// An encrypted calendar the user hasn't seen the one-time notice for ("Calendar apps need the
  /// server to read this calendar"): asked before it is switched, then remembered in the synced
  /// settings (`CalendarLook::has_seen_caldav_notice`).
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub needs_notice: bool,
}

/// Where the user's calendars stand for other apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectPlan {
  /// Shared ones first, then the encrypted ones the user may share, then the rest; each group in
  /// the calendar list's order.
  pub calendars: Vec<ConnectCalendar>,
  /// The policy allows no calendar apps at all: the entries are disabled with the reason.
  pub is_caldav_forbidden: bool,
  /// The policy allows read-only subscribe links (off by default).
  pub allows_subscribe_links: bool,
}

/// Why the dialog can't make an app password yet, each at its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectProblem {
  /// The device name is empty.
  NameMissing,
  /// The device name is longer than [`MAX_CALENDAR_ACCESS_NAME_CHARS`].
  NameTooLong,
  /// "Only these calendars" with none chosen, or a calendar that isn't shared.
  NoCalendars,
}

/// The addresses the apps show once, after the password was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectAddresses {
  /// The CalDAV root (`https://host/dav/`): apps discover the calendars from it.
  pub server_url: String,
  /// Each calendar's own address the password reaches now, for apps that take one calendar at a
  /// time.
  pub calendar_urls: Vec<CalendarUrl>,
  /// What a phone reads from the QR code: `caldavs://user@host/dav/` (DAVx5 fills in the server
  /// and the username from it). No password: the user types or pastes it.
  #[serde(rename = "setup_uri", default, skip_serializing_if = "Option::is_none")]
  pub maybe_setup_uri: Option<String>,
}

/// One calendar's CalDAV address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarUrl {
  pub calendar_id: CalendarId,
  pub url: String,
}

impl Default for CalendarAccessRules {
  fn default() -> Self {
    Self::of(&WorkspacePolicy::default())
  }
}

impl CalendarAccessRules {
  pub fn of(policy: &WorkspacePolicy) -> Self {
    Self {
      caldav: policy.calendar_caldav.clone(),
      subscribe_links: policy.calendar_subscribe_links.clone(),
      free_busy: policy.calendar_free_busy.clone(),
      reminders: ReminderRules::of(policy, None),
    }
  }

  /// Whether the policy publishes busy times; a rule this app doesn't know counts as off.
  pub fn are_busy_times_published(&self) -> bool {
    self.free_busy == CalendarFreeBusyPolicy::Published
  }

  /// Whether calendars of this kind may be read by calendar apps at all. A rule this app doesn't
  /// know counts as forbidden.
  pub fn allows(&self, scope: CalendarScope) -> bool {
    match self.caldav {
      CalendarCaldavPolicy::Allowed => true,
      CalendarCaldavPolicy::TeamCalendarsOnly => scope != CalendarScope::Personal,
      CalendarCaldavPolicy::Forbidden | CalendarCaldavPolicy::Unknown(_) => false,
    }
  }

  pub fn allows_subscribe_links(&self) -> bool {
    self.subscribe_links == CalendarSubscribeLinkPolicy::Allowed
  }

  pub fn is_caldav_forbidden(&self) -> bool {
    !matches!(
      self.caldav,
      CalendarCaldavPolicy::Allowed | CalendarCaldavPolicy::TeamCalendarsOnly
    )
  }
}

impl CaldavStanding {
  /// Where `calendar` stands under `rules`.
  pub fn of(calendar: &CalendarView, rules: &CalendarAccessRules) -> Self {
    if !rules.allows(calendar.scope) {
      return Self::NotAllowed;
    }
    if calendar.maybe_sharing.is_some() {
      return Self::SharedWithPeople;
    }
    match calendar.protection {
      ProtectionView::ServerReadable | ProtectionView::ServerReadableUnconfirmed => Self::Included,
      // Personal: the owner. Team and whole-team: every member (guests have no calendar area);
      // the other members' devices check the commit's signer (e2ee.md §4.15).
      ProtectionView::Encrypted => Self::Encrypted {
        can_make_readable: !calendar.is_archived
          && (calendar.scope != CalendarScope::Personal || calendar.can_manage),
      },
    }
  }

  fn order(self) -> u8 {
    match self {
      Self::Included => 0,
      Self::Encrypted {
        can_make_readable: true,
      } => 1,
      Self::Encrypted {
        can_make_readable: false,
      } => 2,
      Self::SharedWithPeople | Self::NotAllowed | Self::Unknown => 3,
    }
  }
}

impl ConnectCalendar {
  /// Whether it is shared with other apps: an app password can reach it.
  pub fn is_shared(&self) -> bool {
    self.standing == CaldavStanding::Included
  }

  /// Whether "Use in another app…" switches it to readable.
  pub fn is_to_switch(&self) -> bool {
    self.standing
      == CaldavStanding::Encrypted {
        can_make_readable: true,
      }
  }
}

impl ConnectPlan {
  /// The calendars shared with other apps: what an app password for every shared calendar reaches
  /// now, and what "Only these calendars" offers.
  pub fn shared(&self) -> impl Iterator<Item = &ConnectCalendar> {
    self.calendars.iter().filter(|calendar| calendar.is_shared())
  }

  /// The encrypted calendars "Use in another app…" switches to readable.
  pub fn to_switch(&self) -> impl Iterator<Item = &ConnectCalendar> {
    self.calendars.iter().filter(|calendar| calendar.is_to_switch())
  }

  /// Those of [`Self::to_switch`] whose one-time notice the user hasn't confirmed yet.
  pub fn needing_notice(&self) -> impl Iterator<Item = &ConnectCalendar> {
    self.to_switch().filter(|calendar| calendar.needs_notice)
  }

  /// Whether every calendar of the plan that may be shared is shared by now (after the switch).
  pub fn is_ready(&self) -> bool {
    self.to_switch().next().is_none()
  }
}

/// Where `calendars` (the list's order) stand: all of them, or with `maybe_only` the one "Use in
/// another app…" was opened for. Archived calendars are left out. `settings` say which one-time
/// notices the user has confirmed. A calendar somebody shares with the user is theirs to connect.
pub fn connect_plan(
  calendars: &[CalendarView],
  rules: &CalendarAccessRules,
  settings: &CalendarSettings,
  maybe_only: Option<CalendarId>,
) -> ConnectPlan {
  let mut chosen: Vec<ConnectCalendar> = calendars
    .iter()
    .filter(|calendar| !calendar.is_archived && !calendar.is_shared_with_me())
    .filter(|calendar| maybe_only.is_none_or(|only| calendar.id == only))
    .map(|calendar| {
      let standing = CaldavStanding::of(calendar, rules);
      let has_seen = settings
        .calendars
        .get(&calendar.id)
        .is_some_and(|look| look.has_seen_caldav_notice);
      ConnectCalendar {
        calendar_id: calendar.id,
        name: calendar.name.clone(),
        scope: calendar.scope,
        standing,
        needs_notice: matches!(
          standing,
          CaldavStanding::Encrypted {
            can_make_readable: true
          }
        ) && !has_seen,
      }
    })
    .collect();
  // Stable: the list's order stays within each group.
  chosen.sort_by_key(|calendar| calendar.standing.order());
  ConnectPlan {
    calendars: chosen,
    is_caldav_forbidden: rules.is_caldav_forbidden(),
    allows_subscribe_links: rules.allows_subscribe_links(),
  }
}

/// The device name as it goes to the server, or why it can't.
pub fn checked_name(name: &str) -> Result<String, ConnectProblem> {
  let name = name.trim();
  if name.is_empty() {
    return Err(ConnectProblem::NameMissing);
  }
  if name.chars().count() > MAX_CALENDAR_ACCESS_NAME_CHARS {
    return Err(ConnectProblem::NameTooLong);
  }
  Ok(name.to_owned())
}

/// The synced settings after the user confirmed the notices of `plan`: shown once per calendar.
pub fn with_notices_seen(settings: &CalendarSettings, plan: &ConnectPlan) -> CalendarSettings {
  let mut next = settings.clone();
  for calendar in plan.needing_notice() {
    next
      .calendars
      .entry(calendar.calendar_id)
      .or_default()
      .has_seen_caldav_notice = true;
  }
  next
}

/// Whether the user has an app connection that shows every shared calendar: then "Use in another
/// app…" only shares the calendar ("It will appear in your connected calendar apps"); otherwise it
/// goes on to "Connect a calendar app".
pub fn has_app_connection(tokens: &[CalendarAccessResponse]) -> bool {
  tokens.iter().any(|token| {
    token.kind == CalendarAccessKind::AppPassword && token.reach == CalendarAccessReach::AllShared
  })
}

/// The plain name calendar apps show for a personal calendar shared with them, passed with the
/// switch (its own name is sealed): its name, or `default_name` (the app's word for the default
/// calendar). `None` for team calendars, whose names are plain anyway.
pub fn shared_name(calendar: &ConnectCalendar, default_name: &str) -> Option<String> {
  if calendar.scope != CalendarScope::Personal {
    return None;
  }
  let name = if calendar.name.trim().is_empty() {
    default_name.trim()
  } else {
    calendar.name.trim()
  };
  let name: String = name.chars().take(MAX_CALENDAR_ACCESS_NAME_CHARS).collect();
  (!name.is_empty()).then_some(name)
}

/// The request for a new app password named `name`: for every shared calendar (`maybe_only` is
/// `None`, the default), or only the chosen ones, each of them shared (`plan`). Every problem at
/// once, in the dialog's field order.
pub fn app_password_request(
  name: &str,
  mode: CalendarAccessMode,
  maybe_only: Option<&[CalendarId]>,
  plan: &ConnectPlan,
) -> Result<CreateCalendarAppPasswordRequest, Vec<ConnectProblem>> {
  let mut problems = Vec::new();
  let maybe_name = checked_name(name).map_err(|problem| problems.push(problem)).ok();
  let reach = match maybe_only {
    None => CalendarAccessReach::AllShared,
    Some(chosen) => {
      let calendars: Vec<CalendarId> = plan
        .shared()
        .map(|calendar| calendar.calendar_id)
        .filter(|id| chosen.contains(id))
        .collect();
      if calendars.is_empty() || calendars.len() != chosen.len() {
        problems.push(ConnectProblem::NoCalendars);
      }
      CalendarAccessReach::Selected { calendars }
    },
  };
  match maybe_name {
    Some(name) if problems.is_empty() => Ok(CreateCalendarAppPasswordRequest { name, mode, reach }),
    _ => Err(problems),
  }
}

/// The request for a read-only subscribe link to `calendar`, which must be shared.
pub fn subscribe_link_request(
  name: &str,
  calendar: &ConnectCalendar,
) -> Result<CreateCalendarSubscribeLinkRequest, Vec<ConnectProblem>> {
  let mut problems = Vec::new();
  let maybe_name = checked_name(name).map_err(|problem| problems.push(problem)).ok();
  if !calendar.is_shared() {
    problems.push(ConnectProblem::NoCalendars);
  }
  match maybe_name {
    Some(name) if problems.is_empty() => Ok(CreateCalendarSubscribeLinkRequest {
      name,
      calendar_id: calendar.calendar_id,
    }),
    _ => Err(problems),
  }
}

/// The addresses to show for a new app password: the server's `origin` (`https://host`), the path
/// and username the server answered, the user and the calendars the password reaches.
pub fn connect_addresses(
  origin: &str,
  path: &str,
  username: &str,
  user: UserId,
  calendars: &[CalendarId],
) -> ConnectAddresses {
  let origin = origin.trim_end_matches('/');
  ConnectAddresses {
    server_url: format!("{origin}{path}"),
    calendar_urls: calendars
      .iter()
      .map(|calendar| CalendarUrl {
        calendar_id: *calendar,
        url: format!("{origin}{CALDAV_PATH}{CALENDARS_DIR}/{user}/{calendar}/"),
      })
      .collect(),
    maybe_setup_uri: setup_uri(origin, username),
  }
}

/// A subscribe link as calendar apps take it: `webcal://host/path` (the secret is in the path).
pub fn subscribe_url(origin: &str, path: &str) -> String {
  let origin = origin.trim_end_matches('/');
  let host = origin
    .strip_prefix("https://")
    .or_else(|| origin.strip_prefix("http://"))
    .unwrap_or(origin);
  format!("webcal://{host}{path}")
}

/// `caldavs://user@host/dav/` (`caldav://` for a plain-http server) for the QR code; `None` for an
/// origin that isn't http(s).
fn setup_uri(origin: &str, username: &str) -> Option<String> {
  let (scheme, host) = match origin.strip_prefix("https://") {
    Some(host) => ("caldavs", host),
    None => ("caldav", origin.strip_prefix("http://")?),
  };
  (!host.is_empty()).then(|| format!("{scheme}://{}@{host}{CALDAV_PATH}", percent_encoded(username)))
}

/// The user part of a URI: unreserved characters stay, everything else is percent-encoded.
fn percent_encoded(text: &str) -> String {
  let mut encoded = String::with_capacity(text.len());
  for byte in text.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
      encoded.push(char::from(byte));
    } else {
      encoded.push_str(&format!("%{byte:02X}"));
    }
  }
  encoded
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calendar::view::{CalendarSharingView, CalendarSyncState, SharedEntries};

  const ORIGIN: &str = "https://chat.example.com/";

  mod plan {
    use super::*;

    /// Shared with people or readable for calendar apps, not both; and only the owner decides either.
    #[test]
    fn calendars_shared_with_people_stay_out_of_other_apps() {
      let mut mine = calendar(1, ProtectionView::Encrypted, CalendarScope::Personal, true);
      mine.maybe_sharing = Some(CalendarSharingView::Mine {
        people: Vec::new(),
        entries: SharedEntries::All,
        maybe_team: None,
      });
      let mut with_me = calendar(2, ProtectionView::Encrypted, CalendarScope::Personal, false);
      with_me.maybe_sharing = Some(CalendarSharingView::WithMe { owner: uid(9) });
      let plan = connect_plan(
        &[mine, with_me],
        &rules(CalendarCaldavPolicy::Allowed),
        &CalendarSettings::default(),
        None,
      );
      let standings: Vec<_> = plan
        .calendars
        .iter()
        .map(|calendar| (calendar.calendar_id, calendar.standing, calendar.is_to_switch()))
        .collect();
      assert_eq!(standings, [(cid(1), CaldavStanding::SharedWithPeople, false)]);
    }

    #[test]
    fn readable_calendars_come_first_then_those_switched_for_the_password() {
      let calendars = [
        calendar(1, ProtectionView::Encrypted, CalendarScope::Personal, true),
        calendar(2, ProtectionView::ServerReadable, team(), false),
        calendar(3, ProtectionView::Encrypted, team(), false),
        calendar(
          4,
          ProtectionView::ServerReadableUnconfirmed,
          CalendarScope::Personal,
          true,
        ),
        calendar(5, ProtectionView::Encrypted, CalendarScope::Personal, false),
      ];
      let plan = connect_plan(
        &calendars,
        &CalendarAccessRules::default(),
        &CalendarSettings::default(),
        None,
      );
      let order: Vec<String> = plan
        .calendars
        .iter()
        .map(|calendar| calendar.calendar_id.to_string())
        .collect();
      assert_eq!(order, ["2", "4", "1", "3", "5"]);
      // Any member may switch a team calendar; a personal one only its owner.
      let switched: Vec<String> = plan
        .to_switch()
        .map(|calendar| calendar.calendar_id.to_string())
        .collect();
      assert_eq!(switched, ["1", "3"]);
      assert_eq!(plan.shared().count(), 2);
      assert_eq!(plan.needing_notice().count(), 2);
      assert!(!plan.is_ready());
      assert!(!plan.is_caldav_forbidden);
      assert!(!plan.allows_subscribe_links);
    }

    #[test]
    fn the_notice_is_shown_once_per_calendar() {
      let calendars = [
        calendar(1, ProtectionView::Encrypted, CalendarScope::Personal, true),
        calendar(3, ProtectionView::Encrypted, team(), false),
      ];
      let rules = CalendarAccessRules::default();
      let plan = connect_plan(&calendars, &rules, &CalendarSettings::default(), None);
      let seen = with_notices_seen(&CalendarSettings::default(), &plan);
      let again = connect_plan(&calendars, &rules, &seen, None);
      assert_eq!(again.needing_notice().count(), 0);
      assert_eq!(again.to_switch().count(), 2);
    }

    #[test]
    fn the_policy_keeps_personal_calendars_or_all_of_them_out() {
      let calendars = [
        calendar(1, ProtectionView::Encrypted, CalendarScope::Personal, true),
        calendar(2, ProtectionView::ServerReadable, team(), false),
      ];
      let settings = CalendarSettings::default();
      let team_only = rules(CalendarCaldavPolicy::TeamCalendarsOnly);
      let plan = connect_plan(&calendars, &team_only, &settings, None);
      assert_eq!(plan.shared().count(), 1);
      assert_eq!(plan.calendars[1].standing, CaldavStanding::NotAllowed);
      assert!(!plan.calendars[1].needs_notice);

      let forbidden = rules(CalendarCaldavPolicy::Forbidden);
      let plan = connect_plan(&calendars, &forbidden, &settings, None);
      assert!(plan.is_caldav_forbidden);
      assert_eq!(plan.shared().count(), 0);

      let unknown = rules(CalendarCaldavPolicy::Unknown("later".to_owned()));
      assert!(connect_plan(&calendars, &unknown, &settings, None).is_caldav_forbidden);
    }

    #[test]
    fn one_calendar_and_no_archived_ones() {
      let mut archived = calendar(2, ProtectionView::ServerReadable, team(), false);
      archived.is_archived = true;
      let calendars = [
        calendar(1, ProtectionView::ServerReadable, CalendarScope::Personal, true),
        archived,
      ];
      let rules = CalendarAccessRules::default();
      let settings = CalendarSettings::default();
      assert_eq!(
        connect_plan(&calendars, &rules, &settings, None).calendars.len(),
        1
      );
      let only = connect_plan(&calendars, &rules, &settings, Some(cid(1)));
      assert_eq!(only.calendars.len(), 1);
      assert_eq!(only.calendars[0].calendar_id, cid(1));
      assert!(only.is_ready());
    }
  }

  mod requests {
    use super::*;

    #[test]
    fn an_app_password_reaches_every_shared_calendar_by_default() {
      let plan = connect_plan(
        &[calendar(
          3,
          ProtectionView::Encrypted,
          CalendarScope::Personal,
          false,
        )],
        &CalendarAccessRules::default(),
        &CalendarSettings::default(),
        None,
      );
      // Nothing is shared yet: the password still works for what is shared later.
      let request =
        app_password_request("  Laptop  ", CalendarAccessMode::ReadWrite, None, &plan).expect("valid");
      assert_eq!(request.name, "Laptop");
      assert_eq!(request.reach, CalendarAccessReach::AllShared);
    }

    #[test]
    fn only_shared_calendars_can_be_chosen() {
      let plan = connect_plan(
        &[
          calendar_named(1, "", ProtectionView::ServerReadable),
          calendar_named(2, "Holidays", ProtectionView::Encrypted),
        ],
        &CalendarAccessRules::default(),
        &CalendarSettings::default(),
        None,
      );
      let request =
        app_password_request("Phone", CalendarAccessMode::Read, Some(&[cid(1)]), &plan).expect("valid");
      assert_eq!(
        request.reach,
        CalendarAccessReach::Selected {
          calendars: vec![cid(1)]
        }
      );
      assert_eq!(
        app_password_request("Phone", CalendarAccessMode::Read, Some(&[cid(1), cid(2)]), &plan),
        Err(vec![ConnectProblem::NoCalendars])
      );
    }

    #[test]
    fn every_problem_is_named_at_once() {
      let plan = connect_plan(
        &[calendar(
          3,
          ProtectionView::Encrypted,
          CalendarScope::Personal,
          false,
        )],
        &CalendarAccessRules::default(),
        &CalendarSettings::default(),
        None,
      );
      assert_eq!(
        app_password_request(" ", CalendarAccessMode::Read, Some(&[]), &plan),
        Err(vec![ConnectProblem::NameMissing, ConnectProblem::NoCalendars])
      );
      let long = "x".repeat(MAX_CALENDAR_ACCESS_NAME_CHARS + 1);
      assert_eq!(checked_name(&long), Err(ConnectProblem::NameTooLong));
      assert_eq!(
        subscribe_link_request("Phone", &plan.calendars[0]),
        Err(vec![ConnectProblem::NoCalendars])
      );
    }

    #[test]
    fn a_subscribe_link_names_its_calendar() {
      let plan = connect_plan(
        &[calendar_named(2, "Holidays", ProtectionView::ServerReadable)],
        &CalendarAccessRules::default(),
        &CalendarSettings::default(),
        None,
      );
      let request = subscribe_link_request("Web calendar", &plan.calendars[0]).expect("valid");
      assert_eq!(request.calendar_id, cid(2));
    }

    #[test]
    fn a_personal_calendar_takes_its_name_along_when_shared() {
      let plan = connect_plan(
        &[
          calendar_named(1, "", ProtectionView::Encrypted),
          calendar_named(2, " Holidays ", ProtectionView::Encrypted),
          calendar(3, ProtectionView::Encrypted, team(), false),
        ],
        &CalendarAccessRules::default(),
        &CalendarSettings::default(),
        None,
      );
      let names: Vec<Option<String>> = plan
        .calendars
        .iter()
        .map(|calendar| shared_name(calendar, "My calendar"))
        .collect();
      assert_eq!(
        names,
        vec![Some("My calendar".to_owned()), Some("Holidays".to_owned()), None]
      );
    }

    #[test]
    fn a_connection_for_every_shared_calendar_counts() {
      let token = |kind: CalendarAccessKind, reach: CalendarAccessReach| CalendarAccessResponse {
        id: "1".parse().expect("id"),
        kind,
        name: "Laptop".to_owned(),
        mode: CalendarAccessMode::Read,
        reach,
        created_at: teamcraft_proto::UnixMillis(0),
        maybe_last_used_at: None,
      };
      let only = CalendarAccessReach::Selected {
        calendars: vec![cid(1)],
      };
      assert!(!has_app_connection(&[]));
      assert!(!has_app_connection(&[
        token(CalendarAccessKind::AppPassword, only.clone()),
        token(CalendarAccessKind::SubscribeLink, only),
      ]));
      assert!(has_app_connection(&[token(
        CalendarAccessKind::AppPassword,
        CalendarAccessReach::AllShared
      )]));
    }
  }

  mod addresses {
    use super::*;

    #[test]
    fn the_server_and_each_calendar_have_their_address() {
      let addresses = connect_addresses(ORIGIN, CALDAV_PATH, "a.user@example.com", uid(7), &[cid(9)]);
      assert_eq!(addresses.server_url, "https://chat.example.com/dav/");
      assert_eq!(
        addresses.calendar_urls[0].url,
        "https://chat.example.com/dav/calendars/7/9/"
      );
      assert_eq!(
        addresses.maybe_setup_uri.as_deref(),
        Some("caldavs://a.user%40example.com@chat.example.com/dav/")
      );
    }

    #[test]
    fn plain_http_and_odd_origins() {
      let addresses = connect_addresses("http://[::1]:8080", CALDAV_PATH, "dev", uid(1), &[]);
      assert_eq!(
        addresses.maybe_setup_uri.as_deref(),
        Some("caldav://dev@[::1]:8080/dav/")
      );
      assert_eq!(
        connect_addresses("tauri://localhost", CALDAV_PATH, "dev", uid(1), &[]).maybe_setup_uri,
        None
      );
    }

    #[test]
    fn subscribe_links_are_webcal() {
      assert_eq!(
        subscribe_url(ORIGIN, "/dav/subscribe/tcs_abc"),
        "webcal://chat.example.com/dav/subscribe/tcs_abc"
      );
    }
  }

  fn cid(id: u64) -> CalendarId {
    id.to_string().parse().expect("id")
  }

  fn uid(id: u64) -> UserId {
    id.to_string().parse().expect("id")
  }

  fn rules(caldav: CalendarCaldavPolicy) -> CalendarAccessRules {
    CalendarAccessRules {
      caldav,
      subscribe_links: CalendarSubscribeLinkPolicy::Forbidden,
      free_busy: CalendarFreeBusyPolicy::Published,
      reminders: ReminderRules::default(),
    }
  }

  fn team() -> CalendarScope {
    CalendarScope::Team {
      space_id: "5".parse().expect("id"),
    }
  }

  fn calendar_named(id: u64, name: &str, protection: ProtectionView) -> CalendarView {
    let mut view = calendar(id, protection, CalendarScope::Personal, true);
    view.name = name.to_owned();
    view
  }

  fn calendar(id: u64, protection: ProtectionView, scope: CalendarScope, can_manage: bool) -> CalendarView {
    CalendarView {
      id: cid(id),
      scope,
      name: format!("Calendar {id}"),
      maybe_color: None,
      protection,
      is_default: false,
      is_archived: false,
      is_hidden: false,
      can_manage,
      can_write: true,
      sync: CalendarSyncState::Synced,
      pending_writes: 0,
      failed_writes: 0,
      is_waiting_for_access: false,
      maybe_protection_notice: None,
      edit_rule: teamcraft_proto::CalendarEditRule::Everyone,
      maybe_readable_by: None,
      maybe_sharing: None,
    }
  }
}
