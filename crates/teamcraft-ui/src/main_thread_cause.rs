//! What held the page's thread, for the report of a long task (#2530, `main_thread_watch.rs`): the
//! core's or the UI's step that ran (docs/tracing.md), and what the browser's
//! `long-animation-frame` entry says about the scripts of the frame. Without it 24 reports named
//! no cause at all.
//!
//! The browser's texts can carry data (a script's URL, an element's ID): only kinds, event names and
//! function names that look like code pass.

use std::fmt;

use teamcraft_client_api::crash_reporting::trace::{ClosedSpan, OpenSpan};

/// What took at least this share of the task explains it.
const MAIN_SHARE: f64 = 0.5;
/// Longest function name of the browser's that is passed on.
const MAX_NAME_LEN: usize = 60;

/// A long task as the browser recorded it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LongTask {
  /// Unix time in milliseconds.
  pub start_ms: f64,
  pub duration_ms: f64,
  /// Style, layout and paint at the frame's end; 0 where the browser doesn't tell it.
  pub render_ms: f64,
  /// The frame's scripts; empty for a `longtask` entry, which names none.
  pub scripts: Vec<FrameScript>,
}

/// One script of a long frame (`PerformanceScriptTiming`), its texts as the browser gave them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameScript {
  /// `invokerType`: `event-listener`, `resolve-promise`, `user-callback`, …
  pub kind: String,
  /// `invoker`: `BUTTON#send.onclick`, `TimerHandler:setTimeout`, a script's URL.
  pub invoker: String,
  /// `sourceFunctionName`.
  pub function: String,
  pub duration_ms: f64,
  /// Style and layout the script forced (`forcedStyleAndLayoutDuration`).
  pub forced_layout_ms: f64,
}

/// What held the thread, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskCause {
  /// The step of our own code: its name in the trace layer.
  maybe_step: Option<&'static str>,
  /// The longest script: what started it, and its function.
  maybe_script: Option<String>,
  is_layout: bool,
}

impl TaskCause {
  /// The cause of `task`, from the spans that ended during it (`closed`) and those still open.
  pub fn of(task: &LongTask, closed: &[ClosedSpan], open: &[OpenSpan]) -> Self {
    let forced_layout_ms: f64 = task.scripts.iter().map(|script| script.forced_layout_ms).sum();
    Self {
      maybe_step: closed_step(task, closed).or_else(|| open_step(task, open)),
      maybe_script: task
        .scripts
        .iter()
        .max_by(|a, b| a.duration_ms.total_cmp(&b.duration_ms))
        .and_then(FrameScript::label),
      is_layout: task.render_ms + forced_layout_ms >= task.duration_ms * MAIN_SHARE,
    }
  }
}

impl fmt::Display for TaskCause {
  /// `snapshot_update in event-listener onclick`, `layout after user-callback`, `nothing named`.
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    let what = match (self.maybe_step, self.is_layout) {
      (_, true) => Some("layout"),
      (maybe_step, false) => maybe_step,
    };
    match (what, &self.maybe_script) {
      (Some(what), Some(script)) => write!(formatter, "{what} in {script}"),
      (Some(what), None) => formatter.write_str(what),
      (None, Some(script)) => formatter.write_str(script),
      (None, None) => formatter.write_str("nothing named"),
    }
  }
}

impl FrameScript {
  /// What started the script, then its function: `event-listener onclick handleClick`.
  fn label(&self) -> Option<String> {
    let kind = code_text(&self.kind)?;
    let invoker = match kind {
      // `BUTTON#id.onclick`, `IMG[src=…].onload`: the event alone.
      "event-listener" => self
        .invoker
        .rsplit('.')
        .next()
        .filter(|event| event.starts_with("on")),
      // A script's own URL.
      "classic-script" | "module-script" => None,
      _ => Some(self.invoker.as_str()),
    };
    let words = [Some(kind), invoker.and_then(code_text), code_text(&self.function)];
    Some(words.into_iter().flatten().collect::<Vec<_>>().join(" "))
  }
}

/// The step that explains the task: of those that covered at least half of it, the shortest, which
/// is the innermost.
fn closed_step(task: &LongTask, closed: &[ClosedSpan]) -> Option<&'static str> {
  let end_ms = task.start_ms + task.duration_ms;
  let covered_ms = |span: &ClosedSpan| {
    let overlap_ms = span.end_ms.min(end_ms) - span.start_ms.max(task.start_ms);
    // A span that is entered while it works says how long that was; the rest it only waited.
    span
      .maybe_phases
      .map_or(overlap_ms, |phases| overlap_ms.min(phases.busy_ms))
  };
  closed
    .iter()
    .filter(|span| !span.op.starts_with("http."))
    .filter(|span| covered_ms(span) >= task.duration_ms * MAIN_SHARE)
    .min_by(|a, b| (a.end_ms - a.start_ms).total_cmp(&(b.end_ms - b.start_ms)))
    .map(|span| span.description)
}

