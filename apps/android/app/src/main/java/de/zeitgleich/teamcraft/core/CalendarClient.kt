package de.zeitgleich.teamcraft.core

import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import uniffi.teamcraft_ffi.CalendarMarks
import uniffi.teamcraft_ffi.CalendarReminder
import uniffi.teamcraft_ffi.CommandFailure
import uniffi.teamcraft_ffi.TeamCraft
import uniffi.teamcraft_ffi.calendarCustomRule
import uniffi.teamcraft_ffi.calendarPresetRule
import uniffi.teamcraft_ffi.calendarRepeatJson
import uniffi.teamcraft_ffi.calendarWeekStart
import java.util.Locale

/**
 * The calendar of the core (docs/calendar.md §10, calendar.rs of teamcraft-ffi), decoded. Reads
 * come from the local store and never wait on the network; changes are queued commands, whose
 * failures come back as command failures like the chat's. Every call is a suspending FFI export,
 * so nothing here can hold the UI thread (#2184).
 */
class CalendarClient(private val core: suspend () -> TeamCraft) {
  suspend fun marks(): CalendarMarks = core().calendarMarks()

  /** The calendars, the default one first; the first read without one makes it. */
  suspend fun calendars(): List<CalendarInfo> = WireJson.decodePayload(ListSerializer(CalendarInfo.serializer()), core().calendarsJson())

  /** The occurrences from [fromMs] to [toMs] in [zone], laid out as [layout] (see [rangeLayout]). */
  suspend fun range(fromMs: Long, toMs: Long, zone: String, layout: JsonObject): CalendarRange {
    val query = CalendarCommands.rangeQuery(fromMs, toMs, zone, Locale.getDefault().toLanguageTag(), layout)
    return WireJson.decodePayload(CalendarRange.serializer(), core().calendarRangeJson(query.toString()))
  }

  /** Colleagues' calendars over [fromMs]..[toMs] in [zone] (§6.3): never waits; `isLoading` until the server answered (the mark moves then). */
  suspend fun colleagues(fromMs: Long, toMs: Long, zone: String): ColleagueCalendars {
    val query = CalendarCommands.colleaguesQuery(fromMs, toMs, zone)
    return WireJson.decodePayload(ColleagueCalendars.serializer(), core().colleagueCalendarsJson(query.toString()))
  }

  /** Every task of the shown calendars, for the Tasks list. */
  suspend fun tasks(): List<Occurrence> = WireJson.decodePayload(ListSerializer(Occurrence.serializer()), core().calendarTasksJson())

  /** The editor's view of an entry; `null` when it is gone. */
  suspend fun entry(entry: EntryRef): EntryDetails? {
    val json = core().calendarEntryJson(WireJson.encodeToString(EntryRef.serializer(), entry))
    return if (json == "null") null else WireJson.decodePayload(EntryDetails.serializer(), json)
  }

  /** The user's synced settings (§10.4), as the core holds them: edited in place, so fields of newer versions stay. */
  suspend fun settings(): CalendarSettings = CalendarSettings(WireJson.parseToJsonElement(core().calendarSettingsJson()).jsonObject)

  suspend fun conflicts(): List<ConflictNotice> =
    WireJson.decodePayload(ListSerializer(ConflictNotice.serializer()), core().calendarConflictsJson())

  suspend fun changeNotices(): List<CalendarChangeNotice> =
    WireJson.decodePayload(ListSerializer(CalendarChangeNotice.serializer()), core().calendarChangeNoticesJson())

  /**
   * The core's checks of a draft, at their fields (forms.md). [maybeSavedReminders]: the rows as the
   * entry was opened (`null` for a new one), so an e-mail reminder it had stays allowed while e-mail is off.
   */
  suspend fun check(draft: EntryDraft, nowMs: Long, maybeSavedReminders: List<ReminderDraft>?): List<DraftProblem> {
    val saved = maybeSavedReminders?.let { WireJson.encodeToString(ListSerializer(ReminderDraft.serializer()), it) }
    val json = core().checkCalendarDraft(WireJson.encodeToString(EntryDraft.serializer(), draft), nowMs, saved)
    return WireJson.decodePayload(ListSerializer(DraftProblem.serializer()), json)
  }

  /** What reminder rows may hold (§8): read with the other calendar reads, again when the calendar mark moves. */
  suspend fun reminderRules(): ReminderRules = WireJson.decodePayload(ReminderRules.serializer(), core().calendarReminderRulesJson())

