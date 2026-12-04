//! The revision conflict flow (docs/calendar.md §11): a save the server refused as stale is merged
//! field by field with the current version against the version both started from, then retried.
//! A field only one side changed takes that change; when both changed it differently the local save
//! (the later one) wins and the field is reported, so the app can show the losing value once
//! ("Changed by B while you edited").

use super::entry::{CalendarEntry, EntryDetails};

/// A field of an entry, as the merge sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntryField {
  /// Event or task: both sides turned the entry into different kinds; the whole entry is ours.
  Kind,
  Title,
  /// An event's start, end and zones, or a task's start and due time.
  Time,
  Location,
  Description,
  Color,
  ShowAs,
  Status,
  Reminders,
  Recurrence,
  Meeting,
  /// `ATTENDEE` and `ORGANIZER` (kept as iCalendar until meetings become events).
  Attendees,
  Priority,
  Assignees,
  /// Everything else the entry carries (other tools' properties and components).
  Other,
}

/// The merged entry and the fields both sides changed differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
  pub merged: CalendarEntry,
  /// Fields where the remote value was overwritten by ours; empty when the merge was clean.
  pub conflicts: Vec<EntryField>,
}

/// Merges `ours` (the local edit) and `theirs` (the server's current version) against `base` (the
/// version the local edit started from). The result's `SEQUENCE` is the higher of both.
pub fn merge_entries(base: &CalendarEntry, ours: &CalendarEntry, theirs: &CalendarEntry) -> MergeOutcome {
  let mut merger = Merger::default();
  let details = match (&base.details, &ours.details, &theirs.details) {
    (EntryDetails::Event(base), EntryDetails::Event(ours), EntryDetails::Event(theirs)) => {
      let mut merged = ours.clone();
      merged.timing = merger.field(EntryField::Time, &base.timing, &ours.timing, &theirs.timing);
      merged.show_as = merger.field(EntryField::ShowAs, &base.show_as, &ours.show_as, &theirs.show_as);
      merged.status = merger.field(EntryField::Status, &base.status, &ours.status, &theirs.status);
      EntryDetails::Event(merged)
    },
    (EntryDetails::Task(base), EntryDetails::Task(ours), EntryDetails::Task(theirs)) => {
      let mut merged = ours.clone();
      let times = merger.field(
        EntryField::Time,
        &(&base.maybe_start, &base.maybe_due),
        &(&ours.maybe_start, &ours.maybe_due),
        &(&theirs.maybe_start, &theirs.maybe_due),
      );
      merged.maybe_start = times.0.clone();
      merged.maybe_due = times.1.clone();
      merged.priority = merger.field(
        EntryField::Priority,
        &base.priority,
        &ours.priority,
        &theirs.priority,
      );
      merged.progress = merger.field(
        EntryField::Status,
        &base.progress,
        &ours.progress,
        &theirs.progress,
      );
      merged.assignees = merger.field(
        EntryField::Assignees,
        &base.assignees,
        &ours.assignees,
        &theirs.assignees,
      );
      EntryDetails::Task(merged)
    },
    // The kind changed: one side's change is taken whole.
    _ => merger.field(EntryField::Kind, &base.details, &ours.details, &theirs.details),
  };
  let (base_attendees, base_other) = split_attendees(base);
  let (ours_attendees, ours_other) = split_attendees(ours);
  let (theirs_attendees, theirs_other) = split_attendees(theirs);
  let attendees = merger.field(
    EntryField::Attendees,
    &base_attendees,
    &ours_attendees,
    &theirs_attendees,
  );
  let other = merger.field(
    EntryField::Other,
    &(base_other, &base.extra_components),
    &(ours_other, &ours.extra_components),
    &(theirs_other, &theirs.extra_components),
  );
  let merged = CalendarEntry {
    uid: ours.uid.clone(),
    maybe_recurrence_id: ours.maybe_recurrence_id.clone(),
    sequence: ours.sequence.max(theirs.sequence),
    title: merger.field(EntryField::Title, &base.title, &ours.title, &theirs.title),
    maybe_location: merger.field(
      EntryField::Location,
      &base.maybe_location,
      &ours.maybe_location,
      &theirs.maybe_location,
    ),
    maybe_description: merger.field(
      EntryField::Description,
      &base.maybe_description,
      &ours.maybe_description,
      &theirs.maybe_description,
    ),
    maybe_color: merger.field(
      EntryField::Color,
      &base.maybe_color,
      &ours.maybe_color,
      &theirs.maybe_color,
    ),
    reminders: merger.field(
      EntryField::Reminders,
      &base.reminders,
      &ours.reminders,
      &theirs.reminders,
    ),
    recurrence: merger.field(
      EntryField::Recurrence,
      &base.recurrence,
      &ours.recurrence,
      &theirs.recurrence,
    ),
    maybe_meeting: merger.field(
      EntryField::Meeting,
      &base.maybe_meeting,
      &ours.maybe_meeting,
      &theirs.maybe_meeting,
    ),
    details,
    extra_properties: attendees.into_iter().chain(other.0).collect(),
    extra_components: other.1.clone(),
  };
  let mut conflicts = merger.conflicts;
  conflicts.sort_unstable();
  MergeOutcome { merged, conflicts }
}

