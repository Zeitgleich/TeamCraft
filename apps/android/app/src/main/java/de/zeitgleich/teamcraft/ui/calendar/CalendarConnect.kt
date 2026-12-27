package de.zeitgleich.teamcraft.ui.calendar

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarAccessClient
import de.zeitgleich.teamcraft.core.CalendarAccessToken
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.ConnectAddresses
import de.zeitgleich.teamcraft.core.ConnectCalendar
import de.zeitgleich.teamcraft.core.ConnectPlan
import de.zeitgleich.teamcraft.core.ConnectRequest
import de.zeitgleich.teamcraft.core.CreatedCalendarAccess
import de.zeitgleich.teamcraft.core.FindTimeDay
import de.zeitgleich.teamcraft.core.MinuteSpan
import de.zeitgleich.teamcraft.core.isCaldavNotAllowed
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.SecretClipboard
import de.zeitgleich.teamcraft.ui.copyText
import de.zeitgleich.teamcraft.ui.screens.SettingsContentRow
import de.zeitgleich.teamcraft.ui.screens.SettingsGroup
import de.zeitgleich.teamcraft.ui.screens.SettingsLinkRow
import de.zeitgleich.teamcraft.ui.theme.DialogSystemBars
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.DateFormat
import java.time.LocalDate
import java.util.Date

/** The server answers free/busy for at most this many people at once. */
private const val MAX_PEOPLE = 50

/** The free times "Find a time" offers as chips. */
private const val MAX_FREE_CHOICES = 8

/** Where the dialog is. */
private enum class ConnectStep {
  /** "Use in another app…" on a calendar that can't be shared: why. */
  CANNOT_SHARE,

  /** The one-time notice before the calendar is shared. */
  NOTICE,

  /** The switch is sent; the dialog goes on once the calendar reads as shared. */
  SHARING,

  /** Shared: looking whether an app connection shows it already. */
  CHECKING,

  /** It will appear in the connected apps. */
  SHARED,

  /** "Connect a calendar app": the form. */
  FORM,
}

