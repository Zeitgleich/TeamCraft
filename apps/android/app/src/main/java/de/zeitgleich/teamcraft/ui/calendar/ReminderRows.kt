package de.zeitgleich.teamcraft.ui.calendar

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.error
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ReminderDraft
import de.zeitgleich.teamcraft.core.ReminderIssue
import de.zeitgleich.teamcraft.core.ReminderRules
import de.zeitgleich.teamcraft.core.ReminderWhen
import de.zeitgleich.teamcraft.ui.theme.Spacing
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

/** Digits the number field of a row takes: 40320 minutes is the largest number (four weeks). */
private const val AMOUNT_DIGITS = 5

/** What the editor's reminder rows need besides the form: the rules, the errors, the calendar's protection. */
internal class ReminderRowsState(
  val rules: ReminderRules,
  val errors: ReminderErrors,
  /** Moves on a refused save whose first problem is a reminder: the first wrong row takes the focus. */
  val focusRequest: Int,
  /** The entry's calendar is end-to-end encrypted: e-mail reminders tell the server more (§8.2). */
  val isEncrypted: Boolean,
)

/**
 * The reminder rows of the editor and the settings (docs/calendar.md §8, §10.4): "[App
 * notification] [10] [minutes] before" for timed entries, "[E-mail] [The day before] at [17:00]"
 * for all-day entries and tasks due on a day, each with its remove button and its error below it
 * (forms.md); "Add reminder" below, off at the most rows allowed, saying so.
 */
@Composable
internal fun ReminderRowsEditor(
  rows: List<ReminderDraft>,
  isDayBased: Boolean,
  rules: ReminderRules,
  errors: ReminderErrors,
  maybeSavedRows: List<ReminderDraft>?,
  focusRequest: Int,
  isEnabled: Boolean,
  modifier: Modifier = Modifier,
  onChange: (List<ReminderDraft>) -> Unit,
) {
  val requesters = remember(rows.size) { List(rows.size) { FocusRequester() } }
  val addRequester = remember { FocusRequester() }
  LaunchedEffect(focusRequest) {
    if (focusRequest == 0) return@LaunchedEffect
    // The rows may have only just been shown (the editor's "More options" opens on the error).
    withFrameNanos { }
    val target = errors.maybeFirstIndex?.let(requesters::getOrNull) ?: addRequester
    // Not attached yet (the section closed again): nothing to focus, the errors still show.
    runCatching { target.requestFocus() }
  }
  Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
    rows.forEachIndexed { index, row ->
      key(index) {
        ReminderRow(
          number = index + 1,
          row = row,
          rules = rules,
          maybeIssue = errors.byIndex[index],
          isSavedRow = maybeSavedRows?.contains(row) == true,
          focus = requesters[index],
          isEnabled = isEnabled,
          onChange = { changed -> onChange(rows.toMutableList().also { it[index] = changed }) },
          onRemove = { onChange(rows.filterIndexed { other, _ -> other != index }) },
        )
      }
    }
    val isFull = rows.size >= rules.maxPerEntry
    TextButton(
      onClick = { onChange(rows + newReminderRow(rows, isDayBased)) },
      enabled = isEnabled && !isFull,
      modifier = Modifier.focusRequester(addRequester),
    ) {
      Icon(Icons.Filled.Add, contentDescription = null, modifier = Modifier.padding(end = Spacing.xs))
      Text(stringResource(R.string.calendar_reminder_add))
    }
    val maybeTooMany = errors.maybeTooMany
    when {
      maybeTooMany != null -> ErrorLine(pluralStringResource(R.plurals.calendar_reminder_too_many, maybeTooMany, maybeTooMany))
      isFull -> QuietLine(pluralStringResource(R.plurals.calendar_reminder_max, rules.maxPerEntry, rules.maxPerEntry))
    }
  }
}