/// Collects the fields both sides changed differently.
#[derive(Default)]
struct Merger {
  conflicts: Vec<EntryField>,
}

impl Merger {
  /// Theirs when only they changed it, ours otherwise; a conflict when both changed it differently.
  fn field<T: PartialEq + Clone>(&mut self, field: EntryField, base: &T, ours: &T, theirs: &T) -> T {
    if ours == base {
      return theirs.clone();
    }
    if theirs != base && theirs != ours {
      self.conflicts.push(field);
    }
    ours.clone()
  }
}

/// The entry's attendee properties and its other unknown properties.
fn split_attendees(entry: &CalendarEntry) -> (Vec<super::ical::Property>, Vec<super::ical::Property>) {
  entry
    .extra_properties
    .iter()
    .cloned()
    .partition(|property| matches!(property.name.as_str(), "ATTENDEE" | "ORGANIZER"))
}

#[cfg(test)]
mod tests {
  use jiff::SignedDuration;
  use jiff::civil::date;

  use super::*;
  use crate::calendar::entry::{EntryUid, EventTiming, Reminder, TaskPriority};
  use crate::calendar::ical::Property;
  use crate::calendar::time::{CalendarTime, TimeZoneRef, WallTime};

  #[test]
  fn changes_to_different_fields_merge_cleanly() {
    let base = event();
    let mut ours = base.clone();
    ours.title = "Planning (room changed)".to_owned();
    let mut theirs = base.clone();
    theirs.maybe_location = Some("Room B".to_owned());
    theirs.sequence = 3;
    let outcome = merge_entries(&base, &ours, &theirs);
    assert!(outcome.conflicts.is_empty());
    assert_eq!(outcome.merged.title, "Planning (room changed)");
    assert_eq!(outcome.merged.maybe_location.as_deref(), Some("Room B"));
    assert_eq!(outcome.merged.sequence, 3);
  }

  #[test]
  fn the_same_field_changed_on_both_sides_keeps_ours_and_reports_it() {
    let base = event();
    let mut ours = base.clone();
    ours.title = "Ours".to_owned();
    ours.reminders = vec![Reminder::before_start(SignedDuration::from_mins(5))];
    let mut theirs = base.clone();
    theirs.title = "Theirs".to_owned();
    theirs.reminders = vec![Reminder::before_start(SignedDuration::from_mins(30))];
    let outcome = merge_entries(&base, &ours, &theirs);
    assert_eq!(outcome.merged.title, "Ours");
    assert_eq!(outcome.conflicts, vec![EntryField::Title, EntryField::Reminders]);
  }

