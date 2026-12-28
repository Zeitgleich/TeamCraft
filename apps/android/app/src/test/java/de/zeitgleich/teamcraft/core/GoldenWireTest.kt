package de.zeitgleich.teamcraft.core

import java.io.File
import java.time.ZoneOffset
import java.util.Base64
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Test
import de.zeitgleich.teamcraft.ui.FeedItem
import de.zeitgleich.teamcraft.ui.feedItems

/**
 * The phone side of the core's golden wire files (`crates/teamcraft-client-api/golden`, written and
 * checked by that crate's `golden_wire` test): every answer is decoded and compared field by field,
 * and every request this app builds is compared with its file.
 */
class GoldenWireTest {
  @Test
  fun everyAnswerIsReadFieldByField() {
    val unread = sortedSetOf<String>()
    for (file in files("answers")) {
      read(file, if (file.name == "draft_files.json") DraftFilesAnswer.serializer() else ChatAnswer.serializer(), unread)
    }
    read(golden("payloads/chat_snapshot"), ChatSnapshot.serializer(), unread)
    read(golden("payloads/chat_previews"), ChatPreviews.serializer(), unread)
    read(golden("payloads/message_tail"), MessageTail.serializer(), unread)
    read(golden("payloads/named_search_results"), NamedSearchResults.serializer(), unread)
    assertUnread(UNREAD_CHAT, unread)
  }

  @Test
  fun everyCalendarAnswerIsReadFieldByField() {
    val unread = sortedSetOf<String>()
    for ((name, serializer) in CALENDAR_ANSWERS) read(golden("calendar/$name"), serializer, unread)
    assertEquals(
      "a calendar file without a reader here",
      files("calendar").map { it.nameWithoutExtension }.toSet(),
      CALENDAR_ANSWERS.keys + CALENDAR_REQUESTS.keys,
    )
    assertUnread(UNREAD_CALENDAR, unread)
  }

  @Test
  fun aNewerCoreIsStillRead() {
    for (file in files("newer")) WireJson.decodeFromString(ChatAnswer.serializer(), file.readText())
  }

  @Test
  fun theCallTileInsideAMessageIsRead() {
    val tail = WireJson.decodeFromString(MessageTail.serializer(), golden("payloads/message_tail").readText())
    assertNotNull(tail.messages.firstNotNullOfOrNull { it.maybeCall })
  }

  /** The feed's copy of the core's rule for which messages stand under one name (#2842). */
  @Test
  fun messagesStandUnderOneNameAsInTheCore() {
    val cases = WireJson.decodeFromString(ListSerializer(BlockCase.serializer()), golden("rules/message_blocks").readText())
    for (case in cases) {
      val entries = feedItems(case.messages, maybeFirstUnread = null, zone = ZoneOffset.UTC).filterIsInstance<FeedItem.Entry>()
      assertEquals(case.name, case.continues, entries.map { it.isContinuation })
    }
  }

  @Test
  fun everyActionIsBuiltAsTheCoreReadsIt() = assertBuilt("actions", actions(), ACTIONS_OF_OTHER_APPS)

  @Test
  fun everyQueryIsBuiltAsTheCoreReadsIt() = assertBuilt("queries", queries(), emptySet())

  @Test
  fun everyCalendarRequestIsBuiltAsTheCoreReadsIt() {
    assertBuilt("calendar_commands", calendarCommands(), emptySet())
    for ((name, request) in CALENDAR_REQUESTS) assertEquals(name, withoutNulls(parse(golden("calendar/$name"))), withoutNulls(request))
  }

  @Serializable
  private data class BlockCase(val name: String, val messages: List<Message>, val continues: List<Boolean>)

  private fun <T> read(file: File, serializer: KSerializer<T>, unread: MutableSet<String>) {
    val wire = parse(file)
    val decoded = WireJson.decodeFromString(serializer, file.readText())
    compare("", wire, WireJson.encodeToJsonElement(serializer, decoded), unread, file.name)
  }

  /** Every value of [wire] must be in [read]; a path this app drops goes to [unread]. */
  private fun compare(path: String, wire: JsonElement, read: JsonElement?, unread: MutableSet<String>, file: String) {
    if (wire is JsonNull) return
    if (read == null || read is JsonNull) {
      unread.add(path)
      return
    }
    when (wire) {
      is JsonObject -> {
        val fields = read as? JsonObject ?: return unread.add(path).let {}
        for ((key, value) in wire) compare(if (path.isEmpty()) key else "$path.$key", value, fields[key], unread, file)
      }
      is JsonArray -> {
        val items = read as? JsonArray ?: return unread.add(path).let {}
        assertEquals("$file: length of $path", wire.size, items.size)
        wire.forEachIndexed { index, value -> compare("$path[]", value, items[index], unread, file) }
      }
      is JsonPrimitive -> assertEquals("$file: $path", wire, read)
    }
  }