  /** Queues a command built by [CalendarCommands]. */
  suspend fun command(command: JsonObject) = core().calendarCommand(command.toString())

  /** Runs [commands] and waits for them; the first failure, or `null` when all went through. */
  suspend fun run(commands: List<JsonObject>): CommandFailure? = core().runCalendarCommands(JsonArray(commands).toString())

  suspend fun nextReminders(nowMs: Long, maybeMissedSinceMs: Long?, zone: String, max: Int): List<CalendarReminder> =
    core().nextCalendarReminders(nowMs, maybeMissedSinceMs, zone, max.toUInt())
}

/** The user's calendar settings as JSON with typed accessors; [with] changes one field and keeps the rest. */
class CalendarSettings(val json: JsonObject) {
  /** Monday-first wire days ("mon"); Monday to Friday when none are stored. */
  val workDays: List<String> get() = json["work_days"]?.jsonArray?.mapNotNull { (it as? JsonPrimitive)?.content } ?: WIRE_WEEKDAYS.take(5)
  val workStartMinute: Int get() = hours()?.get("start_minute")?.jsonPrimitive?.intOrNull ?: 8 * 60
  val workEndMinute: Int get() = hours()?.get("end_minute")?.jsonPrimitive?.intOrNull ?: 18 * 60
  val defaultLengthMinutes: Int get() = json["default_length_minutes"]?.jsonPrimitive?.intOrNull ?: 30

  /** The older single default (minutes before; `null`: none), read where no rows are stored. */
  private val maybeDefaultReminderMinutes: Int? get() = when (val value = json["default_reminder_minutes"]) {
    null -> 10
    is JsonNull -> null
    else -> value.jsonPrimitive.intOrNull
  }

  /** Reminder rows of new timed events and tasks with a due time (§10.4); the older minute value without them. */
  val defaultTimedReminders: List<ReminderDraft> get() =
    reminderRows("default_timed_reminders") ?: listOfNotNull(maybeDefaultReminderMinutes?.let(ReminderDraft::appBeforeMinutes))

  /** Reminder rows of new all-day events and tasks due on a day; none by default. */
  val defaultAllDayReminders: List<ReminderDraft> get() = reminderRows("default_all_day_reminders").orEmpty()

  /** Sets the timed rows, and the older single minute value to the first app row before the start, for older apps. */
  fun withDefaultTimedReminders(rows: List<ReminderDraft>): CalendarSettings {
    val maybeMinutes = rows.firstOrNull { it.channel == ReminderDraft.CHANNEL_APP && it.timing.isBefore }?.timing?.maybeMinutesBefore
    return with("default_timed_reminders", rowsJson(rows)).with("default_reminder_minutes", maybeMinutes?.let(::JsonPrimitive) ?: JsonNull)
  }

  fun withDefaultAllDayReminders(rows: List<ReminderDraft>) = with("default_all_day_reminders", rowsJson(rows))

  /** The chosen first day ("mon"), or `null` for the language's. */
  val maybeFirstDay: String? get() = json["first_day_of_week"]?.jsonObject?.takeIf { it["kind"]?.jsonPrimitive?.content == "day" }?.get("day")?.jsonPrimitive?.content

  /** The user's own colour of a calendar, if any. */
  fun colorOf(calendarId: String): String? = look(calendarId)?.get("color")?.let { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content }

  fun with(key: String, value: JsonElement): CalendarSettings = CalendarSettings(JsonObject(json + (key to value)))

  fun withWorkDays(days: List<String>) = with("work_days", JsonArray(WIRE_WEEKDAYS.filter { it in days }.map(::JsonPrimitive)))

  fun withHours(startMinute: Int, endMinute: Int) = with("working_hours", buildJsonObject { put("start_minute", startMinute); put("end_minute", endMinute) })

  fun withFirstDay(maybeDay: String?) =
    with("first_day_of_week", buildJsonObject { if (maybeDay == null) put("kind", "from_locale") else { put("kind", "day"); put("day", maybeDay) } })

  /** "Tell me about new and changed events" of a team calendar (§8); off by default. */
  fun notifiesChanges(calendarId: String): Boolean = (look(calendarId)?.get("notifies_changes") as? JsonPrimitive)?.content == "true"

