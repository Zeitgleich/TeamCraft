//! Whether a row counts as unread and whether it mentions the user: the one place of the rules in
//! docs/unread-model.md §4.2. Every count (the chat list's, a snapshot's, the scans, the "new
//! messages" line) decides a row through [`RowClass::of`] and places it against the read position
//! through [`UnreadBoundary::is_unread`].
//!
//! A row counts when it is somebody else's message on the conversation's feed: a top-level text,
//! file, poll, forwarded or bot post, or a thread reply also sent to the conversation. Events and
//! system lines (joins, additions, removals, admin and server changes, call lines, lines this
//! device derived), control rows (edits, reactions, votes, pins, deletes) and imported history
//! never count. A message this device can't read yet counts, and mentions nobody until it is
//! decrypted. Whether it mentions the user is the one [`MentionRule`].
//!
//! Since no event counts, no row depends on the rows before it: the import account's additions
//! (`crate::imported::ImportAdditions`) decide what the feed shows, never what counts.

use std::collections::HashMap;

use teamcraft_client_api::notify::{MentionCandidate, MentionRule};
use teamcraft_proto::{ClientMessageId, MessageId, UserId};

use crate::imported;
use crate::store::{MessageContent, StoredMessage, UnreadStart};

/// What a row is to the unread counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowClass {
  /// Somebody else's message on the feed: unread after the read position.
  Counts { mentions_me: bool },
  /// The user's own message on the feed: unread only as the row a "mark unread" marks.
  Own,
  /// Never unread.
  Never,
}

/// What [`RowClass::of`] decides by besides the row.
pub(crate) struct RowRules<'a> {
  pub(crate) mention: &'a MentionRule,
  /// The import account of the verified policy: its imported messages are history, never unread.
  pub(crate) maybe_importer: Option<UserId>,
}

/// The first unread place of a conversation: the "mark unread" mark, else the read position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnreadBoundary {
  maybe_mark: Option<MessageId>,
  maybe_last_read: Option<MessageId>,
}

/// [`RowClass`] decisions kept per message and its number of edits (which change the text) while
/// the mention rule stays the same: reading the text of every unread message again on each change
/// of a busy conversation was most of what the core did there. A cache of [`RowClass::of`], never
/// a rule of its own.
#[derive(Debug, Default)]
pub(crate) struct MentionMemo {
  maybe_rule: Option<MentionRule>,
  decided: HashMap<(ClientMessageId, usize), bool>,
}

impl RowClass {
  pub(crate) fn of(row: &StoredMessage, rules: &RowRules<'_>) -> Self {
    Self::decided(row, rules, |row| mentions_me(row, rules.mention))
  }

  pub fn mentions_me(self) -> bool {
    matches!(self, Self::Counts { mentions_me: true })
  }

  /// [`Self::of`] with the mention decided by `mentions`, the rule or its cache.
  fn decided(
    row: &StoredMessage,
    rules: &RowRules<'_>,
    mentions: impl FnOnce(&StoredMessage) -> bool,
  ) -> Self {
    if !is_message_row(row, rules.maybe_importer) {
      return Self::Never;
    }
    if row.sender_user_id == rules.mention.me() {
      return Self::Own;
    }
    Self::Counts {
      mentions_me: mentions(row),
    }
  }
}

impl UnreadBoundary {
  pub fn new(maybe_mark: Option<MessageId>, maybe_last_read: Option<MessageId>) -> Self {
    Self {
      maybe_mark,
      maybe_last_read,
    }
  }

  /// Where the counting rows start: from the mark on, else after the read position. The store
  /// counts the range by it (`LocalStore::unread_tally`); only the marked row, when it is the
  /// user's own, lies outside what it counts ([`Self::is_unread`]).
  pub fn start(self) -> UnreadStart {
    match (self.maybe_mark, self.maybe_last_read) {
      (Some(mark), _) => UnreadStart::From(mark),
      (None, Some(last_read)) => UnreadStart::After(last_read),
      (None, None) => UnreadStart::Everything,
    }
  }

  /// The "mark unread" mark, if one is set.
  pub fn maybe_mark(self) -> Option<MessageId> {
    self.maybe_mark
  }

  /// Whether `row`, of class `class`, is unread. A conversation never read counts everything (its
  /// read position starts at the join, `crate::read_position`). Under a mark, the marked row is
  /// unread also when it is the user's own; no other own row ever is.
  pub fn is_unread(self, row: &StoredMessage, class: RowClass) -> bool {
    // A row not placed yet (the user's own message on its way) is in no range.
    match class {
      RowClass::Never => false,
      RowClass::Own => self
        .maybe_mark
        .is_some_and(|mark| row.maybe_server_id == Some(mark)),
      RowClass::Counts { .. } => self.start().holds(row),
    }
  }
}