  /** [unread] must be exactly what [expected] names, each entry the end of one or more paths. */
  private fun assertUnread(expected: Set<String>, unread: Set<String>) {
    fun matches(path: String, entry: String) = path == entry || path.endsWith(".$entry")
    assertEquals(
      "fields of the golden files this app drops (renamed in the core?)",
      emptyList<String>(),
      unread.filter { path -> expected.none { matches(path, it) } },
    )
    assertEquals(
      "listed as not read, but read or gone from the files",
      emptyList<String>(),
      expected.filter { entry -> unread.none { matches(it, entry) } },
    )
  }

  private fun assertBuilt(folder: String, built: Map<String, String>, notSent: Set<String>) {
    assertEquals(
      "$folder: files and builders differ",
      files(folder).map { it.nameWithoutExtension }.toSortedSet(),
      (built.keys + notSent).toSortedSet(),
    )
    for ((name, json) in built) {
      assertEquals("$folder/$name", withoutNulls(parse(golden("$folder/$name"))), withoutNulls(asTheCoreWrites(WireJson.parseToJsonElement(json))))
    }
  }

  /** The core reads picture bytes as numbers, as the app sends them, and writes them as base64. */
  private fun asTheCoreWrites(element: JsonElement): JsonElement = when (element) {
    is JsonObject -> JsonObject(
      element.mapValues { (key, value) ->
        if (key == "thumbnail" && value is JsonArray) {
          JsonPrimitive(Base64.getEncoder().encodeToString(ByteArray(value.size) { (value[it] as JsonPrimitive).content.toInt().toByte() }))
        } else {
          asTheCoreWrites(value)
        }
      },
    )
    is JsonArray -> JsonArray(element.map(::asTheCoreWrites))
    else -> element
  }

  /** An absent field, a `null` one and an empty list mean the same to the core. */
  private fun withoutNulls(element: JsonElement): JsonElement = when (element) {
    is JsonObject -> JsonObject(
      element.filterValues { it !is JsonNull && !(it is JsonArray && it.isEmpty()) }.mapValues { withoutNulls(it.value) },
    )
    is JsonArray -> JsonArray(element.map(::withoutNulls))
    else -> element
  }

