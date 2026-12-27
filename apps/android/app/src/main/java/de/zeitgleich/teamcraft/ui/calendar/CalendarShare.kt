package de.zeitgleich.teamcraft.ui.calendar

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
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
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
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
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSharing
import de.zeitgleich.teamcraft.core.SharedPerson
import de.zeitgleich.teamcraft.core.User
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.PersonAvatar
import de.zeitgleich.teamcraft.ui.screens.PEOPLE_SHOWN
import de.zeitgleich.teamcraft.ui.screens.PeoplePicker
import de.zeitgleich.teamcraft.ui.theme.DialogSystemBars
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject

/** The levels on offer, the weaker one first. */
private val LEVELS = listOf(CalendarSharing.LEVEL_READ, CalendarSharing.LEVEL_EDIT)

/**
 * "Share…" on one of the user's personal calendars (docs/calendar.md §5.4): who has access and at
 * which level, whether everyone in the team may add the calendar, and "Add people" as a second page
 * with the one people picker. Everything shown is what the core has; a change shows once it is
 * through, and a failure at the row it was made in.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CalendarShareDialog(viewModel: MainViewModel, calendar: CalendarInfo, defaultName: String, onDone: () -> Unit) {
  val scope = rememberCoroutineScope()
  val mark = rememberCalendarMark(viewModel)
  // `null` once the calendar is gone (deleted on another device).
  var maybeCalendar by remember { mutableStateOf<CalendarInfo?>(calendar) }
  var users by remember { mutableStateOf<Map<String, User>>(emptyMap()) }
  suspend fun read() {
    viewModel.readCalendar { calendars() }?.let { read -> maybeCalendar = read.firstOrNull { it.id == calendar.id && it.canManage } }
    viewModel.readChat { snapshot() }?.let { snapshot -> users = users + snapshot.users.associateBy { it.id } }
  }
  LaunchedEffect(mark) { read() }
  val sharing = maybeCalendar?.maybeOwnSharing ?: CalendarSharing()
  val change: suspend (List<JsonObject>) -> Int? = { commands ->
    // Read before the row stops waiting, so it doesn't go back to the old state in between.
    viewModel.runCalendarCommands(*commands.toTypedArray()).also { read() }
  }
  var isAdding by remember { mutableStateOf(false) }
  var picked by remember { mutableStateOf<List<User>>(emptyList()) }
  var level by remember { mutableStateOf(CalendarSharing.LEVEL_READ) }
  val adding = remember { RowChange(scope) }
  fun share() {
    val people = picked
    users = users + people.associateBy { it.id }
    adding.start(change, people.map { CalendarCommands.shareCalendar(calendar.id, it.id, level) }) { isAdding = false }
  }
  val haveAccess = sharing.people.filterNot { it.isThroughTeam }.map { it.userId }.toSet()
  // Who got access leaves the picked ones, also when somebody else failed.
  LaunchedEffect(haveAccess) { picked = picked.filterNot { it.id in haveAccess } }
  val canShare = maybeCalendar?.protection == CalendarInfo.PROTECTION_ENCRYPTED
  CalendarDialogPage(
    title = if (isAdding) stringResource(R.string.call_add_people) else stringResource(R.string.calendar_people_title, calendarName(maybeCalendar ?: calendar, defaultName)),
    isSubPage = isAdding,
    onBack = { if (isAdding) isAdding = false else onDone() },
    actions = {
      if (isAdding && canShare) {
        Button(onClick = ::share, enabled = picked.isNotEmpty() && !adding.isRunning, modifier = Modifier.padding(end = Spacing.s)) {
          if (adding.isRunning) SmallProgress() else Text(stringResource(R.string.calendar_people_share))
        }
      }
    },
  ) { padding ->
    when {
      // Shared with people or used in other apps, not both.
      !canShare -> Text(
        stringResource(if (maybeCalendar == null) R.string.calendar_people_gone else R.string.calendar_people_in_apps),
        modifier = Modifier.padding(padding).padding(Spacing.l),
      )
      isAdding -> AddPeople(
        viewModel = viewModel,
        picked = picked,
        excluded = haveAccess + setOfNotNull(viewModel.maybeMyUserId),
        level = level,
        adding = adding,
        onPick = { user -> picked = if (picked.any { it.id == user.id }) picked.filterNot { it.id == user.id } else picked + user },
        onLevel = { level = it },
        modifier = Modifier.padding(padding),
      )
      else -> Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(padding).navigationBarsPadding().padding(vertical = Spacing.s)) {
        FilledTonalButton(onClick = { isAdding = true }, modifier = Modifier.padding(horizontal = Spacing.l, vertical = Spacing.s)) {
          Icon(painterResource(R.drawable.ic_person_add), contentDescription = null, modifier = Modifier.size(18.dp))
          Text(stringResource(R.string.call_add_people), modifier = Modifier.padding(start = Spacing.s))
        }
        PeopleWithAccess(calendar.id, sharing, users, change)
        TeamAccess(calendar.id, sharing, change)
        HorizontalDivider(Modifier.padding(vertical = Spacing.s))
        NoteText(stringResource(R.string.calendar_people_hint), Modifier.padding(horizontal = Spacing.l, vertical = Spacing.s))
      }
    }
  }
}

/** The second page: the people picker, and the level they all get. */
@Composable
private fun AddPeople(
  viewModel: MainViewModel,
  picked: List<User>,
  excluded: Set<String>,
  level: String,
  adding: RowChange,
  onPick: (User) -> Unit,
  onLevel: (String) -> Unit,
  modifier: Modifier,
) {
  Column(modifier.fillMaxSize().imePadding()) {
    Row(Modifier.fillMaxWidth().padding(start = Spacing.l, end = Spacing.s), verticalAlignment = Alignment.CenterVertically) {
      val label = stringResource(R.string.calendar_people_level)
      Text(label, modifier = Modifier.weight(1f))
      LevelMenu(levelText(level), label, isEnabled = !adding.isRunning) { close ->
        LEVELS.forEach { option -> LevelItem(levelText(option), option == level) { close(); onLevel(option) } }
      }
    }
    FailureText(adding.maybeFailure, Modifier.padding(horizontal = Spacing.l))
    PeoplePicker(
      search = { query -> viewModel.readChat { searchPeople(query, PEOPLE_SHOWN) }?.filterNot { it.isGuest || it.isBot } },
      changes = viewModel.storeChanges.paced,
      picked = picked.map { it.id },
      onPick = onPick,
      excluded = excluded,
      isEnabled = !adding.isRunning,
      modifier = Modifier.weight(1f),
      contentPadding = PaddingValues(bottom = Spacing.xxl),
    )
  }
}