impl MentionMemo {
  /// Decisions kept at most; past it they are made again (a bound, not a working size).
  const MAX_DECIDED: usize = 200_000;

  /// [`RowClass::of`], its mention kept for the next time.
  pub(crate) fn class_of(&mut self, row: &StoredMessage, rules: &RowRules<'_>) -> RowClass {
    self.follow(rules.mention);
    RowClass::decided(row, rules, |row| {
      // A placeholder becomes a message without an edit: never kept.
      if row.maybe_unreadable.is_some() {
        return false;
      }
      *self
        .decided
        .entry((row.client_message_id, row.edits.len()))
        .or_insert_with(|| mentions_me(row, rules.mention))
    })
  }

  /// Forgets every decision if `rule` differs from the one they were made by.
  fn follow(&mut self, rule: &MentionRule) {
    if self.maybe_rule.as_ref() != Some(rule) || self.decided.len() > Self::MAX_DECIDED {
      self.decided.clear();
      self.maybe_rule = Some(rule.clone());
    }
  }
}

/// A message on the feed, not imported history: what can count at all.
fn is_message_row(row: &StoredMessage, maybe_importer: Option<UserId>) -> bool {
  row.is_feed_row()
    && !row.is_event()
    && matches!(
      row.content,
      // `Unknown`: a placeholder (issue #888), or a kind of message of a newer client.
      MessageContent::Text { .. } | MessageContent::File { .. } | MessageContent::Unknown
    )
    && imported::trusted_origin(row, maybe_importer).is_none()
}

/// Whether `row`, somebody else's message, mentions the user. A placeholder mentions nobody until
/// it is decrypted.
fn mentions_me(row: &StoredMessage, rule: &MentionRule) -> bool {
  if row.maybe_unreadable.is_some() {
    return false;
  }
  let MessageContent::Text { body, mentions, .. } = &row.content else {
    return false;
  };
  rule.mentions_me(MentionCandidate {
    sender: row.sender_user_id,
    is_named: mentions.contains(&rule.me()),
    body,
  })
}

#[cfg(test)]
pub(crate) mod tests {
  use teamcraft_client_api::notify::MentionRules;
  use teamcraft_proto::{
    AttachmentId, Base64Bytes, ConversationId, HistoryPolicy, Id, MlsMessageId, PollChoice, PollResults,
    PollSpec, PollVoters, Snowflake, SourceIdentity, ThreadId,
  };

  use super::*;
  use crate::imported::{ImportSource, ImportedAuthor, ImportedOrigin};
  use crate::store::{
    AttachmentRef, CallLine, CallLineState, ChangeActor, ConversationEvent, EditRecord, Forwarded,
    MessageMeta, ServerChange, Unreadable,
  };

  pub(crate) const ME: i64 = 1;
  pub(crate) const PEER: i64 = 2;
  pub(crate) const IMPORTER: i64 = 9;

  /// docs/unread-model.md §4.2: one row of every kind, and what it is to the counts.
  #[test]
  fn every_kind_of_row_counts_by_the_one_rule() {
    let rule = rule();
    let rules = rules(&rule);
    let mut memo = MentionMemo::default();
    for (name, row, expected) in &every_kind_of_row() {
      assert_eq!(RowClass::of(row, &rules), *expected, "{name}");
      assert_eq!(memo.class_of(row, &rules), *expected, "{name}, kept");
    }
  }

