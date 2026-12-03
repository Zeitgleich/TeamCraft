package de.zeitgleich.teamcraft.core

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject

/*
 * The calendar's screen data as the core hands it over (`teamcraft_client_api::calendar::view`,
 * docs/calendar.md §10): decoded only, never interpreted here. Tagged enums of the core are flat
 * classes with their tag ("kind", "state", "problem") and the variants' fields, all optional.
 */

/** A calendar in the drawer's list. The default calendar's [name] is empty: the app names it. */
@Serializable
data class CalendarInfo(
  val id: String,
  val scope: CalendarScope = CalendarScope(),
  val name: String = "",
  @SerialName("color") val maybeColor: String? = null,
  val protection: String = PROTECTION_ENCRYPTED,
  @SerialName("is_default") val isDefault: Boolean = false,
  @SerialName("is_archived") val isArchived: Boolean = false,
  @SerialName("is_hidden") val isHidden: Boolean = false,
  @SerialName("can_manage") val canManage: Boolean = false,
  @SerialName("can_write") val canWrite: Boolean = false,
  val sync: String = SYNC_SYNCED,
  @SerialName("pending_writes") val pendingWrites: Int = 0,
  @SerialName("failed_writes") val failedWrites: Int = 0,
  /** A team calendar whose members group hasn't let this device in yet (§4.2): shown, not writable. */
  @SerialName("is_waiting_for_access") val isWaitingForAccess: Boolean = false,
  /** The last protection switch another device or member made, shown as one quiet line (§5.1). */
  @SerialName("protection_notice") val maybeProtectionNotice: ProtectionNotice? = null,
) {
  val isTeam: Boolean get() = scope.kind == SCOPE_TEAM

  /** A whole-team calendar of the workspace (docs/calendar.md §4.2a). */
  val isWorkspace: Boolean get() = scope.kind == SCOPE_WORKSPACE

  /** Shared with others (a space's or the whole team's): change notices, the edit rule. */
  val isShared: Boolean get() = isTeam || isWorkspace

  companion object {
    const val SCOPE_TEAM = "team"
    const val SCOPE_WORKSPACE = "workspace"
    const val PROTECTION_ENCRYPTED = "encrypted"
    const val PROTECTION_READABLE = "server_readable"
    const val PROTECTION_UNCONFIRMED = "server_readable_unconfirmed"
    const val SYNC_SYNCED = "synced"
    const val SYNC_STALE = "stale"
    const val SYNC_FAILED = "failed"
  }
}

/** Who switched a calendar's protection and to what; no `changedBy` means another of the user's own devices. */
@Serializable
data class ProtectionNotice(
  @SerialName("is_readable") val isReadable: Boolean = false,
  @SerialName("changed_by") val maybeChangedBy: String? = null,
  @SerialName("at_ms") val atMs: Long = 0,
)

@Serializable
data class CalendarScope(val kind: String = "personal", @SerialName("space_id") val maybeSpaceId: String? = null)

/** An entry, or one occurrence of a series ([maybeRecurrenceKey]). */
@Serializable
data class EntryRef(
  @SerialName("calendar_id") val calendarId: String,
  @SerialName("event_id") val eventId: String,
  @SerialName("recurrence_key") val maybeRecurrenceKey: String? = null,
)