@Composable
private fun PeopleWithAccess(calendarId: String, sharing: CalendarSharing, users: Map<String, User>, change: suspend (List<JsonObject>) -> Int?) {
  if (sharing.people.isNotEmpty()) {
    SectionTitle(stringResource(R.string.calendar_people_access))
    sharing.people.forEach { person ->
      key(person.userId) { PersonRow(calendarId, person, users[person.userId], change) }
    }
  }
  val hasReaders = sharing.people.any { it.state != SharedPerson.WITHDRAWING }
  if (!hasReaders) return
  val (text, isRunning) = when (sharing.entries) {
    CalendarSharing.ENTRIES_SEALING -> R.string.calendar_people_sealing to true
    CalendarSharing.ENTRIES_WAITING -> R.string.calendar_people_entries_wait to false
    else -> return
  }
  Row(Modifier.padding(horizontal = Spacing.l, vertical = Spacing.s).semantics { liveRegion = LiveRegionMode.Polite }, verticalAlignment = Alignment.CenterVertically) {
    if (isRunning) SmallProgress(Modifier.padding(end = Spacing.s))
    NoteText(stringResource(text))
  }
}

/** Somebody with access: their level to change or take away, and below what their access waits for. */
@Composable
private fun PersonRow(calendarId: String, person: SharedPerson, maybeUser: User?, change: suspend (List<JsonObject>) -> Int?) {
  val scope = rememberCoroutineScope()
  val row = remember { RowChange(scope) }
  val name = maybeUser?.displayName ?: stringResource(R.string.calendar_notice_someone)
  val maybeNote = when {
    row.isRunning -> null
    person.state == SharedPerson.NO_DEVICE -> R.string.calendar_people_no_device
    person.state == SharedPerson.GRANTING -> R.string.calendar_people_granting
    person.state == SharedPerson.WITHDRAWING -> R.string.calendar_people_withdrawing
    person.isThroughTeam -> R.string.calendar_people_through_team
    else -> null
  }
  SharingRow(
    leading = { PersonAvatar(person.userId, name, maybeUser?.avatarHue) },
    title = name,
    maybeNote = maybeNote?.let { stringResource(it) },
    maybeFailure = row.maybeFailure,
  ) {
    when {
      row.isRunning -> SmallProgress(Modifier.padding(horizontal = Spacing.m))
      // Their level is the offer's; it is changed there.
      person.isThroughTeam -> Text(levelText(person.level), color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(end = Spacing.s))
      else -> LevelMenu(levelText(person.level), stringResource(R.string.calendar_people_level_of, name), isEnabled = person.state != SharedPerson.WITHDRAWING) { close ->
        LEVELS.forEach { option ->
          LevelItem(levelText(option), option == person.level) {
            close()
            if (option != person.level) row.start(change, listOf(CalendarCommands.shareCalendar(calendarId, person.userId, option)))
          }
        }
        HorizontalDivider()
        DropdownMenuItem(
          text = { Text(stringResource(R.string.calendar_people_team_end), color = MaterialTheme.colorScheme.error) },
          onClick = {
            close()
            row.start(change, listOf(CalendarCommands.withdrawShare(calendarId, person.userId)))
          },
        )
      }
    }
  }
}