/** A new row: 10 minutes before, or the day before at 17:00; another common one when that is there. */
internal fun newReminderRow(rows: List<ReminderDraft>, isDayBased: Boolean): ReminderDraft {
  val choices = if (isDayBased) {
    listOf(ReminderDraft.NEW_DAY, ReminderDraft.dayAt(0, 9 * 60), ReminderDraft.dayAt(2, 17 * 60))
  } else {
    listOf(ReminderDraft.NEW_TIMED, ReminderDraft.before(1, ReminderWhen.HOURS), ReminderDraft.before(1, ReminderWhen.DAYS), ReminderDraft.before(0, ReminderWhen.MINUTES))
  }
  return choices.firstOrNull { it !in rows } ?: choices.first()
}

@Composable
private fun ReminderRow(
  number: Int,
  row: ReminderDraft,
  rules: ReminderRules,
  maybeIssue: ReminderIssue?,
  isSavedRow: Boolean,
  focus: FocusRequester,
  isEnabled: Boolean,
  onChange: (ReminderDraft) -> Unit,
  onRemove: () -> Unit,
) {
  val maybeError = maybeIssue?.let { issueText(it, rules) }
  // An e-mail row the entry had keeps its kind while e-mail is off; it isn't sent (§8.2).
  val maybeEmailHint = if (maybeError == null && row.isEmail && !rules.allowsEmail && isSavedRow) {
    stringResource(R.string.calendar_reminder_email_not_sent, emailUnavailableText(rules.maybeEmailUnavailable))
  } else {
    null
  }
  Column(
    Modifier.fillMaxWidth().semantics { if (maybeError != null) error(maybeError) },
    verticalArrangement = Arrangement.spacedBy(Spacing.xs),
  ) {
    Row(verticalAlignment = Alignment.CenterVertically) {
      Box(Modifier.weight(1f)) { KindMenu(number, row, rules, focus, isEnabled && row.isKnown, onChange) }
      IconButton(onClick = onRemove, enabled = isEnabled) {
        Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.calendar_reminder_remove, number))
      }
    }
    val timing = row.timing
    when {
      !row.isKnown -> QuietLine(stringResource(R.string.calendar_reminder_unknown))
      timing.isBefore -> BeforeLine(number, row, timing, maybeIssue != null, isEnabled, onChange)
      else -> DayAtLine(number, row, timing, maybeIssue != null, isEnabled, onChange)
    }
    maybeError?.let { ErrorLine(it) }
    maybeEmailHint?.let { QuietLine(it) }
  }
}

/** "App notification" or "E-mail"; "E-mail" is offered only when the rules allow it, or the row is one. */
@Composable
private fun KindMenu(number: Int, row: ReminderDraft, rules: ReminderRules, focus: FocusRequester, isEnabled: Boolean, onChange: (ReminderDraft) -> Unit) {
  var isOpen by remember { mutableStateOf(false) }
  val name = stringResource(R.string.calendar_reminder_a11y_kind, number)
  val current = stringResource(kindLabel(row.channel))
  Box {
    OutlinedButton(
      onClick = { isOpen = true },
      enabled = isEnabled,
      modifier = Modifier.focusRequester(focus).semantics { contentDescription = "$name: $current" },
    ) {
      Text(current)
      Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
    }
    DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
      val channels = listOfNotNull(ReminderDraft.CHANNEL_APP, ReminderDraft.CHANNEL_EMAIL.takeIf { rules.allowsEmail || row.isEmail })
      channels.forEach { channel ->
        DropdownMenuItem(
          text = { Text(stringResource(kindLabel(channel))) },
          trailingIcon = { if (channel == row.channel) Icon(Icons.Filled.Check, contentDescription = null) },
          onClick = {
            isOpen = false
            onChange(row.copy(channel = channel))
          },
        )
      }
    }
  }
}

