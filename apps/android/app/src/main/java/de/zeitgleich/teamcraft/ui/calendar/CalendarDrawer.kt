package de.zeitgleich.teamcraft.ui.calendar

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.CalendarSharing
import de.zeitgleich.teamcraft.core.ProtectionNotice
import de.zeitgleich.teamcraft.core.isFreeBusyExcluded
import de.zeitgleich.teamcraft.core.withFreeBusyExcluded
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.launch

/** Wide enough for the checkbox alone: the row takes the touches. */
private val CHECKBOX_SIZE = 24.dp

/**
 * The calendar list (§10.1, a drawer on phones): personal calendars, then the team calendars per
 * space; each with its colour (a tap changes the user's own colour), show/hide, the protection
 * badge and where its copy stands ("waiting for access", writes waiting or failed).
 */
@Composable
fun CalendarDrawer(
  viewModel: MainViewModel,
  calendars: List<CalendarInfo>,
  maybeSettings: CalendarSettings?,
  spaceNames: Map<String, String>,
  defaultName: String,
  onDone: () -> Unit,
) {
  val scope = rememberCoroutineScope()
  var maybeColoring by remember { mutableStateOf<CalendarInfo?>(null) }
  var maybeConfirming by remember { mutableStateOf<CalendarInfo?>(null) }
  // "Connect a calendar app" (§7.2): for every calendar (empty string) or one.
  var maybeConnecting by remember { mutableStateOf<String?>(null) }
  // Names for the quiet "Space admin A made this calendar readable" line (§5.1).
  var userNames by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
  var maybeMyId by remember { mutableStateOf<String?>(null) }
  var maybeEncrypting by remember { mutableStateOf<CalendarInfo?>(null) }
  // With people (§5.4): the calendar being shared, the one being given up, and the offered ones.
  var maybeSharing by remember { mutableStateOf<CalendarInfo?>(null) }
  var maybeLeaving by remember { mutableStateOf<String?>(null) }
  var isAddingShared by remember { mutableStateOf(false) }
  // Sharing is among the team: guests neither share nor add offered calendars.
  var isGuest by remember { mutableStateOf(true) }
  LaunchedEffect(Unit) { viewModel.readChat { snapshot() }?.let { isGuest = it.me.isGuest } }
  LaunchedEffect(calendars) {
    if (calendars.any { it.maybeProtectionNotice?.maybeChangedBy != null }) {
      viewModel.readChat { snapshot() }?.let { snapshot ->
        userNames = snapshot.users.associate { it.id to it.displayName }
        maybeMyId = snapshot.me.id
      }
    }
  }
  val change: (CalendarInfo, Boolean, String?) -> Unit = { calendar, isHidden, maybeColor ->
    maybeSettings?.let { settings ->
      scope.launch { viewModel.calendarCommand(CalendarCommands.setSettings(settings.withLook(calendar.id, isHidden, maybeColor))) }
    }
  }
  val notify: (CalendarInfo, Boolean) -> Unit = { calendar, isOn ->
    maybeSettings?.let { settings ->
      scope.launch { viewModel.calendarCommand(CalendarCommands.setSettings(settings.withNotifiesChanges(calendar.id, isOn))) }
    }
  }
  val keepPrivate: (CalendarInfo, Boolean) -> Unit = { calendar, isOn ->
    maybeSettings?.let { settings ->
      scope.launch { viewModel.calendarCommand(CalendarCommands.setSettings(settings.withFreeBusyExcluded(calendar.id, isOn))) }
    }
  }
  val rowActions = RowActions(onNotify = notify, onKeepPrivate = keepPrivate, onConnect = { maybeConnecting = it.id }, onEncrypt = { maybeEncrypting = it }, maybeOnShare = if (isGuest) null else { calendar -> maybeSharing = calendar }, onLeave = { maybeLeaving = it.id }, maybeMyId = maybeMyId)
  ModalDrawerSheet {
    Column(Modifier.verticalScroll(rememberScrollState()).padding(vertical = Spacing.l)) {
      Text(
        stringResource(R.string.calendar_list_title),
        style = MaterialTheme.typography.titleLarge,
        modifier = Modifier.padding(horizontal = Spacing.xl, vertical = Spacing.s).semantics { heading() },
      )
      val shown = calendars.filterNot { it.isArchived }
      val personal = shown.filter { !it.isShared && !it.isSharedWithMe }
      val sharedWithMe = shown.filter { it.isSharedWithMe }
      val wholeTeam = shown.filter { it.isWorkspace }
      val team = shown.filter { it.isTeam }
      GroupTitle(stringResource(R.string.calendar_list_personal))
      personal.forEach { calendar ->
        CalendarRow(calendar, calendarName(calendar, defaultName), maybeSettings, change, onColor = { maybeColoring = it }, onConfirm = { maybeConfirming = it }, actions = rowActions, userNames = userNames)
      }
      if (sharedWithMe.isNotEmpty() || !isGuest) {
        HorizontalDivider(Modifier.padding(vertical = Spacing.s))
        GroupTitle(stringResource(R.string.calendar_list_shared))
        sharedWithMe.forEach { calendar ->
          CalendarRow(calendar, calendarName(calendar, defaultName), maybeSettings, change, onColor = { maybeColoring = it }, onConfirm = { maybeConfirming = it }, actions = rowActions, userNames = userNames)
        }
        if (!isGuest) {
          TextButton(onClick = { isAddingShared = true }, modifier = Modifier.padding(horizontal = Spacing.l)) {
            Text(stringResource(R.string.calendar_offers_open))
          }
        }
      }
      // Whole-team calendars (§4.2a) above the spaces.
      if (wholeTeam.isNotEmpty()) {
        HorizontalDivider(Modifier.padding(vertical = Spacing.s))
        GroupTitle(stringResource(R.string.calendar_list_whole_team))
        wholeTeam.forEach { calendar ->
          CalendarRow(calendar, calendarName(calendar, defaultName), maybeSettings, change, onColor = { maybeColoring = it }, onConfirm = { maybeConfirming = it }, actions = rowActions, userNames = userNames)
        }
      }
      team.groupBy { it.scope.maybeSpaceId.orEmpty() }.forEach { (spaceId, inSpace) ->
        HorizontalDivider(Modifier.padding(vertical = Spacing.s))
        GroupTitle(stringResource(R.string.calendar_list_team, spaceNames[spaceId] ?: stringResource(R.string.calendar_list_space_unknown)))
        inSpace.forEach { calendar ->
          CalendarRow(calendar, calendarName(calendar, defaultName), maybeSettings, change, onColor = { maybeColoring = it }, onConfirm = { maybeConfirming = it }, actions = rowActions, userNames = userNames)
        }
      }
      HorizontalDivider(Modifier.padding(vertical = Spacing.s))
      ColleaguesDrawerSection(viewModel, maybeSettings)
      HorizontalDivider(Modifier.padding(vertical = Spacing.s))
      TextButton(onClick = { maybeConnecting = "" }, modifier = Modifier.padding(horizontal = Spacing.l)) {
        Text(stringResource(R.string.calendar_connect_entry))
      }
      TextButton(
        onClick = {
          scope.launch { viewModel.calendarCommand(CalendarCommands.refresh()) }
          onDone()
        },
        modifier = Modifier.padding(horizontal = Spacing.l),
      ) { Text(stringResource(R.string.calendar_list_refresh)) }
    }
  }
  maybeColoring?.let { calendar ->
    ColorDialog(
      title = calendarName(calendar, defaultName),
      selected = calendar.maybeColor,
      onPick = { color ->
        change(calendar, calendar.isHidden, color)
        maybeColoring = null
      },
      onDismiss = { maybeColoring = null },
    )
  }
  maybeConnecting?.let { calendarId ->
    CalendarConnectDialog(viewModel, maybeCalendarId = calendarId.ifEmpty { null }, defaultName = defaultName, spaceNames = spaceNames) { maybeConnecting = null }
  }
  maybeSharing?.let { calendar -> CalendarShareDialog(viewModel, calendar, defaultName) { maybeSharing = null } }
  maybeLeaving?.let { calendarId -> LeaveCalendarDialog(viewModel, calendarId) { maybeLeaving = null } }
  if (isAddingShared) {
    CalendarOffersDialog(viewModel, added = calendars.map { it.id }.toSet()) { isAddingShared = false }
  }
  maybeEncrypting?.let { calendar ->
    AlertDialog(
      onDismissRequest = { maybeEncrypting = null },
      title = { Text(stringResource(R.string.calendar_encrypt_question)) },
      text = { Text(stringResource(R.string.calendar_encrypt_consequences)) },
      confirmButton = {
        TextButton(onClick = {
          scope.launch { viewModel.calendarCommand(CalendarCommands.setProtection(calendar.id, isReadable = false)) }
          maybeEncrypting = null
        }) { Text(stringResource(R.string.calendar_encrypt_confirm)) }
      },
      dismissButton = { TextButton(onClick = { maybeEncrypting = null }) { Text(stringResource(R.string.cancel)) } },
    )
  }
  maybeConfirming?.let { calendar ->
    AlertDialog(
      onDismissRequest = { maybeConfirming = null },
      title = { Text(stringResource(R.string.calendar_readable_keep_title)) },
      text = { Text(stringResource(R.string.calendar_readable_keep_text, calendarName(calendar, defaultName))) },
      confirmButton = {
        TextButton(onClick = {
          scope.launch { viewModel.calendarCommand(CalendarCommands.confirmReadable(calendar.id)) }
          maybeConfirming = null
        }) { Text(stringResource(R.string.calendar_readable_keep)) }
      },
      dismissButton = { TextButton(onClick = { maybeConfirming = null }) { Text(stringResource(R.string.cancel)) } },
    )
  }
}

