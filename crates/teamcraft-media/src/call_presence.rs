//! Who came and who went, as sounds (#2493): decides from the engine's roster events when the
//! "answered", "joined" and "left" sounds play, and when a host's "waiting in the lobby" sound
//! may play. Pure: the cue player feeds it engine events and its own playback clock (the time
//! played since the call started), so the rules are tested without sleeping.
//!
//! - The first person who comes while this device is alone in the call is the answer: the caller
//!   hears "answered" when the callee picks up.
//! - Joins in quick succession sound once; so do leaves.
//! - A leave waits a few seconds: the same person back within them (a dropped connection, an
//!   app restart, a switch to another device) makes no sound at all.
//! - Nothing sounds for the user's own other devices, for the call's bots (recorder, notetaker),
//!   above the participant threshold, while this device reconnects, or for a moment after it
//!   joined or got back: people already there are the roster catching up, not news.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use teamcraft_proto::{CallParticipant, DeviceId, UserId};

use crate::call_engine::CallEngineEvent;

/// Joins (or leaves, or knocks) within this long of the last one that sounded make no new sound.
pub const COALESCE: Duration = Duration::from_millis(2000);
/// A leave sounds only once the person has stayed away this long.
pub const REJOIN_GRACE: Duration = Duration::from_secs(4);
/// After this device joined or got back, roster events of this long only update the roster.
pub const SETTLE: Duration = Duration::from_secs(3);

/// Which presence sounds play, and up to how many people join and leave sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresenceCues {
  pub answered: bool,
  pub joined: bool,
  pub left: bool,
  pub lobby: bool,
  /// 0.0 (silent) to 1.0 (the sounds' full, already modest level).
  pub volume: f32,
  /// Above this many people in the call, joins and leaves make no sound.
  pub max_participants: usize,
}

/// What a call driver needs for the presence sounds: the settings and the call's bots.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresenceSetup {
  pub cues: PresenceCues,
  /// The recorder and notetaker bots of the verified policies: they come and go silently.
  pub quiet_users: Vec<UserId>,
}

/// One presence sound to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceCue {
  Answered,
  Joined,
  Left,
  LobbyWaiting,
}

/// The roster as far as the sounds care, and when each sound last played.
#[derive(Debug)]
pub struct PresenceTracker {
  settings: PresenceCues,
  own_user: UserId,
  /// Users whose comings and goings never sound: the call's bots.
  quiet_users: BTreeSet<UserId>,
  /// Every device in the call but this one, with its user.
  present: BTreeMap<DeviceId, UserId>,
  /// People who left and may still come back within [`REJOIN_GRACE`]: who, when, and how many
  /// people were in the call before.
  leaving: Vec<Leave>,
  /// Roster events before this only update the roster.
  quiet_until: Duration,
  is_reconnecting: bool,
  /// Somebody else (not a bot) was in the call since this device joined: no more "answered".
  has_had_company: bool,
  maybe_last_join: Option<Duration>,
  maybe_last_leave: Option<Duration>,
  maybe_last_knock: Option<Duration>,
}

#[derive(Debug, Clone, Copy)]
struct Leave {
  user: UserId,
  at: Duration,
  people_before: usize,
}

impl Default for PresenceCues {
  fn default() -> Self {
    Self {
      answered: true,
      joined: true,
      left: true,
      lobby: true,
      volume: 1.0,
      max_participants: 15,
    }
  }
}

impl PresenceSetup {
  /// The tracker of a call this user (`own_user`) is in.
  pub fn tracker(&self, own_user: UserId) -> PresenceTracker {
    PresenceTracker::new(self.cues, own_user, self.quiet_users.iter().copied())
  }
}