/** One occurrence in a range or the Tasks list. Tasks without a due date have [startsAtMs] 0. */
@Serializable
data class Occurrence(
  val entry: EntryRef,
  val kind: String = KIND_EVENT,
  val title: String = "",
  @SerialName("location") val maybeLocation: String? = null,
  @SerialName("color") val maybeColor: String? = null,
  @SerialName("starts_at_ms") val startsAtMs: Long = 0,
  @SerialName("ends_at_ms") val endsAtMs: Long = 0,
  @SerialName("is_all_day") val isAllDay: Boolean = false,
  @SerialName("first_day") val firstDay: String = "",
  @SerialName("last_day") val lastDay: String = "",
  @SerialName("is_recurring") val isRecurring: Boolean = false,
  @SerialName("is_changed_occurrence") val isChangedOccurrence: Boolean = false,
  @SerialName("is_cancelled") val isCancelled: Boolean = false,
  @SerialName("is_done") val isDone: Boolean = false,
  @SerialName("show_as") val showAs: String = "busy",
  @SerialName("has_meeting") val hasMeeting: Boolean = false,
  /** The meeting record it is linked to: Join joins it directly (§6.1). */
  @SerialName("meeting_id") val maybeMeetingId: String? = null,
  /** A meeting the user is invited to without an entry of theirs: answered, not edited (§6.1). */
  @SerialName("invitation") val maybeInvitation: Invitation? = null,
  @SerialName("write_state") val writeState: WriteState = WriteState(),
  val author: String = AUTHOR_VERIFIED,
) {
  val isTask: Boolean get() = kind == KIND_TASK

  companion object {
    const val KIND_EVENT = "event"
    const val KIND_TASK = "task"
    const val AUTHOR_VERIFIED = "verified"
    const val AUTHOR_UNSIGNED = "unsigned"
    const val AUTHOR_UNVERIFIABLE = "unverifiable_author"
    const val AUTHOR_SUSPICIOUS = "suspicious"
  }
}

/** An invitation in the calendar: the meeting, its organizer, the user's answer, the invited space (§6.2). */
@Serializable
data class Invitation(
  @SerialName("meeting_id") val meetingId: String,
  val organizer: String = "",
  val answer: String = ANSWER_NEEDS_ACTION,
  @SerialName("space_id") val maybeSpaceId: String? = null,
  @SerialName("is_organizer") val isOrganizer: Boolean = false,
) {
  companion object {
    const val ANSWER_NEEDS_ACTION = "needs_action"
    const val ANSWER_ACCEPTED = "accepted"
    const val ANSWER_TENTATIVE = "tentative"
    const val ANSWER_DECLINED = "declined"
  }
}

/** Whether this device's change of an entry is out: `synced`, `pending`, `needs_confirmation`, `failed`. */
@Serializable
data class WriteState(val state: String = SYNCED, @SerialName("reason") val maybeReason: String? = null) {
  val isPending: Boolean get() = state == PENDING || state == NEEDS_CONFIRMATION
  val isFailed: Boolean get() = state == FAILED

  companion object {
    const val SYNCED = "synced"
    const val PENDING = "pending"
    const val NEEDS_CONFIRMATION = "needs_confirmation"
    const val FAILED = "failed"
  }
}

@Serializable
data class CalendarRange(
  val occurrences: List<Occurrence> = emptyList(),
  val days: List<DayColumn> = emptyList(),
  val weeks: List<WeekRow> = emptyList(),
  @SerialName("is_truncated") val isTruncated: Boolean = false,
  @SerialName("is_loading_older") val isLoadingOlder: Boolean = false,
)

/** A day of the day and week views: all-day rows and timed placements side by side. */
@Serializable
data class DayColumn(
  val day: String,
  @SerialName("all_day") val allDay: List<Int> = emptyList(),
  val timed: List<TimedPlacement> = emptyList(),
)

@Serializable
data class TimedPlacement(
  val occurrence: Int,
  @SerialName("start_minute") val startMinute: Int,
  @SerialName("end_minute") val endMinute: Int,
  val column: Int = 0,
  val span: Int = 1,
  val columns: Int = 1,
)

/** A week of the month view: its chips in lanes and the occurrences that didn't fit ("+n"). */
@Serializable
data class WeekRow(val chips: List<MonthChip> = emptyList(), val more: List<Int> = emptyList())

@Serializable
data class MonthChip(
  val occurrence: Int,
  @SerialName("first_column") val firstColumn: Int,
  val span: Int = 1,
  val lane: Int = 0,
  @SerialName("continues_from_before") val continuesFromBefore: Boolean = false,
  @SerialName("continues_after") val continuesAfter: Boolean = false,
)