@Composable
private fun GroupTitle(text: String) {
  Text(
    text,
    style = MaterialTheme.typography.labelLarge,
    color = MaterialTheme.colorScheme.primary,
    modifier = Modifier.padding(horizontal = Spacing.xl, vertical = Spacing.s).semantics { heading() },
  )
}

@Composable
private fun CalendarRow(
  calendar: CalendarInfo,
  name: String,
  maybeSettings: CalendarSettings?,
  change: (CalendarInfo, Boolean, String?) -> Unit,
  onColor: (CalendarInfo) -> Unit,
  onConfirm: (CalendarInfo) -> Unit,
  actions: RowActions,
  userNames: Map<String, String>,
) {
  val isShown = !calendar.isHidden
  val colorLabel = stringResource(R.string.calendar_color_change, name)
  Column(Modifier.fillMaxWidth().padding(bottom = Spacing.s)) {
    Row(
      Modifier
        .fillMaxWidth()
        .toggleable(value = isShown, enabled = maybeSettings != null, role = Role.Checkbox) { change(calendar, !it, maybeSettings?.colorOf(calendar.id)) }
        .padding(start = Spacing.l, end = Spacing.l, top = Spacing.xs, bottom = Spacing.xs),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(Spacing.s),
    ) {
      Checkbox(checked = isShown, onCheckedChange = null, modifier = Modifier.size(CHECKBOX_SIZE))
      Column(Modifier.weight(1f)) {
        Text(name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
        val maybeSharedText = calendar.maybeOwnerName?.takeIf { it != name } ?: calendar.maybeOwnSharing?.let { sharedText(it) }
        maybeSharedText?.let { shared ->
          Text(shared, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
      }
      ProtectionBadge(calendar.protection)
      Box(
        Modifier
          .size(40.dp)
          .clip(CircleShape)
          .clickable(role = Role.Button) { onColor(calendar) }
          .semantics { contentDescription = colorLabel },
        contentAlignment = Alignment.Center,
      ) { ColorDot(calendar.maybeColor, size = 18.dp) }
    }
    // What belongs to the calendar starts below its name.
    Column(Modifier.fillMaxWidth().padding(start = Spacing.l + CHECKBOX_SIZE + Spacing.s, end = Spacing.l)) {
      statusText(calendar)?.let { status ->
        Text(status, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
      }
      calendar.maybeProtectionNotice?.let { notice ->
        Text(noticeText(notice, userNames), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
      }
      // Only a device restored from a backup alone asks, once (§5.1, case 4).
      if (calendar.protection == CalendarInfo.PROTECTION_UNCONFIRMED) {
        Text(stringResource(R.string.calendar_readable_restored), style = MaterialTheme.typography.bodySmall)
        RowAction(stringResource(R.string.calendar_readable_review)) { onConfirm(calendar) }
      }
      // "Tell me about new and changed events" (§8): calendars others write to only, off by default.
      if (calendar.hasOthers && maybeSettings != null) {
        val isOn = maybeSettings.notifiesChanges(calendar.id)
        Row(
          Modifier.toggleable(value = isOn, role = Role.Switch) { actions.onNotify(calendar, it) }.padding(vertical = Spacing.xs),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(Spacing.s),
        ) {
          Text(stringResource(R.string.calendar_list_notify_changes), style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
          Switch(checked = isOn, onCheckedChange = null, modifier = Modifier.scale(0.8f))
        }
      }
      // "Keep private" (§6.3): colleagues don't see busy times from this calendar. Somebody else's
      // stays out of the user's busy times and apps anyway.
      if (maybeSettings != null && !calendar.isSharedWithMe) {
        val isPrivate = maybeSettings.isFreeBusyExcluded(calendar.id)
        Row(
          Modifier.toggleable(value = isPrivate, role = Role.Switch) { actions.onKeepPrivate(calendar, it) }.padding(vertical = Spacing.xs),
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(Spacing.s),
        ) {
          Text(stringResource(R.string.calendar_keep_private), style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
          Switch(checked = isPrivate, onCheckedChange = null, modifier = Modifier.scale(0.8f))
        }
      }
      if (calendar.canManage && !calendar.isShared) {
        actions.maybeOnShare?.let { onShare -> RowAction(stringResource(R.string.calendar_people_open)) { onShare(calendar) } }
      }
      if (calendar.isSharedWithMe) {
        RowAction(stringResource(R.string.calendar_leave_open)) { actions.onLeave(calendar) }
      } else {
        RowAction(stringResource(R.string.calendar_use_in_app)) { actions.onConnect(calendar) }
      }
      // Who made a team calendar readable may encrypt it again, besides its managers (§7.2).
      val isSwitcher = calendar.maybeProtectionNotice?.let { it.isReadable && it.maybeChangedBy != null && it.maybeChangedBy == actions.maybeMyId } == true
      if (calendar.protection != CalendarInfo.PROTECTION_ENCRYPTED && (calendar.canManage || isSwitcher)) {
        RowAction(stringResource(R.string.calendar_encrypt_again)) { actions.onEncrypt(calendar) }
      }
    }
  }
}

/** An action below a calendar's name, in line with it. */
@Composable
private fun RowAction(text: String, onClick: () -> Unit) {
  TextButton(onClick = onClick, contentPadding = PaddingValues(vertical = Spacing.s)) { Text(text) }
}

/** What a calendar's row can change besides showing it: its notices, privacy, and calendar apps. */
private class RowActions(
  val onNotify: (CalendarInfo, Boolean) -> Unit,
  val onKeepPrivate: (CalendarInfo, Boolean) -> Unit,
  val onConnect: (CalendarInfo) -> Unit,
  val onEncrypt: (CalendarInfo) -> Unit,
  /** `null` for guests, who can't share theirs. */
  val maybeOnShare: ((CalendarInfo) -> Unit)?,
  val onLeave: (CalendarInfo) -> Unit,
  val maybeMyId: String?,
)

/** The lock for an end-to-end encrypted calendar, the open lock for one the server can read (§5.1). */
@Composable
fun ProtectionBadge(protection: String) {
  val isEncrypted = protection == CalendarInfo.PROTECTION_ENCRYPTED
  Icon(
    painterResource(if (isEncrypted) R.drawable.ic_lock else R.drawable.ic_lock_open),
    contentDescription = stringResource(if (isEncrypted) R.string.calendar_protection_encrypted else R.string.calendar_protection_readable),
    tint = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.size(18.dp),
  )
}

/** The quiet line after another device or member switched the protection (§5.1). */
@Composable
private fun noticeText(notice: ProtectionNotice, userNames: Map<String, String>): String {
  val maybeChangedBy = notice.maybeChangedBy
  val text = when {
    maybeChangedBy == null && notice.isReadable -> stringResource(R.string.calendar_protection_notice_readable_own)
    maybeChangedBy == null -> stringResource(R.string.calendar_protection_notice_encrypted_own)
    else -> {
      val name = userNames[maybeChangedBy] ?: stringResource(R.string.calendar_notice_someone)
      stringResource(if (notice.isReadable) R.string.calendar_protection_notice_readable else R.string.calendar_protection_notice_encrypted, name)
    }
  }
  // Who and when (§7.2).
  val whenText = android.text.format.DateUtils.getRelativeTimeSpanString(notice.atMs, System.currentTimeMillis(), android.text.format.DateUtils.MINUTE_IN_MILLIS)
  return "$text · $whenText"
}

/** With whom the user shares their calendar; `null` once nobody has access any more. */
@Composable
private fun sharedText(sharing: CalendarSharing): String? = when {
  sharing.maybeTeam != null -> stringResource(R.string.calendar_shared_with_team)
  sharing.people.isEmpty() -> null
  else -> pluralStringResource(R.plurals.calendar_shared_with, sharing.people.size, sharing.people.size)
}

/** Where a calendar's copy stands, in words; `null` when all is well. */
@Composable
private fun statusText(calendar: CalendarInfo): String? = when {
  calendar.failedWrites > 0 -> stringResource(R.string.calendar_status_failed_writes, calendar.failedWrites)
  // The calendar's group hasn't let this device in yet (§4.2, §5.4).
  calendar.isWaitingForAccess -> stringResource(
    when {
      calendar.isSharedWithMe -> R.string.calendar_status_waiting_owner
      calendar.maybeOwnSharing != null -> R.string.calendar_status_waiting_own_device
      else -> R.string.calendar_status_waiting_for_access
    },
  )
  calendar.sync == CalendarInfo.SYNC_FAILED -> stringResource(R.string.calendar_status_failed)
  calendar.pendingWrites > 0 -> stringResource(R.string.calendar_status_pending_writes, calendar.pendingWrites)
  calendar.sync == CalendarInfo.SYNC_STALE -> stringResource(R.string.calendar_status_updating)
  else -> null
}

/** The calendar colours to pick from; the selected one is marked for TalkBack too. */
@Composable
private fun ColorDialog(title: String, selected: String?, onPick: (String?) -> Unit, onDismiss: () -> Unit) {
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(title) },
    text = {
      FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.s), verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
        CALENDAR_COLORS.forEachIndexed { index, color ->
          val label = stringResource(R.string.calendar_color_number, index + 1)
          Box(
            Modifier
              .size(44.dp)
              .clip(CircleShape)
              .clickable(role = Role.RadioButton) { onPick(color) }
              .semantics {
                contentDescription = label
                this.selected = color.equals(selected, ignoreCase = true)
              },
            contentAlignment = Alignment.Center,
          ) { ColorDot(color, size = if (color.equals(selected, ignoreCase = true)) 36.dp else 28.dp) }
        }
      }
    },
    confirmButton = { TextButton(onClick = { onPick(null) }) { Text(stringResource(R.string.calendar_color_reset)) } },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}