impl PresenceTracker {
  pub fn new(
    settings: PresenceCues,
    own_user: UserId,
    quiet_users: impl IntoIterator<Item = UserId>,
  ) -> Self {
    Self {
      settings,
      own_user,
      quiet_users: quiet_users.into_iter().collect(),
      present: BTreeMap::new(),
      leaving: Vec::new(),
      quiet_until: Duration::ZERO,
      is_reconnecting: false,
      has_had_company: false,
      maybe_last_join: None,
      maybe_last_leave: None,
      maybe_last_knock: None,
    }
  }

  pub fn settings(&self) -> PresenceCues {
    self.settings
  }

  /// Changes the settings; leaves still waiting out their grace follow the new ones.
  pub fn set_settings(&mut self, settings: PresenceCues) {
    self.settings = settings;
  }

  /// Takes one engine event at `now` (time since the call started); the sound it calls for.
  pub fn on_event(&mut self, event: &CallEngineEvent, now: Duration) -> Option<PresenceCue> {
    match event {
      CallEngineEvent::Joined { participants, .. } => {
        self.present.clear();
        self.leaving.clear();
        for participant in participants {
          self.note_present(participant);
        }
        self.quiet_until = now + SETTLE;
        None
      },
      CallEngineEvent::Reconnecting => {
        self.is_reconnecting = true;
        // Whoever left meanwhile is the roster catching up afterwards, not news.
        self.leaving.clear();
        None
      },
      CallEngineEvent::Reconnected => {
        self.is_reconnecting = false;
        self.leaving.clear();
        self.quiet_until = now + SETTLE;
        None
      },
      CallEngineEvent::ParticipantJoined(participant) => self.joined(participant, now),
      CallEngineEvent::ParticipantLeft(device) => {
        self.left(*device, now);
        None
      },
      _ => None,
    }
  }

  /// Leaves whose grace ran out by `now`: one "left" for all of them.
  pub fn tick(&mut self, now: Duration) -> Option<PresenceCue> {
    if self.leaving.iter().all(|leave| now < leave.at + REJOIN_GRACE) {
      return None;
    }
    let (due, waiting): (Vec<Leave>, Vec<Leave>) = self
      .leaving
      .iter()
      .partition(|leave| now >= leave.at + REJOIN_GRACE);
    self.leaving = waiting;
    let max = self.settings.max_participants;
    let is_sounding = self.settings.left
      && due.iter().any(|leave| leave.people_before <= max)
      && !is_within(self.maybe_last_leave, now, COALESCE);
    is_sounding.then(|| {
      self.maybe_last_leave = Some(now);
      PresenceCue::Left
    })
  }

  /// Somebody new waits in the lobby of a meeting this user hosts.
  pub fn lobby_waiting(&mut self, now: Duration) -> Option<PresenceCue> {
    if !self.settings.lobby || is_within(self.maybe_last_knock, now, COALESCE) {
      return None;
    }
    self.maybe_last_knock = Some(now);
    Some(PresenceCue::LobbyWaiting)
  }

  fn joined(&mut self, participant: &CallParticipant, now: Duration) -> Option<PresenceCue> {
    let was_alone = !self.has_had_company;
    self.note_present(participant);
    let user = participant.user_id;
    if user == self.own_user || self.quiet_users.contains(&user) {
      return None;
    }
    // Back within the grace (a dropped connection, a restart, another device): no news.
    let before = self.leaving.len();
    self.leaving.retain(|leave| leave.user != user);
    if self.leaving.len() != before || self.is_quiet(now) {
      return None;
    }
    if was_alone && self.settings.answered {
      self.maybe_last_join = Some(now);
      return Some(PresenceCue::Answered);
    }
    let is_sounding = self.settings.joined
      && self.people() <= self.settings.max_participants
      && !is_within(self.maybe_last_join, now, COALESCE);
    is_sounding.then(|| {
      self.maybe_last_join = Some(now);
      PresenceCue::Joined
    })
  }

  fn left(&mut self, device: DeviceId, now: Duration) {
    let people_before = self.people();
    let Some(user) = self.present.remove(&device) else {
      return;
    };
    if user == self.own_user || self.quiet_users.contains(&user) || self.is_quiet(now) {
      return;
    }
    // Another device of the same person is still in: the person didn't leave.
    if self.present.values().any(|other| *other == user) {
      return;
    }
    self.leaving.push(Leave {
      user,
      at: now,
      people_before,
    });
  }

