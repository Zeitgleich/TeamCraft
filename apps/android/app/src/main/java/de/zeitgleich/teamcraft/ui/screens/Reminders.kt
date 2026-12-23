package de.zeitgleich.teamcraft.ui.screens

import android.content.Context
import android.text.format.DateUtils
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.Reminder
import de.zeitgleich.teamcraft.core.ReminderSubject
import de.zeitgleich.teamcraft.notifications.OwnReminders
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.ReminderField
import de.zeitgleich.teamcraft.ui.ReminderTimes
import de.zeitgleich.teamcraft.ui.forms.FieldErrors
import de.zeitgleich.teamcraft.ui.forms.fieldError
import de.zeitgleich.teamcraft.ui.forms.focusFirst
import de.zeitgleich.teamcraft.ui.forms.supportingText
import java.time.ZoneId

private const val HOUR_MS = 3_600_000L

private fun formatWhen(context: Context, atMs: Long): String = DateUtils.formatDateTime(
  context,
  atMs,
  DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME or DateUtils.FORMAT_SHOW_WEEKDAY or DateUtils.FORMAT_ABBREV_ALL,
)

/** "Remind me" on a message: the quick times, one of the user's own, and the reminder it has now. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RemindMeSheet(viewModel: MainViewModel, conversationId: String, messageId: String, onDismiss: () -> Unit) {
  val context = LocalContext.current
  val overview = rememberRead(viewModel) { query(ChatQueries.reminders()).ownReminders }.maybeValue ?: return
  val maybeCurrent = overview.reminders.firstOrNull { it.subject.conversation == conversationId && it.subject.message == messageId }
  val openedAtMs = remember { System.currentTimeMillis() }
  var customAt by remember { mutableLongStateOf(openedAtMs + HOUR_MS) }
  var maybeError by remember { mutableStateOf<Int?>(null) }
  val customFocus = remember { FocusRequester() }
  fun set(dueAtMs: Long) {
    viewModel.act(ChatActions.remindOfMessage(conversationId, messageId, dueAtMs))
    onDismiss()
  }
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
      Text(stringResource(R.string.action_remind), style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(horizontal = 24.dp))
      maybeCurrent?.let { current ->
        Row(Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp), verticalAlignment = Alignment.CenterVertically) {
          Text(
            stringResource(R.string.reminder_set, formatWhen(context, current.dueAt)),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.weight(1f),
          )
          TextButton(onClick = {
            viewModel.act(ChatActions.dismissReminder(current.id))
            onDismiss()
          }) { Text(stringResource(R.string.reminder_delete)) }
        }
      }
      if (maybeCurrent == null && ReminderTimes.isFull(overview)) {
        Text(stringResource(R.string.reminder_error_many), color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 24.dp, vertical = 12.dp))
        return@Column
      }
      ReminderTimes.presets(openedAtMs, overview.serverOffsetMs, ZoneId.systemDefault()).forEach { (label, time) ->
        Column(Modifier.fillMaxWidth().clickable { set(time) }.padding(horizontal = 24.dp, vertical = 12.dp)) {
          Text(stringResource(label))
          Text(formatWhen(context, time), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
      }
      HorizontalDivider(Modifier.padding(vertical = 8.dp))
      Column(Modifier.padding(horizontal = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        val serverNow = { System.currentTimeMillis() + overview.serverOffsetMs }
        DueAtField(
          dueAtMs = customAt,
          focus = customFocus,
          maybeError = maybeError,
          onChange = {
            customAt = it
            if (maybeError != null) maybeError = ReminderTimes.timeError(it, serverNow())
          },
          label = R.string.reminder_custom,
        )
        OutlinedButton(onClick = {
          val found = ReminderTimes.timeError(customAt, serverNow())
          if (found == null) {
            set(customAt)
          } else {
            maybeError = found
            customFocus.requestFocus()
          }
        }) { Text(stringResource(R.string.reminder_set_button)) }
      }
    }
  }
}

/** One open reminder in the Saved screen's list: a tap opens the message, below it Change and Delete. */
@Composable
fun ReminderRow(reminder: Reminder, onOpen: (ReminderSubject) -> Unit, onEdit: () -> Unit, onDismiss: () -> Unit) {
  val context = LocalContext.current
  val subject = reminder.subject
  val isDue = reminder.firesAt <= System.currentTimeMillis()
  Column(
    (if (subject.canOpen) Modifier.clickable { onOpen(subject) } else Modifier)
      .fillMaxWidth()
      .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 4.dp),
  ) {
    OwnReminders.conversationLabel(context, subject)?.let {
      Text(it, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
    }
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
      Text(formatWhen(context, reminder.dueAt), fontWeight = FontWeight.Bold)
      if (isDue) Text(stringResource(R.string.reminder_is_due), fontWeight = FontWeight.Bold, color = MaterialTheme.colorScheme.error)
    }
    if (subject.authorName.isNotEmpty()) {
      Text(subject.authorName, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    Text(
      OwnReminders.subjectText(context, subject),
      maxLines = 4,
      overflow = TextOverflow.Ellipsis,
      color = if (subject.isNote || subject.standing == ReminderSubject.STANDING_AVAILABLE) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
    )
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
      TextButton(onClick = onEdit) { Text(stringResource(R.string.reminder_change)) }
      TextButton(onClick = onDismiss) { Text(stringResource(if (isDue) R.string.reminder_dismiss else R.string.reminder_delete)) }
    }
  }
}

