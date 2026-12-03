package de.zeitgleich.teamcraft.ui.calendar

import android.text.format.DateUtils
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.LocationOn
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DatePicker
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberDatePickerState
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.MinuteSpan
import de.zeitgleich.teamcraft.core.REPEAT_CUSTOM
import de.zeitgleich.teamcraft.core.REPEAT_PRESETS
import de.zeitgleich.teamcraft.core.RepeatCustom
import de.zeitgleich.teamcraft.core.RepeatEnd
import de.zeitgleich.teamcraft.core.WIRE_WEEKDAYS
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.forms.FieldErrors
import de.zeitgleich.teamcraft.ui.forms.fieldError
import de.zeitgleich.teamcraft.ui.forms.supportingText
import de.zeitgleich.teamcraft.ui.screens.CoHostsSection
import de.zeitgleich.teamcraft.ui.screens.ExternalInviteesSection
import de.zeitgleich.teamcraft.ui.screens.MeetingField
import de.zeitgleich.teamcraft.ui.screens.NotetakerRow
import de.zeitgleich.teamcraft.ui.screens.PEOPLE_SHOWN
import de.zeitgleich.teamcraft.ui.screens.PeoplePicker
import de.zeitgleich.teamcraft.ui.screens.RepeatSection
import de.zeitgleich.teamcraft.ui.theme.Spacing
import de.zeitgleich.teamcraft.ui.toggled
import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle

/** The editor's rows in the order of §10.2's table; meeting rows reuse the meeting form's parts. */
@Composable
internal fun EditorRows(
  viewModel: MainViewModel,
  form: EditorForm,
  change: (EditorForm) -> Unit,
  errors: FieldErrors<EditorField>,
  focus: Map<EditorField, FocusRequester>,
  calendars: List<CalendarInfo>,
  spaceNames: Map<String, String>,
  maybeSettings: CalendarSettings?,
  isMeeting: Boolean,
  canChangeKind: Boolean,
  isEnabled: Boolean,
  onMakeMeeting: (Boolean) -> Unit,
  meeting: MeetingRowsState?,
) {
  val defaultName = stringResource(R.string.calendar_default_name)
  if (!isMeeting && !form.isTask && !form.isAllDay) ZoneLine(form, errors[EditorField.Zone], focus.getValue(EditorField.Zone), isEnabled, change)
  OutlinedTextField(
    value = form.title,
    onValueChange = { change(form.copy(title = it)) },
    label = { Text(stringResource(R.string.calendar_editor_title)) },
    isError = errors[EditorField.Title] != null,
    supportingText = supportingText(errors[EditorField.Title]),
    singleLine = true,
    enabled = isEnabled,
    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Next),
    modifier = Modifier.fillMaxWidth().padding(horizontal = Spacing.l).focusRequester(focus.getValue(EditorField.Title)).fieldError(errors[EditorField.Title]),
  )
  LaunchedEffect(Unit) { if (form.title.isEmpty()) runCatching { focus.getValue(EditorField.Title).requestFocus() } }
  // A meeting goes into a calendar too (§6.1); a team calendar invites everyone in its space (D9).
  if (!isMeeting || (meeting != null && !meeting.isSavedSeries && canChangeKind)) {
    CalendarPicker(form, calendars, spaceNames, defaultName, isEnabled) { changed ->
      change(changed)
      if (isMeeting && meeting != null && changed.calendarId != form.calendarId) {
        val maybeSpace = calendars.firstOrNull { it.id == changed.calendarId }?.takeIf { it.isTeam }?.scope?.maybeSpaceId
        meeting.change(meeting.form.copy(maybeInvitedSpaceId = maybeSpace))
      }
    }
  }
  if (meeting != null && isMeeting) MeetingPeopleRows(viewModel, meeting, spaceNames, isEnabled)
  if (isMeeting) NotEndToEndNote()
  if (!isMeeting && !form.isTask && canChangeKind) {
    TextButton(onClick = { onMakeMeeting(true) }, enabled = isEnabled, modifier = Modifier.padding(horizontal = Spacing.s)) {
      Text(stringResource(R.string.calendar_editor_invite))
    }
  }
  HorizontalDivider()
  if (form.isTask) TaskTimeRows(form, errors, focus, isEnabled, change) else EventTimeRows(form, errors, focus, isEnabled, meeting?.takeIf { isMeeting }, change)
  // "Find a time" (§6.3): with people invited, for a timed meeting.
  val invitees = meeting?.takeIf { isMeeting }?.form?.inviteeUserIds.orEmpty()
  if (!form.isTask && !form.isAllDay && invitees.isNotEmpty() && isEnabled) {
    val startMinute = form.start.hour * 60 + form.start.minute
    val chosen = form.lengthMinutes?.takeIf { it > 0 && form.end.toLocalDate() == form.start.toLocalDate() }?.let { MinuteSpan(startMinute, startMinute + it.toInt()) }
    FindTimeSection(viewModel, form.start.toLocalDate(), form.zone, chosen, invitees, maybeSettings) { minute ->
      change(form.startingAt(form.start.toLocalDate().atTime(minute / 60, minute % 60)))
    }
  }
  HorizontalDivider()
  if (isMeeting && meeting != null) {
    RepeatSection(meeting.form, meeting.isSavedSeries, meeting::errorOf, meeting.focus, !isEnabled, meeting.change)
  } else {
    RepeatRow(form, maybeSettings, errors[EditorField.Repeat], focus.getValue(EditorField.Repeat), isEnabled, change)
  }
  if (!form.isTask && (canChangeKind || isMeeting)) {
    SwitchRow(stringResource(R.string.calendar_editor_online), isMeeting, isEnabled && canChangeKind) { onMakeMeeting(it) }
  }
  if (!isMeeting) {
    OutlinedTextField(
      value = form.location,
      onValueChange = { change(form.copy(location = it)) },
      label = { Text(stringResource(R.string.calendar_editor_location)) },
      leadingIcon = { Icon(Icons.Filled.LocationOn, contentDescription = null) },
      singleLine = true,
      enabled = isEnabled,
      modifier = Modifier.fillMaxWidth().padding(horizontal = Spacing.l),
    )
  }
  OutlinedTextField(
    value = form.description,
    onValueChange = { change(form.copy(description = it)) },
    label = { Text(stringResource(R.string.calendar_editor_description)) },
    supportingText = { Text(stringResource(R.string.calendar_editor_description_hint)) },
    minLines = 3,
    enabled = isEnabled,
    modifier = Modifier.fillMaxWidth().padding(horizontal = Spacing.l),
  )
  if (form.isTask) DoneRow(form.isDone, isEnabled) { change(form.copy(isDone = it)) }
  MoreOptions(viewModel, form, calendars, isMeeting, meeting, isEnabled, change)
}