  private fun actions(): Map<String, String> {
    val voice = PickedFile(
      "note.m4a",
      "audio/mp4",
      "/data/picked.m4a",
      maybeDurationMs = 1500,
      maybeWaveform = listOf(1, 128, 255),
      maybeDraft = DraftCopy(HEX, "/data/note.m4a"),
      maybeMotion = PickedMotion("/data/clip.mp4", "video/mp4", 1200),
    )
    val draft = DraftFileItem(HEX, "plan.jpg", "image/jpeg")
    val options = SendOptions(
      maybeThread = "9",
      maybeReplyTo = "10",
      maybeReplyAttachment = "31",
      files = listOf(voice),
      draftFiles = listOf(draft),
      maybeClientMessageId = HEX,
      linkPreview = LINK_PREVIEW_AS_SHOWN,
    )
    val loud = options.copy(
      priority = "urgent",
      wantsAcknowledgement = true,
      isSilent = true,
      alsoSendToChannel = true,
      files = listOf(voice.copy(maybeThumbnail = byteArrayOf(-1, -40, -1))),
      draftFiles = emptyList(),
    )
    val screenshot = ReportScreenshot("shot.png", "image/png", Base64.getDecoder().decode("iVBO"))
    return mapOf(
      "send_message" to ChatActions.send("7", "Hi", options),
      "send_message.options" to ChatActions.send("7", "Hi", loud),
      "schedule_message" to ChatActions.schedule("7", "Hi", options.copy(files = emptyList(), draftFiles = emptyList()), TIME),
      "update_scheduled" to ChatActions.updateScheduled("51", "Later", TIME),
      "cancel_scheduled" to ChatActions.cancelScheduled("51"),
      "send_scheduled_now" to ChatActions.sendScheduledNow("51"),
      "reminder.remind_of_message" to ChatActions.remindOfMessage("7", "10", TIME),
      "reminder.change" to ChatActions.changeReminder(HEX, TIME, "Water the plant"),
      "reminder.dismiss" to ChatActions.dismissReminder(HEX),
      "reminder.note_shown" to ChatActions.noteReminderShown(HEX, TIME),
      "send_bug_report" to ChatActions.sendBugReport(HEX, "It froze", "log", "report.txt", screenshot),
      "toggle_reaction" to ChatActions.react("7", "10", "👍"),
      "vote_in_poll" to ChatActions.voteInPoll("7", "10", listOf(0, 2)),
      "close_poll" to ChatActions.closePoll("7", "10"),
      "edit_message" to ChatActions.edit("7", "10", "After"),
      "delete_message" to ChatActions.delete("7", "10"),
      "forward_message" to ChatActions.forward("7", "10", "8", ""),
      "forward_message.attachment" to ChatActions.forward("7", "10", "8", "", "31"),
      "set_pinned" to ChatActions.setPinned("7", "10", true),
      "set_saved" to ChatActions.setSaved("7", "10", true),
      "mark_voice_played" to ChatActions.markVoicePlayed("7", "10"),
      "mark_read" to ChatActions.markRead("7"),
      "refresh_call_history" to ChatActions.refreshCallHistory(),
      "retry_list" to ChatActions.retryList(LoadingList.CALL_HISTORY),
      "mark_reactions_seen" to ChatActions.markReactionsSeen("7", listOf("10", "11")),
      "load_older_history" to ChatActions.loadOlderHistory("7"),
      "fill_history_gap" to ChatActions.fillHistoryGap("7", "10", "newer"),
      "refresh_read_receipts" to ChatActions.refreshReadReceipts("7"),
      "mark_unread" to ChatActions.markUnread("7", "10"),
      "set_draft" to ChatActions.setDraft("7", "9", "half"),
      "update_composer_link" to ChatActions.updateComposerLink("7", "9", "see https://example.com"),
      "remove_composer_link_preview" to ChatActions.removeComposerLinkPreview("7", "9"),
      "set_draft_reply" to ChatActions.setDraftReply("7", "10", "31"),
      "set_draft_reply.forget" to ChatActions.setDraftReply("7", null, null),
      "attach_draft_files" to ChatActions.attachDraftFiles("7", "9", listOf(voice)),
      "remove_draft_file" to ChatActions.removeDraftFile("7", "9", HEX),
      "discard_draft" to ChatActions.discardDraft("7", "9"),
      "typing" to ChatActions.typing("7", "9"),
      "retry_send" to ChatActions.retrySend("7", "10"),
      "discard_unsent" to ChatActions.discardUnsent("7", "10"),
      "cancel_message_upload" to ChatActions.cancelMessageUpload("7", "10"),
      "acknowledge" to ChatActions.acknowledge("7", "10"),
      "download_file" to ChatActions.download("7", "10"),
      "download_attachment" to ChatActions.downloadAttachment("7", "10", "31"),
      "set_favorite" to ChatActions.setFavorite("7", true),
      "set_presence" to ChatActions.setPresence("DoNotDisturb"),
      "set_custom_status" to ChatActions.setCustomStatus(CustomStatus("🌴", "Away", "ThisWeek")),
      "set_custom_status.clear" to ChatActions.setCustomStatus(null),
      "set_thread_followed" to ChatActions.setThreadFollowed("7", "9", true),
      "mark_thread_read" to ChatActions.markThreadRead("7", "9"),
      "join_channel" to ChatActions.joinChannel("7"),
      "leave_channel" to ChatActions.leaveChannel("7", true),
      "delete_channel" to ChatActions.deleteChannel("7"),
      "delete_space" to ChatActions.deleteSpace("5"),
      "join_space" to ChatActions.joinSpace("5"),
      "update_channel" to ChatActions.archiveChannel("7"),
      "snooze_channel_inactivity" to ChatActions.snoozeChannelInactivity("7"),
      "extend_guest" to ChatActions.extendGuest("5", "2", TIME),
      "change_passphrase" to ChatActions.changePassphrase("correct horse battery staple"),
      "accept_key_change" to ChatActions.acceptKeyChange("2", "01"),
    )
  }