/** Changes a reminder's time and a note's text. */
@Composable
fun ReminderEditor(reminder: Reminder, serverOffsetMs: Long, onSave: (String?, Long) -> Unit, onDismiss: () -> Unit) {
  val isNote = reminder.subject.isNote
  var text by remember { mutableStateOf(reminder.subject.text) }
  // A time that has passed is no start for a new one.
  // Its own time, so a change of the text alone doesn't move it; one that has passed needs a new one.
  var dueAt by remember {
    val nowMs = System.currentTimeMillis()
    mutableLongStateOf(if (reminder.firesAt > nowMs) reminder.dueAt else nowMs + HOUR_MS)
  }
  var errors by remember { mutableStateOf(FieldErrors.of<ReminderField>()) }
  var wasRefused by remember { mutableStateOf(false) }
  val textFocus = remember { FocusRequester() }
  val timeFocus = remember { FocusRequester() }
  fun check() = ReminderTimes.errors(text.takeIf { isNote }, dueAt, System.currentTimeMillis() + serverOffsetMs)
  fun follow() {
    if (wasRefused) errors = check()
  }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.reminder_title)) },
    text = {
      Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (isNote) {
          OutlinedTextField(
            value = text,
            onValueChange = {
              text = it
              follow()
            },
            label = { Text(stringResource(R.string.reminder_text)) },
            isError = errors[ReminderField.TEXT] != null,
            supportingText = supportingText(errors[ReminderField.TEXT]),
            keyboardOptions = textKeyboard(),
            modifier = Modifier.fillMaxWidth().focusRequester(textFocus).fieldError(errors[ReminderField.TEXT]),
          )
        }
        DueAtField(
          dueAtMs = dueAt,
          focus = timeFocus,
          maybeError = errors[ReminderField.TIME],
          onChange = {
            dueAt = it
            follow()
          },
          label = R.string.reminder_custom,
        )
      }
    },
    confirmButton = {
      TextButton(onClick = {
        val found = check()
        if (found.isValid) {
          onSave(text.takeIf { isNote }, dueAt)
        } else {
          errors = found
          wasRefused = true
          found.focusFirst(mapOf(ReminderField.TEXT to textFocus, ReminderField.TIME to timeFocus))
        }
      }) { Text(stringResource(R.string.reminder_save)) }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}