  #[test]
  fn the_same_change_on_both_sides_is_no_conflict() {
    let base = event();
    let mut ours = base.clone();
    ours.maybe_description = Some("Agenda".to_owned());
    let theirs = ours.clone();
    assert!(merge_entries(&base, &ours, &theirs).conflicts.is_empty());
  }

  #[test]
  fn a_moved_event_and_a_new_attendee_merge() {
    let base = event();
    let mut ours = base.clone();
    if let EntryDetails::Event(details) = &mut ours.details {
      details.timing = timed(date(2026, 11, 3).at(10, 0, 0, 0));
    }
    let mut theirs = base.clone();
    theirs
      .extra_properties
      .push(Property::new("ATTENDEE", "mailto:b@example.com"));
    let outcome = merge_entries(&base, &ours, &theirs);
    assert!(outcome.conflicts.is_empty());
    assert_eq!(outcome.merged.extra_properties.len(), 1);
    let EntryDetails::Event(details) = &outcome.merged.details else {
      panic!("an event")
    };
    assert_eq!(details.timing, timed(date(2026, 11, 3).at(10, 0, 0, 0)));
  }

  #[test]
  fn both_moving_the_event_conflicts_on_time() {
    let base = event();
    let mut ours = base.clone();
    let mut theirs = base.clone();
    if let EntryDetails::Event(details) = &mut ours.details {
      details.timing = timed(date(2026, 11, 3).at(10, 0, 0, 0));
    }
    if let EntryDetails::Event(details) = &mut theirs.details {
      details.timing = timed(date(2026, 11, 4).at(10, 0, 0, 0));
    }
    assert_eq!(
      merge_entries(&base, &ours, &theirs).conflicts,
      vec![EntryField::Time]
    );
  }

  #[test]
  fn task_fields_merge_separately() {
    let base = CalendarEntry::task(EntryUid::new("t").unwrap(), "Report");
    let mut ours = base.clone();
    let mut theirs = base.clone();
    if let EntryDetails::Task(task) = &mut ours.details {
      task.priority = TaskPriority::HIGH;
    }
    if let EntryDetails::Task(task) = &mut theirs.details {
      task.maybe_due = Some(CalendarTime::Date(date(2026, 12, 4)));
    }
    let outcome = merge_entries(&base, &ours, &theirs);
    assert!(outcome.conflicts.is_empty());
    let EntryDetails::Task(task) = &outcome.merged.details else {
      panic!("a task")
    };
    assert_eq!(task.priority, TaskPriority::HIGH);
    assert_eq!(task.maybe_due, Some(CalendarTime::Date(date(2026, 12, 4))));
  }

  #[test]
  fn both_changing_the_kind_differently_keeps_ours() {
    let base = event();
    let mut ours = CalendarEntry::task(base.uid.clone(), "Planning");
    ours.title = base.title.clone();
    let mut theirs = base.clone();
    if let EntryDetails::Event(details) = &mut theirs.details {
      details.timing = timed(date(2026, 11, 9).at(9, 0, 0, 0));
    }
    let outcome = merge_entries(&base, &ours, &theirs);
    assert!(outcome.merged.is_task());
    assert_eq!(outcome.conflicts, vec![EntryField::Kind]);
  }

  fn event() -> CalendarEntry {
    CalendarEntry::event(
      EntryUid::new("e").unwrap(),
      "Planning",
      timed(date(2026, 11, 2).at(9, 0, 0, 0)),
    )
  }

  fn timed(start: jiff::civil::DateTime) -> EventTiming {
    EventTiming::Timed {
      start: WallTime::new(start, TimeZoneRef::Utc),
      end: WallTime::new(
        start.checked_add(SignedDuration::from_hours(1)).unwrap(),
        TimeZoneRef::Utc,
      ),
    }
  }
}