  private fun queries(): Map<String, String> {
    val search = FileSearchInput("plan", TIME, 60, "today", "yesterday", listOf("jan feb", "mar") + List(10) { "apr" }, "image", "video", "audio", "document")
    return mapOf(
      "message_extras" to ChatQueries.messageExtras("7", listOf("10", "11")),
      "thread" to ChatQueries.thread("7", "9"),
      "is_thread_followed" to ChatQueries.isThreadFollowed("7", "9"),
      "followed_threads" to ChatQueries.followedThreads(),
      "list_load" to ChatQueries.listLoad(LoadingList.ACTIVITY),
      "pinned_messages" to ChatQueries.pinned("7"),
      "saved_items" to ChatQueries.savedItems(),
      "space_saved_items" to ChatQueries.spaceSavedItems("5"),
      "files_page" to ChatQueries.spaceFilesPage("5", 50),
      "files_page.search" to ChatQueries.filesSearchPage(ChatQueries.conversationScope("7"), search, 50),
      "space_call_history" to ChatQueries.spaceCallHistory("5"),
      "scheduled_messages" to ChatQueries.scheduledMessages(),
      "reminders" to ChatQueries.reminders(),
      "permalink" to ChatQueries.permalink("7", "10"),
      "resolve_permalink" to ChatQueries.resolvePermalink("teamcraft:/c/7/m/10"),
      "typing_now" to ChatQueries.typingNow(),
      "first_unread" to ChatQueries.firstUnread("7"),
      "unseen_reactions" to ChatQueries.unseenReactions("7"),
      "older_history" to ChatQueries.olderHistory("7"),
      "draft" to ChatQueries.draft("7", "9"),
      "draft_reply" to ChatQueries.draftReply("7"),
      "drafts" to ChatQueries.drafts(),
      "composer_link_preview" to ChatQueries.composerLinkPreview("7", "9"),
      "draft_files" to ChatQueries.draftFiles("7", "9"),
      "sent_messages" to ChatQueries.sentMessages(),
      "conversation_files_page" to ChatQueries.conversationFilesPage("7", 30),
      "conversation_file" to ChatQueries.conversationFile("7", "10", "31"),
      "max_upload_bytes" to ChatQueries.maxUploadBytes(),
      "browse_channels" to ChatQueries.browseChannels("5"),
      "expiring_guests" to ChatQueries.expiringGuests(),
      "space_pending_removals" to ChatQueries.spacePendingRemovals("5"),
      "joinable_spaces" to ChatQueries.joinableSpaces(),
      "search" to ChatQueries.search("from:sam plan"),
      "recent_mentions" to ChatQueries.recentMentions(),
    )
  }

  private fun calendarCommands(): Map<String, String> {
    // What the app sends back is what it read from the core, so the inputs come from the same files.
    fun command(name: String) = parse(golden("calendar_commands/$name")) as JsonObject
    fun <T> part(name: String, key: String, serializer: KSerializer<T>): T =
      WireJson.decodeFromJsonElement(serializer, command(name).getValue(key))
    val entry = EntryRef("6", "0b7f4a2e-1c3d-4e5f-8a9b-0c1d2e3f4a5b", "20260101T090000")
    val reminders = part("set_entry_reminders", "reminders", ListSerializer(ReminderDraft.serializer()))
    return mapOf(
      "save_entry" to CalendarCommands.save(entry, CalendarCommands.SCOPE_FOLLOWING, part("save_entry", "draft", EntryDraft.serializer())),
      "save_entry.all_day" to CalendarCommands.save(entry, CalendarCommands.SCOPE_SERIES, part("save_entry.all_day", "draft", EntryDraft.serializer())),
      "delete_entry" to CalendarCommands.delete(entry, CalendarCommands.SCOPE_THIS),
      "answer_meeting" to CalendarCommands.answerMeeting("41", Invitation.ANSWER_TENTATIVE),
      "set_task_done" to CalendarCommands.setTaskDone(entry, true),
      "retry_writes" to CalendarCommands.retryWrites("6"),
      "discard_write" to CalendarCommands.discardWrite(entry),
      "confirm_readable" to CalendarCommands.confirmReadable("6"),
      "set_settings" to CalendarCommands.setSettings(CalendarSettings(command("set_settings").getValue("settings") as JsonObject)),
      "set_protection" to CalendarCommands.setProtection("6", true, "Mine"),
      "share_calendar" to CalendarCommands.shareCalendar("6", "2", CalendarSharing.LEVEL_EDIT),
      "withdraw_share" to CalendarCommands.withdrawShare("6", "2"),
      "offer_to_team" to CalendarCommands.offerToTeam("6", CalendarSharing.LEVEL_READ),
      "end_team_offer" to CalendarCommands.endTeamOffer("6"),
      "leave_calendar" to CalendarCommands.leaveCalendar("6"),
      "set_entry_reminders" to CalendarCommands.setEntryReminders(entry, reminders),
      "dismiss_change_notice" to CalendarCommands.dismissChangeNotice(8),
      "dismiss_conflict" to CalendarCommands.dismissConflict(7),
      "load_older" to CalendarCommands.loadOlder(TIME),
      "refresh" to CalendarCommands.refresh(),
      "handle_reminder.snooze" to CalendarCommands.handleReminder(entry, TIME, CalendarCommands.REMINDER_SNOOZE, TIME),
      "handle_reminder.complete" to CalendarCommands.handleReminder(entry, TIME, CalendarCommands.REMINDER_COMPLETE),
    ).mapValues { it.value.toString() }
  }

