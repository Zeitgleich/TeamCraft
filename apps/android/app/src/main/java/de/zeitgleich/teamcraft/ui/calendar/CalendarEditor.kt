package de.zeitgleich.teamcraft.ui.calendar

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.EntryDetails
import de.zeitgleich.teamcraft.core.EntryRef
import de.zeitgleich.teamcraft.core.ReminderDraft
import de.zeitgleich.teamcraft.core.ReminderRules
import de.zeitgleich.teamcraft.ui.ActionAnswer
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.forms.FieldErrors
import de.zeitgleich.teamcraft.ui.screens.MeetingField
import de.zeitgleich.teamcraft.ui.screens.field
import de.zeitgleich.teamcraft.ui.screens.startingAt
import de.zeitgleich.teamcraft.ui.screens.text
import de.zeitgleich.teamcraft.ui.screens.utcOffsetMinutesAt
import de.zeitgleich.teamcraft.ui.theme.DialogSystemBars
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.launch
import uniffi.teamcraft_ffi.MeetingForm
import uniffi.teamcraft_ffi.MeetingSave
import uniffi.teamcraft_ffi.SavedMeeting
import uniffi.teamcraft_ffi.meetingFormProblems
import uniffi.teamcraft_ffi.newMeetingForm
import java.time.Instant
import java.time.LocalDateTime
import java.time.ZoneId
import java.util.UUID

