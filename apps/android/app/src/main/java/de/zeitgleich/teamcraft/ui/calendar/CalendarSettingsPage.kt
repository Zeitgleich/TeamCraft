package de.zeitgleich.teamcraft.ui.calendar

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.ReminderDraft
import de.zeitgleich.teamcraft.core.ReminderRules
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.screens.SettingsChoiceRow
import de.zeitgleich.teamcraft.ui.screens.SettingsContentRow
import de.zeitgleich.teamcraft.ui.screens.SettingsGroup
import de.zeitgleich.teamcraft.ui.screens.SettingsLinkRow
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonPrimitive
import java.time.DayOfWeek
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle

/** Lengths of new events the setting offers, minutes. */
private val LENGTHS = listOf(15, 30, 45, 60, 90, 120)

/**
 * The personal calendar settings (docs/calendar.md §10.4), synced to the user's devices through
 * the key bag's account data: work days, working hours, first day of the week, default length and
 * reminders (rows for timed and for all-day entries). Each change goes to the core at once (queued like the other calendar commands).
 */
@Composable
fun CalendarSettingsPage(viewModel: MainViewModel) {
  val scope = rememberCoroutineScope()
  val mark = rememberCalendarMark(viewModel)
  var maybeSettings by remember { mutableStateOf<CalendarSettings?>(null) }
  // The rows as first read: e-mail rows saved before stay while e-mail is off.
  var maybeSavedTimed by remember { mutableStateOf<List<ReminderDraft>?>(null) }
  var maybeSavedAllDay by remember { mutableStateOf<List<ReminderDraft>?>(null) }
  LaunchedEffect(mark) {
    viewModel.readCalendar { settings() }?.let { read ->
      maybeSettings = read
      if (maybeSavedTimed == null) maybeSavedTimed = read.defaultTimedReminders
      if (maybeSavedAllDay == null) maybeSavedAllDay = read.defaultAllDayReminders
    }
  }
  var reminderRules by remember { mutableStateOf(ReminderRules()) }
  LaunchedEffect(mark) { viewModel.readCalendar { reminderRules() }?.let { reminderRules = it } }
  // Rows as typed; saved once they check out, so the stored settings never hold a wrong row.
  var maybeTimedRows by remember { mutableStateOf<List<ReminderDraft>?>(null) }
  var maybeAllDayRows by remember { mutableStateOf<List<ReminderDraft>?>(null) }
  val settings = maybeSettings ?: return
  val save: (CalendarSettings) -> Unit = { changed ->
    maybeSettings = changed
    scope.launch { viewModel.calendarCommand(CalendarCommands.setSettings(changed)) }
  }
  val locale = LocalContext.current.resources.configuration.locales[0]
  val timeFormat = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
  var maybeEditingHour by remember { mutableStateOf<Boolean?>(null) }
  SettingsGroup(R.string.calendar_settings_work, maybeFooter = stringResource(R.string.calendar_settings_work_footer)) {
    row { shapes ->
      SettingsContentRow(shapes) {
        Text(stringResource(R.string.calendar_settings_work_days))
        val weekStart = DayOfWeek.of(settings.weekStart(locale.toLanguageTag()))
        WeekdayChips(settings.workDays, isEnabled = true, locale = locale, weekStart = weekStart) { save(settings.withWorkDays(it)) }
      }
    }
    row { shapes ->
      SettingsLinkRow(shapes, stringResource(R.string.calendar_settings_hours_start), timeFormat.format(minuteTime(settings.workStartMinute)), onClick = { maybeEditingHour = true })
    }
    row { shapes ->
      SettingsLinkRow(shapes, stringResource(R.string.calendar_settings_hours_end), timeFormat.format(minuteTime(settings.workEndMinute)), onClick = { maybeEditingHour = false })
    }
  }
  SettingsGroup(R.string.calendar_settings_views) {
    row { shapes ->
      val choices = listOf<String?>(null) + DayOfWeek.entries.map { it.wire() }
      SettingsChoiceRow(
        shapes,
        stringResource(R.string.calendar_settings_first_day),
        choices,
        settings.maybeFirstDay,
        label = { maybeDay ->
          maybeDay?.let { dayOfWeekOfWire(it)?.getDisplayName(TextStyle.FULL, locale) } ?: stringResource(R.string.calendar_settings_first_day_locale)
        },
        onSelect = { save(settings.withFirstDay(it)) },
      )
    }
  }
  SettingsGroup(R.string.calendar_settings_new) {
    row { shapes ->
      SettingsChoiceRow(
        shapes,
        stringResource(R.string.calendar_settings_length),
        (LENGTHS + settings.defaultLengthMinutes).distinct().sorted(),
        settings.defaultLengthMinutes,
        label = { pluralStringResource(R.plurals.calendar_length_minutes, it, it) },
        onSelect = { save(settings.with("default_length_minutes", JsonPrimitive(it))) },
      )
    }
  }
  SettingsGroup(R.string.calendar_settings_reminders) {
    row { shapes ->
      SettingsContentRow(shapes) {
        Text(stringResource(R.string.calendar_settings_reminders_timed), style = MaterialTheme.typography.titleSmall)
        val rows = maybeTimedRows ?: settings.defaultTimedReminders
        ReminderRowsEditor(
          rows = rows,
          isDayBased = false,
          rules = reminderRules,
          errors = checkReminderRows(rows, reminderRules, maybeSavedTimed),
          maybeSavedRows = maybeSavedTimed,
          focusRequest = 0,
          isEnabled = true,
          onChange = { changed ->
            maybeTimedRows = changed
            if (checkReminderRows(changed, reminderRules, maybeSavedTimed).isValid) save(settings.withDefaultTimedReminders(changed))
          },
        )
      }
    }
    row { shapes ->
      SettingsContentRow(shapes) {
        Text(stringResource(R.string.calendar_settings_reminders_all_day), style = MaterialTheme.typography.titleSmall)
        val rows = maybeAllDayRows ?: settings.defaultAllDayReminders
        ReminderRowsEditor(
          rows = rows,
          isDayBased = true,
          rules = reminderRules,
          errors = checkReminderRows(rows, reminderRules, maybeSavedAllDay),
          maybeSavedRows = maybeSavedAllDay,
          focusRequest = 0,
          isEnabled = true,
          onChange = { changed ->
            maybeAllDayRows = changed
            if (checkReminderRows(changed, reminderRules, maybeSavedAllDay).isValid) save(settings.withDefaultAllDayReminders(changed))
          },
        )
      }
    }
  }
  AppPasswordsSection(viewModel, defaultName = stringResource(R.string.calendar_default_name))
  maybeEditingHour?.let { isStart ->
    val current = minuteTime(if (isStart) settings.workStartMinute else settings.workEndMinute)
    val state = rememberTimePickerState(initialHour = current.hour, initialMinute = current.minute)
    AlertDialog(
      onDismissRequest = { maybeEditingHour = null },
      title = { Text(stringResource(if (isStart) R.string.calendar_settings_hours_start else R.string.calendar_settings_hours_end)) },
      text = { TimePicker(state = state) },
      confirmButton = {
        TextButton(onClick = {
          val minute = state.hour * 60 + state.minute
          // The hours stay in order: a start after the end moves the end along, and the other way.
          val (start, end) = if (isStart) minute to maxOf(settings.workEndMinute, minute + 60) else minOf(settings.workStartMinute, minute - 60).coerceAtLeast(0) to minute
          save(settings.withHours(start, end.coerceAtMost(24 * 60)))
          maybeEditingHour = null
        }) { Text(stringResource(R.string.ok)) }
      },
      dismissButton = { TextButton(onClick = { maybeEditingHour = null }) { Text(stringResource(R.string.cancel)) } },
    )
  }
}

private fun minuteTime(minute: Int): LocalTime = LocalTime.of((minute / 60).coerceIn(0, 23), minute % 60)
