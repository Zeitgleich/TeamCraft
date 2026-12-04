package de.zeitgleich.teamcraft.ui.calendar

import androidx.annotation.StringRes
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.DraftProblem
import de.zeitgleich.teamcraft.core.DraftTime
import de.zeitgleich.teamcraft.core.DraftTiming
import de.zeitgleich.teamcraft.core.EntryDraft
import de.zeitgleich.teamcraft.core.Occurrence
import de.zeitgleich.teamcraft.core.ReminderDraft
import de.zeitgleich.teamcraft.core.ReminderIssue
import de.zeitgleich.teamcraft.core.ReminderRules
import de.zeitgleich.teamcraft.core.ReminderWhen
import de.zeitgleich.teamcraft.core.REPEAT_CUSTOM
import de.zeitgleich.teamcraft.core.REPEAT_NEVER
import de.zeitgleich.teamcraft.core.RepeatCustom
import de.zeitgleich.teamcraft.core.customRepeatRule
import de.zeitgleich.teamcraft.ui.forms.FieldErrors
import java.time.Duration
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/** The editor's fields an error can belong to, in their order on the sheet (forms.md). */
enum class EditorField { Title, Start, End, Due, Zone, Repeat }

/**
 * The calendar editor's fields (§10.2) in the app's terms: dates and times as java.time values,
 * the repeat as the menu's choice. [toDraft] makes the core's draft of them; everything the
 * editor doesn't show ([base]) goes back unchanged.
 */