/** "Time zone: Europe/Berlin (UTC+01:00)", a quiet line with a choice of another zone for this event (§10.2). */
@Composable
private fun ZoneLine(form: EditorForm, maybeError: Int?, focus: FocusRequester, isEnabled: Boolean, change: (EditorForm) -> Unit) {
  var isPicking by remember { mutableStateOf(false) }
  val offset = runCatching { ZoneId.of(form.zone).rules.getOffset(Instant.now()).id.replace("Z", "+00:00") }.getOrDefault("")
  val text = stringResource(R.string.calendar_editor_zone, form.zone, offset)
  Column(Modifier.padding(horizontal = Spacing.l).fieldError(maybeError)) {
    Text(
      text,
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier
        .focusRequester(focus)
        .clickable(enabled = isEnabled, role = Role.Button, onClickLabel = stringResource(R.string.calendar_editor_zone_change)) { isPicking = true }
        .padding(vertical = Spacing.xs),
    )
    maybeError?.let { Text(stringResource(it), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
  }
  if (isPicking) {
    ZoneDialog(form.zone, onPick = { zone ->
      isPicking = false
      change(form.copy(zone = zone))
    }, onDismiss = { isPicking = false })
  }
}

@Composable
private fun ZoneDialog(selected: String, onPick: (String) -> Unit, onDismiss: () -> Unit) {
  var query by rememberSaveable { mutableStateOf("") }
  val zones = remember { ZoneId.getAvailableZoneIds().filter { it.contains('/') && !it.startsWith("Etc/") && !it.startsWith("SystemV/") }.sorted() }
  val shown = remember(query) { zones.filter { it.contains(query.trim().replace(' ', '_'), ignoreCase = true) } }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.calendar_editor_zone_change)) },
    text = {
      Column {
        OutlinedTextField(value = query, onValueChange = { query = it }, label = { Text(stringResource(R.string.calendar_editor_zone_search)) }, singleLine = true)
        LazyColumn(Modifier.heightIn(max = 360.dp)) {
          items(shown, key = { it }) { zone ->
            Row(
              Modifier.fillMaxWidth().clickable(role = Role.RadioButton) { onPick(zone) }.padding(vertical = Spacing.s),
              verticalAlignment = Alignment.CenterVertically,
            ) {
              RadioButton(selected = zone == selected, onClick = null)
              Text(zone.replace('_', ' '), modifier = Modifier.padding(start = Spacing.s))
            }
          }
        }
      }
    },
    confirmButton = {},
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/** The calendar, first next to the title (§10.2): personal calendars, then team calendars, each with its colour. */
@Composable
private fun CalendarPicker(
  form: EditorForm,
  calendars: List<CalendarInfo>,
  spaceNames: Map<String, String>,
  defaultName: String,
  isEnabled: Boolean,
  change: (EditorForm) -> Unit,
) {
  var isOpen by remember { mutableStateOf(false) }
  val selected = calendars.firstOrNull { it.id == form.calendarId }
  fun label(calendar: CalendarInfo): String {
    val name = calendarName(calendar, defaultName)
    val space = calendar.scope.maybeSpaceId?.let { spaceNames[it] }
    return if (space != null) "$name · $space" else name
  }
  val title = stringResource(R.string.calendar_editor_calendar)
  Box(Modifier.padding(horizontal = Spacing.l)) {
    Row(
      Modifier
        .fillMaxWidth()
        .clickable(enabled = isEnabled && calendars.size > 1, role = Role.Button) { isOpen = true }
        .semantics { contentDescription = "$title: ${selected?.let(::label).orEmpty()}" }
        .padding(vertical = Spacing.s),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(Spacing.m),
    ) {
      ColorDot(selected?.maybeColor, size = 16.dp)
      Column(Modifier.weight(1f)) {
        Text(title, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(selected?.let(::label) ?: stringResource(R.string.calendar_editor_no_calendar))
      }
      selected?.let { ProtectionBadge(it.protection) }
      if (calendars.size > 1) Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
    }
    DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
      calendars.forEach { calendar ->
        DropdownMenuItem(
          text = { Text(label(calendar)) },
          leadingIcon = { ColorDot(calendar.maybeColor, size = 14.dp) },
          trailingIcon = { if (calendar.id == form.calendarId) Icon(Icons.Filled.Check, contentDescription = null) },
          onClick = {
            isOpen = false
            // Assignees belong to a team calendar's space; another calendar starts without them.
            change(form.copy(calendarId = calendar.id, assignees = if (calendar.id == form.calendarId) form.assignees else emptyList()))
          },
        )
      }
    }
  }
}

