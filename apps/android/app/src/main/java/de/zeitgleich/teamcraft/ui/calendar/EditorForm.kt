package de.zeitgleich.teamcraft.ui.calendar

import androidx.annotation.StringRes
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.DraftProblem
import de.zeitgleich.teamcraft.core.DraftTime
import de.zeitgleich.teamcraft.core.DraftTiming
import de.zeitgleich.teamcraft.core.EntryDraft
import de.zeitgleich.teamcraft.core.Occurrence
import de.zeitgleich.teamcraft.core.REPEAT_CUSTOM
import de.zeitgleich.teamcraft.core.REPEAT_NEVER
import de.zeitgleich.teamcraft.core.RepeatCustom
import de.zeitgleich.teamcraft.core.customRepeatRule
import de.zeitgleich.teamcraft.ui.forms.FieldErrors
import java.time.Duration
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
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
  val reminderMinutes: List<Int>,
  val isDone: Boolean,
  val priority: Int,
  val assignees: List<String>,
  val base: EntryDraft,
) {
  /** The length shown next to the times ("30 min"); `null` for all-day entries. */
  val lengthMinutes: Long? get() = if (isAllDay) null else Duration.between(start, end).toMinutes()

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
      reminderMinutes = reminderMinutes.sorted(),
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
        reminderMinutes = listOfNotNull(settings?.maybeDefaultReminderMinutes ?: if (settings == null) 10 else null),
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
        reminderMinutes = draft.reminderMinutes,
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

/** Reminder choices of timed entries, minutes before the start. */
val TIMED_REMINDERS = listOf(0, 5, 10, 15, 30, 60, 120, 1440)

/** Reminder choices of all-day entries and tasks: the day before at 17:00 or 09:00, two days before at 17:00. */
val DAY_REMINDERS = listOf(7 * 60, 15 * 60, 31 * 60)

/** "None", "At start", "10 min before", "1 h before", "1 day before"; day reminders as the time of the day before. */
fun reminderLabel(minutes: Int, isDayBased: Boolean, words: ReminderWords): String = when {
  isDayBased -> {
    val daysBefore = minutes / (24 * 60) + 1
    val time = LocalTime.MIDNIGHT.minusMinutes((minutes % (24 * 60)).toLong())
    words.dayBefore(daysBefore, time)
  }
  minutes == 0 -> words.atStart
  minutes % (24 * 60) == 0 -> words.daysBefore(minutes / (24 * 60))
  minutes % 60 == 0 -> words.hoursBefore(minutes / 60)
  else -> words.minutesBefore(minutes)
}

/** The words of [reminderLabel], from the resources. */
class ReminderWords(
  val atStart: String,
  val minutesBefore: (Int) -> String,
  val hoursBefore: (Int) -> String,
  val daysBefore: (Int) -> String,
  val dayBefore: (Int, LocalTime) -> String,
)