/**
 * Calendars in other apps (docs/calendar.md §7.2). With [maybeCalendarId] ("Use in another app…")
 * the calendar is shared: a one-time notice (remembered in the synced settings), the switch to
 * readable with the name apps show for it; then a user with an app connection for every shared
 * calendar is told it will appear there, anyone else goes on to the form. Without it ("Connect a
 * calendar app…") the form makes an app password, shown once, that reaches every shared calendar
 * (also those shared later) unless the user picks "Only these calendars". From "Use in another
 * app…" a read-only subscribe link for that calendar can be chosen when the policy allows.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CalendarConnectDialog(viewModel: MainViewModel, maybeCalendarId: String?, defaultName: String, spaceNames: Map<String, String>, onDone: () -> Unit) {
  val scope = rememberCoroutineScope()
  val mark = rememberCalendarMark(viewModel)
  var maybePlan by remember { mutableStateOf<ConnectPlan?>(null) }
  // The plan narrowed to the calendar being shared: its notice is the one marked seen.
  var maybeTargetPlan by remember { mutableStateOf<ConnectPlan?>(null) }
  var isPlanFailed by remember { mutableStateOf(false) }
  LaunchedEffect(mark) {
    viewModel.access { plan(null) }.onSuccess { maybePlan = it }.onFailure { isPlanFailed = maybePlan == null }
    if (maybeCalendarId != null) viewModel.access { plan(maybeCalendarId) }.onSuccess { maybeTargetPlan = it }
  }
  var maybeStep by remember { mutableStateOf<ConnectStep?>(null) }
  var isSwitchPending by remember { mutableStateOf(false) }
  var isShareDue by remember { mutableStateOf(false) }
  var name by remember { mutableStateOf("") }
  var isReadOnly by remember { mutableStateOf(false) }
  var isLink by remember { mutableStateOf(false) }
  var isOnlyChosen by remember { mutableStateOf(false) }
  var chosen by remember { mutableStateOf<List<String>>(emptyList()) }
  var problems by remember { mutableStateOf<List<String>>(emptyList()) }
  var wasRefused by remember { mutableStateOf(false) }
  var isSaving by remember { mutableStateOf(false) }
  var maybeFailure by remember { mutableStateOf<Int?>(null) }
  var maybeMade by remember { mutableStateOf<Made?>(null) }
  val nameFocus = remember { FocusRequester() }
  val maybeTarget = maybeCalendarId?.let { id -> maybePlan?.calendar(id) }

  // Where the dialog starts, once the plan is in.
  LaunchedEffect(maybePlan == null, maybeTargetPlan == null) {
    val plan = maybePlan ?: return@LaunchedEffect
    if (maybeStep != null) return@LaunchedEffect
    if (maybeCalendarId == null) {
      maybeStep = ConnectStep.FORM
      return@LaunchedEffect
    }
    if (maybeTargetPlan == null) return@LaunchedEffect
    val target = plan.calendar(maybeCalendarId)
    maybeStep = when {
      target == null -> ConnectStep.CANNOT_SHARE
      target.isShared -> ConnectStep.CHECKING
      target.isToSwitch && target.needsNotice -> ConnectStep.NOTICE
      target.isToSwitch -> ConnectStep.SHARING
      else -> ConnectStep.CANNOT_SHARE
    }
    // Opened with the notice seen before: shares right away.
    isShareDue = maybeStep == ConnectStep.SHARING
  }

  /** Shares the calendar: the settings with its notice seen, then the switch with the name apps show. */
  fun share() {
    val targetPlan = maybeTargetPlan ?: return
    val calendarId = maybeCalendarId ?: return
    val calendarJson = targetPlan.calendarJson(calendarId) ?: return
    maybeStep = ConnectStep.SHARING
    isSwitchPending = true
    scope.launch {
      val access = viewModel.calendarAccess
      val settings = viewModel.readCalendar { settings() }
      val isQueued = settings == null || viewModel.calendarCommand(CalendarCommands.setSettings(access.settingsWithNoticesSeen(settings, targetPlan)))
      val sharedName = access.sharedName(calendarJson, defaultName)
      val isSwitched = isQueued && viewModel.calendarCommand(CalendarCommands.setProtection(calendarId, isReadable = true, maybeSharedName = sharedName))
      isSwitchPending = false
      if (!isSwitched) maybeStep = ConnectStep.NOTICE
    }
  }

  LaunchedEffect(isShareDue) {
    if (!isShareDue) return@LaunchedEffect
    isShareDue = false
    share()
  }
  // Once the calendar reads as shared (the calendar mark moves; no polling), look for a connection.
  LaunchedEffect(maybeStep, maybeTarget?.isShared, isSwitchPending) {
    if (maybeStep == ConnectStep.SHARING && maybeTarget?.isShared == true && !isSwitchPending) maybeStep = ConnectStep.CHECKING
  }
  LaunchedEffect(maybeStep) {
    if (maybeStep != ConnectStep.CHECKING) return@LaunchedEffect
    maybeStep = if (viewModel.access { hasAppConnection() }.getOrDefault(false)) ConnectStep.SHARED else ConnectStep.FORM
  }

  fun requestOf(plan: ConnectPlan): ConnectRequest {
    val access = viewModel.calendarAccess
    if (!isLink) return access.appPasswordRequest(name, isReadOnly, if (isOnlyChosen) chosen else null, plan)
    val calendarJson = maybeCalendarId?.let(plan::calendarJson) ?: return ConnectRequest(null, listOf(ConnectRequest.NO_CALENDARS))
    return access.subscribeLinkRequest(name, calendarJson)
  }

  fun submit() {
    val plan = maybePlan ?: return
    val request = requestOf(plan)
    val body = request.maybeBody
    if (body == null) {
      wasRefused = true
      problems = request.problems
      if (request.problems.any { it != ConnectRequest.NO_CALENDARS }) runCatching { nameFocus.requestFocus() }
      return
    }
    maybeFailure = null
    isSaving = true
    scope.launch {
      val origin = viewModel.serverOrigin().orEmpty()
      val myId = viewModel.readChat { snapshot() }?.me?.id.orEmpty()
      val sharedNow = plan.shared.map { it.calendarId }
      viewModel.access { if (isLink) createSubscribeLink(body) else createAppPassword(body) }
        .onSuccess { created -> maybeMade = Made.of(viewModel.calendarAccess, created, origin, myId, sharedNow) }
        .onFailure { failure -> maybeFailure = if (isCaldavNotAllowed(failure)) R.string.calendar_connect_not_allowed_error else R.string.error_generic }
      isSaving = false
    }
  }

  if (wasRefused) {
    // Errors follow the input once a submit was refused (forms.md).
    maybePlan?.let { plan -> problems = requestOf(plan).problems }
  }

  val step = maybeStep
  Dialog(onDismissRequest = onDone, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
    DialogSystemBars()
    BackHandler(onBack = onDone)
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
      Scaffold(
        topBar = {
          TopAppBar(
            navigationIcon = { IconButton(onClick = onDone) { Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.calendar_editor_close)) } },
            title = {
              val title = when {
                maybeMade != null -> R.string.calendar_connect_made_title
                step == ConnectStep.FORM -> R.string.calendar_connect_title
                else -> R.string.calendar_connect_one_title
              }
              Text(stringResource(title), maxLines = 1)
            },
            actions = {
              val plan = maybePlan
              when {
                maybeMade != null || step != ConnectStep.FORM -> TextButton(onClick = onDone) { Text(stringResource(R.string.calendar_connect_done)) }
                else -> Button(onClick = ::submit, enabled = !isSaving && plan != null && !plan.isCaldavForbidden, modifier = Modifier.padding(end = Spacing.s)) {
                  if (isSaving) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
                  } else {
                    Text(stringResource(if (isLink) R.string.calendar_connect_make_link else R.string.calendar_connect_make))
                  }
                }
              }
            },
          )
        },
      ) { padding ->
        Column(
          Modifier.fillMaxSize().padding(padding).imePadding().navigationBarsPadding().verticalScroll(rememberScrollState()).padding(Spacing.l),
          verticalArrangement = Arrangement.spacedBy(Spacing.m),
        ) {
          val made = maybeMade
          val plan = maybePlan
          val targetName = maybeTarget?.let { connectName(it, defaultName, spaceNames) }.orEmpty()
          when {
            made != null -> MadeContent(made, spaceNames, defaultName, plan)
            plan == null && isPlanFailed -> Text(stringResource(R.string.calendar_connect_unavailable))
            plan == null || step == null -> CircularProgressIndicator(Modifier.align(Alignment.CenterHorizontally))
            step == ConnectStep.CANNOT_SHARE -> Text(
              stringResource(
                when {
                  plan.isCaldavForbidden -> R.string.calendar_connect_forbidden
                  maybeTarget?.standing?.isSharedWithPeople == true -> R.string.calendar_connect_shared_with_people
                  maybeTarget?.standing?.isNotAllowed == true -> R.string.calendar_share_not_allowed
                  maybeTarget?.standing?.isEncrypted == true -> R.string.calendar_share_not_yours
                  else -> R.string.calendar_connect_unavailable
                },
              ),
            )
            step == ConnectStep.NOTICE || step == ConnectStep.SHARING || step == ConnectStep.CHECKING -> Text(
              stringResource(R.string.calendar_connect_switching),
              style = MaterialTheme.typography.bodyMedium,
              modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
            step == ConnectStep.SHARED -> {
              Text(stringResource(R.string.calendar_connect_shared, targetName), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
              TextButton(onClick = { maybeStep = ConnectStep.FORM }) { Text(stringResource(R.string.calendar_connect_another)) }
            }
            else -> ConnectForm(
              plan = plan,
              canLink = maybeTarget?.isShared == true && plan.allowsSubscribeLinks,
              name = name,
              onName = { name = it },
              nameFocus = nameFocus,
              isReadOnly = isReadOnly,
              onReadOnly = { isReadOnly = it },
              isLink = isLink,
              onLink = { isLink = it },
              isOnlyChosen = isOnlyChosen,
              onOnlyChosen = { isOnlyChosen = it },
              chosen = chosen,
              onToggle = { id -> chosen = if (id in chosen) chosen - id else chosen + id },
              problems = if (wasRefused) problems else emptyList(),
              isEnabled = !isSaving,
              defaultName = defaultName,
              spaceNames = spaceNames,
            )
          }
          maybeFailure?.let { failure ->
            Text(stringResource(failure), color = MaterialTheme.colorScheme.error, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
          }
        }
      }
    }
  }
  val target = maybeTarget
  if (step == ConnectStep.NOTICE && target != null) {
    NoticeDialog(
      calendar = target,
      name = connectName(target, defaultName, spaceNames),
      onConfirm = ::share,
      onDismiss = onDone,
    )
  }
}

