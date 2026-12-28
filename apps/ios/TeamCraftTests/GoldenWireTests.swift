import Foundation
import XCTest

@testable import TeamCraft

/// The phone side of the core's golden wire files (`crates/teamcraft-client-api/golden`, written and
/// checked by that crate's `golden_wire` test): every answer is decoded and each of its fields must
/// change what was decoded, and every request this app builds is compared with its file.
final class GoldenWireTests: XCTestCase {
  /// Decodes a payload and describes all of the result; nil when it can't be decoded.
  private typealias Reader = (String) -> String?

  func testEveryAnswerIsReadFieldByField() throws {
    var unread = Set<String>()
    for name in try names("answers") {
      let reader: Reader =
        name == "draft_files" ? Self.wire(DraftFilesAnswer.self) : Self.wire(ChatAnswer.self)
      try read("answers/\(name)", [reader], &unread)
    }
    try read(
      "payloads/chat_snapshot",
      [
        Self.wire(PeopleSnapshot.self), Self.wire(BackupSnapshot.self), Self.wire(OwnRosterSnapshot.self),
        Self.wire(ContactKeysSnapshot.self),
        Self.wire(VoicePolicySnapshot.self), Self.wire(LegalHoldSnapshot.self), Self.wire(SpaceDirectSnapshot.self),
        Self.wire(BrowseSnapshot.self), Self.wire(CallPeopleSnapshot.self),
      ], &unread)
    try read("payloads/message_tail", [Self.wire(MessageTail.self)], &unread)
    try read("payloads/chat_previews", [Self.wire(ChatPreviews.self)], &unread)
    try read("payloads/named_search_results", [Self.wire(NamedSearchResults.self)], &unread)
    assertUnread(Self.unreadChat, unread)
  }

  func testEveryCalendarAnswerIsReadFieldByField() throws {
    let readers: [String: Reader] = [
      "calendar_offers": Self.calendar(CalendarOffers.self),
      "calendars": Self.calendar([CalendarInfo].self),
      "change_notices": Self.calendar([CalendarChangeNotice].self),
      "colleague_calendars": Self.calendar(ColleagueCalendars.self),
      "conflicts": Self.calendar([ConflictNotice].self),
      "connect_addresses": Self.calendar(ConnectAddresses.self),
      "connect_plan": Self.calendar(ConnectPlanWire.self),
      "draft_problems": Self.calendar([DraftProblem].self),
      "entry_details": Self.calendar(EntryDetails.self),
      "find_time_grid": Self.calendar(FindTimeGrid.self),
      "free_busy": { JSONValue.parse($0).map(Self.describe) },
      "range": Self.calendar(CalendarRange.self),
      "reminder_rules": Self.calendar(ReminderRules.self),
      "repeat_view": Self.calendar(RepeatView.self),
      "tasks": Self.calendar([Occurrence].self),
    ]
    let requests = ["colleagues_query", "range_query"]
    XCTAssertEqual(try names("calendar"), (readers.keys + requests).sorted(), "a calendar file without a reader here")
    var unread = Set<String>()
    for (name, reader) in readers { try read("calendar/\(name)", [reader], &unread) }
    assertUnread(Self.unreadCalendar, unread)
  }

  /// An enum falls back and a number can be optional, so these are checked by value.
  func testTheWhyOfAMissingFileIsRead() throws {
    let messages = Wire.decode(ChatAnswer.self, from: try text("answers/messages"))?.messages
    XCTAssertEqual(messages?.first { $0.id == "11" }?.maybePlaceholder, .empty)
    let extras = Wire.decode(ChatAnswer.self, from: try text("answers/message_extras"))?.extras
    XCTAssertEqual(extras?.first?.files?.last?.transfer.limitBytes, 1_048_576)
  }

  func testANewerCoreIsStillRead() throws {
    for name in try names("newer") {
      XCTAssertNotNil(Wire.decode(ChatAnswer.self, from: try text("newer/\(name)")), name)
    }
  }

