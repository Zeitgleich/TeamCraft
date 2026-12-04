package de.zeitgleich.teamcraft.ui.calendar

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.Invitation
import de.zeitgleich.teamcraft.core.Occurrence
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.launch
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

/** A meeting starts showing Join this long before its start (the core's `can_join`). */
private const val JOIN_EARLY_MS = 10 * 60_000L

/** Whether a meeting shows Join now: from ten minutes before its start until its end. */
fun canJoin(startsAtMs: Long, endsAtMs: Long, nowMs: Long): Boolean = nowMs >= startsAtMs - JOIN_EARLY_MS && nowMs < maxOf(endsAtMs, startsAtMs + 1)

/** Joins the meeting [meetingId] from the calendar (§6.1): found in the meeting list, else said so. */
suspend fun joinMeetingById(viewModel: MainViewModel, meetingId: String) {
  val maybeMeeting = viewModel.readChat { meetings() }?.firstOrNull { it.id == meetingId }
  if (maybeMeeting == null) viewModel.showFailure(R.string.calendar_meeting_unavailable) else viewModel.joinMeeting(maybeMeeting)
}

/**
 * A meeting the user is invited to that has no entry of theirs (§6.1, §6.2): when, who organizes it,
 * that it isn't end-to-end encrypted, and Accept / Maybe / Decline (accepting keeps it in the
 * default calendar), Join while it runs.
 */
@Composable
fun InvitationDialog(viewModel: MainViewModel, occurrence: Occurrence, spaceNames: Map<String, String>, onDone: () -> Unit) {
  val invitation = occurrence.maybeInvitation ?: return
  val scope = rememberCoroutineScope()
  var answer by remember { mutableStateOf(invitation.answer) }
  var organizer by remember { mutableStateOf("") }
  LaunchedEffect(invitation.organizer) {
    viewModel.readChat { snapshot() }?.users?.firstOrNull { it.id == invitation.organizer }?.let { organizer = it.displayName }
  }
  val zone = remember { ZoneId.systemDefault() }
  val format = remember { DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT) }
  val time = remember(occurrence) {
    val start = Instant.ofEpochMilli(occurrence.startsAtMs).atZone(zone)
    val end = Instant.ofEpochMilli(occurrence.endsAtMs).atZone(zone)
    "${format.format(start)} – ${DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).format(end)}"
  }
  val isLive = canJoin(occurrence.startsAtMs, occurrence.endsAtMs, System.currentTimeMillis())
  AlertDialog(
    onDismissRequest = onDone,
    title = { Text(occurrence.title.ifBlank { stringResource(R.string.calendar_untitled) }) },
    text = {
      Column(verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
        Text(time)
        if (organizer.isNotEmpty()) Text(stringResource(R.string.calendar_invitation_organizer, organizer))
        invitation.maybeSpaceId?.let { space -> spaceNames[space]?.let { Text(stringResource(R.string.calendar_everyone_in, it)) } }
        Text(stringResource(R.string.calendar_meeting_not_e2ee), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        if (!invitation.isOrganizer) {
          FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
            listOf(
              Invitation.ANSWER_ACCEPTED to R.string.calendar_answer_accept,
              Invitation.ANSWER_TENTATIVE to R.string.calendar_answer_maybe,
              Invitation.ANSWER_DECLINED to R.string.calendar_answer_decline,
            ).forEach { (choice, label) ->
              FilterChip(
                selected = answer == choice,
                onClick = {
                  scope.launch {
                    if (viewModel.calendarCommand(CalendarCommands.answerMeeting(invitation.meetingId, choice))) answer = choice
                  }
                },
                label = { Text(stringResource(label)) },
              )
            }
          }
        }
      }
    },
    confirmButton = {
      if (isLive) {
        Button(onClick = {
          scope.launch { joinMeetingById(viewModel, invitation.meetingId) }
          onDone()
        }) { Text(stringResource(R.string.calendar_join)) }
      } else {
        TextButton(onClick = onDone) { Text(stringResource(R.string.calendar_invitation_close)) }
      }
    },
    dismissButton = if (isLive) {
      { TextButton(onClick = onDone) { Text(stringResource(R.string.calendar_invitation_close)) } }
    } else {
      null
    },
  )
}