data class EditorForm(
  val isTask: Boolean,
  val title: String,
  val calendarId: String?,
  val isAllDay: Boolean,
  val start: LocalDateTime,
  val end: LocalDateTime,
  val zone: String,
  val hasDue: Boolean,
  val hasDueTime: Boolean,
  val due: LocalDateTime,
  val repeatPreset: String,
  val maybeCustom: RepeatCustom?,
  /** A rule the form can't show, kept while "Custom" stays chosen. */
  val maybeKeptRule: String?,
  val location: String,
  val description: String,
  val maybeColor: String?,
  val showAs: String,
  /** The reminder rows (§8), of the kind [isDayBased] says. */
  val reminders: List<ReminderDraft>,
  /** The rows as the entry was opened; `null` for a new entry. */
  val maybeSavedReminders: List<ReminderDraft>?,
  val isDone: Boolean,
  val priority: Int,
  val assignees: List<String>,
  val base: EntryDraft,
) {
  /** The length shown next to the times ("30 min"); `null` for all-day entries. */
  val lengthMinutes: Long? get() = if (isAllDay) null else Duration.between(start, end).toMinutes()

  /**
   * Whether the reminders are days and times ("the day before at 17:00"): an all-day event or a
   * task due on a day, as the core's `is_day_based`.
   */
  val isDayBased: Boolean get() = if (isTask) hasDue && !hasDueTime else isAllDay

  /**
   * This form after a change from [previous]: when the change switched between timed and
   * day-based (the all-day switch, a task's due time), the rows become the other kind.
   */
  fun withRemindersOf(previous: EditorForm): EditorForm =
    if (isDayBased == previous.isDayBased) this else copy(reminders = convertedReminders(reminders, isDayBased))

  /** The core's draft, or the repeat form's problem (at the repeat field). */
  fun toDraft(settings: CalendarSettings?): Pair<EntryDraft?, Int?> {
    val (maybeRule, maybeRepeatError) = rule(settings)
    if (maybeRepeatError != null) return null to maybeRepeatError
    val timing = when {
      isTask && !hasDue -> null
      isTask -> null
      isAllDay -> DraftTiming(DraftTiming.ALL_DAY, maybeFirstDay = start.toLocalDate().toString(), maybeLastDay = end.toLocalDate().toString())
      else -> DraftTiming(DraftTiming.TIMED, maybeStart = WIRE_TIME.format(start), maybeEnd = WIRE_TIME.format(end), maybeZone = zone)
    }
    val maybeDue = when {
      !isTask || !hasDue -> null
      hasDueTime -> DraftTime("time", maybeLocal = WIRE_TIME.format(due), maybeZone = zone)
      else -> DraftTime("date", maybeDate = due.toLocalDate().toString())
    }
    return base.copy(
      kind = if (isTask) Occurrence.KIND_TASK else Occurrence.KIND_EVENT,
      title = title.trim(),
      maybeLocation = location.trim().ifEmpty { null },
      maybeDescription = description.trim().ifEmpty { null },
      maybeColor = maybeColor,
      maybeTiming = if (isTask) base.maybeTiming.takeIf { hasDue } else timing,
      maybeDue = maybeDue,
      priority = priority,
      isDone = isDone,
      assignees = assignees,
      showAs = showAs,
      reminders = reminders,
      maybeRule = maybeRule,
    ) to null
  }

  /** The rule of the repeat menu's choice; a preset's from the user's work days. */
  private fun rule(settings: CalendarSettings?): Pair<String?, Int?> = when (repeatPreset) {
    REPEAT_NEVER -> null to null
    REPEAT_CUSTOM -> {
      val custom = maybeCustom
      if (custom == null) {
        maybeKeptRule to null
      } else {
        val answer = runCatching { customRepeatRule(custom, isAllDay || isTask, zone.takeUnless { isAllDay }) }.getOrNull()
        when {
          answer == null -> null to R.string.calendar_error_repeat
          answer.maybeProblem != null -> null to repeatProblemText(answer.maybeProblem["problem"]?.toString()?.trim('"'))
          else -> answer.rule to null
        }
      }
    }
    else -> {
      val maybeAnswer = settings?.let { runCatching { it.presetRule(repeatPreset) }.getOrNull() }
      when {
        maybeAnswer == null -> null to R.string.calendar_error_repeat
        maybeAnswer.maybeProblem != null -> null to repeatProblemText(maybeAnswer.maybeProblem["problem"]?.toString()?.trim('"'))
        else -> maybeAnswer.rule to null
      }
    }
  }

  /** The same form starting at [newStart]: the end moves along, keeping the length (§10.2). */
  fun startingAt(newStart: LocalDateTime): EditorForm {
    val length = Duration.between(start, end)
    return copy(start = newStart, end = newStart.plus(length))
  }

  companion object {
    /** The core's wall-clock text, `YYYY-MM-DDTHH:MM`. */
    val WIRE_TIME: DateTimeFormatter = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm")

    /** A new entry: the next half hour (or [maybeAt]), the default length and reminder (§10.4). */
    fun new(isTask: Boolean, maybeAt: LocalDateTime?, isAllDay: Boolean, calendarId: String?, settings: CalendarSettings?, zone: ZoneId): EditorForm {
      val now = LocalDateTime.now(zone)
      val start = maybeAt ?: now.withSecond(0).withNano(0).let { it.plusMinutes((30 - it.minute % 30).toLong()) }
      val length = (settings?.defaultLengthMinutes ?: 30).toLong()
      return EditorForm(
        isTask = isTask,
        title = "",
        calendarId = calendarId,
        isAllDay = isAllDay,
        start = if (isAllDay) start.toLocalDate().atStartOfDay() else start,
        end = if (isAllDay) start.toLocalDate().atStartOfDay() else start.plusMinutes(length),
        zone = zone.id,
        hasDue = maybeAt != null,
        hasDueTime = false,
        due = start.toLocalDate().atTime(17, 0),
        repeatPreset = REPEAT_NEVER,
        maybeCustom = null,
        maybeKeptRule = null,
        location = "",
        description = "",
        maybeColor = null,
        showAs = "busy",
        // A task without a due date has nothing to remind of yet.
        reminders = if (isTask && maybeAt == null) emptyList() else defaultReminders(settings, isDayBased = isTask || isAllDay),
        maybeSavedReminders = null,
        isDone = false,
        priority = 0,
        assignees = emptyList(),
        base = EntryDraft(),
      )
    }

    /** The form of a stored entry's draft. */
    fun of(draft: EntryDraft, calendarId: String, settings: CalendarSettings?, zone: ZoneId): EditorForm {
      val isTask = draft.kind == Occurrence.KIND_TASK
      val timing = draft.maybeTiming
      val isAllDay = timing?.kind == DraftTiming.ALL_DAY
      val start = when {
        isAllDay -> parseDay(timing.maybeFirstDay)?.atStartOfDay()
        else -> parseTime(timing?.maybeStart)
      } ?: LocalDate.now(zone).atTime(9, 0)
      val end = when {
        isAllDay -> parseDay(timing.maybeLastDay)?.atStartOfDay()
        else -> parseTime(timing?.maybeEnd)
      } ?: start.plusMinutes(30)
      val due = draft.maybeDue
      val dueAt = when (due?.kind) {
        "time" -> parseTime(due.maybeLocal)
        "date" -> parseDay(due.maybeDate)?.atTime(17, 0)
        else -> null
      }
      val repeat = settings?.repeatOf(draft.maybeRule)
      return EditorForm(
        isTask = isTask,
        title = draft.title,
        calendarId = calendarId,
        isAllDay = isAllDay,
        start = start,
        end = end,
        zone = timing?.maybeZone ?: due?.maybeZone ?: zone.id,
        hasDue = dueAt != null,
        hasDueTime = due?.kind == "time",
        due = dueAt ?: LocalDate.now(zone).atTime(17, 0),
        repeatPreset = repeat?.preset ?: if (draft.maybeRule == null) REPEAT_NEVER else REPEAT_CUSTOM,
        maybeCustom = repeat?.maybeCustom,
        maybeKeptRule = draft.maybeRule,
        location = draft.maybeLocation.orEmpty(),
        description = draft.maybeDescription.orEmpty(),
        maybeColor = draft.maybeColor,
        showAs = draft.showAs,
        reminders = draft.reminders,
        maybeSavedReminders = draft.reminders,
        isDone = draft.isDone,
        priority = draft.priority,
        assignees = draft.assignees,
        base = draft,
      )
    }

    private fun parseDay(maybeText: String?): LocalDate? = maybeText?.let { runCatching { LocalDate.parse(it) }.getOrNull() }

    private fun parseTime(maybeText: String?): LocalDateTime? =
      maybeText?.let { runCatching { LocalDateTime.parse(it) }.getOrNull() ?: runCatching { LocalDateTime.parse(it.take(16), WIRE_TIME) }.getOrNull() }
  }
}

