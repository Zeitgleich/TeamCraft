//! Timed steps of the core (issues #1521, #1640; docs/tracing.md): named stretches of work
//! (`gateway_resume`, `catch_up_conversation`, `snapshot_build`) and how long the local store held
//! a thread up (a wait for another thread's group of writes, a group of writes), as `tracing`
//! spans. The trace layer of `teamcraft_client_api::crash_reporting::trace` times them, so the
//! measures, crash breadcrumbs and slow-root reports of every platform read the same spans. Until a
//! process turns collection on, a step costs one atomic load.
//!
//! A thread also remembers what its current stretch of work (a job, one poll of the sync loop) spent
//! most of its time in ([`begin_stretch`], [`main_part`]): a step, a wait, or one call of the store
//! ([`note_part`]). A report of a slow job names it (issue #2530).
//!
//! Only static names leave this module: no table, key, ID or value.

use std::cell::Cell;
use std::fmt;
use std::time::Duration;

use web_time::Instant;

/// A part that took at least this share of a stretch is what the stretch spent its time in, and
/// one inside another part stands for it when it took this share of it.
const MAIN_SHARE: f64 = 0.5;

thread_local! {
  static STRETCH: Cell<Stretch> = const { Cell::new(Stretch::NONE) };
}

/// A step that is timed until it is dropped; `None` while nothing collects spans.
#[must_use = "the step is timed until this is dropped"]
pub struct Step {
  _span: tracing::Span,
  name: &'static str,
  started: Instant,
}

/// A wait of the local store, timed until [`Mark::note`] or a drop.
pub(crate) struct Mark {
  _span: tracing::Span,
  name: &'static str,
  started: Instant,
}

/// What a stretch of a thread's work spent its time in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
  pub name: &'static str,
  /// The store call of another thread this one found in progress on the same connection, if it did:
  /// a call that took long behind one waited for it.
  pub maybe_behind: Option<&'static str>,
  started: Instant,
  ended: Instant,
}

/// The stretch a thread works on, with its longest part so far.
#[derive(Clone, Copy)]
struct Stretch {
  /// `None` outside a stretch: nothing is remembered then.
  maybe_began: Option<Instant>,
  maybe_longest: Option<Part>,
}

/// Times the rest of the scope as `name`: `let _step = timing::step("gateway_resume");`
pub fn step(name: &'static str) -> Option<Step> {
  let span = tracing::trace_span!("core.step", name);
  (!span.is_disabled()).then(|| Step {
    _span: span,
    name,
    started: Instant::now(),
  })
}

/// This thread begins a stretch of work (a job, a poll): [`main_part`] ends it.
pub fn begin_stretch() {
  STRETCH.set(Stretch {
    maybe_began: Some(Instant::now()),
    maybe_longest: None,
  });
}

/// Ends the thread's stretch and says what it spent at least half of its time in, if any one part
/// did. The innermost part that explains the ones around it.
pub fn main_part() -> Option<Part> {
  STRETCH.replace(Stretch::NONE).main_part(Instant::now())
}

/// Something of the thread's work that began at `started` ends now.
pub fn note_part(name: &'static str, maybe_behind: Option<&'static str>, started: Instant) {
  let mut stretch = STRETCH.get();
  if stretch.maybe_began.is_some() {
    stretch.note(Part {
      name,
      maybe_behind,
      started,
      ended: Instant::now(),
    });
    STRETCH.set(stretch);
  }
}