/**
 * The one-time notice (docs/calendar.md §7.2): calendar apps need the server to read the calendar,
 * from now on; for a team calendar, the whole calendar with the other members' entries. The facts
 * of §5.1 one tap further, under "More".
 */
@Composable
private fun NoticeDialog(calendar: ConnectCalendar, name: String, onConfirm: () -> Unit, onDismiss: () -> Unit) {
  var isMoreOpen by remember { mutableStateOf(false) }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.calendar_connect_notice_title)) },
    text = {
      Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
        Text(stringResource(R.string.calendar_connect_notice, name))
        if (calendar.isTeam) Text(stringResource(R.string.calendar_connect_notice_team))
        TextButton(onClick = { isMoreOpen = !isMoreOpen }) { Text(stringResource(R.string.calendar_connect_notice_more)) }
        if (isMoreOpen) Text(stringResource(R.string.calendar_readable_consequences), style = MaterialTheme.typography.bodySmall)
      }
    },
    confirmButton = { TextButton(onClick = onConfirm) { Text(stringResource(R.string.calendar_connect_notice_confirm)) } },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

@Composable
private fun ConnectForm(
  plan: ConnectPlan,
  canLink: Boolean,
  name: String,
  onName: (String) -> Unit,
  nameFocus: FocusRequester,
  isReadOnly: Boolean,
  onReadOnly: (Boolean) -> Unit,
  isLink: Boolean,
  onLink: (Boolean) -> Unit,
  isOnlyChosen: Boolean,
  onOnlyChosen: (Boolean) -> Unit,
  chosen: List<String>,
  onToggle: (String) -> Unit,
  problems: List<String>,
  isEnabled: Boolean,
  defaultName: String,
  spaceNames: Map<String, String>,
) {
  Text(stringResource(R.string.calendar_connect_intro))
  if (plan.isCaldavForbidden) {
    Text(stringResource(R.string.calendar_connect_forbidden), color = MaterialTheme.colorScheme.error)
    return
  }
  val nameError = when {
    ConnectRequest.NAME_MISSING in problems -> R.string.calendar_connect_error_name
    ConnectRequest.NAME_TOO_LONG in problems -> R.string.calendar_connect_error_name_long
    else -> null
  }
  OutlinedTextField(
    value = name,
    onValueChange = onName,
    label = { Text(stringResource(R.string.calendar_connect_name)) },
    placeholder = { Text(stringResource(R.string.calendar_connect_name_example)) },
    isError = nameError != null,
    supportingText = { Text(stringResource(nameError ?: R.string.calendar_connect_name_hint)) },
    singleLine = true,
    enabled = isEnabled,
    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
    modifier = Modifier.fillMaxWidth().focusRequester(nameFocus),
  )
  LaunchedEffect(Unit) { runCatching { nameFocus.requestFocus() } }
  if (canLink) {
    ChoiceGroup(
      title = R.string.calendar_connect_kind,
      choices = listOf(false to R.string.calendar_connect_kind_password, true to R.string.calendar_connect_kind_link),
      selected = isLink,
      isEnabled = isEnabled,
      onSelect = onLink,
    )
    if (isLink) Text(stringResource(R.string.calendar_connect_link_warning), style = MaterialTheme.typography.bodySmall)
  }
  if (isLink) return
  ChoiceGroup(
    title = R.string.calendar_connect_access,
    choices = listOf(false to R.string.calendar_connect_read_write, true to R.string.calendar_connect_read_only),
    selected = isReadOnly,
    isEnabled = isEnabled,
    onSelect = onReadOnly,
  )
  val shared = plan.shared
  val isMissing = ConnectRequest.NO_CALENDARS in problems
  Column(Modifier.selectableGroup()) {
    Text(stringResource(R.string.calendar_connect_calendars), style = MaterialTheme.typography.titleSmall, modifier = Modifier.semantics { heading() })
    ChoiceRow(R.string.calendar_connect_reach_all, isSelected = !isOnlyChosen, isEnabled = isEnabled) { onOnlyChosen(false) }
    Text(stringResource(R.string.calendar_connect_reach_all_hint), style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(start = Spacing.xl))
    ChoiceRow(R.string.calendar_connect_reach_only, isSelected = isOnlyChosen, isEnabled = isEnabled && shared.isNotEmpty()) { onOnlyChosen(true) }
  }
  shared.forEach { calendar ->
    val isChecked = !isOnlyChosen || calendar.calendarId in chosen
    Row(
      Modifier
        .fillMaxWidth()
        .padding(start = Spacing.l)
        .toggleable(value = isChecked, enabled = isEnabled && isOnlyChosen, role = Role.Checkbox) { onToggle(calendar.calendarId) },
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Checkbox(checked = isChecked, onCheckedChange = null, enabled = isEnabled && isOnlyChosen)
      Text(connectName(calendar, defaultName, spaceNames), modifier = Modifier.padding(start = Spacing.s))
    }
  }
  Text(
    stringResource(if (shared.isEmpty()) R.string.calendar_connect_none_shared else R.string.calendar_connect_add_hint),
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
  )
  if (isMissing) {
    Text(stringResource(R.string.calendar_connect_error_calendars), color = MaterialTheme.colorScheme.error, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
  }
}

@Composable
private fun ChoiceRow(label: Int, isSelected: Boolean, isEnabled: Boolean, onSelect: () -> Unit) {
  Row(
    Modifier.fillMaxWidth().selectable(selected = isSelected, enabled = isEnabled, role = Role.RadioButton, onClick = onSelect).padding(vertical = Spacing.xs),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    RadioButton(selected = isSelected, onClick = null, enabled = isEnabled)
    Text(stringResource(label), modifier = Modifier.padding(start = Spacing.s))
  }
}

@Composable
private fun ChoiceGroup(title: Int, choices: List<Pair<Boolean, Int>>, selected: Boolean, isEnabled: Boolean, onSelect: (Boolean) -> Unit) {
  Column(Modifier.selectableGroup()) {
    Text(stringResource(title), style = MaterialTheme.typography.titleSmall, modifier = Modifier.semantics { heading() })
    choices.forEach { (value, label) ->
      Row(
        Modifier.fillMaxWidth().selectable(selected = selected == value, enabled = isEnabled, role = Role.RadioButton) { onSelect(value) }.padding(vertical = Spacing.xs),
        verticalAlignment = Alignment.CenterVertically,
      ) {
        RadioButton(selected = selected == value, onClick = null, enabled = isEnabled)
        Text(stringResource(label), modifier = Modifier.padding(start = Spacing.s))
      }
    }
  }
}

/** What the dialog shows once the server made it: the secret, never again. */
private class Made(val created: CreatedCalendarAccess, val addresses: ConnectAddresses, val maybeLink: String?) {
  companion object {
    fun of(access: CalendarAccessClient, created: CreatedCalendarAccess, origin: String, userId: String, sharedNow: List<String>): Made {
      val isLink = created.access.isLink
      return Made(
        created,
        access.addresses(origin, created, userId, sharedNow),
        if (isLink) access.subscribeUrl(origin, created.path) else null,
      )
    }
  }
}

@Composable
private fun MadeContent(made: Made, spaceNames: Map<String, String>, defaultName: String, maybePlan: ConnectPlan?) {
  val link = made.maybeLink
  Text(
    stringResource(if (link != null) R.string.calendar_connect_link_once else R.string.calendar_connect_once, made.created.access.name),
    style = MaterialTheme.typography.bodyMedium,
    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
  )
  if (link != null) {
    ValueRow(R.string.calendar_connect_link, link, isSecret = true)
    Text(stringResource(R.string.calendar_connect_link_warning), style = MaterialTheme.typography.bodySmall)
    return
  }
  ValueRow(R.string.calendar_connect_server, made.addresses.serverUrl, isSecret = false)
  ValueRow(R.string.calendar_connect_username, made.created.username, isSecret = false)
  ValueRow(R.string.calendar_connect_password, made.created.secret, isSecret = true)
  if (made.addresses.calendarUrls.isNotEmpty()) {
    Text(stringResource(R.string.calendar_connect_calendar_urls), style = MaterialTheme.typography.titleSmall, modifier = Modifier.semantics { heading() })
  }
  made.addresses.calendarUrls.forEach { url ->
    val maybeCalendar = maybePlan?.calendars?.firstOrNull { it.calendarId == url.calendarId }
    Text(maybeCalendar?.let { connectName(it, defaultName, spaceNames) }.orEmpty(), style = MaterialTheme.typography.bodySmall)
    ValueRow(R.string.calendar_connect_calendar_url, url.url, isSecret = false)
  }
  Text(stringResource(R.string.calendar_connect_hints), style = MaterialTheme.typography.titleSmall, modifier = Modifier.semantics { heading() })
  listOf(
    R.string.calendar_connect_hint_davx5,
    R.string.calendar_connect_hint_thunderbird,
    R.string.calendar_connect_hint_apple,
    R.string.calendar_connect_hint_outlook,
  ).forEach { Text(stringResource(it), style = MaterialTheme.typography.bodySmall) }
}

/** A value to copy into the app; the password and the link go through the clipboard that forgets. */
@Composable
private fun ValueRow(label: Int, value: String, isSecret: Boolean) {
  val context = LocalContext.current
  val copyLabel = stringResource(R.string.calendar_connect_copy, stringResource(label))
  Column {
    Text(stringResource(label), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    Row(verticalAlignment = Alignment.CenterVertically) {
      SelectionContainer(Modifier.weight(1f)) { Text(value, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodyMedium) }
      IconButton(onClick = { if (isSecret) SecretClipboard.copy(context, value) else copyText(context, value) }) {
        Icon(painterResource(R.drawable.ic_content_copy), contentDescription = copyLabel)
      }
    }
  }
}

/** A calendar's name in the dialog: the default one's word, a team calendar with its space. */
private fun connectName(calendar: ConnectCalendar, defaultName: String, spaceNames: Map<String, String>): String {
  val name = calendar.name.ifBlank { defaultName }
  val maybeSpace = calendar.scope.maybeSpaceId?.let(spaceNames::get)
  return if (maybeSpace != null) "$name · $maybeSpace" else name
}

/**
 * Settings > Calendar > App passwords (docs/calendar.md §7.2): name, calendars, made and last used;
 * each can be revoked after a confirm, and "Connect a calendar app…" makes a new one.
 */
@Composable
fun AppPasswordsSection(viewModel: MainViewModel, defaultName: String) {
  val scope = rememberCoroutineScope()
  val mark = rememberCalendarMark(viewModel)
  // The chosen calendars' names as this app shows them; one it doesn't know any more is left out.
  var calendarNames by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
  LaunchedEffect(mark) {
    viewModel.access { plan(null) }.onSuccess { plan -> calendarNames = plan.calendars.associate { it.calendarId to connectName(it, defaultName, emptyMap()) } }
  }
  var version by remember { mutableStateOf(0) }
  var maybeTokens by remember { mutableStateOf<List<CalendarAccessToken>?>(null) }
  var isFailed by remember { mutableStateOf(false) }
  var isConnecting by remember { mutableStateOf(false) }
  var maybeRevoking by remember { mutableStateOf<CalendarAccessToken?>(null) }
  LaunchedEffect(version) {
    viewModel.access { list() }
      .onSuccess {
        maybeTokens = it
        isFailed = false
      }
      .onFailure { isFailed = true }
  }
  val dateFormat = remember { DateFormat.getDateInstance(DateFormat.MEDIUM) }
  SettingsGroup(R.string.calendar_app_passwords, maybeFooter = stringResource(R.string.calendar_app_passwords_footer)) {
    val tokens = maybeTokens
    when {
      tokens == null && isFailed -> row { shapes ->
        SettingsLinkRow(shapes, stringResource(R.string.calendar_app_passwords_failed), stringResource(R.string.retry), onClick = { version++ })
      }
      tokens == null -> row { shapes -> SettingsContentRow(shapes) { CircularProgressIndicator(Modifier.size(24.dp)) } }
      tokens.isEmpty() -> row { shapes -> SettingsContentRow(shapes) { Text(stringResource(R.string.calendar_app_passwords_empty)) } }
      else -> tokens.forEach { token ->
        row { shapes ->
          SettingsContentRow(shapes) {
            Row(verticalAlignment = Alignment.CenterVertically) {
              Column(Modifier.weight(1f)) {
                Text(token.name, style = MaterialTheme.typography.bodyLarge)
                val kind = stringResource(if (token.isLink) R.string.calendar_app_passwords_link else R.string.calendar_app_passwords_password)
                val chosen = token.reach.calendars
                val calendars = if (token.reach.isAllShared) {
                  stringResource(R.string.calendar_app_passwords_all_shared)
                } else {
                  pluralStringResource(R.plurals.calendar_app_passwords_calendars, chosen.size, chosen.size)
                }
                val names = if (token.reach.isAllShared) "" else chosen.mapNotNull(calendarNames::get).joinToString(", ")
                Text(listOf(kind, calendars, names).filter { it.isNotEmpty() }.joinToString(" · "), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                val made = stringResource(R.string.calendar_app_passwords_created, dateFormat.format(Date(token.createdAt)))
                val used = token.maybeLastUsedAt?.let { stringResource(R.string.calendar_app_passwords_last_used, dateFormat.format(Date(it))) }
                  ?: stringResource(R.string.calendar_app_passwords_never_used)
                Text("$made · $used", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
              }
              TextButton(onClick = { maybeRevoking = token }) { Text(stringResource(R.string.calendar_app_passwords_revoke)) }
            }
          }
        }
      }
    }
    row { shapes -> SettingsLinkRow(shapes, stringResource(R.string.calendar_connect_entry), onClick = { isConnecting = true }) }
  }
  maybeRevoking?.let { token ->
    AlertDialog(
      onDismissRequest = { maybeRevoking = null },
      title = { Text(stringResource(R.string.calendar_app_passwords_revoke_title, token.name)) },
      text = { Text(stringResource(R.string.calendar_app_passwords_revoke_text)) },
      confirmButton = {
        TextButton(onClick = {
          maybeRevoking = null
          scope.launch {
            viewModel.access { revoke(token.id) }
              .onSuccess { version++ }
              .onFailure { viewModel.showFailure(R.string.error_generic) }
          }
        }) { Text(stringResource(R.string.calendar_app_passwords_revoke)) }
      },
      dismissButton = { TextButton(onClick = { maybeRevoking = null }) { Text(stringResource(R.string.cancel)) } },
    )
  }
  if (isConnecting) {
    CalendarConnectDialog(viewModel, maybeCalendarId = null, defaultName = defaultName, spaceNames = emptyMap()) {
      isConnecting = false
      version++
    }
  }
}

/**
 * "Find a time" (docs/calendar.md §6.3): the invitees' and the user's busy times of [day] laid out
 * below the time rows, the working hours shaded and the chosen time outlined; a tap on a row or a
 * free time sets the start ([onPick], minutes after midnight). Re-read when the calendar mark moves:
 * the answer comes in then, no polling.
 */
@Composable
internal fun FindTimeSection(viewModel: MainViewModel, day: LocalDate, zone: String, chosen: MinuteSpan?, inviteeIds: List<String>, settings: CalendarSettings?, onPick: (Int) -> Unit) {
  var isOpen by remember { mutableStateOf(false) }
  TextButton(onClick = { isOpen = !isOpen }, modifier = Modifier.padding(horizontal = Spacing.s)) {
    Text(stringResource(R.string.calendar_find_time))
  }
  if (!isOpen || settings == null) return
  val mark = rememberCalendarMark(viewModel)
  var maybeDay by remember { mutableStateOf<FindTimeDay?>(null) }
  var names by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
  var myId by remember { mutableStateOf<String?>(null) }
  val length = chosen?.let { it.end - it.start } ?: 30
  LaunchedEffect(Unit) {
    viewModel.readChat { snapshot() }?.let { snapshot ->
      names = snapshot.users.associate { it.id to it.displayName }
      myId = snapshot.me.id
    }
  }
  LaunchedEffect(day, inviteeIds, length, mark, myId) {
    val me = myId ?: return@LaunchedEffect
    val people = (listOf(me) + inviteeIds.filter { it != me }).take(MAX_PEOPLE)
    viewModel.access { findTime(day.toString(), zone, people, settings, length) }.onSuccess { maybeDay = it }
  }
  val found = maybeDay ?: return
  val grid = found.grid
  Column(Modifier.padding(horizontal = Spacing.l), verticalArrangement = Arrangement.spacedBy(Spacing.xs)) {
    when {
      found.isLoading -> Text(stringResource(R.string.calendar_find_time_loading), style = MaterialTheme.typography.bodySmall, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
      found.isFailed -> Text(stringResource(R.string.calendar_find_time_failed), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
    }
    val span = (grid.toMinute - grid.fromMinute).coerceAtLeast(1)
    grid.rows.forEach { row ->
      val name = if (row.userId == myId) stringResource(R.string.calendar_find_time_you) else names[row.userId] ?: stringResource(R.string.calendar_notice_someone)
      val description = pluralStringResource(R.plurals.calendar_find_time_row, row.blocks.size, name, row.blocks.size)
      Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
        Text(name, style = MaterialTheme.typography.bodySmall, maxLines = 1, modifier = Modifier.width(88.dp))
        BoxWithConstraints(
          Modifier
            .weight(1f)
            .height(24.dp)
            .background(MaterialTheme.colorScheme.surfaceContainerHigh, RoundedCornerShape(6.dp))
            .semantics { contentDescription = description }
            .pointerInput(grid) {
              detectTapGestures { offset ->
                val minute = grid.fromMinute + (offset.x / size.width * span).toInt()
                onPick(snapped(minute))
              }
            },
        ) {
          val width = maxWidth
          fun at(minute: Int) = width * ((minute - grid.fromMinute).coerceIn(0, span).toFloat() / span)
          grid.maybeWorking?.let { hours ->
            Box(Modifier.offset(x = at(hours.start)).width(at(hours.end) - at(hours.start)).fillMaxHeight().background(MaterialTheme.colorScheme.primaryContainer))
          }
          row.blocks.forEach { block ->
            val color = when (block.kind) {
              "tentative" -> MaterialTheme.colorScheme.primary.copy(alpha = 0.45f)
              "out_of_office" -> MaterialTheme.colorScheme.outline
              else -> MaterialTheme.colorScheme.primary
            }
            Box(Modifier.offset(x = at(block.span.start)).width(at(block.span.end) - at(block.span.start)).fillMaxHeight().background(color))
          }
          chosen?.let { time ->
            Box(Modifier.offset(x = at(time.start)).width(at(time.end) - at(time.start)).fillMaxHeight().background(MaterialTheme.colorScheme.tertiary.copy(alpha = 0.35f)))
          }
        }
      }
    }
    val free = grid.freeStarts.take(MAX_FREE_CHOICES)
    Text(stringResource(if (free.isEmpty()) R.string.calendar_find_time_none_free else R.string.calendar_find_time_free), style = MaterialTheme.typography.bodySmall)
    FlowRow(horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
      free.forEach { start ->
        val text = "%02d:%02d".format(start / 60, start % 60)
        AssistChip(onClick = { onPick(start) }, label = { Text(text) })
      }
    }
  }
}

/** The start on the half hour nearest to [minute]. */
private fun snapped(minute: Int): Int = ((minute + 15) / 30 * 30).coerceIn(0, 24 * 60 - 30)

/** A call of the calendar dialogs off the main thread; a failure as a result, a cancellation goes on. */
internal suspend fun <T> MainViewModel.access(block: suspend CalendarAccessClient.() -> T): Result<T> =
  try {
    Result.success(withContext(Dispatchers.Default) { calendarAccess.block() })
  } catch (failure: CancellationException) {
    throw failure
  } catch (failure: Exception) {
    Result.failure(failure)
  }