/**
 * The one editor of events, meetings and tasks (docs/calendar.md §10.2), a full-screen sheet with
 * Save in the toolbar. Events and tasks are saved into the calendar through the core's outbox; a
 * meeting (invitees or an online meeting) is the meeting record of docs/meetings.md, as the meeting
 * form saved it before (its rows: people, e-mail invitees, co-hosts, notetaker, repeat with
 * holidays, lobby). Meetings in the calendar and space-wide invitees come with #2552.
 *
 * Errors show at their fields after a refused save and the first takes the focus (forms.md); the
 * sheet closes once the change is queued (events, tasks) or the server took it (meetings).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CalendarEditorSheet(
  viewModel: MainViewModel,
  target: EditorTarget,
  calendars: List<CalendarInfo>,
  spaceNames: Map<String, String>,
  maybeSettings: CalendarSettings?,
  onDone: () -> Unit,
  onMeetingSaved: (SavedMeeting) -> Unit = {},
) {
  val zone = remember { ZoneId.systemDefault() }
  val scope = rememberCoroutineScope()
  val writable = remember(calendars) { calendars.filter { it.canWrite && !it.isArchived && !it.isWaitingForAccess } }
  var maybeSettingsRead by remember { mutableStateOf(maybeSettings) }
  LaunchedEffect(Unit) { if (maybeSettingsRead == null) maybeSettingsRead = viewModel.readCalendar { settings() } }
  val settings = maybeSettingsRead
  val mark = rememberCalendarMark(viewModel)
  var reminderRules by remember { mutableStateOf(ReminderRules()) }
  LaunchedEffect(mark) { viewModel.readCalendar { reminderRules() }?.let { reminderRules = it } }
  var maybeDetails by remember { mutableStateOf<EntryDetails?>(null) }
  var maybeForm by remember { mutableStateOf<EditorForm?>(null) }
  var maybeInitial by remember { mutableStateOf<EditorForm?>(null) }
  var maybeMeeting by remember { mutableStateOf<MeetingForm?>(null) }
  var maybeInitialMeeting by remember { mutableStateOf<MeetingForm?>(null) }
  var isMeeting by remember { mutableStateOf(target is EditorTarget.EditMeeting || (target as? EditorTarget.New)?.kind == NewKind.Meeting) }
  var isSavedSeries by remember { mutableStateOf(false) }
  LaunchedEffect(target, settings != null) {
    if (maybeForm != null) return@LaunchedEffect
    when (target) {
      is EditorTarget.New -> {
        val calendarId = writable.firstOrNull { it.isDefault }?.id ?: writable.firstOrNull()?.id
        val form = EditorForm.new(target.kind == NewKind.Task, target.maybeAt, target.isAllDay, calendarId, settings, zone)
        maybeForm = form
        maybeInitial = form
        if (target.kind == NewKind.Meeting) maybeMeeting = newMeeting(form, zone).also { maybeInitialMeeting = it }
      }
      is EditorTarget.Edit -> {
        val details = viewModel.readCalendar { entry(target.entry) }
        if (details == null) {
          viewModel.showFailure(R.string.calendar_entry_gone)
          onDone()
          return@LaunchedEffect
        }
        maybeDetails = details
        val form = EditorForm.of(details.draft, details.entry.calendarId, settings, zone)
        maybeForm = form
        maybeInitial = form
      }
      is EditorTarget.EditMeeting -> when (val answer = viewModel.tryMeetingAction { meetingEditForm(target.meeting.id) }) {
        is ActionAnswer.Answered -> {
          val meeting = answer.value.form.startingAt(answer.value.form.startsAtMs)
          isSavedSeries = answer.value.isRepeating
          maybeMeeting = meeting
          maybeInitialMeeting = meeting
          val start = LocalDateTime.ofInstant(Instant.ofEpochMilli(meeting.startsAtMs), zone)
          val form = EditorForm.new(false, start, false, null, settings, zone).let {
            it.copy(title = meeting.title, description = meeting.description, end = start.plusMinutes(meeting.durationMinutes.toLong()))
          }
          maybeForm = form
          maybeInitial = form
        }
        is ActionAnswer.Failed -> {
          viewModel.showFailure(answer.text)
          onDone()
        }
      }
    }
  }
  var isSaving by remember { mutableStateOf(false) }
  var wasRefused by remember { mutableStateOf(false) }
  var errors by remember { mutableStateOf(FieldErrors<EditorField>(emptyMap())) }
  var reminderErrors by remember { mutableStateOf(ReminderErrors.NONE) }
  var maybeRefusedReminders by remember { mutableStateOf<List<ReminderDraft>?>(null) }
  // Counts refused saves whose first problem is a reminder row: the rows take the focus then.
  var reminderFocusRequest by remember { mutableIntStateOf(0) }
  var maybeFailure by remember { mutableStateOf<Int?>(null) }
  var isAskingClose by remember { mutableStateOf(false) }
  var maybeAskingScope by remember { mutableStateOf<ScopeQuestion?>(null) }
  val focus = remember { EditorField.entries.associateWith { FocusRequester() } }
  val meetingFocus = remember { MeetingField.entries.associateWith { FocusRequester() } }
  val form = maybeForm
  val isChanged = form != maybeInitial || maybeMeeting != maybeInitialMeeting
  val close = { if (isChanged && !isSaving) isAskingClose = true else onDone() }
  val details = maybeDetails
  val canEdit = details?.canEdit ?: true
  val isOccurrence = target is EditorTarget.Edit && target.entry.maybeRecurrenceKey != null && details?.isRecurring == true
  val nowMs = System.currentTimeMillis()
  val meetingProblems = maybeMeeting?.takeIf { wasRefused }?.let { meetingFormProblems(meetingOf(it, form, zone), nowMs, maybeInitialMeeting?.startsAtMs?.takeIf { target is EditorTarget.EditMeeting }) }.orEmpty()

  /** Saves the entry; [maybeMeetingId] links it to the meeting just made (§6.1). */
  fun saveEntry(scopeName: String, maybeMeetingId: String? = null, maybeSaved: SavedMeeting? = null) {
    val current = form ?: return
    val calendarId = current.calendarId ?: return
    val (maybeDraft, maybeRepeatError) = current.toDraft(settings)
    isSaving = true
    scope.launch {
      val problems = maybeDraft?.let { draft -> viewModel.readCalendar { check(draft, System.currentTimeMillis(), current.maybeSavedReminders) } }.orEmpty()
      val found = editorErrors(problems, maybeRepeatError)
      val foundReminders = ReminderErrors.of(problems)
      if (!found.isValid || !foundReminders.isValid || maybeDraft == null) {
        wasRefused = true
        errors = found
        reminderErrors = foundReminders
        maybeRefusedReminders = current.reminders
        isSaving = false
        // The reminder rows sit below every other field (in "More options").
        val maybeFirst = found.maybeFirst
        if (maybeFirst != null) focus[maybeFirst]?.requestFocus() else reminderFocusRequest++
        return@launch
      }
      val hasOwnReminders = calendars.firstOrNull { it.id == calendarId }?.hasOwnReminders == true
      val initialReminders = maybeInitial?.reminders.orEmpty()
      // In a calendar others share the reminders are the user's own choice, not a change of the shared entry (§8).
      val shared = if (hasOwnReminders && details != null) maybeDraft.copy(reminders = details.draft.reminders) else maybeDraft
      val draft = shared.copy(maybeMeeting = maybeMeetingId ?: details?.draft?.maybeMeeting)
      val entry = details?.entry?.takeIf { it.calendarId == calendarId } ?: EntryRef(calendarId, details?.entry?.eventId ?: UUID.randomUUID().toString())
      val isQueued = viewModel.calendarCommand(CalendarCommands.save(entry, if (isOccurrence) scopeName else CalendarCommands.SCOPE_SERIES, draft))
      if (isQueued && hasOwnReminders && current.reminders != initialReminders) {
        viewModel.calendarCommand(CalendarCommands.setEntryReminders(entry, current.reminders))
      }
      isSaving = false
      maybeSaved?.let(onMeetingSaved)
      if (isQueued) onDone()
    }
  }

  fun saveMeeting() {
    val meeting = maybeMeeting ?: return
    val full = meetingOf(meeting, form, zone)
    val found = meetingFormProblems(full, System.currentTimeMillis(), maybeInitialMeeting?.startsAtMs?.takeIf { target is EditorTarget.EditMeeting })
    val titleError = if (full.title.isBlank()) R.string.calendar_error_title else null
    if (found.isNotEmpty() || titleError != null) {
      wasRefused = true
      errors = FieldErrors.of(EditorField.Title to titleError)
      if (titleError != null) focus.getValue(EditorField.Title).requestFocus() else meetingFocus[found.minOf { it.field }]?.requestFocus()
      return
    }
    isSaving = true
    maybeFailure = null
    scope.launch {
      val answer = viewModel.tryMeetingAction {
        when (target) {
          is EditorTarget.EditMeeting -> saveMeetingEdit(target.meeting.id, full)
          else -> scheduleMeeting(full, (target as? EditorTarget.New)?.maybeSpaceId)
        }
      }
      when (answer) {
        is ActionAnswer.Answered -> when (val outcome = answer.value) {
          is MeetingSave.Saved -> when (target) {
            // The meeting record first, then its entry, linked (§6.1): a refused meeting saves nothing.
            is EditorTarget.New -> saveEntry(CalendarCommands.SCOPE_SERIES, outcome.meeting.meetingId, outcome.meeting)
            else -> {
              onMeetingSaved(outcome.meeting)
              onDone()
            }
          }
          is MeetingSave.Refused -> wasRefused = true
        }
        is ActionAnswer.Failed -> maybeFailure = answer.text
      }
      isSaving = false
    }
  }

  val save = save@{
    if (isSaving || form == null) return@save
    when {
      isMeeting -> saveMeeting()
      isOccurrence -> maybeAskingScope = ScopeQuestion.Save
      else -> saveEntry(CalendarCommands.SCOPE_SERIES)
    }
  }
  Dialog(
    onDismissRequest = close,
    properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false, dismissOnClickOutside = false),
  ) {
    DialogSystemBars()
    BackHandler(onBack = close)
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
      Scaffold(
        topBar = {
          TopAppBar(
            navigationIcon = {
              IconButton(onClick = close) { Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.calendar_editor_close)) }
            },
            title = { Text(editorTitle(target, form, isMeeting), maxLines = 1) },
            actions = {
              if (details != null && canEdit) {
                IconButton(onClick = { maybeAskingScope = if (isOccurrence) ScopeQuestion.Delete else ScopeQuestion.DeleteSingle }) {
                  Icon(Icons.Filled.Delete, contentDescription = stringResource(R.string.calendar_editor_delete))
                }
              }
              if (canEdit) {
                Button(onClick = save, enabled = !isSaving && form != null, modifier = Modifier.padding(end = Spacing.s)) {
                  if (isSaving) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
                  } else {
                    Text(stringResource(R.string.calendar_editor_save))
                  }
                }
              }
            },
          )
        },
      ) { padding ->
        if (form == null) {
          Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
          return@Scaffold
        }
        Column(
          Modifier.fillMaxSize().padding(padding).imePadding().navigationBarsPadding().verticalScroll(rememberScrollState()).padding(bottom = Spacing.xl),
          verticalArrangement = Arrangement.spacedBy(Spacing.m),
        ) {
          val change: (EditorForm) -> Unit = { changed -> maybeForm = changed.withRemindersOf(form) }
          val shownErrors = if (wasRefused) errors else FieldErrors<EditorField>(emptyMap())
          // After a refused save, a row's error goes away once the row changed (forms.md).
          val shownReminderErrors = if (wasRefused) reminderErrors.still(form.reminders, maybeRefusedReminders) else ReminderErrors.NONE
          details?.let { EntryStatus(it) }
          EditorRows(
            viewModel = viewModel,
            form = form,
            change = change,
            errors = shownErrors,
            focus = focus,
            // A calendar somebody else shares takes no meetings: it is theirs to invite for (§5.4).
            calendars = if (details == null) writable.filterNot { isMeeting && it.isSharedWithMe } else writable.filter { it.id == form.calendarId }.ifEmpty { calendars.filter { it.id == form.calendarId } },
            spaceNames = spaceNames,
            maybeSettings = settings,
            isMeeting = isMeeting,
            canChangeKind = target is EditorTarget.New && target.kind != NewKind.Task,
            isEnabled = canEdit && !isSaving,
            onMakeMeeting = { makeIt ->
              isMeeting = makeIt
              if (makeIt && maybeMeeting == null) maybeMeeting = newMeeting(form, zone)
            },
            reminders = ReminderRowsState(
              rules = reminderRules,
              errors = shownReminderErrors,
              focusRequest = reminderFocusRequest,
              isEncrypted = calendars.firstOrNull { it.id == form.calendarId }?.protection == CalendarInfo.PROTECTION_ENCRYPTED,
            ),
            meeting = maybeMeeting?.let { meeting ->
              MeetingRowsState(meeting, { maybeMeeting = it }, meetingProblems, meetingFocus, isSavedSeries)
            },
          )
          maybeFailure?.let { failure ->
            Text(
              stringResource(failure),
              color = MaterialTheme.colorScheme.error,
              style = MaterialTheme.typography.bodyMedium,
              modifier = Modifier.padding(horizontal = Spacing.l).semantics { liveRegion = LiveRegionMode.Polite },
            )
          }
        }
      }
    }
  }
  if (isAskingClose) {
    AlertDialog(
      onDismissRequest = { isAskingClose = false },
      title = { Text(stringResource(R.string.calendar_editor_discard_title)) },
      text = { Text(stringResource(R.string.calendar_editor_discard_text)) },
      confirmButton = {
        TextButton(onClick = {
          isAskingClose = false
          onDone()
        }) { Text(stringResource(R.string.calendar_editor_discard)) }
      },
      dismissButton = { TextButton(onClick = { isAskingClose = false }) { Text(stringResource(R.string.calendar_editor_keep_editing)) } },
    )
  }
  maybeAskingScope?.let { question ->
    ScopeDialog(
      question = question,
      isTask = form?.isTask == true,
      onChoose = { scopeName ->
        maybeAskingScope = null
        when (question) {
          ScopeQuestion.Save -> saveEntry(scopeName)
          ScopeQuestion.Delete, ScopeQuestion.DeleteSingle -> {
            val entry = details?.entry ?: return@ScopeDialog
            scope.launch {
              val chosen = if (isOccurrence) scopeName else CalendarCommands.SCOPE_SERIES
              if (viewModel.calendarCommand(CalendarCommands.delete(entry, chosen))) onDone()
            }
          }
        }
      },
      onDismiss = { maybeAskingScope = null },
    )
  }
}