/// `crate::module::function::{{closure}}` → `function`: the function a job or request came from,
/// a name from the code (`std::any::type_name` of a closure it built). Generic arguments and the
/// `<Type as Trait>` of a trait method's path go; a name that leaves nothing is `job`.
pub fn code_name(type_name: &'static str) -> &'static str {
  // The last path segment outside any `<…>` that isn't a closure: `<A as B>::run::{{closure}}`
  // is `run`, not nothing (issue #1759: such jobs all showed as `job`).
  let bytes = type_name.as_bytes();
  let mut depth = 0usize;
  let mut segment_start = 0usize;
  let mut found: Option<(usize, usize)> = None;
  let mut index = 0;
  while index <= bytes.len() {
    let at_end = index == bytes.len();
    let is_separator = at_end || (depth == 0 && bytes[index] == b':' && bytes.get(index + 1) == Some(&b':'));
    if !at_end {
      match bytes[index] {
        b'<' => depth += 1,
        b'>' => depth = depth.saturating_sub(1),
        _ => {},
      }
    }
    if is_separator {
      let segment = &type_name[segment_start..index];
      // `a::b<c>` is `b`; `<A as B>` and `{{closure}}` are not names.
      let name_len = segment.find('<').unwrap_or(segment.len());
      if name_len > 0 && !segment.starts_with("{{") {
        found = Some((segment_start, segment_start + name_len));
      }
      segment_start = index + 2;
      index += 1;
    }
    index += 1;
  }
  found.map_or("job", |(from, to)| &type_name[from..to])
}

impl Drop for Step {
  fn drop(&mut self) {
    note_part(self.name, None, self.started);
  }
}

impl Drop for Mark {
  fn drop(&mut self) {
    note_part(self.name, None, self.started);
  }
}

impl fmt::Display for Part {
  /// `store.put`, or `store.get behind store.put`.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str(self.name)?;
    match self.maybe_behind {
      Some(behind) => write!(formatter, " behind {behind}"),
      None => Ok(()),
    }
  }
}

impl Part {
  fn took(&self) -> Duration {
    self.ended.saturating_duration_since(self.started)
  }
}

impl Stretch {
  const NONE: Self = Self {
    maybe_began: None,
    maybe_longest: None,
  };

  fn note(&mut self, part: Part) {
    let Some(began) = self.maybe_began else {
      return;
    };
    // A step held across an await began in an earlier poll: only its share of this one counts.
    let part = Part {
      started: part.started.max(began),
      ..part
    };
    let is_longer = self.maybe_longest.is_none_or(|longest| {
      let is_around = part.started <= longest.started;
      if is_around {
        // The part inside it ended first and says more, unless it was little of it.
        is_share(longest.took(), part.took()) == Some(false)
      } else {
        part.took() > longest.took()
      }
    });
    if is_longer {
      self.maybe_longest = Some(part);
    }
  }

  fn main_part(self, now: Instant) -> Option<Part> {
    let ran = now.saturating_duration_since(self.maybe_began?);
    self
      .maybe_longest
      .filter(|part| is_share(part.took(), ran) == Some(true))
  }
}

/// Whether `part` is at least [`MAIN_SHARE`] of `whole`; `None` when `whole` took no time.
fn is_share(part: Duration, whole: Duration) -> Option<bool> {
  (!whole.is_zero()).then_some(part.as_secs_f64() >= whole.as_secs_f64() * MAIN_SHARE)
}

impl Mark {
  /// A thread waits for another thread's group of writes (or reads) to end.
  pub(crate) fn lock_wait() -> Option<Self> {
    Self::from_span(
      "store_lock",
      tracing::trace_span!("store.lock_wait", name = "store_lock"),
    )
  }

  /// A thread that begins a group of writes lets the threads that waited for the last group go
  /// first ([`crate::store::SealedStore`]'s turn): a wait of its own, which no span showed (issue
  /// #2225).
  pub(crate) fn turn_wait() -> Option<Self> {
    Self::from_span(
      "store_turn",
      tracing::trace_span!("store.lock_wait", name = "store_turn"),
    )
  }