/** Whether everyone in the team may add the calendar, and at which level; ending it asks first when people would lose it. */
@Composable
private fun TeamAccess(calendarId: String, sharing: CalendarSharing, change: suspend (List<JsonObject>) -> Int?) {
  val scope = rememberCoroutineScope()
  val row = remember { RowChange(scope) }
  var isConfirming by remember { mutableStateOf(false) }
  val maybeTeam = sharing.maybeTeam
  val joiners = sharing.people.count { it.isThroughTeam }
  val title = stringResource(R.string.calendar_people_team)
  val none = stringResource(R.string.calendar_people_level_none)
  SharingRow(
    leading = {
      Box(Modifier.size(40.dp), contentAlignment = Alignment.Center) {
        Icon(painterResource(R.drawable.ic_group), contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
      }
    },
    title = title,
    maybeNote = stringResource(if (maybeTeam?.isPending == true && !row.isRunning) R.string.calendar_people_team_waiting else R.string.calendar_people_team_hint),
    maybeFailure = row.maybeFailure,
  ) {
    if (row.isRunning) {
      SmallProgress(Modifier.padding(horizontal = Spacing.m))
    } else {
      LevelMenu(maybeTeam?.let { levelText(it.level) } ?: none, stringResource(R.string.calendar_people_level_of, title), isEnabled = true) { close ->
        LevelItem(none, maybeTeam == null) {
          close()
          when {
            maybeTeam == null -> Unit
            joiners > 0 -> isConfirming = true
            else -> row.start(change, listOf(CalendarCommands.endTeamOffer(calendarId)))
          }
        }
        LEVELS.forEach { option ->
          LevelItem(levelText(option), option == maybeTeam?.level) {
            close()
            if (option != maybeTeam?.level) row.start(change, listOf(CalendarCommands.offerToTeam(calendarId, option)))
          }
        }
      }
    }
  }
  if (isConfirming) {
    AlertDialog(
      onDismissRequest = { isConfirming = false },
      title = { Text(stringResource(R.string.calendar_people_team_end_title)) },
      text = { Text(pluralStringResource(R.plurals.calendar_people_team_end_question, joiners, joiners)) },
      confirmButton = {
        TextButton(onClick = {
          isConfirming = false
          row.start(change, listOf(CalendarCommands.endTeamOffer(calendarId)))
        }) { Text(stringResource(R.string.calendar_people_team_end), color = MaterialTheme.colorScheme.error) }
      },
      dismissButton = { TextButton(onClick = { isConfirming = false }) { Text(stringResource(R.string.cancel)) } },
    )
  }
}

/** "Remove calendar" on one somebody else shares: asks first, and stays open until it is gone. */
@Composable
fun LeaveCalendarDialog(viewModel: MainViewModel, calendarId: String, onDone: () -> Unit) {
  val scope = rememberCoroutineScope()
  val leaving = remember { RowChange(scope) }
  AlertDialog(
    onDismissRequest = onDone,
    title = { Text(stringResource(R.string.calendar_leave_question)) },
    text = {
      Column {
        Text(stringResource(R.string.calendar_leave_consequences))
        FailureText(leaving.maybeFailure)
      }
    },
    confirmButton = {
      TextButton(
        enabled = !leaving.isRunning,
        onClick = { leaving.start({ viewModel.runCalendarCommands(*it.toTypedArray()) }, listOf(CalendarCommands.leaveCalendar(calendarId)), onDone) },
      ) {
        if (leaving.isRunning) SmallProgress() else Text(stringResource(R.string.calendar_leave), color = MaterialTheme.colorScheme.error)
      }
    },
    dismissButton = { TextButton(onClick = onDone) { Text(stringResource(R.string.cancel)) } },
  )
}

/** One change on its way from a row: running, then done or failed with its text. */
@Stable
internal class RowChange(private val scope: CoroutineScope) {
  var isRunning by mutableStateOf(false)
    private set
  var maybeFailure by mutableStateOf<Int?>(null)
    private set

  fun <T> start(change: suspend (T) -> Int?, input: T, onSuccess: () -> Unit = {}) {
    if (isRunning) return
    isRunning = true
    maybeFailure = null
    scope.launch {
      try {
        maybeFailure = change(input)
      } finally {
        isRunning = false
      }
      if (maybeFailure == null) onSuccess()
    }
  }
}

/** A full-screen page of the calendar's sharing dialogs. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun CalendarDialogPage(
  title: String,
  isSubPage: Boolean = false,
  onBack: () -> Unit,
  actions: @Composable () -> Unit = {},
  content: @Composable (PaddingValues) -> Unit,
) {
  Dialog(onDismissRequest = onBack, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
    DialogSystemBars()
    BackHandler(onBack = onBack)
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
      Scaffold(
        topBar = {
          TopAppBar(
            navigationIcon = {
              IconButton(onClick = onBack) {
                if (isSubPage) {
                  Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.back))
                } else {
                  Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.close))
                }
              }
            },
            title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            actions = { actions() },
          )
        },
        content = content,
      )
    }
  }
}

/** A person (or everyone) with their control at the end, a note and a failure below the name. */
@Composable
internal fun SharingRow(leading: @Composable () -> Unit, title: String, maybeNote: String?, maybeFailure: Int?, trailing: @Composable () -> Unit) {
  Row(Modifier.fillMaxWidth().heightIn(min = 64.dp).padding(start = Spacing.l, end = Spacing.s, top = Spacing.xs, bottom = Spacing.xs), verticalAlignment = Alignment.CenterVertically) {
    leading()
    Column(Modifier.weight(1f).padding(horizontal = Spacing.m)) {
      Text(title, maxLines = 2, overflow = TextOverflow.Ellipsis)
      maybeNote?.let { NoteText(it) }
      FailureText(maybeFailure)
    }
    trailing()
  }
}

/** The level that stands, opening the choices. */
@Composable
private fun LevelMenu(shown: String, label: String, isEnabled: Boolean, choices: @Composable (close: () -> Unit) -> Unit) {
  var isOpen by remember { mutableStateOf(false) }
  Box {
    TextButton(onClick = { isOpen = true }, enabled = isEnabled, modifier = Modifier.semantics { contentDescription = "$label: $shown" }) {
      Text(shown)
      Icon(Icons.Filled.ArrowDropDown, contentDescription = null, modifier = Modifier.size(20.dp))
    }
    DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) { choices { isOpen = false } }
  }
}