/** The editor's fields (§10.2). Times are wall-clock text (`YYYY-MM-DDTHH:MM`). */
@Serializable
data class EntryDraft(
  val kind: String = Occurrence.KIND_EVENT,
  val title: String = "",
  @SerialName("location") val maybeLocation: String? = null,
  @SerialName("description") val maybeDescription: String? = null,
  @SerialName("color") val maybeColor: String? = null,
  @SerialName("timing") val maybeTiming: DraftTiming? = null,
  @SerialName("due") val maybeDue: DraftTime? = null,
  val priority: Int = 0,
  @SerialName("is_done") val isDone: Boolean = false,
  val assignees: List<String> = emptyList(),
  @SerialName("show_as") val showAs: String = "busy",
  @SerialName("reminder_minutes") val reminderMinutes: List<Int> = emptyList(),
  @SerialName("rule") val maybeRule: String? = null,
  /** The meeting record the entry is linked to (§6.1); kept by edits. */
  @SerialName("meeting") val maybeMeeting: String? = null,
)

/** `all_day` (first and last day, inclusive) or `timed` (start, end, zone). */
@Serializable
data class DraftTiming(
  val kind: String,
  @SerialName("first_day") val maybeFirstDay: String? = null,
  @SerialName("last_day") val maybeLastDay: String? = null,
  @SerialName("start") val maybeStart: String? = null,
  @SerialName("end") val maybeEnd: String? = null,
  @SerialName("zone") val maybeZone: String? = null,
) {
  companion object {
    const val ALL_DAY = "all_day"
    const val TIMED = "timed"
  }
}

/** A task's due: `date` or `time` (local wall-clock with its zone). */
@Serializable
data class DraftTime(
  val kind: String,
  @SerialName("date") val maybeDate: String? = null,
  @SerialName("local") val maybeLocal: String? = null,
  @SerialName("zone") val maybeZone: String? = null,
)

/** What the core found wrong with a draft, and at which field. */
@Serializable
data class DraftProblem(val problem: String, @SerialName("field") val maybeField: String? = null, val max: Int = 0)

@Serializable
data class EntryDetails(
  val entry: EntryRef,
  val draft: EntryDraft,
  @SerialName("is_recurring") val isRecurring: Boolean = false,
  @SerialName("write_state") val writeState: WriteState = WriteState(),
  val author: String = Occurrence.AUTHOR_VERIFIED,
  @SerialName("writer") val maybeWriter: String? = null,
  @SerialName("can_edit") val canEdit: Boolean = true,
)

/** Somebody else created, changed or deleted an entry of a team calendar the user follows (§8). */
@Serializable
data class CalendarChangeNotice(
  val id: Long,
  val entry: EntryRef,
  val title: String = "",
  @SerialName("calendar_name") val calendarName: String = "",
  val change: String = "changed",
  @SerialName("changed_by") val changedBy: String = "",
  @SerialName("at_ms") val atMs: Long = 0,
)

/** "Changed by someone else while you edited": the fields the other change lost. */
@Serializable
data class ConflictNotice(val id: Long, val entry: EntryRef, val title: String = "", val fields: List<String> = emptyList())

/** The repeat menu's view of a rule; [maybeCustom] is absent for a rule the form can't show. */
@Serializable
data class RepeatView(val preset: String = REPEAT_NEVER, @SerialName("custom") val maybeCustom: RepeatCustom? = null)

@Serializable
data class RepeatCustom(
  val frequency: String = "weekly",
  val interval: Int = 1,
  val weekdays: List<String> = emptyList(),
  val end: RepeatEnd = RepeatEnd(),
)

/** `never`, `after_count` (count) or `on_day` (day, inclusive). */
@Serializable
data class RepeatEnd(val kind: String = "never", val count: Int? = null, val day: String? = null)

/** A rule, or why it can't be written. */
@Serializable
data class RepeatRuleAnswer(val rule: String? = null, @SerialName("problem") val maybeProblem: JsonObject? = null)

const val REPEAT_NEVER = "never"
const val REPEAT_WORKING_DAYS = "every_working_day"
const val REPEAT_CUSTOM = "custom"

/** The repeat menu's choices, in the order of the editor's menu. */
val REPEAT_PRESETS = listOf(REPEAT_NEVER, REPEAT_WORKING_DAYS, "daily", "weekly", "monthly", "yearly", REPEAT_CUSTOM)

/** The wire's days of the week, Monday first (`teamcraft_proto::Weekday`). */
val WIRE_WEEKDAYS = listOf("mon", "tue", "wed", "thu", "fri", "sat", "sun")