  /// A group of writes waits while the overdue purge of the write-ahead log holds writes back
  /// (`log_purger`): seconds at worst, and invisible in the reports before (issue #2225). Or
  /// while the purge truncates the log, as long as its syncs take (issue #2651).
  #[cfg(any(
    all(
      any(feature = "sqlcipher", feature = "sealed-sqlite"),
      not(target_arch = "wasm32")
    ),
    all(feature = "web-sqlite", target_arch = "wasm32")
  ))]
  pub(crate) fn purge_hold() -> Option<Self> {
    Self::from_span(
      "purge_hold",
      tracing::trace_span!("store.lock_wait", name = "purge_hold"),
    )
  }

  /// A group of writes holds the store, from its first write until it commits.
  pub(crate) fn write_group() -> Option<Self> {
    Self::from_span(
      "write_group",
      tracing::trace_span!("store.write_group", name = "write_group"),
    )
  }

  /// The wait ended.
  pub(crate) fn note(self) {
    drop(self);
  }

  fn from_span(name: &'static str, span: tracing::Span) -> Option<Self> {
    (!span.is_disabled()).then(|| Self {
      _span: span,
      name,
      started: Instant::now(),
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  mod parts {
    use super::*;

    #[test]
    fn a_stretch_is_named_by_the_part_that_took_most_of_it() {
      let times = Times::new();
      let mut stretch = times.stretch();
      stretch.note(times.part("store.get", 0, 5));
      stretch.note(times.part("store.put", 10, 3_000));
      stretch.note(times.part("store.list", 3_000, 3_100));
      assert_eq!(name_of(stretch, times.at(3_233)), Some("store.put"));
    }

    #[test]
    fn nothing_is_named_when_no_part_took_half() {
      let times = Times::new();
      let mut stretch = times.stretch();
      stretch.note(times.part("store.get", 0, 400));
      assert_eq!(name_of(stretch, times.at(1_000)), None);
      assert_eq!(name_of(times.stretch(), times.at(1_000)), None);
    }

    #[test]
    fn the_innermost_part_that_explains_the_others_wins() {
      let times = Times::new();
      let mut stretch = times.stretch();
      // The step around the call ends after it.
      stretch.note(times.part("store.put", 100, 2_900));
      stretch.note(times.part("upkeep_tick", 0, 3_000));
      assert_eq!(name_of(stretch, times.at(3_000)), Some("store.put"));
      // A call that was little of the step says nothing about it.
      let mut stretch = times.stretch();
      stretch.note(times.part("store.put", 100, 300));
      stretch.note(times.part("upkeep_tick", 0, 3_000));
      assert_eq!(name_of(stretch, times.at(3_000)), Some("upkeep_tick"));
    }

    #[test]
    fn a_step_of_an_earlier_poll_counts_only_for_its_share_of_this_one() {
      let times = Times::new();
      let mut stretch = Stretch {
        maybe_began: Some(times.at(10_000)),
        maybe_longest: None,
      };
      stretch.note(times.part("full_sync", 0, 10_100));
      assert_eq!(name_of(stretch, times.at(11_000)), None);
    }

    #[test]
    fn a_thread_remembers_only_inside_a_stretch() {
      let started = Instant::now();
      note_part("store.get", None, started);
      assert_eq!(main_part(), None);
    }

    #[test]
    fn a_part_says_what_it_waited_behind() {
      let times = Times::new();
      let mut part = times.part("store.get", 0, 1);
      assert_eq!(part.to_string(), "store.get");
      part.maybe_behind = Some("store.put");
      assert_eq!(part.to_string(), "store.get behind store.put");
    }

    fn name_of(stretch: Stretch, now: Instant) -> Option<&'static str> {
      stretch.main_part(now).map(|part| part.name)
    }

    /// Milliseconds after one moment, so no test depends on how long it runs.
    struct Times(Instant);

    impl Times {
      fn new() -> Self {
        Self(Instant::now())
      }

      fn at(&self, ms: u64) -> Instant {
        self.0 + Duration::from_millis(ms)
      }

      fn stretch(&self) -> Stretch {
        Stretch {
          maybe_began: Some(self.0),
          maybe_longest: None,
        }
      }

      fn part(&self, name: &'static str, from: u64, to: u64) -> Part {
        Part {
          name,
          maybe_behind: None,
          started: self.at(from),
          ended: self.at(to),
        }
      }
    }
  }

  #[test]
  fn code_names_are_the_function() {
    assert_eq!(
      code_name("teamcraft_ffi::TeamCraft::messages::{{closure}}"),
      "messages"
    );
    assert_eq!(
      code_name("a::b::conversations::{{closure}}::{{closure}}"),
      "conversations"
    );
    assert_eq!(code_name("a::TeamCraft::read<alloc::vec::Vec<u8>>"), "read");
    assert_eq!(code_name(""), "job");
    // A trait method's path starts with `<Type as Trait>` (issue #1759).
    assert_eq!(
      code_name("<teamcraft_ffi::TeamCraft as teamcraft_ffi::Settings>::settings_mark::{{closure}}"),
      "settings_mark"
    );
    assert_eq!(
      code_name("<alloc::vec::Vec<a::B> as c::D<e::F>>::run::{{closure}}::{{closure}}"),
      "run"
    );
    assert_eq!(code_name("a::b<c::d>::e::{{closure}}"), "e");
    assert_eq!(code_name("{{closure}}"), "job");
  }
}