  /// The feed's copy of the core's rule for which messages stand under one name (#2842).
  func testMessagesStandUnderOneNameAsInTheCore() throws {
    struct BlockCase: Decodable {
      let name: String
      let messages: [Message]
      let continues: [Bool]
    }
    let cases = try XCTUnwrap(Wire.decode([BlockCase].self, from: try text("rules/message_blocks")))
    var utc = Calendar(identifier: .gregorian)
    utc.timeZone = try XCTUnwrap(TimeZone(identifier: "UTC"))
    for blockCase in cases {
      let entries = feedSections(blockCase.messages, calendar: utc).flatMap(\.entries)
      XCTAssertEqual(entries.map(\.isContinuation), blockCase.continues, blockCase.name)
    }
  }

  func testEveryActionIsBuiltAsTheCoreReadsIt() throws {
    try assertBuilt("actions", try Self.actions(), notSent: Self.actionsNotSent)
  }

  func testEveryQueryIsBuiltAsTheCoreReadsIt() throws {
    try assertBuilt("queries", Self.queries(), notSent: Self.queriesNotSent)
  }

  func testEveryCalendarRequestIsBuiltAsTheCoreReadsIt() throws {
    try assertBuilt("calendar_commands", try calendarCommands(), notSent: [])
    let layout = RangeLayout.month(maxLanes: 3)
    try assertSame(
      "calendar/range_query",
      CalendarQuery.range(
        fromMs: Self.time, toMs: Self.time + 86_400_000, zone: "Europe/Berlin", language: "en-GB", layout: layout
      ).text)
    try assertSame(
      "calendar/colleagues_query",
      CalendarQuery.colleagues(fromMs: Self.time, toMs: Self.time + 86_400_000, zone: "Europe/Berlin").text)
  }

  // MARK: - Reading

  private static func wire<T: Decodable>(_ type: T.Type) -> Reader {
    { Wire.decode(type, from: $0).map(describe) }
  }

  private static func calendar<T: Decodable>(_ type: T.Type) -> Reader {
    { CalendarJSON.decode(type, from: $0).map(describe) }
  }

  /// All of `value`, with dictionaries and sets in a fixed order.
  private static func describe(_ value: Any) -> String {
    let mirror = Mirror(reflecting: value)
    if mirror.children.isEmpty { return "\(value)" }
    var children = mirror.children.map { "\($0.label ?? "")=\(describe($0.value))" }
    if mirror.displayStyle == .dictionary || mirror.displayStyle == .set { children.sort() }
    return "\(mirror.subjectType)(\(children.joined(separator: ",")))"
  }

  /// Removes one field of the file at a time: a field none of the `readers` notices is not read. Its
  /// path goes to `unread`, without array indices.
  private func read(_ file: String, _ readers: [Reader], _ unread: inout Set<String>) throws {
    let json = try text(file)
    let whole = readers.map { $0(json) }
    for (index, result) in whole.enumerated() {
      XCTAssertNotNil(result, "\(file): reader \(index) can't decode it")
      XCTAssertEqual(result, readers[index](json), "\(file): reader \(index) is not deterministic")
    }
    let root = try parse(json)
    var seen: [String: Bool] = [:]
    for keys in Self.fields(root, []) {
      let without = try JSONSerialization.data(
        withJSONObject: Self.removing(keys[...], from: root), options: [.fragmentsAllowed])
      let smaller = String(decoding: without, as: UTF8.self)
      let isRead = zip(readers, whole).contains { reader, result in reader(smaller) != result }
      let path = Self.pattern(keys)
      seen[path] = (seen[path] ?? false) || isRead
    }
    for (path, isRead) in seen where !isRead {
      // Only the outermost: nothing under an unread field can be read.
      let isUnderUnread = seen.contains { other, otherRead in !otherRead && path.hasPrefix(other + ".") }
      if !isUnderUnread { unread.insert(path) }
    }
  }

  /// Every field of `value` that holds something, as the keys and indices leading to it.
  private static func fields(_ value: Any, _ prefix: [Any]) -> [[Any]] {
    if let object = value as? [String: Any] {
      return object.filter { !($0.value is NSNull) }.flatMap { key, child in
        [prefix + [key]] + fields(child, prefix + [key])
      }
    }
    if let array = value as? [Any] {
      return array.enumerated().flatMap { index, child in fields(child, prefix + [index]) }
    }
    return []
  }