  /// One row of every kind (§4.2) under [`rule`] and [`IMPORTER`], and its class: also the table
  /// the store's row flags are checked against (`crate::row_flags`). Rows with the same number
  /// are one message written again (a placeholder decrypted).
  pub(crate) fn every_kind_of_row() -> Vec<(&'static str, StoredMessage, RowClass)> {
    let counts = RowClass::Counts { mentions_me: false };
    let mentions = RowClass::Counts { mentions_me: true };
    vec![
      ("own message", text(1, ME, "mine"), RowClass::Own),
      ("other's text", text(2, PEER, "hello"), counts),
      ("other's text naming me", named(text(3, PEER, "hi")), mentions),
      ("@username", text(4, PEER, "hi @alice"), mentions),
      ("@here", text(5, PEER, "@here standup"), mentions),
      ("first name", text(6, PEER, "Alice, look"), mentions),
      ("keyword", text(7, PEER, "the deploy is done"), mentions),
      ("file", file(8, PEER), counts),
      ("poll", poll(9, PEER), counts),
      ("forwarded", forwarded(10, PEER), counts),
      ("bot post", bot_post(11, PEER), counts),
      (
        "join",
        event(12, PEER, ConversationEvent::Joined),
        RowClass::Never,
      ),
      ("addition", event(13, PEER, added(5)), RowClass::Never),
      (
        "removal",
        event(14, PEER, ConversationEvent::MemberRemoved { user: id(5) }),
        RowClass::Never,
      ),
      (
        "rename",
        event(15, PEER, ConversationEvent::Renamed { name: "x".into() }),
        RowClass::Never,
      ),
      ("admin line", admin_line(16), RowClass::Never),
      ("call line", call_line(17), RowClass::Never),
      ("derived line", derived_line(18), RowClass::Never),
      ("edit", control(19, edit_content()), RowClass::Never),
      ("reaction", control(20, reaction_content()), RowClass::Never),
      ("vote", control(21, vote_content()), RowClass::Never),
      ("pin", control(22, pin_content()), RowClass::Never),
      (
        "delete",
        control(23, MessageContent::Delete { target: client_id(2) }),
        RowClass::Never,
      ),
      (
        "deleted message",
        control(24, MessageContent::Deleted),
        RowClass::Never,
      ),
      ("imported", imported(25), RowClass::Never),
      (
        "import account's addition",
        event(26, IMPORTER, added(5)),
        RowClass::Never,
      ),
      ("thread reply", reply(27, false), RowClass::Never),
      ("reply also in the channel", reply(28, true), counts),
      ("placeholder", placeholder(29), counts),
      (
        "placeholder, decrypted",
        text(29, PEER, "@alice now readable"),
        mentions,
      ),
      (
        "edited to a mention",
        edited(30, "now it says the deploy"),
        mentions,
      ),
      (
        "own message naming me",
        named(text(31, ME, "@alice deploy")),
        RowClass::Own,
      ),
    ]
  }

  #[test]
  fn a_placeholder_mentions_nobody_until_decrypted_also_when_kept() {
    let rule = rule();
    let rules = rules(&rule);
    let mut memo = MentionMemo::default();
    let mut row = placeholder(1);
    assert_eq!(
      memo.class_of(&row, &rules),
      RowClass::Counts { mentions_me: false }
    );
    row = text(1, PEER, "@alice");
    assert_eq!(
      memo.class_of(&row, &rules),
      RowClass::Counts { mentions_me: true }
    );
  }

  #[test]
  fn other_rules_are_decided_again() {
    let rule = rule();
    let mut memo = MentionMemo::default();
    let row = text(1, PEER, "about the deploy");
    assert!(memo.class_of(&row, &rules(&rule)).mentions_me());
    let without_keywords = MentionRule::new(
      id(ME),
      &MentionRules {
        keywords: &[],
        ..mention_rules(&[])
      },
    );
    assert!(!memo.class_of(&row, &rules(&without_keywords)).mentions_me());
  }

  mod boundary {
    use super::*;

    #[test]
    fn counting_rows_after_the_read_position_are_unread() {
      let boundary = UnreadBoundary::new(None, Some(server_id(5)));
      let counts = RowClass::Counts { mentions_me: false };
      assert!(!boundary.is_unread(&text(5, PEER, ""), counts));
      assert!(boundary.is_unread(&text(6, PEER, ""), counts));
      assert!(!boundary.is_unread(&text(6, ME, ""), RowClass::Own));
      assert!(!boundary.is_unread(&text(6, PEER, ""), RowClass::Never));
    }

    #[test]
    fn never_read_counts_every_counting_row() {
      let boundary = UnreadBoundary::new(None, None);
      assert!(boundary.is_unread(&text(1, PEER, ""), RowClass::Counts { mentions_me: false }));
      assert!(!boundary.is_unread(&text(1, ME, ""), RowClass::Own));
    }

    #[test]
    fn a_mark_counts_from_the_marked_row_and_only_that_own_one() {
      let boundary = UnreadBoundary::new(Some(server_id(5)), Some(server_id(9)));
      let counts = RowClass::Counts { mentions_me: false };
      assert!(boundary.is_unread(&text(5, PEER, ""), counts));
      assert!(boundary.is_unread(&text(7, PEER, ""), counts));
      assert!(!boundary.is_unread(&text(4, PEER, ""), counts));
      assert!(
        boundary.is_unread(&text(5, ME, ""), RowClass::Own),
        "the marked row"
      );
      assert!(
        !boundary.is_unread(&text(6, ME, ""), RowClass::Own),
        "other own rows"
      );
      assert!(!boundary.is_unread(&event(5, PEER, ConversationEvent::Joined), RowClass::Never));
    }