  fn note_present(&mut self, participant: &CallParticipant) {
    self.present.insert(participant.device_id, participant.user_id);
    let user = participant.user_id;
    if user != self.own_user && !self.quiet_users.contains(&user) {
      self.has_had_company = true;
    }
  }

  fn is_quiet(&self, now: Duration) -> bool {
    self.is_reconnecting || now < self.quiet_until
  }

  /// People (not devices, not bots) in the call, this user included.
  fn people(&self) -> usize {
    let mut users: BTreeSet<UserId> = self
      .present
      .values()
      .copied()
      .filter(|user| !self.quiet_users.contains(user))
      .collect();
    users.insert(self.own_user);
    users.len()
  }
}

fn is_within(maybe_last: Option<Duration>, now: Duration, window: Duration) -> bool {
  maybe_last.is_some_and(|last| now < last + window)
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{CallId, Id, MediaStreamId, Snowflake};

  use super::*;

  const OWN: i64 = 1;
  const BOT: i64 = 99;

  mod answered {
    use super::*;

    #[test]
    fn the_first_person_to_come_while_alone_is_the_answer() {
      let mut tracker = alone();
      assert_eq!(join(&mut tracker, 2, 20, secs(10)), Some(PresenceCue::Answered));
      // The next one is an ordinary join.
      assert_eq!(join(&mut tracker, 3, 30, secs(20)), Some(PresenceCue::Joined));
    }

    #[test]
    fn joining_a_call_with_people_in_it_is_no_answer() {
      let mut tracker = tracker();
      tracker.on_event(&joined_call(&[(2, 20)]), secs(0));
      assert_eq!(join(&mut tracker, 3, 30, secs(10)), Some(PresenceCue::Joined));
    }

    #[test]
    fn without_the_answered_sound_the_answer_is_a_join() {
      let mut tracker = alone();
      tracker.set_settings(PresenceCues {
        answered: false,
        ..PresenceCues::default()
      });
      assert_eq!(join(&mut tracker, 2, 20, secs(10)), Some(PresenceCue::Joined));
    }

    #[test]
    fn a_bot_or_an_own_device_answers_nothing() {
      let mut tracker = alone();
      assert_eq!(join(&mut tracker, BOT, 990, secs(10)), None);
      assert_eq!(join(&mut tracker, OWN, 11, secs(11)), None);
      assert_eq!(join(&mut tracker, 2, 20, secs(12)), Some(PresenceCue::Answered));
    }
  }

  mod joins_and_leaves {
    use super::*;

    #[test]
    fn joins_in_quick_succession_sound_once() {
      let mut tracker = with_company();
      assert_eq!(join(&mut tracker, 3, 30, secs(10)), Some(PresenceCue::Joined));
      assert_eq!(join(&mut tracker, 4, 40, secs(10) + ms(500)), None);
      assert_eq!(join(&mut tracker, 5, 50, secs(11)), None);
      assert_eq!(join(&mut tracker, 6, 60, secs(13)), Some(PresenceCue::Joined));
    }

    #[test]
    fn a_leave_sounds_once_the_grace_is_over() {
      let mut tracker = with_company();
      assert_eq!(leave(&mut tracker, 20, secs(10)), None);
      assert_eq!(tracker.tick(secs(10) + REJOIN_GRACE - ms(20)), None);
      assert_eq!(tracker.tick(secs(10) + REJOIN_GRACE), Some(PresenceCue::Left));
      assert_eq!(tracker.tick(secs(30)), None, "once");
    }

    #[test]
    fn leaves_in_quick_succession_sound_once() {
      let mut tracker = tracker();
      tracker.on_event(&joined_call(&[(2, 20), (3, 30), (4, 40)]), secs(0));
      leave(&mut tracker, 20, secs(10));
      leave(&mut tracker, 30, secs(10) + ms(300));
      leave(&mut tracker, 40, secs(11));
      let sounds: Vec<_> = (0..400)
        .filter_map(|step| tracker.tick(secs(10) + ms(step * 20)))
        .collect();
      assert_eq!(sounds, vec![PresenceCue::Left]);
    }

    #[test]
    fn coming_back_within_the_grace_makes_no_sound() {
      let mut tracker = with_company();
      leave(&mut tracker, 20, secs(10));
      // The same person, back on the same device or another one.
      assert_eq!(join(&mut tracker, 2, 21, secs(12)), None);
      assert_eq!(tracker.tick(secs(30)), None);
    }

    #[test]
    fn coming_back_after_the_grace_is_a_leave_and_a_join() {
      let mut tracker = with_company();
      leave(&mut tracker, 20, secs(10));
      assert_eq!(tracker.tick(secs(10) + REJOIN_GRACE), Some(PresenceCue::Left));
      assert_eq!(join(&mut tracker, 2, 20, secs(20)), Some(PresenceCue::Joined));
    }

    #[test]
    fn one_of_two_devices_of_a_person_leaving_is_no_leave() {
      let mut tracker = tracker();
      tracker.on_event(&joined_call(&[(2, 20), (2, 21)]), secs(0));
      leave(&mut tracker, 21, secs(10));
      assert_eq!(tracker.tick(secs(30)), None);
    }

    #[test]
    fn own_other_devices_and_bots_make_no_sound() {
      let mut tracker = with_company();
      assert_eq!(join(&mut tracker, OWN, 11, secs(10)), None);
      assert_eq!(join(&mut tracker, BOT, 990, secs(20)), None);
      leave(&mut tracker, 11, secs(30));
      leave(&mut tracker, 990, secs(31));
      assert_eq!(tracker.tick(secs(60)), None);
    }

    #[test]
    fn switched_off_sounds_stay_silent() {
      let mut tracker = with_company();
      tracker.set_settings(PresenceCues {
        joined: false,
        left: false,
        ..PresenceCues::default()
      });
      assert_eq!(join(&mut tracker, 3, 30, secs(10)), None);
      leave(&mut tracker, 30, secs(20));
      assert_eq!(tracker.tick(secs(60)), None);
    }
  }

  mod threshold {
    use super::*;

    #[test]
    fn above_the_threshold_joins_and_leaves_are_silent() {
      let mut tracker = tracker();
      tracker.set_settings(PresenceCues {
        max_participants: 3,
        ..PresenceCues::default()
      });
      tracker.on_event(&joined_call(&[(2, 20)]), secs(0));
      // Three people now: still sounds.
      assert_eq!(join(&mut tracker, 3, 30, secs(10)), Some(PresenceCue::Joined));
      // Four: silent.
      assert_eq!(join(&mut tracker, 4, 40, secs(20)), None);
      // Four before the leave: silent too.
      leave(&mut tracker, 40, secs(30));
      assert_eq!(tracker.tick(secs(60)), None);
      // Three before this one.
      leave(&mut tracker, 30, secs(70));
      assert_eq!(tracker.tick(secs(90)), Some(PresenceCue::Left));
    }

    #[test]
    fn people_count_not_devices_or_bots() {
      let mut tracker = tracker();
      tracker.set_settings(PresenceCues {
        max_participants: 3,
        ..PresenceCues::default()
      });
      tracker.on_event(&joined_call(&[(2, 20), (2, 21), (OWN, 11), (BOT, 990)]), secs(0));
      assert_eq!(join(&mut tracker, 3, 30, secs(10)), Some(PresenceCue::Joined));
    }
  }

  mod reconnects {
    use super::*;

    #[test]
    fn the_roster_at_the_own_join_is_no_news() {
      let mut tracker = tracker();
      tracker.on_event(&joined_call(&[(2, 20)]), secs(0));
      // The roster catching up right after the join.
      assert_eq!(join(&mut tracker, 3, 30, secs(1)), None);
      assert_eq!(join(&mut tracker, 4, 40, secs(5)), Some(PresenceCue::Joined));
    }

    #[test]
    fn no_burst_after_the_own_reconnect() {
      let mut tracker = with_company();
      tracker.on_event(&CallEngineEvent::Reconnecting, secs(10));
      leave(&mut tracker, 20, secs(11));
      assert_eq!(join(&mut tracker, 3, 30, secs(12)), None);
      tracker.on_event(&CallEngineEvent::Reconnected, secs(15));
      // Who changed while away comes in as events right after.
      assert_eq!(join(&mut tracker, 4, 40, secs(15) + ms(100)), None);
      assert_eq!(join(&mut tracker, 2, 20, secs(16)), None);
      assert_eq!(tracker.tick(secs(60)), None);
      // Later news sounds again.
      assert_eq!(join(&mut tracker, 5, 50, secs(30)), Some(PresenceCue::Joined));
    }

    #[test]
    fn a_leave_waiting_when_the_own_connection_drops_stays_silent() {
      let mut tracker = with_company();
      leave(&mut tracker, 20, secs(10));
      tracker.on_event(&CallEngineEvent::Reconnecting, secs(11));
      assert_eq!(tracker.tick(secs(30)), None);
    }
  }

  mod lobby {
    use super::*;

    #[test]
    fn knocks_in_quick_succession_sound_once_and_follow_the_setting() {
      let mut tracker = with_company();
      assert_eq!(tracker.lobby_waiting(secs(10)), Some(PresenceCue::LobbyWaiting));
      assert_eq!(tracker.lobby_waiting(secs(11)), None);
      assert_eq!(tracker.lobby_waiting(secs(13)), Some(PresenceCue::LobbyWaiting));
      tracker.set_settings(PresenceCues {
        lobby: false,
        ..PresenceCues::default()
      });
      assert_eq!(tracker.lobby_waiting(secs(30)), None);
    }
  }

  /// In the call alone, past the settle time.
  fn alone() -> PresenceTracker {
    let mut tracker = tracker();
    tracker.on_event(&joined_call(&[]), secs(0));
    tracker
  }

  /// In the call with user 2 (device 20), past the settle time.
  fn with_company() -> PresenceTracker {
    let mut tracker = tracker();
    tracker.on_event(&joined_call(&[(2, 20)]), secs(0));
    tracker
  }

  fn tracker() -> PresenceTracker {
    PresenceTracker::new(PresenceCues::default(), user(OWN), [user(BOT)])
  }

  fn join(
    tracker: &mut PresenceTracker,
    user_raw: i64,
    device_raw: i64,
    now: Duration,
  ) -> Option<PresenceCue> {
    tracker.on_event(
      &CallEngineEvent::ParticipantJoined(participant(user_raw, device_raw)),
      now,
    )
  }

  fn leave(tracker: &mut PresenceTracker, device_raw: i64, now: Duration) -> Option<PresenceCue> {
    tracker.on_event(&CallEngineEvent::ParticipantLeft(device(device_raw)), now)
  }

  fn joined_call(people: &[(i64, i64)]) -> CallEngineEvent {
    CallEngineEvent::Joined {
      call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
      participants: people
        .iter()
        .map(|(user_raw, device_raw)| participant(*user_raw, *device_raw))
        .collect(),
    }
  }

  fn participant(user_raw: i64, device_raw: i64) -> CallParticipant {
    CallParticipant {
      user_id: user(user_raw),
      device_id: device(device_raw),
      audio_stream_id: MediaStreamId(device_raw as u32),
    }
  }

  fn user(raw: i64) -> UserId {
    UserId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn device(raw: i64) -> DeviceId {
    DeviceId::from_snowflake(Snowflake::new(raw).unwrap())
  }

  fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
  }

  fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
  }
}