  fun withNotifiesChanges(calendarId: String, isOn: Boolean): CalendarSettings {
    val calendars = json["calendars"] as? JsonObject ?: JsonObject(emptyMap())
    val look = JsonObject((look(calendarId) ?: JsonObject(emptyMap())) + ("notifies_changes" to JsonPrimitive(isOn)))
    return with("calendars", JsonObject(calendars + (calendarId to look)))
  }

  fun withLook(calendarId: String, isHidden: Boolean, maybeColor: String?): CalendarSettings {
    val calendars = json["calendars"] as? JsonObject ?: JsonObject(emptyMap())
    val look = buildJsonObject {
      (look(calendarId) ?: JsonObject(emptyMap())).forEach { (key, value) -> put(key, value) }
      put("is_hidden", isHidden)
      put("color", maybeColor?.let(::JsonPrimitive) ?: JsonNull)
    }
    return with("calendars", JsonObject(calendars + (calendarId to look)))
  }

  /** The first day of the week as ISO (1 Monday … 7 Sunday) for [locale] (`de-DE`), from the core's rule. */
  fun weekStart(locale: String): Int = runCatching { calendarWeekStart(json.toString(), locale).toInt() }.getOrDefault(1)

  /** The repeat menu's view of [maybeRule]. */
  fun repeatOf(maybeRule: String?): RepeatView =
    runCatching { WireJson.decodePayload(RepeatView.serializer(), calendarRepeatJson(maybeRule, json.toString())) }.getOrDefault(RepeatView(REPEAT_CUSTOM))

  /** The rule of a preset of the repeat menu. */
  fun presetRule(preset: String): RepeatRuleAnswer =
    WireJson.decodePayload(RepeatRuleAnswer.serializer(), calendarPresetRule(JsonPrimitive(preset).toString(), json.toString()))

  private fun hours(): JsonObject? = json["working_hours"] as? JsonObject

  private fun reminderRows(key: String): List<ReminderDraft>? =
    (json[key] as? JsonArray)?.let { runCatching { WireJson.decodeFromJsonElement(ListSerializer(ReminderDraft.serializer()), it) }.getOrNull() }

  private fun rowsJson(rows: List<ReminderDraft>): JsonElement = WireJson.encodeToJsonElement(ListSerializer(ReminderDraft.serializer()), rows)

  private fun look(calendarId: String): JsonObject? = (json["calendars"] as? JsonObject)?.get(calendarId) as? JsonObject
}

/** The rule of the custom repeat form, for an all-day or timed entry in [maybeZone]. */
fun customRepeatRule(custom: RepeatCustom, isAllDay: Boolean, maybeZone: String?): RepeatRuleAnswer =
  WireJson.decodePayload(RepeatRuleAnswer.serializer(), calendarCustomRule(WireJson.encodeToString(RepeatCustom.serializer(), custom), isAllDay, maybeZone))

/** The core's `CalendarCommand`s as JSON (tag `command`). */
object CalendarCommands {
  /** Saves [draft]; a new entry carries a fresh random event ID, so a retry can't make two. */
  fun save(entry: EntryRef, scope: String, draft: EntryDraft) = command("save_entry") {
    put("entry", entryJson(entry))
    put("scope", scope)
    put("draft", WireJson.encodeToJsonElement(EntryDraft.serializer(), draft))
  }

  fun delete(entry: EntryRef, scope: String) = command("delete_entry") {
    put("entry", entryJson(entry))
    put("scope", scope)
  }

  /** The user's answer to a meeting (§6.1): accepting also keeps it as an entry of the default calendar. */
  fun answerMeeting(meetingId: String, answer: String) = command("answer_meeting") {
    put("meeting", meetingId)
    put("answer", answer)
  }

  /** Which occurrences a change of a series covers (`EditScope`). */
  const val SCOPE_THIS = "this_occurrence"
  const val SCOPE_FOLLOWING = "this_and_following"
  const val SCOPE_SERIES = "series"

  fun setTaskDone(entry: EntryRef, isDone: Boolean) = command("set_task_done") {
    put("entry", entryJson(entry))
    put("is_done", isDone)
  }

  fun retryWrites(maybeCalendar: String?) = command("retry_writes") { maybeCalendar?.let { put("calendar", it) } }

  fun discardWrite(entry: EntryRef) = command("discard_write") { put("entry", entryJson(entry)) }