/** "[10] [minutes] before": the number, the unit menu, the word. */
@Composable
private fun BeforeLine(number: Int, row: ReminderDraft, timing: ReminderWhen, isError: Boolean, isEnabled: Boolean, onChange: (ReminderDraft) -> Unit) {
  val amount = timing.maybeAmount ?: 0
  val unit = timing.maybeUnit ?: ReminderWhen.MINUTES
  FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.s), verticalArrangement = Arrangement.spacedBy(Spacing.xs), itemVerticalAlignment = Alignment.CenterVertically) {
    // An empty field is "at the start" (0).
    AmountField(amount, stringResource(R.string.calendar_reminder_a11y_number, number), isError, isEnabled) { typed ->
      onChange(row.copy(timing = timing.copy(maybeAmount = typed ?: 0)))
    }
    UnitMenu(number, amount, unit, isEnabled) { picked ->
      onChange(row.copy(timing = timing.copy(maybeUnit = picked, maybeAmount = amount.coerceAtMost(ReminderWhen.maxAmount(picked)))))
    }
    Text(stringResource(R.string.calendar_reminder_before))
  }
}

@Composable
private fun UnitMenu(number: Int, amount: Int, unit: String, isEnabled: Boolean, onPick: (String) -> Unit) {
  var isOpen by remember { mutableStateOf(false) }
  val name = stringResource(R.string.calendar_reminder_a11y_unit, number)
  val current = pluralStringResource(unitLabel(unit), amount, amount)
  Box {
    OutlinedButton(onClick = { isOpen = true }, enabled = isEnabled, modifier = Modifier.semantics { contentDescription = "$name: $current" }) {
      Text(current)
      Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
    }
    DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
      ReminderWhen.UNITS.forEach { choice ->
        DropdownMenuItem(
          text = { Text(pluralStringResource(unitLabel(choice), amount, amount)) },
          trailingIcon = { if (choice == unit) Icon(Icons.Filled.Check, contentDescription = null) },
          onClick = {
            isOpen = false
            onPick(choice)
          },
        )
      }
    }
  }
}

/** "[On the day] at [09:00]" or "[Days before] [2] days before at [17:00]". */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun DayAtLine(number: Int, row: ReminderDraft, timing: ReminderWhen, isError: Boolean, isEnabled: Boolean, onChange: (ReminderDraft) -> Unit) {
  val daysBefore = timing.maybeDaysBefore ?: 0
  val minuteOfDay = (timing.maybeMinuteOfDay ?: 0).coerceIn(0, 24 * 60 - 1)
  var isDayOpen by remember { mutableStateOf(false) }
  var isPickingTime by remember { mutableStateOf(false) }
  val dayName = stringResource(R.string.calendar_reminder_a11y_day, number)
  val onTheDay = stringResource(R.string.calendar_reminder_on_the_day)
  val daysBeforeChoice = stringResource(R.string.calendar_reminder_days_before_choice)
  val time = LocalTime.of(minuteOfDay / 60, minuteOfDay % 60)
  FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.s), verticalArrangement = Arrangement.spacedBy(Spacing.xs), itemVerticalAlignment = Alignment.CenterVertically) {
    val current = if (daysBefore == 0) onTheDay else daysBeforeChoice
    Box {
      OutlinedButton(onClick = { isDayOpen = true }, enabled = isEnabled, modifier = Modifier.semantics { contentDescription = "$dayName: $current" }) {
        Text(current)
        Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
      }
      DropdownMenu(expanded = isDayOpen, onDismissRequest = { isDayOpen = false }) {
        listOf(0 to onTheDay, 1 to daysBeforeChoice).forEach { (days, label) ->
          DropdownMenuItem(
            text = { Text(label) },
            trailingIcon = { if ((days == 0) == (daysBefore == 0)) Icon(Icons.Filled.Check, contentDescription = null) },
            onClick = {
              isDayOpen = false
              if ((days == 0) != (daysBefore == 0)) onChange(row.copy(timing = timing.copy(maybeDaysBefore = days)))
            },
          )
        }
      }
    }
    if (daysBefore > 0) {
      // An emptied field keeps the last number until the user types one.
      AmountField(daysBefore, stringResource(R.string.calendar_reminder_a11y_number, number), isError, isEnabled) { typed ->
        typed?.let { onChange(row.copy(timing = timing.copy(maybeDaysBefore = it))) }
      }
      Text(pluralStringResource(R.plurals.calendar_reminder_days_before_unit, daysBefore, daysBefore))
    }
    Text(stringResource(R.string.calendar_reminder_at))
    val timeText = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).format(time)
    val timeName = stringResource(R.string.calendar_reminder_a11y_time, number)
    OutlinedButton(onClick = { isPickingTime = true }, enabled = isEnabled, modifier = Modifier.semantics { contentDescription = "$timeName: $timeText" }) {
      Text(timeText)
    }
  }
  if (isPickingTime) {
    val state = rememberTimePickerState(initialHour = time.hour, initialMinute = time.minute)
    AlertDialog(
      onDismissRequest = { isPickingTime = false },
      text = { TimePicker(state = state) },
      confirmButton = {
        TextButton(onClick = {
          onChange(row.copy(timing = timing.copy(maybeMinuteOfDay = state.hour * 60 + state.minute)))
          isPickingTime = false
        }) { Text(stringResource(R.string.ok)) }
      },
      dismissButton = { TextButton(onClick = { isPickingTime = false }) { Text(stringResource(R.string.cancel)) } },
    )
  }
}