/** The meeting's people: members through the one people search, the notetaker, co-hosts, e-mail invitees. */
@Composable
private fun MeetingPeopleRows(viewModel: MainViewModel, meeting: MeetingRowsState, spaceNames: Map<String, String>, isEnabled: Boolean) {
  val changes by viewModel.changeCount.collectAsState()
  var names by remember { mutableStateOf(mapOf<String, String>()) }
  var maybeNotetaker by remember { mutableStateOf<String?>(null) }
  LaunchedEffect(Unit) {
    maybeNotetaker = viewModel.readChat { meetingNotetaker() }
    viewModel.readChat { snapshot() }?.let { snapshot -> names = snapshot.users.associate { it.id to it.displayName } + names }
  }
  val form = meeting.form
  Text(stringResource(R.string.calendar_editor_invitees), style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(horizontal = Spacing.l))
  maybeNotetaker?.let { bot -> NotetakerRow(form, bot, !isEnabled, meeting.change) }
  // "Everyone in Space A" (§6.2): one space at most, the space's members who aren't guests at each meeting.
  if (spaceNames.isNotEmpty()) {
    FlowRow(Modifier.padding(horizontal = Spacing.l), horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
      spaceNames.forEach { (spaceId, name) ->
        val isChosen = form.maybeInvitedSpaceId == spaceId
        FilterChip(
          selected = isChosen,
          enabled = isEnabled,
          onClick = { meeting.change(form.copy(maybeInvitedSpaceId = if (isChosen) null else spaceId)) },
          label = { Text(stringResource(R.string.calendar_everyone_in, name)) },
        )
      }
    }
    if (form.maybeInvitedSpaceId != null) {
      Text(
        stringResource(R.string.calendar_space_chat_history),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = Spacing.l),
      )
    }
  }
  PeoplePicker(
    search = { query -> viewModel.readChat { searchPeople(query, PEOPLE_SHOWN) } },
    changes = changes,
    picked = form.inviteeUserIds,
    onPick = { user ->
      names = names + (user.id to user.displayName)
      val invitees = toggled(form.inviteeUserIds, user.id)
      meeting.change(form.copy(inviteeUserIds = invitees, coHostUserIds = form.coHostUserIds.filter { it in invitees }))
    },
    excluded = setOfNotNull(viewModel.maybeMyUserId, maybeNotetaker),
    isEnabled = isEnabled,
    modifier = Modifier.heightIn(max = 320.dp),
  )
  if (form.inviteeUserIds.isNotEmpty()) CoHostsSection(form, names, !isEnabled, meeting.change)
  ExternalInviteesSection(form, meeting.problems, meeting.focus.getValue(MeetingField.EXTERNALS), !isEnabled, meeting.change)
}