/// Else the step begun last that still runs and was running for most of the task.
fn open_step(task: &LongTask, open: &[OpenSpan]) -> Option<&'static str> {
  open
    .iter()
    .filter(|span| span.op == "core.step")
    .filter(|span| span.start_ms <= task.start_ms + task.duration_ms * MAIN_SHARE)
    .max_by(|a, b| a.start_ms.total_cmp(&b.start_ms))
    .map(|span| span.description)
}

/// `text` when it looks like a name from code; anything else (a URL, a selector) is left out.
fn code_text(text: &str) -> Option<&str> {
  let is_code = !text.is_empty()
    && text.len() <= MAX_NAME_LEN
    && text
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b'-' | b':' | b'.'));
  is_code.then_some(text)
}

#[cfg(test)]
mod tests {
  use teamcraft_client_api::crash_reporting::trace::Phases;
  use teamcraft_client_api::crash_reporting::{PerfStatus, SpanId, TraceId};

  use super::*;

  #[test]
  fn the_innermost_step_and_the_script_are_named() {
    let task = LongTask {
      scripts: vec![
        script("resolve-promise", "Response.json.then", "", 20.0),
        script("event-listener", "BUTTON#send-7421.onclick", "real", 700.0),
      ],
      ..task(800.0)
    };
    let closed = [
      span("core.step", "full_sync", -5_000.0, 5_000.0),
      span("core.step", "snapshot_update", 50.0, 780.0),
      span("core.read", "conversations", 100.0, 140.0),
      span("http.client", "GET /api/v1/me", 0.0, 800.0),
    ];
    assert_eq!(
      TaskCause::of(&task, &closed, &[]).to_string(),
      "snapshot_update in event-listener onclick real"
    );
  }

  #[test]
  fn a_span_that_only_waited_held_nothing() {
    let mut waiting = span("queue.shell", "query", 0.0, 800.0);
    waiting.maybe_phases = Some(Phases {
      queued_ms: 0.0,
      busy_ms: 2.0,
      idle_ms: 798.0,
    });
    assert_eq!(
      TaskCause::of(&task(800.0), &[waiting], &[]).to_string(),
      "nothing named"
    );
  }

  #[test]
  fn a_step_still_open_is_named_when_none_ended() {
    let open = |description, start_ms| OpenSpan {
      op: "core.step",
      description,
      start_ms: START_MS + start_ms,
      has_started: false,
    };
    let spans = [
      open("full_sync", -900.0),
      open("finish_full_sync", 10.0),
      open("later", 790.0),
    ];
    assert_eq!(
      TaskCause::of(&task(800.0), &[], &spans).to_string(),
      "finish_full_sync"
    );
  }

  #[test]
  fn layout_is_told_from_script() {
    let rendered = LongTask {
      render_ms: 450.0,
      scripts: vec![script("user-callback", "TimerHandler:setTimeout", "", 100.0)],
      ..task(800.0)
    };
    assert_eq!(
      TaskCause::of(&rendered, &[], &[]).to_string(),
      "layout in user-callback TimerHandler:setTimeout"
    );
    let mut forced = LongTask {
      scripts: vec![script("user-callback", "FrameRequestCallback", "", 700.0)],
      ..task(800.0)
    };
    forced.scripts[0].forced_layout_ms = 600.0;
    assert_eq!(
      TaskCause::of(&forced, &[], &[]).to_string(),
      "layout in user-callback FrameRequestCallback"
    );
  }

  #[test]
  fn nothing_the_browser_says_about_content_passes() {
    let label = |kind: &str, invoker: &str, function: &str| script(kind, invoker, function, 1.0).label();
    assert_eq!(
      label("module-script", "https://chat.example.com/app.js?token=1", "").as_deref(),
      Some("module-script")
    );
    assert_eq!(
      label("event-listener", "IMG[src=https://example.com/a.b/c].onload", "").as_deref(),
      Some("event-listener onload")
    );
    assert_eq!(
      label("event-listener", "DIV#Project A", "a b").as_deref(),
      Some("event-listener")
    );
    assert_eq!(
      label("user-callback", "https://example.com/x", &"n".repeat(61)).as_deref(),
      Some("user-callback")
    );
    assert_eq!(label("", "TimerHandler:setTimeout", ""), None);
  }

  const START_MS: f64 = 1_700_000_000_000.0;

  fn task(duration_ms: f64) -> LongTask {
    LongTask {
      start_ms: START_MS,
      duration_ms,
      ..LongTask::default()
    }
  }

  fn script(kind: &str, invoker: &str, function: &str, duration_ms: f64) -> FrameScript {
    FrameScript {
      kind: kind.to_owned(),
      invoker: invoker.to_owned(),
      function: function.to_owned(),
      duration_ms,
      forced_layout_ms: 0.0,
    }
  }

  fn span(op: &'static str, description: &'static str, from: f64, to: f64) -> ClosedSpan {
    ClosedSpan {
      op,
      description,
      trace_id: TraceId::parse(&"1".repeat(32)).unwrap(),
      span_id: SpanId::parse(&"1".repeat(16)).unwrap(),
      maybe_parent: None,
      start_ms: START_MS + from,
      end_ms: START_MS + to,
      maybe_phases: None,
      maybe_cpu_ms: None,
      status: PerfStatus::Ok,
      maybe_error: None,
      data: Vec::new(),
    }
  }
}
