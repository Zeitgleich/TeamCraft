package de.zeitgleich.teamcraft.ui.screens

import android.content.Context
import android.content.Intent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.Meeting
import de.zeitgleich.teamcraft.ui.ActionAnswer
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.SharedFiles
import de.zeitgleich.teamcraft.ui.copyText
import de.zeitgleich.teamcraft.ui.theme.Spacing
import java.io.File
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.teamcraft_ffi.OwnInvitationTexts
import uniffi.teamcraft_ffi.OwnMeetingInvitation

/** What the organizer does with the invitation. */
private enum class Handoff { MAIL, COPY_TEXT, SAVE_FILE }

/**
 * "Send by e-mail" on a meeting the user organizes (docs/meetings.md, "Invitations from your own
 * mail"): to whom (everyone invited by e-mail in one mail, or one of them), then the mail program
 * through the share sheet with `invite.ics` attached, the invitation text copied, or the file
 * alone. Mail and copy mark the recipients first, so the server never mails them; the file alone
 * marks nobody.
 */
@Composable
internal fun OwnInvitationDialog(viewModel: MainViewModel, meeting: Meeting, onDismiss: () -> Unit) {
  val context = LocalContext.current
  val scope = rememberCoroutineScope()
  val invitees = meeting.emailInvitees
  // An empty choice is everyone invited by e-mail.
  var chosen by rememberSaveable { mutableStateOf("") }
  var isBusy by remember { mutableStateOf(false) }
  val isCancelled = meeting.status == "cancelled"
  val run: (Handoff) -> Unit = run@{ handoff ->
    if (isBusy) return@run
    isBusy = true
    scope.launch {
      val recipients = if (chosen.isEmpty()) emptyList() else listOf(chosen)
      val texts = invitationTexts(context)
      val answer = viewModel.tryMeetingAction {
        val invitation = ownMeetingInvitation(meeting.id, recipients, texts)
        if (handoff != Handoff.SAVE_FILE) markMeetingInvitationsSent(meeting.id, invitation.recipients)
        invitation
      }
      isBusy = false
      when (answer) {
        is ActionAnswer.Answered -> {
          handOff(context, meeting, answer.value, handoff)
          onDismiss()
        }
        is ActionAnswer.Failed -> viewModel.showFailure(answer.text)
      }
    }
  }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(if (isCancelled) R.string.meeting_send_cancellation else R.string.meeting_send_by_email)) },
    text = {
      Column(Modifier.selectableGroup(), verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
        Text(stringResource(R.string.meeting_own_mail_to), style = MaterialTheme.typography.titleSmall)
        (listOf("") + invitees).forEach { address ->
          Row(
            Modifier
              .fillMaxWidth()
              .selectable(selected = chosen == address, enabled = !isBusy, role = Role.RadioButton) { chosen = address }
              .padding(vertical = Spacing.xs),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            RadioButton(selected = chosen == address, onClick = null, enabled = !isBusy)
            Text(
              if (address.isEmpty()) stringResource(R.string.meeting_own_mail_all) else address,
              modifier = Modifier.padding(start = Spacing.m),
            )
          }
        }
        Text(
          stringResource(R.string.meeting_own_mail_hint),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
          TextButton(onClick = { run(Handoff.COPY_TEXT) }, enabled = !isBusy) {
            Text(stringResource(R.string.meeting_copy_invitation))
          }
          TextButton(onClick = { run(Handoff.SAVE_FILE) }, enabled = !isBusy) {
            Text(stringResource(R.string.meeting_share_ics))
          }
        }
      }
    },
    confirmButton = {
      TextButton(onClick = { run(Handoff.MAIL) }, enabled = !isBusy) {
        Text(stringResource(if (isCancelled) R.string.meeting_send_cancellation else R.string.meeting_send_by_email))
      }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/** The invitation's wording in the app's language; the core puts the brand into `{brand}`. */
private fun invitationTexts(context: Context) = OwnInvitationTexts(
  language = Locale.getDefault().toLanguageTag(),
  meetingHeading = context.getString(R.string.meeting_invitation_heading, "{brand}"),
  joinLabel = context.getString(R.string.meeting_invitation_join),
  helpLabel = context.getString(R.string.meeting_invitation_help),
  optionsLabel = context.getString(R.string.meeting_invitation_options),
)

private suspend fun handOff(context: Context, meeting: Meeting, invitation: OwnMeetingInvitation, handoff: Handoff) {
  val subject = context.getString(
    when {
      invitation.isCancellation -> R.string.meeting_mail_subject_cancelled
      invitation.isUpdate -> R.string.meeting_mail_subject_updated
      else -> R.string.meeting_mail_subject
    },
    meeting.title,
  )
  when (handoff) {
    Handoff.COPY_TEXT -> copyText(context, "$subject\n\n${invitation.text}")
    Handoff.SAVE_FILE -> {
      val file = writeInvitation(context, invitation)
      SharedFiles.share(context, file, invitation.mediaType)
    }
    Handoff.MAIL -> {
      val file = writeInvitation(context, invitation)
      SharedFiles.guard(context, "invitation") {
        val intent = Intent(Intent.ACTION_SEND)
          .setType(invitation.mediaType)
          .putExtra(Intent.EXTRA_EMAIL, invitation.recipients.toTypedArray())
          .putExtra(Intent.EXTRA_SUBJECT, subject)
          .putExtra(Intent.EXTRA_TEXT, invitation.text)
          .putExtra(Intent.EXTRA_STREAM, SharedFiles.uriFor(context, file))
          .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        context.startActivity(Intent.createChooser(intent, subject))
      }
    }
  }
}

/** Writes `invite.ics` into the shared invitations folder (one file, replaced each time). */
private suspend fun writeInvitation(context: Context, invitation: OwnMeetingInvitation): File = withContext(Dispatchers.IO) {
  val dir = File(context.cacheDir, SharedFiles.INVITATIONS_DIR).apply { mkdirs() }
  File(dir, invitation.fileName).apply { writeText(invitation.ics) }
}