  private fun files(folder: String): List<File> = checkNotNull(File(root, folder).listFiles()) { "no golden files in $folder" }.sortedBy { it.name }

  private fun golden(name: String) = File(root, "$name.json")

  private fun parse(file: File): JsonElement = WireJson.parseToJsonElement(file.readText())

  private val root = File(checkNotNull(System.getProperty("teamcraft.golden")) { "set by build.gradle.kts" })

  private companion object {
    const val TIME = 1767225600000L
    const val HEX = "0123456789abcdef0123456789abcdef"

    /** Only the iOS app tells the core that it idles. */
    val ACTIONS_OF_OTHER_APPS = setOf("set_activity")

    val CALENDAR_ANSWERS: Map<String, KSerializer<*>> = mapOf(
      "calendar_offers" to CalendarOffers.serializer(),
      "calendars" to ListSerializer(CalendarInfo.serializer()),
      "change_notices" to ListSerializer(CalendarChangeNotice.serializer()),
      "colleague_calendars" to ColleagueCalendars.serializer(),
      "conflicts" to ListSerializer(ConflictNotice.serializer()),
      "connect_addresses" to ConnectAddresses.serializer(),
      "connect_plan" to ConnectPlanWire.serializer(),
      "draft_problems" to ListSerializer(DraftProblem.serializer()),
      "entry_details" to EntryDetails.serializer(),
      "find_time_grid" to FindTimeGrid.serializer(),
      "free_busy" to FreeBusyView.serializer(),
      "range" to CalendarRange.serializer(),
      "reminder_rules" to ReminderRules.serializer(),
      "repeat_view" to RepeatView.serializer(),
      "tasks" to ListSerializer(Occurrence.serializer()),
    )

    val CALENDAR_REQUESTS: Map<String, JsonObject> = mapOf(
      "colleagues_query" to CalendarCommands.colleaguesQuery(TIME, TIME + 86_400_000, "Europe/Berlin"),
      "range_query" to CalendarCommands.rangeQuery(TIME, TIME + 86_400_000, "Europe/Berlin", "en-GB", RangeLayouts.month(3)),
    )

    /** Fields the core writes that this app doesn't use. */
    val UNREAD_CHAT = setOf(
      "answer",
      "authors[].maybe_email",
      "authors[].maybe_organization",
      "calls[].maybe_ended_at",
      "calls[].maybe_started_by",
      "calls[].participants",
      "channels[].maybe_category",
      "conversations[].category",
      "conversations[].is_imported",
      "files[].maybe_dimensions",
      "file.maybe_dimensions",
      "extras[].is_also_in_channel",
      "former_users[].maybe_email",
      "former_users[].maybe_organization",
      "guests[].user.kind",
      "guests[].user.username",
      "message.imported.importer",
      "message.imported.source",
      "messages[].imported.importer",
      "messages[].imported.source",
      "root.imported.importer",
      "root.imported.source",
      "hits[].snippet",
      "is_pending",
      "last_activity",
      "maybe_me.maybe_organization",
      "me.maybe_organization",
      "message_counts",
      "overview.messages[].also_send_to_channel",
      "overview.messages[].is_silent",
      "overview.messages[].maybe_reply_to",
      "overview.messages[].maybe_thread",
      "overview.messages[].priority",
      "overview.messages[].wants_acknowledgement",
      "people[].maybe_email",
      "people[].maybe_organization",
      "results.total",
      "security.backup.is_passphrase_allowed",
      "security.contacts[].is_attested",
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
      "threads[].participant_ids",
      "total",
      "users[].maybe_email",
      "users[].maybe_organization",
    )
    val UNREAD_CALENDAR = setOf(
      "[].edit_rule",
      "[].losing",
      "offers[].offered_at",
      "offers[].owner.kind",
      "offers[].owner.username",
      "setup_uri",
    )
  }
}
