//! What the loops of all apps have to do (#2835): the phones run `SyncRunner`, the desktop app and
//! the browser have loops of their own, which the fake server can't drive. What a duty does is
//! tested where it is implemented; this only checks that no loop forgets one.

const LOOPS: [(&str, &str); 3] = [
  ("phones", include_str!("../../src/runner.rs")),
  (
    "desktop",
    include_str!("../../../../apps/desktop/src/core/runtime.rs"),
  ),
  ("web", include_str!("../../../teamcraft-ui/src/web_core.rs")),
];

/// Without it the sender never sees the second tick.
#[test]
fn every_loop_reports_stored_messages_as_delivered() {
  for (app, source) in LOOPS {
    assert_eq!(calls(source, "self.report_delivered()"), 1, "{app}");
    assert_eq!(
      calls(source, ".report_delivered(&mut self.connection,"),
      1,
      "{app}"
    );
  }
}

/// After a reconnect and on a network change. Without it a message or a failed save waits out the
/// rest of its pause.
#[test]
fn every_loop_goes_on_at_once_when_the_network_is_back() {
  for (app, source) in LOOPS {
    assert_eq!(
      calls(source, "client.network_back(&mut self.downloads)"),
      2,
      "{app}"
    );
  }
}

/// One more try with a new token, for the loops that keep a copy of it. The phones ask the app for
/// the token with every request.
#[test]
fn the_loops_with_a_token_copy_renew_a_refused_token() {
  for (app, source) in LOOPS.iter().filter(|(app, _)| *app != "phones") {
    assert_eq!(
      calls(source, "if error.is_refused_token()") + calls(source, "&& error.is_refused_token()"),
      1,
      "{app}"
    );
  }
}

/// How often `source` makes `call`, whatever the line breaks.
fn calls(source: &str, call: &str) -> usize {
  let squeeze = |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
  squeeze(source).matches(&squeeze(call)).count()
}