/** Which question the scope dialog asks: save or delete an occurrence of a series, or delete one entry. */
enum class ScopeQuestion { Save, Delete, DeleteSingle }

/**
 * "This event / This and following / All events" for an occurrence of a series, and the confirmation
 * of a delete (forms.md: destructive submits confirm first). [onChoose] gets the core's scope.
 */
@Composable
private fun ScopeDialog(question: ScopeQuestion, isTask: Boolean, onChoose: (String) -> Unit, onDismiss: () -> Unit) {
  val isDelete = question != ScopeQuestion.Save
  AlertDialog(
    onDismissRequest = onDismiss,
    title = {
      Text(
        stringResource(
          when {
            question == ScopeQuestion.DeleteSingle -> if (isTask) R.string.calendar_delete_task_title else R.string.calendar_delete_event_title
            isDelete -> R.string.calendar_scope_delete_title
            else -> R.string.calendar_scope_save_title
          },
        ),
      )
    },
    text = if (question == ScopeQuestion.DeleteSingle) {
      { Text(stringResource(R.string.calendar_delete_text)) }
    } else {
      null
    },
    confirmButton = {
      Column(horizontalAlignment = Alignment.End) {
        if (question == ScopeQuestion.DeleteSingle) {
          TextButton(onClick = { onChoose(CalendarCommands.SCOPE_SERIES) }) { Text(stringResource(R.string.calendar_editor_delete)) }
        } else {
          TextButton(onClick = { onChoose(CalendarCommands.SCOPE_THIS) }) { Text(stringResource(if (isTask) R.string.calendar_scope_this_task else R.string.calendar_scope_this_event)) }
          TextButton(onClick = { onChoose(CalendarCommands.SCOPE_FOLLOWING) }) { Text(stringResource(if (isTask) R.string.calendar_scope_following_tasks else R.string.calendar_scope_following_events)) }
          TextButton(onClick = { onChoose(CalendarCommands.SCOPE_SERIES) }) { Text(stringResource(if (isTask) R.string.calendar_scope_all_tasks else R.string.calendar_scope_all_events)) }
        }
      }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/** An entry that waits, failed, or was written by someone the device can't vouch for (§10.1). */
@Composable
private fun EntryStatus(details: EntryDetails) {
  val marks = listOfNotNull(
    when {
      details.writeState.isFailed -> EntryMark(R.string.calendar_mark_failed, isWarning = true)
      details.writeState.isPending -> EntryMark(R.string.calendar_mark_pending, isWarning = false)
      else -> null
    },
    authorMark(details.author),
    if (!details.canEdit) EntryMark(R.string.calendar_mark_read_only, isWarning = false) else null,
  )
  if (marks.isEmpty()) return
  Column(Modifier.padding(horizontal = Spacing.l), verticalArrangement = Arrangement.spacedBy(Spacing.xs)) {
    marks.forEach { MarkLine(it) }
  }
  HorizontalDivider()
}

@Composable
private fun editorTitle(target: EditorTarget, form: EditorForm?, isMeeting: Boolean): String = when {
  target !is EditorTarget.New -> form?.title?.takeIf { it.isNotBlank() } ?: stringResource(if (form?.isTask == true) R.string.calendar_edit_task else R.string.calendar_edit_event)
  form?.isTask == true -> stringResource(R.string.calendar_new_task)
  isMeeting -> stringResource(R.string.calendar_new_meeting)
  else -> stringResource(R.string.calendar_new_event)
}

/** A new meeting form at the editor's start and length (its request key makes a retry schedule once). */
private fun newMeeting(form: EditorForm, zone: ZoneId): MeetingForm {
  val nowMs = System.currentTimeMillis()
  return meetingOf(newMeetingForm(nowMs, utcOffsetMinutesAt(nowMs, zone)), form, zone)
}

/** The meeting form with the editor's shared rows: title, description, start and length. */
internal fun meetingOf(meeting: MeetingForm, maybeForm: EditorForm?, zone: ZoneId): MeetingForm {
  val form = maybeForm ?: return meeting
  val startMs = form.start.atZone(zone).toInstant().toEpochMilli()
  val minutes = (form.lengthMinutes ?: 30L).coerceAtLeast(0L)
  return meeting.copy(title = form.title.trim(), description = form.description.trim(), durationMinutes = minutes.toUInt()).startingAt(startMs, zone)
}

/** The meeting rows' state: the meeting form, its problems at their fields, and whether it is a saved series. */
internal class MeetingRowsState(
  val form: MeetingForm,
  val change: (MeetingForm) -> Unit,
  val problems: List<uniffi.teamcraft_ffi.MeetingFormProblem>,
  val focus: Map<MeetingField, FocusRequester>,
  val isSavedSeries: Boolean,
) {
  fun errorOf(field: MeetingField): Int? = problems.firstOrNull { it.field == field }?.text
}

/** Keeps the editor from growing past the screen in landscape on a phone. */
internal val PICKER_MAX_HEIGHT = Modifier.heightIn(max = 320.dp).fillMaxWidth()
