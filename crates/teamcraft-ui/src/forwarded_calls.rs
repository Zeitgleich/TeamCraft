//! Checks that a call of the UI reaches the core (#2832).
//!
//! Most methods of [`ChatBackend`] have a default body, so a backend that forgets one compiles and
//! the page silently gets the default: an empty list, or nothing done. These tests read the
//! sources and fail for every method with a default that a backend neither has nor is listed here
//! with the reason why its default is right.
//!
//! [`ChatBackend`]: crate::backend::ChatBackend

use std::collections::BTreeSet;

const TRAIT: &str = include_str!("../../teamcraft-client-api/src/backend.rs");
const HYBRID: &str = include_str!("hybrid.rs");
const REMOTE_CHAT: &str = include_str!("remote_backend.rs");

/// Why a default is right, and for which methods.
type Reason = (&'static str, &'static [&'static str]);

const HYBRID_DEFAULTS: &[Reason] = &[
  (
    "derived from other calls, which do reach the chat",
    &["push_content_mode", "space_direct_conversations"],
  ),
  (
    "the page asks Hybrid through AdminBackend or SecurityBackend, whose implementation asks the chat",
    &[
      "accept_key_change",
      "admin_delete_user",
      "admin_remove_from_all_chats",
      "admin_remove_group_leftover",
      "forget_provider_account",
      "identity_reset_overview",
      "identity_reset_step",
      "last_action_error",
      "org_recovery_overview",
      "org_recovery_step",
      "own_devices",
      "publish_policy",
      "publish_roster",
      "refresh_own_devices",
      "rename_own_device",
      "revoke_own_device",
      "security_keys",
      "test_push_own_device",
    ],
  ),
  ("Hybrid itself reads the chat's", &["live_snapshot"]),
  HOST_SIDE,
  PHONES_ONLY,
  STRICT_CHANNELS,
];

const REMOTE_CHAT_DEFAULTS: &[Reason] = &[
  (
    "derived from other calls, which do reach the core",
    &["join_requests", "push_content_mode", "space_direct_conversations"],
  ),
  (
    "Hybrid answers it from the server's live state",
    &[
      "bridge_public_url",
      "current_announcement",
      "delivered_to_others",
      "dismiss_announcement",
      "is_thread_followed",
      "seen_by",
      "set_thread_followed",
    ],
  ),
  ("Hybrid answers it from the calls", &["is_in_call"]),
  (
    "settings_sync reads it with remote_backend::account_settings, which reports a failure",
    &["account_settings"],
  ),
  HOST_SIDE,
  PHONES_ONLY,
  STRICT_CHANNELS,
];

const HOST_SIDE: Reason = (
  "only the core's side of the bridge calls it, to build a snapshot or a feed window",
  &["meeting_conversations", "message_page", "undecrypted_count"],
);

const PHONES_ONLY: Reason = (
  "only the phones ask it; the pages of this crate don't",
  &[
    "draft_reply",
    "mark_read_notified",
    "motion_limits",
    "refresh_read_receipts",
    "set_draft_reply",
    "thumbnails",
  ],
);

const STRICT_CHANNELS: Reason = (
  "strict channels are off until #1924",
  &[
    "accept_strict_rejoin",
    "ask_strict_ready",
    "continue_strict_channel",
    "refresh_strict_channel",
    "remove_strict_blocker",
    "strict_channel",
    "turn_strict_off",
    "turn_strict_on",
  ],
);

#[test]
fn hybrid_forwards_every_call() {
  assert_forwarded("Hybrid", &implemented(HYBRID, "Hybrid<C>"), HYBRID_DEFAULTS);
}

#[test]
fn the_remote_chat_sends_every_call_to_the_core() {
  assert_forwarded(
    "RemoteChat",
    &implemented(REMOTE_CHAT, "RemoteChat"),
    REMOTE_CHAT_DEFAULTS,
  );
}

#[test]
fn the_reader_finds_defaults_and_overrides() {
  let source = "
pub trait ChatBackend {
  fn required(&self, bytes: [u8; 4]);
  /// fn in_a_comment(&self) {}
  fn empty(&self) {}
  fn long(
    &self,
    bytes: [u8; 4],
  ) -> usize {
    0
  }
}
fn outside() {}
impl ChatBackend for Page {
  fn empty(&self) {
    fn nested() {}
  }
  forward! {
    fn long(&self, bytes: [u8; 4]) -> usize;
  }
}
";
  assert_eq!(methods_with_default(source), names(&["empty", "long"]));
  assert_eq!(implemented(source, "Page"), names(&["empty", "long"]));
}

fn assert_forwarded(backend: &str, implemented: &BTreeSet<String>, allowed: &[Reason]) {
  let defaults = methods_with_default(TRAIT);
  assert!(defaults.len() > 200, "the trait was read: {}", defaults.len());
  let listed: Vec<&str> = allowed
    .iter()
    .flat_map(|(_, methods)| methods.iter().copied())
    .collect();
  let allowed = names(&listed);
  assert_eq!(allowed.len(), listed.len(), "{backend}: a method is listed twice");

  let silent: Vec<&String> = defaults
    .iter()
    .filter(|name| !implemented.contains(*name) && !allowed.contains(*name))
    .collect();
  assert!(
    silent.is_empty(),
    "{backend} doesn't implement these methods, so the page silently gets the trait's default. \
     Forward them, or list them with the reason why the default is right: {silent:?}"
  );
  let outdated: Vec<&String> = allowed
    .iter()
    .filter(|name| implemented.contains(*name) || !defaults.contains(*name))
    .collect();
  assert!(
    outdated.is_empty(),
    "{backend}: listed, but implemented by now or gone from the trait: {outdated:?}"
  );
}

/// The methods of `ChatBackend` with a default body.
fn methods_with_default(source: &str) -> BTreeSet<String> {
  let body = block(source, "pub trait ChatBackend");
  let mut found = BTreeSet::new();
  let mut rest = body;
  while let Some(start) = rest.find("\n  fn ") {
    rest = &rest[start + "\n  fn ".len()..];
    if has_body(rest) {
      found.insert(method_name(rest));
    }
  }
  found
}

/// The methods `backend` implements itself, written out or in a `forward!` block.
fn implemented(source: &str, backend: &str) -> BTreeSet<String> {
  let body = block(source, &format!("ChatBackend for {backend} {{"));
  let mut is_forward_block = false;
  let mut found = BTreeSet::new();
  for line in body.lines() {
    match line {
      "  forward! {" => is_forward_block = true,
      "  }" => is_forward_block = false,
      _ => {},
    }
    let indent = if is_forward_block { "    fn " } else { "  fn " };
    if let Some(method) = line.strip_prefix(indent) {
      found.insert(method_name(method));
    }
  }
  found
}

/// From the line with `header` to the closing brace at the start of a line.
fn block<'a>(source: &'a str, header: &str) -> &'a str {
  let start = source
    .find(header)
    .unwrap_or_else(|| panic!("no `{header}` in the source"));
  let rest = &source[start..];
  &rest[..rest.find("\n}").expect("the end of the block")]
}

/// Whether the signature at the start of `method` ends in a body, not in a semicolon.
fn has_body(method: &str) -> bool {
  let mut depth = 0_i32;
  for character in method.chars() {
    match character {
      '(' | '[' => depth += 1,
      ')' | ']' => depth -= 1,
      '{' if depth == 0 => return true,
      ';' if depth == 0 => return false,
      _ => {},
    }
  }
  false
}

fn method_name(method: &str) -> String {
  method
    .chars()
    .take_while(|character| character.is_alphanumeric() || *character == '_')
    .collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
  list.iter().map(|name| (*name).to_owned()).collect()
}