    #[test]
    fn a_message_on_its_way_is_never_unread() {
      let mut pending = text(6, PEER, "");
      pending.maybe_server_id = None;
      assert!(!UnreadBoundary::new(None, None).is_unread(&pending, RowClass::Counts { mentions_me: false }));
    }
  }

  pub(crate) fn rule() -> MentionRule {
    MentionRule::new(id(ME), &mention_rules(&KEYWORDS))
  }

  /// [`rule`] with `keywords` instead of its own: other rules, another revision.
  #[cfg(all(feature = "sqlcipher", not(target_arch = "wasm32")))]
  pub(crate) fn rule_with(keywords: &[String]) -> MentionRule {
    MentionRule::new(id(ME), &mention_rules(keywords))
  }

  static KEYWORDS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| vec!["deploy".to_owned()]);

  fn mention_rules(keywords: &[String]) -> MentionRules<'_> {
    MentionRules {
      username: "alice",
      display_name: "Alice Example",
      first_name_is_mention: true,
      channel_mentions_notify: true,
      keywords,
    }
  }

  fn rules(rule: &MentionRule) -> RowRules<'_> {
    RowRules {
      mention: rule,
      maybe_importer: Some(id(IMPORTER)),
    }
  }

  pub(crate) fn text(n: i64, sender: i64, body: &str) -> StoredMessage {
    StoredMessage {
      conversation_id: id::<ConversationId>(10),
      client_message_id: client_id(n),
      maybe_server_id: Some(server_id(n)),
      sender_user_id: id(sender),
      maybe_thread_id: None,
      sent_at_ms: 1_000 * n,
      content: MessageContent::Text {
        body: body.into(),
        mentions: Vec::new(),
        meta: MessageMeta::default(),
      },
      is_edited: false,
      edits: Vec::new(),
      maybe_edit_id: None,
      is_pinned: false,
      maybe_verified_commit: None,
      maybe_server_change: None,
      maybe_unreadable: None,
    }
  }

  fn with_meta(n: i64, sender: i64, meta: MessageMeta) -> StoredMessage {
    StoredMessage {
      content: MessageContent::Text {
        body: "posted".into(),
        mentions: Vec::new(),
        meta,
      },
      ..text(n, sender, "")
    }
  }

  fn named(mut row: StoredMessage) -> StoredMessage {
    if let MessageContent::Text { mentions, .. } = &mut row.content {
      mentions.push(id(ME));
    }
    row
  }

  fn file(n: i64, sender: i64) -> StoredMessage {
    StoredMessage {
      content: MessageContent::File {
        attachment: AttachmentRef {
          attachment_id: id::<AttachmentId>(7),
          key: Base64Bytes::new(vec![1; 32]),
          ciphertext_sha256: Base64Bytes::new(vec![2; 32]),
          file_name: "deploy.pdf".into(),
          media_type: "application/pdf".into(),
          size_bytes: 3,
          maybe_thumbnail: None,
          maybe_dimensions: None,
          maybe_duration_ms: None,
          maybe_waveform: None,
          maybe_motion: None,
        },
      },
      ..text(n, sender, "")
    }
  }

  fn poll(n: i64, sender: i64) -> StoredMessage {
    with_meta(
      n,
      sender,
      MessageMeta {
        maybe_poll: Some(Box::new(PollSpec {
          question: "lunch?".into(),
          options: vec!["yes".into(), "no".into()],
          choice: PollChoice::Single,
          voters: PollVoters::Shown,
          maybe_closes_at_ms: None,
          results: PollResults::default(),
        })),
        ..MessageMeta::default()
      },
    )
  }

  fn forwarded(n: i64, sender: i64) -> StoredMessage {
    with_meta(
      n,
      sender,
      MessageMeta {
        maybe_forwarded: Some(Box::new(Forwarded {
          author_name: "Someone".into(),
          maybe_conversation_name: None,
          sent_at_ms: 1,
          body: "forwarded text".into(),
        })),
        ..MessageMeta::default()
      },
    )
  }

  fn bot_post(n: i64, sender: i64) -> StoredMessage {
    with_meta(
      n,
      sender,
      MessageMeta {
        maybe_source: Some(Box::new(SourceIdentity {
          maybe_id: None,
          name: "Monitoring".into(),
          maybe_picture_sha256: None,
          maybe_picture: None,
        })),
        ..MessageMeta::default()
      },
    )
  }

  fn added(user: i64) -> ConversationEvent {
    ConversationEvent::MemberAdded {
      user: id(user),
      history: HistoryPolicy::Full,
    }
  }

  fn event(n: i64, sender: i64, event: ConversationEvent) -> StoredMessage {
    StoredMessage {
      content: MessageContent::Event { event },
      ..text(n, sender, "")
    }
  }

  /// "Joined as a workspace admin", derived from the verified commit.
  fn admin_line(n: i64) -> StoredMessage {
    let mut row = event(
      n,
      PEER,
      ConversationEvent::AdminJoined {
        user: id(PEER),
        is_approved: false,
      },
    );
    row.maybe_server_id = None;
    row.maybe_verified_commit = Some(id::<MlsMessageId>(5_000 + n));
    row
  }

  fn call_line(n: i64) -> StoredMessage {
    let mut row = event(
      n,
      PEER,
      ConversationEvent::Call(CallLine {
        call: id(77),
        maybe_started_by: Some(id(PEER)),
        started_at_ms: 1,
        state: CallLineState::Ongoing,
        is_missed: false,
      }),
    );
    row.maybe_server_id = None;
    row.maybe_server_change = Some(server_change(n));
    row
  }

  /// A line this device derived from the server's record: the channel was archived.
  fn derived_line(n: i64) -> StoredMessage {
    let mut row = event(n, PEER, ConversationEvent::Archived);
    row.maybe_server_id = None;
    row.maybe_server_change = Some(server_change(n));
    row
  }

  fn server_change(n: i64) -> ServerChange {
    ServerChange {
      at: server_id(n),
      seen_after: server_id(n - 1),
      seen_until: server_id(n - 1),
      actor: ChangeActor::Nobody,
    }
  }

  fn control(n: i64, content: MessageContent) -> StoredMessage {
    StoredMessage {
      content,
      ..text(n, PEER, "")
    }
  }

  fn edit_content() -> MessageContent {
    MessageContent::Edit {
      target: client_id(2),
      body: "@alice edited".into(),
      custom_emoji: Vec::new(),
    }
  }

  fn reaction_content() -> MessageContent {
    MessageContent::Reaction {
      target: client_id(2),
      emoji: "x".into(),
      is_added: true,
      maybe_custom: None,
    }
  }

  fn vote_content() -> MessageContent {
    MessageContent::PollVote {
      target: client_id(9),
      choices: vec![0],
    }
  }

  fn pin_content() -> MessageContent {
    MessageContent::Pin {
      target: client_id(2),
      is_pinned: true,
    }
  }

  fn imported(n: i64) -> StoredMessage {
    with_meta(
      n,
      IMPORTER,
      MessageMeta {
        maybe_imported: Some(Box::new(ImportedOrigin {
          source: ImportSource::Synology,
          source_id: n.to_string(),
          author: ImportedAuthor::User { user_id: id(PEER) },
          sent_at_ms: 1,
          maybe_edited_at_ms: None,
          reactions: Vec::new(),
          missing_files: Vec::new(),
        })),
        ..MessageMeta::default()
      },
    )
  }

  fn reply(n: i64, is_also_in_channel: bool) -> StoredMessage {
    let mut row = with_meta(
      n,
      PEER,
      MessageMeta {
        is_also_in_channel,
        ..MessageMeta::default()
      },
    );
    row.maybe_thread_id = Some(id::<ThreadId>(1_002));
    row
  }

  pub(crate) fn placeholder(n: i64) -> StoredMessage {
    let mut row = text(n, PEER, "");
    row.content = MessageContent::Unknown;
    row.maybe_unreadable = Some(Unreadable::Waiting { since_ms: 1 });
    row
  }

  fn edited(n: i64, body: &str) -> StoredMessage {
    let mut row = text(n, PEER, body);
    row.is_edited = true;
    row.edits.push(EditRecord {
      body: "plain".into(),
      replaced_at_ms: 1,
    });
    row
  }

  fn client_id(n: i64) -> ClientMessageId {
    let mut bytes = [0xab; 16];
    bytes[..8].copy_from_slice(&n.to_be_bytes());
    ClientMessageId::from_bytes(bytes)
  }

  fn server_id(n: i64) -> MessageId {
    id(1_000 + n)
  }

  pub(crate) fn id<T: Id>(raw: i64) -> T {
    T::from_snowflake(Snowflake::new(raw).unwrap())
  }
}