/** The core's draft problems as the editor's field errors. */
fun editorErrors(problems: List<DraftProblem>, maybeRepeatError: Int?): FieldErrors<EditorField> {
  val errors = mutableMapOf<EditorField, Int>()
  problems.forEach { problem ->
    val (field, text) = when (problem.problem) {
      "empty_title" -> EditorField.Title to R.string.calendar_error_title
      "title_too_long" -> EditorField.Title to R.string.calendar_error_title_long
      "end_before_start" -> EditorField.End to R.string.calendar_error_end_before_start
      "unknown_zone" -> EditorField.Zone to R.string.calendar_error_zone
      "invalid_rule" -> EditorField.Repeat to R.string.calendar_error_repeat
      "missing_time" -> EditorField.Start to R.string.calendar_error_missing_time
      // At their rows: [ReminderErrors].
      DraftProblem.INVALID_REMINDER, DraftProblem.TOO_MANY_REMINDERS -> return@forEach
      "invalid_time" -> when (problem.maybeField) {
        "end" -> EditorField.End
        "due" -> EditorField.Due
        "zone" -> EditorField.Zone
        else -> EditorField.Start
      } to R.string.calendar_error_time
      else -> EditorField.Title to R.string.calendar_error_unknown
    }
    errors.putIfAbsent(field, text)
  }
  maybeRepeatError?.let { errors.putIfAbsent(EditorField.Repeat, it) }
  return FieldErrors(errors)
}

@StringRes
private fun repeatProblemText(maybeProblem: String?): Int = when (maybeProblem) {
  "invalid_interval" -> R.string.calendar_error_repeat_interval
  "invalid_count" -> R.string.calendar_error_repeat_count
  "invalid_end_day" -> R.string.calendar_error_repeat_end
  "no_work_days" -> R.string.calendar_error_repeat_work_days
  else -> R.string.calendar_error_repeat
}

/** The rows of a new entry (§10.4): the settings' defaults; without settings 10 minutes before (timed) or none. */
fun defaultReminders(settings: CalendarSettings?, isDayBased: Boolean): List<ReminderDraft> = when {
  isDayBased -> settings?.defaultAllDayReminders.orEmpty()
  settings == null -> listOf(ReminderDraft.NEW_TIMED)
  else -> settings.defaultTimedReminders
}

/**
 * Rows of one kind as the other ([toDayBased]), keeping the channel: "At the start" is "On the day
 * at 09:00", N minutes or hours "The day before at 17:00", N days or weeks "N days before at
 * 17:00"; back, "N days before at …" is "N days before", "On the day" "At the start". Rows of a
 * newer version stay; rows that turn equal are kept once.
 */