/**
 * A whole number from the keyboard's digits; [onValue] gets `null` while the field is empty. The
 * typed text is kept while it means the same number, so clearing the field to retype works.
 */
@Composable
private fun AmountField(value: Int, name: String, isError: Boolean, isEnabled: Boolean, onValue: (Int?) -> Unit) {
  var text by remember { mutableStateOf(value.toString()) }
  LaunchedEffect(value) { if (text.isNotEmpty() && text.toIntOrNull() != value) text = value.toString() }
  OutlinedTextField(
    value = text,
    onValueChange = { typed ->
      text = typed.filter(Char::isDigit).take(AMOUNT_DIGITS)
      onValue(text.toIntOrNull())
    },
    singleLine = true,
    isError = isError,
    enabled = isEnabled,
    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
    modifier = Modifier.width(88.dp).semantics { contentDescription = name },
  )
}

@Composable
private fun ErrorLine(text: String) {
  Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
}

@Composable
private fun QuietLine(text: String) {
  Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

/** A row's problem in words that say what to do. */
@Composable
private fun issueText(issue: ReminderIssue, rules: ReminderRules): String = when (issue.reason) {
  ReminderIssue.AMOUNT_OUT_OF_RANGE -> stringResource(R.string.calendar_reminder_error_range, issue.min, issue.max)
  ReminderIssue.INVALID_TIME -> stringResource(R.string.calendar_reminder_error_time)
  ReminderIssue.DUPLICATE -> stringResource(R.string.calendar_reminder_error_duplicate)
  ReminderIssue.EMAIL_NOT_ALLOWED -> emailUnavailableText(rules.maybeEmailUnavailable)
  else -> stringResource(R.string.calendar_reminder_error_unknown)
}

/** Why e-mail reminders aren't offered (`ReminderRules.email_unavailable`). */
@Composable
private fun emailUnavailableText(maybeReason: String?): String = stringResource(
  when (maybeReason) {
    "policy_off" -> R.string.calendar_reminder_email_policy_off
    "no_mail_server" -> R.string.calendar_reminder_email_no_mail_server
    "no_address" -> R.string.calendar_reminder_email_no_address
    else -> R.string.calendar_reminder_email_unavailable
  },
)

private fun kindLabel(channel: String): Int = when (channel) {
  ReminderDraft.CHANNEL_APP -> R.string.calendar_reminder_kind_app
  ReminderDraft.CHANNEL_EMAIL -> R.string.calendar_reminder_kind_email
  else -> R.string.calendar_reminder_kind_other
}

private fun unitLabel(unit: String): Int = when (unit) {
  ReminderWhen.HOURS -> R.plurals.calendar_reminder_unit_hours
  ReminderWhen.DAYS -> R.plurals.calendar_reminder_unit_days
  ReminderWhen.WEEKS -> R.plurals.calendar_reminder_unit_weeks
  else -> R.plurals.calendar_reminder_unit_minutes
}
