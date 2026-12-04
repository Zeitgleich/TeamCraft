//! The calendar's client model (docs/calendar.md §4, §8, §10, §11): events and tasks, their
//! iCalendar form, recurrence in the entry's time zone, the revision merge, the layout of the views,
//! reminder planning and the personal settings. Pure logic: no I/O, no clock (callers pass `now`),
//! builds for the browser. The core keeps the store, sync and outbox; the shells draw.
//!
//! The recurrence expansion is also the server's for meeting series ([`expand::RuleStarts`],
//! [`rrule::RecurrenceRule::from_meeting`]): one implementation, so a meeting and its calendar
//! event agree on every occurrence.

pub mod access;
pub mod busy;
pub mod colleagues;
pub mod entry;
pub mod expand;
pub mod find_time;
pub mod ical;
pub mod invitation;
pub mod layout;
pub mod mail_html;
pub mod mail_texts;
pub mod mail_when;
pub mod mapping;
pub mod merge;
pub mod reminder_draft;
pub mod reminders;
pub mod repeat;
pub mod rrule;
pub mod screen;
pub mod settings;
pub mod split;
pub mod time;
pub mod view;
pub mod vtimezone;