/** Meeting details are server-readable (§5.3): said once, quietly, in the editor. */
@Composable
private fun NotEndToEndNote() {
  Text(
    stringResource(R.string.calendar_meeting_not_e2ee),
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.padding(horizontal = Spacing.l),
  )
}

/** Start and end (dates and times), the length as text, the all-day switch (§10.2). */
@Composable
private fun EventTimeRows(
  form: EditorForm,
  errors: FieldErrors<EditorField>,
  focus: Map<EditorField, FocusRequester>,
  isEnabled: Boolean,
  meeting: MeetingRowsState?,
  change: (EditorForm) -> Unit,
) {
  if (meeting == null) {
    SwitchRow(stringResource(R.string.calendar_editor_all_day), form.isAllDay, isEnabled) { isAllDay ->
      change(form.copy(isAllDay = isAllDay, start = if (isAllDay) form.start.toLocalDate().atStartOfDay() else form.start.toLocalDate().atTime(9, 0), end = if (isAllDay) form.end.toLocalDate().atStartOfDay() else form.end.toLocalDate().atTime(9, 30)))
    }
  }
  val startError = errors[EditorField.Start] ?: meeting?.errorOf(MeetingField.START)
  val endError = errors[EditorField.End] ?: meeting?.errorOf(MeetingField.LENGTH)
  DateTimeRow(
    label = stringResource(R.string.calendar_editor_start),
    at = form.start,
    hasTime = !form.isAllDay,
    maybeError = startError,
    focus = meeting?.focus?.getValue(MeetingField.START) ?: focus.getValue(EditorField.Start),
    isEnabled = isEnabled,
    onChange = { change(form.startingAt(it)) },
  )
  DateTimeRow(
    label = stringResource(R.string.calendar_editor_end),
    at = form.end,
    hasTime = !form.isAllDay,
    maybeError = endError,
    focus = meeting?.focus?.getValue(MeetingField.LENGTH) ?: focus.getValue(EditorField.End),
    isEnabled = isEnabled,
    onChange = { change(form.copy(end = it)) },
  )
  form.lengthMinutes?.takeIf { it > 0 }?.let { minutes ->
    Text(
      lengthText(minutes),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.padding(horizontal = Spacing.l),
    )
  }
}

@Composable
private fun lengthText(minutes: Long): String = when {
  minutes < 60 -> pluralStringResource(R.plurals.calendar_length_minutes, minutes.toInt(), minutes.toInt())
  minutes % 60 == 0L -> pluralStringResource(R.plurals.calendar_length_hours, (minutes / 60).toInt(), (minutes / 60).toInt())
  else -> stringResource(R.string.calendar_length_hours_minutes, minutes / 60, minutes % 60)
}

/** A task's due date and time, both optional. */
@Composable
private fun TaskTimeRows(form: EditorForm, errors: FieldErrors<EditorField>, focus: Map<EditorField, FocusRequester>, isEnabled: Boolean, change: (EditorForm) -> Unit) {
  SwitchRow(stringResource(R.string.calendar_editor_due), form.hasDue, isEnabled) { change(form.copy(hasDue = it)) }
  if (form.hasDue) {
    SwitchRow(stringResource(R.string.calendar_editor_due_time), form.hasDueTime, isEnabled) { change(form.copy(hasDueTime = it)) }
    DateTimeRow(
      label = stringResource(R.string.calendar_editor_due_at),
      at = form.due,
      hasTime = form.hasDueTime,
      maybeError = errors[EditorField.Due],
      focus = focus.getValue(EditorField.Due),
      isEnabled = isEnabled,
      onChange = { change(form.copy(due = it)) },
    )
  }
}