@Composable
private fun LevelItem(text: String, isChosen: Boolean, onClick: () -> Unit) {
  DropdownMenuItem(
    text = { Text(text) },
    trailingIcon = { if (isChosen) Icon(Icons.Filled.Check, contentDescription = stringResource(R.string.calendar_view_current)) },
    onClick = onClick,
  )
}

@Composable
internal fun levelText(level: String): String =
  stringResource(if (level == CalendarSharing.LEVEL_EDIT) R.string.calendar_people_level_edit else R.string.calendar_people_level_read)

@Composable
internal fun NoteText(text: String, modifier: Modifier = Modifier) {
  Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = modifier)
}

@Composable
internal fun FailureText(maybeFailure: Int?, modifier: Modifier = Modifier) {
  val failure = maybeFailure ?: return
  Text(
    stringResource(failure),
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.error,
    modifier = modifier.semantics { liveRegion = LiveRegionMode.Polite },
  )
}

@Composable
internal fun SmallProgress(modifier: Modifier = Modifier) {
  val label = stringResource(R.string.calendar_sharing_running)
  CircularProgressIndicator(modifier.size(18.dp).semantics { contentDescription = label }, strokeWidth = 2.dp)
}

@Composable
private fun SectionTitle(text: String) {
  Text(
    text,
    style = MaterialTheme.typography.labelLarge,
    color = MaterialTheme.colorScheme.primary,
    modifier = Modifier.padding(start = Spacing.l, end = Spacing.l, top = Spacing.m, bottom = Spacing.xs).semantics { heading() },
  )
}