  private static func removing(_ keys: ArraySlice<Any>, from value: Any) -> Any {
    guard let first = keys.first else { return value }
    if var object = value as? [String: Any], let key = first as? String {
      if keys.count == 1 {
        object[key] = nil
      } else if let child = object[key] {
        object[key] = removing(keys.dropFirst(), from: child)
      }
      return object
    }
    if var array = value as? [Any], let index = first as? Int {
      array[index] = removing(keys.dropFirst(), from: array[index])
      return array
    }
    return value
  }

  private static func pattern(_ keys: [Any]) -> String {
    keys.reduce(into: "") { path, key in
      if let name = key as? String { path += path.isEmpty ? name : ".\(name)" } else { path += "[]" }
    }
  }

  /// `unread` must be exactly what `expected` names, each entry the end of one or more paths.
  private func assertUnread(_ expected: Set<String>, _ unread: Set<String>) {
    func matches(_ path: String, _ entry: String) -> Bool { path == entry || path.hasSuffix("." + entry) }
    XCTAssertEqual(
      unread.filter { path in !expected.contains { matches(path, $0) } }.sorted(), [],
      "fields of the golden files this app drops (renamed in the core?)")
    XCTAssertEqual(
      expected.filter { entry in !unread.contains { matches($0, entry) } }.sorted(), [],
      "listed as not read, but read or gone from the files")
  }

  // MARK: - Building

  private func assertBuilt(_ folder: String, _ built: [String: String], notSent: Set<String>) throws {
    XCTAssertEqual(
      try names(folder), Set(built.keys).union(notSent).sorted(), "\(folder): files and builders differ")
    for (name, json) in built { try assertSame("\(folder)/\(name)", json) }
  }

  /// An absent field, a `null` one and an empty list mean the same to the core.
  private func assertSame(_ file: String, _ built: String) throws {
    let expected = Self.withoutNulls(try parse(try text(file)))
    let actual = Self.withoutNulls(try parse(built))
    XCTAssertEqual(expected as? NSDictionary, actual as? NSDictionary, file)
  }

  private static func withoutNulls(_ value: Any) -> Any {
    if let object = value as? [String: Any] {
      return object.filter { !($0.value is NSNull) && ($0.value as? [Any])?.isEmpty != true }
        .mapValues(withoutNulls)
    }
    if let array = value as? [Any] { return array.map(withoutNulls) }
    return value
  }