  fun confirmReadable(calendar: String) = command("confirm_readable") { put("calendar", calendar) }

  fun setSettings(settings: CalendarSettings) = command("set_settings") { put("settings", settings.json) }

  /**
   * Switches a calendar to readable by the server (for calendar apps) or back to encrypted (§5.1).
   * Sharing a personal calendar passes [maybeSharedName], the name calendar apps show for it.
   */
  fun setProtection(calendar: String, isReadable: Boolean, maybeSharedName: String? = null) = command("set_protection") {
    put("calendar", calendar)
    put("is_readable", isReadable)
    maybeSharedName?.let { put("shared_name", it) }
  }

  /** Gives a person of the team access to a personal calendar, or changes their level (§5.4). */
  fun shareCalendar(calendar: String, user: String, level: String) = command("share_calendar") {
    put("calendar", calendar)
    put("user", user)
    put("level", level)
  }

  fun withdrawShare(calendar: String, user: String) = command("withdraw_share") {
    put("calendar", calendar)
    put("user", user)
  }

  /** Lets everyone in the team add a personal calendar themselves, or changes at which level. */
  fun offerToTeam(calendar: String, level: String) = command("offer_to_team") {
    put("calendar", calendar)
    put("level", level)
  }

  /** Takes the offer back; whoever added the calendar through it loses access. */
  fun endTeamOffer(calendar: String) = command("end_team_offer") { put("calendar", calendar) }

  /** Gives up access to somebody else's calendar. */
  fun leaveCalendar(calendar: String) = command("leave_calendar") { put("calendar", calendar) }

  /** The user's own reminders of an entry (on a team calendar: account data, not the shared entry). */
  fun setEntryReminders(entry: EntryRef, reminders: List<ReminderDraft>) = command("set_entry_reminders") {
    put("entry", entryJson(entry))
    put("reminders", WireJson.encodeToJsonElement(ListSerializer(ReminderDraft.serializer()), reminders))
  }

  fun dismissChangeNotice(id: Long) = command("dismiss_change_notice") { put("id", id) }

  fun dismissConflict(id: Long) = command("dismiss_conflict") { put("id", id) }

  fun loadOlder(fromMs: Long) = command("load_older") { put("from_ms", fromMs) }

  fun refresh() = command("refresh") {}

  /** A reminder dismissed, snoozed until [maybeSnoozeUntilMs] or (a task) completed. */
  fun handleReminder(entry: EntryRef, occurrenceStartsAtMs: Long, action: String, maybeSnoozeUntilMs: Long? = null) = command("handle_reminder") {
    put("entry", entryJson(entry))
    put("occurrence_starts_at_ms", occurrenceStartsAtMs)
    put(
      "action",
      buildJsonObject {
        put("action", action)
        maybeSnoozeUntilMs?.let { put("until_ms", it) }
      },
    )
  }

  const val REMINDER_DISMISS = "dismiss"
  const val REMINDER_SNOOZE = "snooze"
  const val REMINDER_COMPLETE = "complete"

  fun rangeQuery(fromMs: Long, toMs: Long, zone: String, language: String, layout: JsonObject): JsonObject = buildJsonObject {
    put("from_ms", fromMs)
    put("to_ms", toMs)
    put("zone", zone)
    // The language e-mail reminders are written in (§8.2).
    put("language", language)
    put("layout", layout)
  }

  fun colleaguesQuery(fromMs: Long, toMs: Long, zone: String): JsonObject = buildJsonObject {
    put("from_ms", fromMs)
    put("to_ms", toMs)
    put("zone", zone)
  }

  private fun entryJson(entry: EntryRef) = WireJson.encodeToJsonElement(EntryRef.serializer(), entry)

  private fun command(name: String, fields: kotlinx.serialization.json.JsonObjectBuilder.() -> Unit): JsonObject = buildJsonObject {
    put("command", name)
    fields()
  }
}

/** The range layouts of the core: a list, day columns, or month rows with [maxLanes] chip lanes. */
object RangeLayouts {
  val agenda: JsonObject = buildJsonObject { put("kind", "agenda") }
  val days: JsonObject = buildJsonObject { put("kind", "days") }

  fun month(maxLanes: Int): JsonObject = buildJsonObject {
    put("kind", "month")
    put("max_lanes", maxLanes)
  }
}