fun convertedReminders(rows: List<ReminderDraft>, toDayBased: Boolean): List<ReminderDraft> = rows.map { row ->
  val timing = row.timing
  when {
    toDayBased && timing.isBefore -> {
      val minutes = timing.maybeMinutesBefore ?: 0
      val days = (minutes / (24 * 60)).coerceIn(1, ReminderWhen.MAX_DAYS)
      if (minutes == 0) ReminderDraft.dayAt(0, 9 * 60, row.channel) else ReminderDraft.dayAt(days, 17 * 60, row.channel)
    }
    !toDayBased && timing.isDayAt -> {
      val days = (timing.maybeDaysBefore ?: 0).coerceAtMost(ReminderWhen.MAX_DAYS)
      if (days == 0) ReminderDraft.before(0, ReminderWhen.MINUTES, row.channel) else ReminderDraft.appBeforeMinutes(days * 24 * 60).copy(channel = row.channel)
    }
    else -> row
  }
}.distinct()

/**
 * The checks of reminder rows the settings page makes before it saves them, as the core's
 * `check_reminders` (the editor asks the core): range, time, duplicates, e-mail and the number of
 * rows. An e-mail row of [maybeSavedRows] stays allowed while e-mail is off.
 */
fun checkReminderRows(rows: List<ReminderDraft>, rules: ReminderRules, maybeSavedRows: List<ReminderDraft>?): ReminderErrors {
  val byIndex = mutableMapOf<Int, ReminderIssue>()
  rows.forEachIndexed { index, row ->
    val timing = row.timing
    val maybeIssue = when {
      !row.isKnown -> ReminderIssue("unknown")
      row.isEmail && !rules.allowsEmail && maybeSavedRows?.contains(row) != true -> ReminderIssue(ReminderIssue.EMAIL_NOT_ALLOWED)
      timing.isBefore && (timing.maybeAmount ?: 0) !in 0..ReminderWhen.maxAmount(timing.maybeUnit ?: ReminderWhen.MINUTES) ->
        ReminderIssue(ReminderIssue.AMOUNT_OUT_OF_RANGE, 0, ReminderWhen.maxAmount(timing.maybeUnit ?: ReminderWhen.MINUTES))
      timing.isDayAt && (timing.maybeMinuteOfDay ?: 0) !in 0 until 24 * 60 -> ReminderIssue(ReminderIssue.INVALID_TIME)
      timing.isDayAt && (timing.maybeDaysBefore ?: 0) !in 0..ReminderWhen.MAX_DAYS -> ReminderIssue(ReminderIssue.AMOUNT_OUT_OF_RANGE, 0, ReminderWhen.MAX_DAYS)
      row in rows.subList(0, index) -> ReminderIssue(ReminderIssue.DUPLICATE)
      else -> null
    }
    maybeIssue?.let { byIndex[index] = it }
  }
  return ReminderErrors(byIndex, rules.maxPerEntry.takeIf { rows.size > it })
}

/**
 * The reminder rows' problems from the core (forms.md: each at its row): per row index, and the
 * most rows allowed when there are more.
 */
data class ReminderErrors(val byIndex: Map<Int, ReminderIssue>, val maybeTooMany: Int?) {
  val isValid: Boolean get() = byIndex.isEmpty() && maybeTooMany == null

  /**
   * The errors still standing after the user changed [rows] since the refused save of [maybeRefused]:
   * a row's error goes when that row changed, "too many" when enough rows were removed.
   */
  fun still(rows: List<ReminderDraft>, maybeRefused: List<ReminderDraft>?): ReminderErrors {
    val refused = maybeRefused ?: return this
    return ReminderErrors(
      byIndex = byIndex.filterKeys { index -> rows.getOrNull(index) != null && rows.getOrNull(index) == refused.getOrNull(index) },
      maybeTooMany = maybeTooMany?.takeIf { rows.size > it },
    )
  }

  /** The first row with a problem, top to bottom. */
  val maybeFirstIndex: Int? get() = byIndex.keys.minOrNull()

  companion object {
    val NONE = ReminderErrors(emptyMap(), null)

    fun of(problems: List<DraftProblem>): ReminderErrors = ReminderErrors(
      byIndex = problems.filter { it.problem == DraftProblem.INVALID_REMINDER }.mapNotNull { problem ->
        val index = problem.maybeIndex ?: return@mapNotNull null
        index to (problem.maybeIssue ?: ReminderIssue("unknown"))
      }.distinctBy { it.first }.toMap(),
      maybeTooMany = problems.firstOrNull { it.problem == DraftProblem.TOO_MANY_REMINDERS }?.max,
    )
  }
}