  private static func actions() throws -> [String: String] {
    let reply = try XCTUnwrap(
      ComposerReply(
        stored: ReplyPreview(
          maybeMessage: "10", author: "2", excerpt: "",
          attachment: ReplyAttachmentPreview(fileId: "31", fileName: "plan.jpg", thumbnail: nil, canOpen: nil))))
    let voice = PickedFile(
      fileName: "note.m4a", mediaType: "audio/mp4", path: "/data/note.m4a", maybeDurationMs: 1500,
      maybeWaveform: [1, 128, 255], maybeDraftId: hex,
      maybeMotion: PickedMotion(path: "/data/clip.mp4", mediaType: "video/mp4", maybeDurationMs: 1200))
    let draft = DraftFileItem(
      id: hex, fileName: "plan.jpg", mediaType: "image/jpeg", sizeBytes: 0, state: .init(state: "ready"))
    let request = SendRequest(
      conversationId: "7", maybeThreadId: "9", body: "Hi", files: [voice], draftFiles: [draft], maybeReplyToId: "10",
      maybeReplyAttachmentId: "31", maybeClientMessageId: hex, linkPreview: .asShown)
    var scheduled = request
    scheduled.files = []
    scheduled.draftFiles = []
    let built: [String: ChatAction] = [
      "send_message": .sendMessage(request),
      "schedule_message": .scheduleMessage(scheduled, dueAtMs: time),
      "update_scheduled": .updateScheduled(id: "51", body: "Later", dueAtMs: time),
      "cancel_scheduled": .cancelScheduled(id: "51"),
      "send_scheduled_now": .sendScheduledNow(id: "51"),
      "reminder.remind_of_message": .remindOfMessage(conversationId: "7", messageId: "10", dueAtMs: time),
      "reminder.change": .changeReminder(id: hex, dueAtMs: time, maybeText: "Water the plant"),
      "reminder.dismiss": .dismissReminder(id: hex),
      "reminder.note_shown": .noteReminderShown(id: hex, dueAtMs: time),
      "toggle_reaction": .toggleReaction(conversationId: "7", messageId: "10", emoji: "👍"),
      "vote_in_poll": .voteInPoll(conversationId: "7", messageId: "10", choices: [0, 2]),
      "close_poll": .closePoll(conversationId: "7", messageId: "10"),
      "edit_message": .editMessage(conversationId: "7", messageId: "10", body: "After"),
      "delete_message": .deleteMessage(conversationId: "7", messageId: "10"),
      "forward_message": .forward(fromConversationId: "7", messageId: "10", toConversationId: "8"),
      "forward_message.attachment": .forwardAttachment(
        fromConversationId: "7", messageId: "10", fileId: "31", toConversationId: "8"),
      "set_pinned": .setPinned(conversationId: "7", messageId: "10", isPinned: true),
      "set_saved": .setSaved(conversationId: "7", messageId: "10", isSaved: true),
      "mark_voice_played": .markVoicePlayed(conversationId: "7", messageId: "10"),
      "refresh_call_history": .refreshCallHistory,
      "mark_reactions_seen": .markReactionsSeen(conversationId: "7", messageIds: ["10", "11"]),
      "load_older_history": .loadOlderHistory(conversationId: "7"),
      "fill_history_gap": .fillHistoryGap(conversationId: "7", after: "10", edge: .newer),
      "refresh_read_receipts": .refreshReadReceipts(conversationId: "7"),
      "mark_unread": .markUnread(conversationId: "7", fromMessageId: "10"),
      "set_draft": .setDraft(conversationId: "7", maybeThreadId: "9", body: "half"),
      "update_composer_link": .updateComposerLink(
        conversationId: "7", maybeThreadId: "9", body: "see https://example.com"),
      "remove_composer_link_preview": .removeComposerLinkPreview(conversationId: "7", maybeThreadId: "9"),
      "set_draft_reply": .setDraftReply(conversationId: "7", reply: reply),
      "set_draft_reply.forget": .setDraftReply(conversationId: "7", reply: nil),
      "attach_draft_files": .attachDraftFiles(conversationId: "7", maybeThreadId: "9", files: [voice]),
      "remove_draft_file": .removeDraftFile(conversationId: "7", maybeThreadId: "9", id: hex),
      "discard_draft": .discardDraft(conversationId: "7", maybeThreadId: "9"),
      "typing": .typing(conversationId: "7", maybeThreadId: "9"),
      "retry_send": .retrySend(conversationId: "7", messageId: "10"),
      "discard_unsent": .discardUnsent(conversationId: "7", messageId: "10"),
      "cancel_message_upload": .cancelMessageUpload(conversationId: "7", messageId: "10"),
      "download_file": .downloadFile(conversationId: "7", messageId: "10"),
      "download_attachment": .downloadAttachment(conversationId: "7", messageId: "10", fileId: "31"),
      "set_custom_status": .setCustomStatus(CustomStatusValue(emoji: "🌴", text: "Away", expiry: .thisWeek)),
      "set_custom_status.clear": .setCustomStatus(nil),
      "set_activity": .setActivity(isIdle: true),
      "join_channel": .joinChannel(conversationId: "7"),
      "leave_channel": .leaveChannel(conversationId: "7", deletesIfLast: true),
      "delete_channel": .deleteChannel(conversationId: "7"),
      "delete_space": .deleteSpace(spaceId: "5"),
      "join_space": .joinSpace(spaceId: "5"),
      "snooze_channel_inactivity": .snoozeChannelInactivity(conversationId: "7"),
      "extend_guest": .extendGuest(spaceId: "5", userId: "2", expiresAtMs: time),
      "accept_key_change": .acceptKeyChange(userId: "2", fingerprint: "01"),
    ]
    return built.mapValues(\.json)
  }

