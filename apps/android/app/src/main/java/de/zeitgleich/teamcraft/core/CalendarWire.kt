package de.zeitgleich.teamcraft.core

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.Transient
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
  /** Personal calendars only: with whom the user shares it, or whose it is (docs/calendar.md §5.4). */
  @SerialName("sharing") val maybeSharing: CalendarSharing? = null,
  /** The name of who shares it with the user, filled in by the screen. */
  @Transient val maybeOwnerName: String? = null,
) {
  val isTeam: Boolean get() = scope.kind == SCOPE_TEAM

  /** A whole-team calendar of the workspace (docs/calendar.md §4.2a). */
  val isWorkspace: Boolean get() = scope.kind == SCOPE_WORKSPACE

  /** Shared with others (a space's or the whole team's): change notices, the edit rule. */
  val isShared: Boolean get() = isTeam || isWorkspace

  /** Who shares it with the user; `null` for the user's own and for team calendars. */
  val maybeOwnerId: String? get() = maybeSharing?.takeIf { it.kind == CalendarSharing.WITH_ME }?.maybeOwner

  val isSharedWithMe: Boolean get() = maybeOwnerId != null

  /** The user's own that is or was shared with people; `null` for one never shared. */
  val maybeOwnSharing: CalendarSharing? get() = maybeSharing?.takeIf { it.kind == CalendarSharing.MINE }

  /** Other people can write to it, so there may be changes to tell about. */
  val hasOthers: Boolean get() = isShared || isSharedWithMe || maybeOwnSharing?.let { it.people.isNotEmpty() || it.maybeTeam != null } == true

  /** The entries' reminders are somebody else's: the user's are their own choice (§8). */
  val hasOwnReminders: Boolean get() = isShared || isSharedWithMe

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

/** A personal calendar shared with people: the user's own with everybody who has access, or somebody else's. */
@Serializable
data class CalendarSharing(
  val kind: String = "",
  @SerialName("owner") val maybeOwner: String? = null,
  val people: List<SharedPerson> = emptyList(),
  /** Whether they can read the entries from before the first share. */
  val entries: String = ENTRIES_ALL,
  /** Everyone in the team may add the calendar. */
  @SerialName("team") val maybeTeam: TeamShare? = null,
) {
  companion object {
    const val MINE = "mine"
    const val WITH_ME = "with_me"
    const val ENTRIES_ALL = "all"
    const val ENTRIES_SEALING = "sealing"
    const val ENTRIES_WAITING = "waiting"
    const val LEVEL_READ = "read"
    const val LEVEL_EDIT = "edit"
  }
}

@Serializable
data class SharedPerson(
  @SerialName("user_id") val userId: String,
  val level: String = CalendarSharing.LEVEL_READ,
  val state: String = ACTIVE,
  /** They added a calendar offered to everyone in the team: their level is the offer's. */
  @SerialName("is_through_team") val isThroughTeam: Boolean = false,
) {
  companion object {
    const val ACTIVE = "active"
    const val NO_DEVICE = "no_device"
    const val GRANTING = "granting"
    const val WITHDRAWING = "withdrawing"
  }
}

@Serializable
data class TeamShare(
  val level: String = CalendarSharing.LEVEL_READ,
  /** Decided, and nobody can add the calendar yet. */
  @SerialName("is_pending") val isPending: Boolean = false,
)

/** A page of the calendars offered to everyone in the team (`GET /calendar-offers`). */
@Serializable
data class CalendarOffers(
  val offers: List<CalendarOffer> = emptyList(),
  @SerialName("next_after") val maybeNextAfter: String? = null,
)

/** Shown by its owner: its name is sealed for the people who have it. */
@Serializable
data class CalendarOffer(
  @SerialName("calendar_id") val calendarId: String,
  val owner: OfferOwner,
  val level: String = CalendarSharing.LEVEL_READ,
  /** The user asked for it and waits for one of the owner's devices. */
  @SerialName("is_requested") val isRequested: Boolean = false,
)

@Serializable
data class OfferOwner(val id: String, @SerialName("display_name") val displayName: String)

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
  /** The reminder rows (§8): before a timed start, or a day and time of an all-day entry. */
  val reminders: List<ReminderDraft> = emptyList(),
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

/**
 * What the core found wrong with a draft, and at which field; a reminder row's problem
 * (`invalid_reminder`) names the row's [maybeIndex] and its [maybeIssue].
 */
@Serializable
data class DraftProblem(
  val problem: String,
  @SerialName("field") val maybeField: String? = null,
  val max: Int = 0,
  @SerialName("index") val maybeIndex: Int? = null,
  @SerialName("issue") val maybeIssue: ReminderIssue? = null,
) {
  companion object {
    const val INVALID_REMINDER = "invalid_reminder"
    const val TOO_MANY_REMINDERS = "too_many_reminders"
  }
}

/** What is wrong with one reminder row (`ReminderProblem`): `amount_out_of_range` (min, max), `invalid_time`, `duplicate`, `email_not_allowed`, `unknown`. */
@Serializable
data class ReminderIssue(val reason: String, val min: Int = 0, val max: Int = 0) {
  companion object {
    const val AMOUNT_OUT_OF_RANGE = "amount_out_of_range"
    const val INVALID_TIME = "invalid_time"
    const val DUPLICATE = "duplicate"
    const val EMAIL_NOT_ALLOWED = "email_not_allowed"
  }
}

/**
 * A reminder row (`ReminderDraft`, docs/calendar.md §8): "[App notification] [10] [minutes] before"
 * for timed entries, "[E-mail] [1 day before] at [17:00]" for all-day entries and tasks due on a day.
 * A channel or a [timing] of a newer version is kept as it came and shown as not editable.
 */
@Serializable
data class ReminderDraft(val channel: String = CHANNEL_APP, @SerialName("when") val timing: ReminderWhen) {
  val isEmail: Boolean get() = channel == CHANNEL_EMAIL

  /** A row this version can show and edit. */
  val isKnown: Boolean get() = (channel == CHANNEL_APP || channel == CHANNEL_EMAIL) && timing.isKnown

  companion object {
    const val CHANNEL_APP = "app"
    const val CHANNEL_EMAIL = "email"

    fun before(amount: Int, unit: String, channel: String = CHANNEL_APP) = ReminderDraft(channel, ReminderWhen(ReminderWhen.BEFORE, maybeAmount = amount, maybeUnit = unit))

    fun dayAt(daysBefore: Int, minuteOfDay: Int, channel: String = CHANNEL_APP) =
      ReminderDraft(channel, ReminderWhen(ReminderWhen.DAY_AT, maybeDaysBefore = daysBefore, maybeMinuteOfDay = minuteOfDay))

    /** An app reminder [minutes] before the start, in the largest unit that divides it (as the core's `app_before_minutes`). */
    fun appBeforeMinutes(minutes: Int): ReminderDraft {
      val unit = listOf(ReminderWhen.WEEKS, ReminderWhen.DAYS, ReminderWhen.HOURS).firstOrNull { minutes > 0 && minutes % ReminderWhen.unitMinutes(it) == 0 } ?: ReminderWhen.MINUTES
      return before(minutes / ReminderWhen.unitMinutes(unit), unit)
    }

    /** A new timed row: 10 minutes before. */
    val NEW_TIMED: ReminderDraft = before(10, ReminderWhen.MINUTES)

    /** A new day row: the day before at 17:00. */
    val NEW_DAY: ReminderDraft = dayAt(1, 17 * 60)
  }
}

/** `before` (amount, unit) or `day_at` (days before, minute of the day); another kind is a newer version's. */
@Serializable
data class ReminderWhen(
  val kind: String,
  @SerialName("amount") val maybeAmount: Int? = null,
  @SerialName("unit") val maybeUnit: String? = null,
  @SerialName("days_before") val maybeDaysBefore: Int? = null,
  @SerialName("minute_of_day") val maybeMinuteOfDay: Int? = null,
) {
  val isBefore: Boolean get() = kind == BEFORE && maybeAmount != null && maybeUnit in UNITS
  val isDayAt: Boolean get() = kind == DAY_AT && maybeDaysBefore != null && maybeMinuteOfDay != null
  val isKnown: Boolean get() = isBefore || isDayAt

  /** Minutes before the start of a `before` row; `null` for other kinds. */
  val maybeMinutesBefore: Int? get() = if (isBefore) (maybeAmount ?: 0) * unitMinutes(maybeUnit ?: MINUTES) else null

  companion object {
    const val BEFORE = "before"
    const val DAY_AT = "day_at"
    const val MINUTES = "minutes"
    const val HOURS = "hours"
    const val DAYS = "days"
    const val WEEKS = "weeks"

    /** The unit menu, in its order. */
    val UNITS = listOf(MINUTES, HOURS, DAYS, WEEKS)

    /** The furthest a reminder may lie before its entry, days (the core's `MAX_REMINDER_DAYS`). */
    const val MAX_DAYS = 28

    fun unitMinutes(unit: String): Int = when (unit) {
      HOURS -> 60
      DAYS -> 24 * 60
      WEEKS -> 7 * 24 * 60
      else -> 1
    }

    /** The largest number a unit takes: four weeks in it. */
    fun maxAmount(unit: String): Int = MAX_DAYS * 24 * 60 / unitMinutes(unit)
  }
}

/**
 * What reminder rows may hold (`ReminderRules`): rows per entry, whether "E-mail" is offered, and
 * why not (`policy_off`, `no_mail_server`, `no_address`, `not_asked`) when it isn't.
 */
@Serializable
data class ReminderRules(
  @SerialName("max_per_entry") val maxPerEntry: Int = 5,
  @SerialName("allows_email") val allowsEmail: Boolean = false,
  @SerialName("email_unavailable") val maybeEmailUnavailable: String? = null,
)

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