/** A date and, for timed entries, a time, each with the platform's picker (§10.2). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun DateTimeRow(label: String, at: LocalDateTime, hasTime: Boolean, maybeError: Int?, focus: FocusRequester, isEnabled: Boolean, onChange: (LocalDateTime) -> Unit) {
  val context = LocalContext.current
  var isPickingDate by remember { mutableStateOf(false) }
  var isPickingTime by remember { mutableStateOf(false) }
  val dateMs = at.toLocalDate().atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli()
  Column(Modifier.padding(horizontal = Spacing.l).fieldError(maybeError)) {
    Text(label, style = MaterialTheme.typography.labelMedium)
    Row(horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
      val dateText = DateUtils.formatDateTime(context, dateMs, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_WEEKDAY or DateUtils.FORMAT_ABBREV_ALL)
      OutlinedButton(onClick = { isPickingDate = true }, enabled = isEnabled, modifier = Modifier.focusRequester(focus).semantics { contentDescription = "$label, $dateText" }) {
        Text(dateText)
      }
      if (hasTime) {
        val timeText = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).format(at)
        OutlinedButton(onClick = { isPickingTime = true }, enabled = isEnabled, modifier = Modifier.semantics { contentDescription = "$label, $timeText" }) { Text(timeText) }
      }
    }
    maybeError?.let { Text(stringResource(it), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
  }
  if (isPickingDate) {
    val state = rememberDatePickerState(initialSelectedDateMillis = at.toLocalDate().atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli())
    DatePickerDialog(
      onDismissRequest = { isPickingDate = false },
      confirmButton = {
        TextButton(onClick = {
          state.selectedDateMillis?.let { picked -> onChange(Instant.ofEpochMilli(picked).atZone(ZoneOffset.UTC).toLocalDate().atTime(at.toLocalTime())) }
          isPickingDate = false
        }, enabled = state.selectedDateMillis != null) { Text(stringResource(R.string.ok)) }
      },
      dismissButton = { TextButton(onClick = { isPickingDate = false }) { Text(stringResource(R.string.cancel)) } },
    ) { DatePicker(state = state) }
  }
  if (isPickingTime) {
    val state = rememberTimePickerState(initialHour = at.hour, initialMinute = at.minute)
    AlertDialog(
      onDismissRequest = { isPickingTime = false },
      text = { TimePicker(state = state) },
      confirmButton = {
        TextButton(onClick = {
          onChange(at.toLocalDate().atTime(LocalTime.of(state.hour, state.minute)))
          isPickingTime = false
        }) { Text(stringResource(R.string.ok)) }
      },
      dismissButton = { TextButton(onClick = { isPickingTime = false }) { Text(stringResource(R.string.cancel)) } },
    )
  }
}

/**
 * The repeat menu (§10.2): does not repeat, every working day (the user's work days, §10.4),
 * daily, weekly, monthly, yearly, custom… A rule the form can't show stays "Custom" and is kept.
 */