  private static func queries() -> [String: String] {
    let built: [String: ChatQuery] = [
      "message_extras": .messageExtras(conversationId: "7", messageIds: ["10", "11"]),
      "thread": .thread(conversationId: "7", threadId: "9"),
      "space_saved_items": .spaceSavedItems(spaceId: "5"),
      "files_page": .spaceFilesPage(spaceId: "5", maxFiles: 50),
      "space_call_history": .spaceCallHistory(spaceId: "5"),
      "scheduled_messages": .scheduledMessages,
      "reminders": .reminders,
      "permalink": .permalink(conversationId: "7", messageId: "10"),
      "resolve_permalink": .resolvePermalink(link: "teamcraft:/c/7/m/10"),
      "typing_now": .typingNow,
      "first_unread": .firstUnread(conversationId: "7"),
      "unseen_reactions": .unseenReactions(conversationId: "7"),
      "older_history": .olderHistory(conversationId: "7"),
      "draft": .draft(conversationId: "7", maybeThreadId: "9"),
      "draft_reply": .draftReply(conversationId: "7"),
      "drafts": .drafts,
      "composer_link_preview": .composerLinkPreview(conversationId: "7", maybeThreadId: "9"),
      "draft_files": .draftFiles(conversationId: "7", maybeThreadId: "9"),
      "sent_messages": .sentMessages,
      "conversation_files_page": .conversationFilesPage(conversationId: "7", limit: 30),
      "conversation_file": .conversationFile(conversationId: "7", messageId: "10", fileId: "31"),
      "max_upload_bytes": .maxUploadBytes,
      "browse_channels": .browseChannels(spaceId: "5"),
      "expiring_guests": .expiringGuests,
      "joinable_spaces": .joinableSpaces,
    ]
    return built.mapValues(\.json)
  }

  /// What the app sends back is what it read from the core, so the inputs come from the same files.
  private func calendarCommands() throws -> [String: String] {
    func part(_ file: String, _ key: String) throws -> String {
      let object = try XCTUnwrap(JSONValue.parse(try text("calendar_commands/\(file)"))?.maybeObject)
      return try XCTUnwrap(object[key]).text
    }
    func draft(_ file: String) throws -> EntryDraft {
      try XCTUnwrap(CalendarJSON.decode(EntryDraft.self, from: try part(file, "draft")))
    }
    let entry = try XCTUnwrap(CalendarJSON.decode(EntryRef.self, from: try part("delete_entry", "entry")))
    let reminders = try XCTUnwrap(
      CalendarJSON.decode([ReminderDraft].self, from: try part("set_entry_reminders", "reminders")))
    let settings = CalendarSettings(try XCTUnwrap(JSONValue.parse(try part("set_settings", "settings"))))
    let built: [String: CalendarCommand] = [
      "save_entry": .save(entry, scope: .thisAndFollowing, draft: try draft("save_entry")),
      "save_entry.all_day": .save(entry, scope: .series, draft: try draft("save_entry.all_day")),
      "delete_entry": .delete(entry, scope: .thisOccurrence),
      "answer_meeting": .answerMeeting(meetingId: "41", answer: "tentative"),
      "set_task_done": .setTaskDone(entry, isDone: true),
      "retry_writes": .retryWrites(maybeCalendarId: "6"),
      "discard_write": .discardWrite(entry),
      "confirm_readable": .confirmReadable(calendarId: "6"),
      "share_calendar": .share(calendarId: "6", userId: "2", level: "edit"),
      "withdraw_share": .withdrawShare(calendarId: "6", userId: "2"),
      "offer_to_team": .offerToTeam(calendarId: "6", level: "read"),
      "end_team_offer": .endTeamOffer(calendarId: "6"),
      "leave_calendar": .leave(calendarId: "6"),
      "set_settings": .setSettings(settings),
      "set_protection": .setProtection(calendarId: "6", isReadable: true, maybeSharedName: "Mine"),
      "set_entry_reminders": .setEntryReminders(entry, reminders: reminders),
      "dismiss_change_notice": .dismissChangeNotice(id: 8),
      "dismiss_conflict": .dismissConflict(id: 7),
      "load_older": .loadOlder(fromMs: Self.time),
      "refresh": .refresh,
      "handle_reminder.snooze": .handleReminder(
        entry, occurrenceStartsAtMs: Self.time, action: .snooze(untilMs: Self.time)),
      "handle_reminder.complete": .handleReminder(entry, occurrenceStartsAtMs: Self.time, action: .complete),
    ]
    return built.mapValues(\.json.text)
  }

  // MARK: - Files

  private func root() throws -> URL {
    try XCTUnwrap(Bundle(for: Self.self).url(forResource: "golden", withExtension: nil), "set up in project.yml")
  }

  /// The files of `folder`, without their extension, sorted.
  private func names(_ folder: String) throws -> [String] {
    try FileManager.default.contentsOfDirectory(atPath: try root().appendingPathComponent(folder).path)
      .filter { $0.hasSuffix(".json") }
      .map { String($0.dropLast(5)) }
      .sorted()
  }

  private func text(_ name: String) throws -> String {
    try String(contentsOf: try root().appendingPathComponent("\(name).json"), encoding: .utf8)
  }

  private func parse(_ json: String) throws -> Any {
    try JSONSerialization.jsonObject(with: Data(json.utf8), options: [.fragmentsAllowed])
  }

  private static let time: Int64 = 1_767_225_600_000
  private static let hex = "0123456789abcdef0123456789abcdef"

  /// Only Android and desktop send these.
  private static let actionsNotSent: Set<String> = [
    "acknowledge", "change_passphrase", "mark_read", "mark_thread_read", "retry_list",
    "send_bug_report", "send_message.options", "set_favorite", "set_presence", "set_thread_followed", "update_channel",
  ]

  private static let queriesNotSent: Set<String> = [
    "files_page.search", "followed_threads", "is_thread_followed", "list_load", "pinned_messages", "recent_mentions",
    "saved_items", "search", "space_pending_removals",
  ]