@Composable
private fun RepeatRow(form: EditorForm, maybeSettings: CalendarSettings?, maybeError: Int?, focus: FocusRequester, isEnabled: Boolean, change: (EditorForm) -> Unit) {
  var isOpen by remember { mutableStateOf(false) }
  val title = stringResource(R.string.calendar_editor_repeat)
  val current = stringResource(repeatLabel(form.repeatPreset))
  Column(Modifier.padding(horizontal = Spacing.l).fieldError(maybeError)) {
    Box {
      Row(
        Modifier
          .fillMaxWidth()
          .focusRequester(focus)
          .clickable(enabled = isEnabled && maybeSettings != null, role = Role.Button) { isOpen = true }
          .semantics { contentDescription = "$title: $current" }
          .padding(vertical = Spacing.s),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Spacing.m),
      ) {
        Icon(painterResource(R.drawable.ic_repeat), contentDescription = null)
        Column(Modifier.weight(1f)) {
          Text(title, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
          Text(current)
        }
        Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
      }
      DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
        REPEAT_PRESETS.forEach { preset ->
          DropdownMenuItem(
            text = { Text(stringResource(repeatLabel(preset))) },
            trailingIcon = { if (preset == form.repeatPreset) Icon(Icons.Filled.Check, contentDescription = null) },
            onClick = {
              isOpen = false
              // Custom again on a kept rule keeps it; otherwise the form starts on the start's day.
              val isKeptRule = preset == REPEAT_CUSTOM && form.repeatPreset == REPEAT_CUSTOM && form.maybeCustom == null
              val custom = when {
                preset != REPEAT_CUSTOM || isKeptRule -> form.maybeCustom
                else -> form.maybeCustom ?: RepeatCustom(weekdays = listOf(WIRE_WEEKDAYS[form.start.dayOfWeek.value - 1]))
              }
              change(form.copy(repeatPreset = preset, maybeCustom = custom))
            },
          )
        }
      }
    }
    if (form.repeatPreset == REPEAT_CUSTOM) {
      val custom = form.maybeCustom
      if (custom == null) {
        Text(stringResource(R.string.calendar_repeat_kept), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
      } else {
        CustomRepeat(custom, isEnabled) { change(form.copy(maybeCustom = it)) }
      }
    }
    maybeError?.let { Text(stringResource(it), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
  }
}

private fun repeatLabel(preset: String): Int = when (preset) {
  "every_working_day" -> R.string.calendar_repeat_working_days
  "daily" -> R.string.calendar_repeat_daily
  "weekly" -> R.string.calendar_repeat_weekly
  "monthly" -> R.string.calendar_repeat_monthly
  "yearly" -> R.string.calendar_repeat_yearly
  "custom" -> R.string.calendar_repeat_custom
  else -> R.string.calendar_repeat_never
}

/** "Every [2] weeks on Mon, Fri, ends after [10] times": the custom rule's form. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun CustomRepeat(custom: RepeatCustom, isEnabled: Boolean, change: (RepeatCustom) -> Unit) {
  val locale = LocalContext.current.resources.configuration.locales[0]
  Column(verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
    val unit = when (custom.frequency) {
      "daily" -> R.plurals.calendar_unit_days
      "monthly" -> R.plurals.calendar_unit_months
      "yearly" -> R.plurals.calendar_unit_years
      else -> R.plurals.calendar_unit_weeks
    }
    val everyText = stringResource(R.string.calendar_repeat_every)
    val unitText = pluralStringResource(unit, custom.interval, custom.interval)
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
      Text(everyText)
      NumberField(custom.interval, isEnabled, "$everyText $unitText") { change(custom.copy(interval = it)) }
      Text(unitText)
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
      listOf("daily" to R.string.calendar_repeat_unit_day, "weekly" to R.string.calendar_repeat_unit_week, "monthly" to R.string.calendar_repeat_unit_month, "yearly" to R.string.calendar_repeat_unit_year).forEach { (frequency, label) ->
        FilterChip(selected = custom.frequency == frequency, onClick = { change(custom.copy(frequency = frequency)) }, label = { Text(stringResource(label)) }, enabled = isEnabled)
      }
    }
    if (custom.frequency == "weekly") {
      Text(stringResource(R.string.calendar_repeat_on_days), style = MaterialTheme.typography.labelMedium)
      WeekdayChips(custom.weekdays, isEnabled, locale) { change(custom.copy(weekdays = it)) }
    }
    Text(stringResource(R.string.calendar_repeat_ends), style = MaterialTheme.typography.labelMedium)
    EndChoice(custom.end.kind == "never", stringResource(R.string.calendar_repeat_ends_never), isEnabled, onChoose = { change(custom.copy(end = RepeatEnd())) })
    EndChoice(custom.end.kind == "after_count", stringResource(R.string.calendar_repeat_ends_after), isEnabled, onChoose = { change(custom.copy(end = RepeatEnd("after_count", count = custom.end.count ?: 10))) }) {
      val count = custom.end.count ?: 10
      val timesText = pluralStringResource(R.plurals.calendar_unit_times, count, count)
      NumberField(count, isEnabled && custom.end.kind == "after_count", timesText) { change(custom.copy(end = RepeatEnd("after_count", count = it))) }
      Text(timesText)
    }
    var isPickingDay by remember { mutableStateOf(false) }
    val context = LocalContext.current
    EndChoice(custom.end.kind == "on_day", stringResource(R.string.calendar_repeat_ends_on), isEnabled, onChoose = { isPickingDay = true }) {
      custom.end.day?.takeIf { custom.end.kind == "on_day" }?.let { day ->
        val ms = runCatching { LocalDate.parse(day).atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli() }.getOrNull()
        ms?.let { Text(DateUtils.formatDateTime(context, it, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_ALL)) }
      }
    }
    if (isPickingDay) {
      val state = rememberDatePickerState()
      DatePickerDialog(
        onDismissRequest = { isPickingDay = false },
        confirmButton = {
          TextButton(onClick = {
            state.selectedDateMillis?.let { picked -> change(custom.copy(end = RepeatEnd("on_day", day = Instant.ofEpochMilli(picked).atZone(ZoneOffset.UTC).toLocalDate().toString()))) }
            isPickingDay = false
          }, enabled = state.selectedDateMillis != null) { Text(stringResource(R.string.ok)) }
        },
        dismissButton = { TextButton(onClick = { isPickingDay = false }) { Text(stringResource(R.string.cancel)) } },
      ) { DatePicker(state = state) }
    }
  }
}

@Composable
private fun EndChoice(isChosen: Boolean, label: String, isEnabled: Boolean, onChoose: () -> Unit, content: @Composable () -> Unit = {}) {
  Row(
    Modifier.fillMaxWidth().clickable(enabled = isEnabled, role = Role.RadioButton, onClick = onChoose),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(Spacing.s),
  ) {
    RadioButton(selected = isChosen, onClick = null, enabled = isEnabled)
    Text(label)
    content()
  }
}

/** Days of the week as toggle chips in the user's week order; [days] are wire days ("mon"). */
@Composable
internal fun WeekdayChips(days: List<String>, isEnabled: Boolean, locale: java.util.Locale, weekStart: DayOfWeek = DayOfWeek.MONDAY, change: (List<String>) -> Unit) {
  FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
    (0L until 7L).map { weekStart.plus(it) }.forEach { day ->
      val wire = day.wire()
      val isOn = wire in days
      FilterChip(
        selected = isOn,
        onClick = { change(if (isOn) days - wire else WIRE_WEEKDAYS.filter { it in days || it == wire }) },
        label = { Text(day.getDisplayName(TextStyle.SHORT, locale)) },
        enabled = isEnabled,
        modifier = Modifier.semantics { contentDescription = day.getDisplayName(TextStyle.FULL, locale) },
      )
    }
  }
}

/** A whole number from the keyboard's digits, named by its label and unit for TalkBack. */
@Composable
private fun NumberField(value: Int, isEnabled: Boolean, name: String, onChange: (Int) -> Unit) {
  OutlinedTextField(
    value = if (value == 0) "" else value.toString(),
    onValueChange = { typed -> onChange(typed.filter(Char::isDigit).take(4).toIntOrNull() ?: 0) },
    singleLine = true,
    enabled = isEnabled,
    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
    modifier = Modifier.width(88.dp).semantics { contentDescription = name },
  )
}

@Composable
internal fun SwitchRow(label: String, isOn: Boolean, isEnabled: Boolean, onChange: (Boolean) -> Unit) {
  Row(
    Modifier
      .fillMaxWidth()
      .toggleable(value = isOn, enabled = isEnabled, role = Role.Switch, onValueChange = onChange)
      .padding(horizontal = Spacing.l, vertical = Spacing.xs),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(label, modifier = Modifier.weight(1f))
    Switch(checked = isOn, onCheckedChange = null, enabled = isEnabled)
  }
}

/** "More options" (§10.2): colour, show as, reminders, a task's priority and assignees, the lobby. */
@Composable
private fun MoreOptions(
  viewModel: MainViewModel,
  form: EditorForm,
  calendars: List<CalendarInfo>,
  isMeeting: Boolean,
  meeting: MeetingRowsState?,
  isEnabled: Boolean,
  change: (EditorForm) -> Unit,
) {
  var isOpen by rememberSaveable { mutableStateOf(false) }
  HorizontalDivider()
  TextButton(onClick = { isOpen = !isOpen }, modifier = Modifier.padding(horizontal = Spacing.s)) {
    Text(stringResource(if (isOpen) R.string.calendar_editor_fewer_options else R.string.calendar_editor_more_options))
  }
  if (!isOpen) return
  Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(Spacing.m)) {
    if (isMeeting && meeting != null) {
      SwitchRow(stringResource(R.string.meeting_form_lobby), meeting.form.hasLobby, isEnabled) { meeting.change(meeting.form.copy(hasLobby = it)) }
      return@Column
    }
    OptionTitle(R.string.calendar_editor_color)
    FlowRow(Modifier.padding(horizontal = Spacing.l), horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
      FilterChip(selected = form.maybeColor == null, onClick = { change(form.copy(maybeColor = null)) }, label = { Text(stringResource(R.string.calendar_editor_color_calendar)) }, enabled = isEnabled)
      CALENDAR_COLORS.forEachIndexed { index, color ->
        val label = stringResource(R.string.calendar_color_number, index + 1)
        FilterChip(
          selected = form.maybeColor.equals(color, ignoreCase = true),
          onClick = { change(form.copy(maybeColor = color)) },
          label = { ColorDot(color, size = 14.dp) },
          enabled = isEnabled,
          modifier = Modifier.semantics { contentDescription = label },
        )
      }
    }
    if (!form.isTask) {
      OptionTitle(R.string.calendar_editor_show_as)
      FlowRow(Modifier.padding(horizontal = Spacing.l), horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
        listOf("busy" to R.string.calendar_show_as_busy, "tentative" to R.string.calendar_show_as_tentative, "free" to R.string.calendar_show_as_free, "out_of_office" to R.string.calendar_show_as_away).forEach { (value, label) ->
          FilterChip(selected = form.showAs == value, onClick = { change(form.copy(showAs = value)) }, label = { Text(stringResource(label)) }, enabled = isEnabled)
        }
      }
    }
    OptionTitle(R.string.calendar_editor_reminders)
    val isDayBased = form.isAllDay || (form.isTask && !form.hasDueTime)
    val words = reminderWords()
    FlowRow(Modifier.padding(horizontal = Spacing.l), horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
      ((if (isDayBased) DAY_REMINDERS else TIMED_REMINDERS) + form.reminderMinutes).distinct().sorted().forEach { minutes ->
        FilterChip(
          selected = minutes in form.reminderMinutes,
          onClick = { change(form.copy(reminderMinutes = if (minutes in form.reminderMinutes) form.reminderMinutes - minutes else form.reminderMinutes + minutes)) },
          label = { Text(reminderLabel(minutes, isDayBased, words)) },
          enabled = isEnabled,
        )
      }
    }
    if (form.isTask) {
      OptionTitle(R.string.calendar_editor_priority)
      FlowRow(Modifier.padding(horizontal = Spacing.l), horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
        listOf(0 to R.string.calendar_priority_none, 1 to R.string.calendar_priority_high, 5 to R.string.calendar_priority_medium, 9 to R.string.calendar_priority_low).forEach { (value, label) ->
          FilterChip(selected = form.priority == value, onClick = { change(form.copy(priority = value)) }, label = { Text(stringResource(label)) }, enabled = isEnabled)
        }
      }
      if (calendars.firstOrNull { it.id == form.calendarId }?.isTeam == true) {
        OptionTitle(R.string.calendar_editor_assignees)
        val changes by viewModel.changeCount.collectAsState()
        // The space's members only would need the space's roster here; the server refuses others (§4.3).
        PeoplePicker(
          search = { query -> viewModel.readChat { searchPeople(query, PEOPLE_SHOWN) } },
          changes = changes,
          picked = form.assignees,
          onPick = { user -> change(form.copy(assignees = toggled(form.assignees, user.id))) },
          isEnabled = isEnabled,
          modifier = Modifier.heightIn(max = 320.dp),
        )
      }
    }
  }
}

@Composable
private fun OptionTitle(text: Int) {
  Text(stringResource(text), style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(horizontal = Spacing.l))
}

@Composable
internal fun reminderWords(): ReminderWords {
  val context = LocalContext.current
  val resources = context.resources
  val timeFormat = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
  return ReminderWords(
    atStart = stringResource(R.string.calendar_reminder_at_start),
    minutesBefore = { resources.getQuantityString(R.plurals.calendar_reminder_minutes, it, it) },
    hoursBefore = { resources.getQuantityString(R.plurals.calendar_reminder_hours, it, it) },
    daysBefore = { resources.getQuantityString(R.plurals.calendar_reminder_days, it, it) },
    dayBefore = { days, time -> resources.getQuantityString(R.plurals.calendar_reminder_day_before, days, days, timeFormat.format(time)) },
  )
}