  /// Fields the core writes that this app doesn't use.
  /// Among them what iOS gets as records over the bindings (the chat list) or with its own type (search).
  private static let unreadChat: Set<String> = [
    "answer",
    "authors[].avatar_hue",
    "authors[].device_setup",
    "authors[].is_bot",
    "authors[].is_deactivated",
    "authors[].is_guest",
    "authors[].maybe_custom_status",
    "authors[].maybe_email",
    "authors[].maybe_organization",
    "authors[].presence",
    "authors[].username",
    "calls[].maybe_ended_at",
    "calls[].maybe_started_by",
    "calls[].participants",
    "channels[].has_external_people",
    "channels[].maybe_category",
    "channels[].space",
    "conversation",
    "conversations[].bookmarks",
    "conversations[].bookmarks[].emoji",
    "conversations[].bookmarks[].kind",
    "conversations[].bookmarks[].maybe_message",
    "conversations[].bookmarks[].title",
    "conversations[].bookmarks[].url",
    "conversations[].can_post",
    "conversations[].category",
    "conversations[].is_archived",
    "conversations[].is_catching_up",
    "conversations[].is_favorite",
    "conversations[].is_imported",
    "conversations[].is_muted",
    "conversations[].is_notes_to_self",
    "conversations[].maybe_space",
    "conversations[].mention_count",
    "conversations[].name",
    "conversations[].topic",
    "conversations[].unread_count",
    "extras[].acknowledged_by",
    "extras[].files[].maybe_dimensions",
    "extras[].is_also_in_channel",
    "extras[].is_silent",
    "extras[].maybe_forwarded.maybe_conversation_name",
    "extras[].maybe_forwarded.sent_at",
    "extras[].maybe_workspace_event.message",
    "extras[].priority",
    "extras[].wants_acknowledgement",
    "file.maybe_dimensions",
    "files[].maybe_dimensions",
    "former_users[].avatar_hue",
    "former_users[].device_setup",
    "former_users[].is_deactivated",
    "former_users[].is_guest",
    "former_users[].maybe_custom_status.expiry",
    "former_users[].maybe_email",
    "former_users[].maybe_organization",
    "guests[].user.kind",
    "guests[].user.username",
    "hits",
    "hits[].conversation_name",
    "hits[].is_notes_to_self",
    "hits[].maybe_space_name",
    "hits[].message",
    "hits[].message.imported.importer",
    "hits[].message.imported.source",
    "hits[].message.kind",
    "hits[].message.pending_id",
    "hits[].snippet",
    "is_pending",
    "items[].message.author",
    "items[].message.custom_emoji",
    "items[].message.custom_emoji[].sha256",
    "items[].message.custom_emoji[].shortcode",
    "items[].message.group_mentions",
    "items[].message.imported",
    "items[].message.is_edited",
    "items[].message.kind",
    "items[].message.maybe_thread",
    "items[].message.mentions_me",
    "items[].message.pending_id",
    "items[].message.placeholder",
    "items[].message.poll",
    "items[].message.reactions",
    "items[].message.reactions[].count",
    "items[].message.reactions[].custom",
    "items[].message.reactions[].emoji",
    "items[].message.reactions[].reacted_by_me",
    "items[].message.reactions[].reactors",
    "items[].message.reply_count",
    "items[].message.sent_at",
    "items[].message.source",
    "items[].message.sticker",
    "items[].saved_at",
    "last_activity",
    "load",
    "maybe_me.avatar_hue",
    "maybe_me.device_setup",
    "maybe_me.is_bot",
    "maybe_me.is_guest",
    "maybe_me.maybe_organization",
    "maybe_me.presence",
    "maybe_me.username",
    "me.avatar_hue",
    "me.device_setup",
    "me.maybe_organization",
    "message_counts",
    "messages[].imported.importer",
    "messages[].imported.source",
    "messages[].kind",
    "messages[].pending_id",
    "name_matches",
    "overview.messages[].also_send_to_channel",
    "overview.messages[].is_silent",
    "overview.messages[].maybe_reply_to",
    "overview.messages[].maybe_thread",
    "overview.messages[].priority",
    "overview.messages[].wants_acknowledgement",
    "people",
    "people[].avatar_hue",
    "people[].device_setup",
    "people[].display_name",
    "people[].id",
    "people[].is_bot",
    "people[].is_deactivated",
    "people[].is_deleted",
    "people[].is_guest",
    "people[].maybe_custom_status",
    "people[].maybe_email",
    "people[].maybe_organization",
    "people[].presence",
    "people[].username",
    "results",
    "security.backup.has_pending_upload",
    "security.backup.is_passphrase_allowed",
    "security.contacts[].fingerprint",
    "security.contacts[].is_attested",
    "security.my_fingerprint",
    "security.owners.admins",
    "security.owners.is_signing_manual",
    "security.owners.owners",
    "security.owners.recommended_minimum",
    "security.owners.version",
    "security.owners.warning_lead_ms",
    "spaces[].can_manage_space",
    "spaces[].deleted_channel_count",
    "spaces[].hue",
    "spaces[].join_policy",
    "spaces[].maybe_color",
    "spaces[].maybe_description",
    "spaces[].maybe_my_role",
    "spaces[].member_count",
    "spaces[].mention_count",
    "spaces[].unread_count",
    "threads",
    "threads[].conversation",
    "threads[].has_mention",
    "threads[].last_reply_at",
    "threads[].participant_ids",
    "threads[].reply_count",
    "threads[].root",
    "threads[].unread_replies",
    "total",
    "undecrypted",
    "users[].avatar_hue",
    "users[].device_setup",
    "users[].is_deactivated",
    "users[].maybe_custom_status.expiry",
    "users[].maybe_email",
    "users[].maybe_organization",
    "value",
  ]
  private static let unreadCalendar: Set<String> = [
    "[].edit_rule",
    "[].losing",
    "offers[].offered_at",
    "offers[].owner.kind",
    "offers[].owner.username",
    "setup_uri",
  ]
}
