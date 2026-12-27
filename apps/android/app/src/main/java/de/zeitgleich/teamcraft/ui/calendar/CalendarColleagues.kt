package de.zeitgleich.teamcraft.ui.calendar

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.ColleagueBlock
import de.zeitgleich.teamcraft.core.ColleagueCalendar
import de.zeitgleich.teamcraft.core.ColleagueCalendars
import de.zeitgleich.teamcraft.core.MAX_COLLEAGUES
import de.zeitgleich.teamcraft.core.colleagueIds
import de.zeitgleich.teamcraft.core.withColleague
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.screens.PEOPLE_SHOWN
import de.zeitgleich.teamcraft.ui.screens.PeoplePicker
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.time.LocalDate
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

/*
 * Colleagues' calendars (docs/calendar.md §6.3): a member opens other people's calendars next to
 * their own and sees when they are busy, never what they do. The day view gives each shown person a
 * column, three days and the week lay their blocks under the user's events in the person's colour,
 * the month marks their busy days. The list of opened people is in the synced settings; the blocks
 * come from the core (`colleague_calendars_json`), read again when the range or the calendar mark
 * moves (the server's answer moves it). No polling.
 */

/** The people's names by ID, for labels; read once per screen. */
@Composable
fun rememberPeopleNames(viewModel: MainViewModel): Map<String, String> {
  var names by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
  LaunchedEffect(Unit) {
    viewModel.readChat { snapshot() }?.let { snapshot -> names = snapshot.users.associate { it.id to it.displayName } }
  }
  return names
}

/** [calendars] with the names of the people who share theirs with the user. */
suspend fun MainViewModel.withOwnerNames(calendars: List<CalendarInfo>): List<CalendarInfo> {
  if (calendars.none { it.isSharedWithMe }) return calendars
  val names = readChat { snapshot() }?.users.orEmpty().associate { it.id to it.displayName }
  return calendars.map { calendar -> calendar.copy(maybeOwnerName = calendar.maybeOwnerId?.let(names::get)) }
}

/** The quiet line above the views: looking up, busy times switched off on this server, or failed. */
@Composable
fun ColleaguesNotice(colleagues: ColleagueCalendars?) {
  val found = colleagues ?: return
  val (text, isError) = when (found.maybeNotice) {
    null -> if (found.isLoading && found.shown.isNotEmpty()) R.string.calendar_find_time_loading to false else return
    "busy_times_off" -> R.string.calendar_colleagues_off to false
    // Guests have no list to open people from.
    "not_for_guests" -> return
    else -> R.string.calendar_colleagues_failed to true
  }
  Text(
    stringResource(text),
    style = MaterialTheme.typography.bodySmall,
    color = if (isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.padding(horizontal = Spacing.l, vertical = Spacing.xs).semantics { liveRegion = LiveRegionMode.Polite },
  )
}

/** The shown people's blocks of [day] under the user's events, in a column [width] wide. */
@Composable
fun ColleagueOverlay(colleagues: ColleagueCalendars?, day: LocalDate, width: Dp, names: Map<String, String>) {
  val found = colleagues ?: return
  val blocks = found.overlay.firstOrNull { it.day == day.toString() }?.blocks.orEmpty()
  blocks.forEach { block ->
    val person = found.people.getOrNull(block.person) ?: return@forEach
    BusyBlockBox(block, person, names[person.userId], width, isStrong = false)
  }
}

/** One person's own column of [day] (day view). */
@Composable
fun ColleagueDayColumn(person: ColleagueCalendar, day: LocalDate, name: String?, modifier: Modifier) {
  val blocks = person.days.firstOrNull { it.day == day.toString() }?.blocks.orEmpty()
  val shownName = name ?: stringResource(R.string.calendar_notice_someone)
  val description = pluralStringResource(R.plurals.calendar_colleague_day, blocks.size, shownName, blocks.size)
  BoxWithConstraints(modifier.height(HOUR_HEIGHT * 24).semantics { contentDescription = description }) {
    val width = maxWidth
    blocks.forEach { block -> BusyBlockBox(block, person, name, width, isStrong = true) }
  }
}

/** The head of a person's column (day view): their name next to a dot in their colour. */
@Composable
fun ColleagueHead(person: ColleagueCalendar, name: String?, modifier: Modifier) {
  Row(modifier.padding(vertical = Spacing.xs, horizontal = 2.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
    Box(Modifier.size(8.dp).clip(CircleShape).background(colorOf(person.color)))
    Text(name ?: stringResource(R.string.calendar_notice_someone), style = MaterialTheme.typography.labelSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
  }
}

/** Small marks in the colours of the people busy on [day] (month view). */
@Composable
fun ColleagueMonthMarks(colleagues: ColleagueCalendars?, day: LocalDate) {
  val found = colleagues ?: return
  val people = found.overlay.firstOrNull { it.day == day.toString() }?.blocks.orEmpty().map { it.person }.distinct()
  if (people.isEmpty()) return
  Row(horizontalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.clearAndSetSemantics {}) {
    people.take(4).forEach { index ->
      val person = found.people.getOrNull(index) ?: return@forEach
      Box(Modifier.size(5.dp).clip(RoundedCornerShape(1.dp)).background(colorOf(person.color)))
    }
  }
}

/** What a month cell says about the people busy that day, for its description. */
@Composable
fun colleagueMonthText(colleagues: ColleagueCalendars?, day: LocalDate, names: Map<String, String>): String? {
  val found = colleagues ?: return null
  val blocks = found.overlay.firstOrNull { it.day == day.toString() }?.blocks.orEmpty()
  if (blocks.isEmpty()) return null
  return blocks.map { block -> blockLabel(block, found.people.getOrNull(block.person)?.let { names[it.userId] }) }.joinToString(", ")
}

/** A busy block placed like an event, in the person's colour: hatched-light when tentative, stronger when out of office. */
@Composable
private fun BusyBlockBox(block: ColleagueBlock, person: ColleagueCalendar, name: String?, width: Dp, isStrong: Boolean) {
  val color = colorOf(person.color)
  val label = blockLabel(block, name)
  val columnWidth = width / block.columns.coerceAtLeast(1)
  val top = HOUR_HEIGHT * (block.startMinute / 60f)
  val height = (HOUR_HEIGHT * ((block.endMinute - block.startMinute) / 60f)).coerceAtLeast(6.dp)
  val alpha = when (block.kind) {
    "tentative" -> if (isStrong) 0.14f else 0.08f
    "out_of_office" -> if (isStrong) 0.36f else 0.24f
    else -> if (isStrong) 0.26f else 0.14f
  }
  Row(
    Modifier
      .offset(x = columnWidth * block.column, y = top)
      .width(columnWidth * block.span.coerceAtLeast(1))
      .height(height)
      .padding(1.dp)
      .clip(RoundedCornerShape(4.dp))
      .background(color.copy(alpha = alpha))
      .then(if (block.kind == "tentative") Modifier.border(1.dp, color.copy(alpha = 0.5f), RoundedCornerShape(4.dp)) else Modifier)
      .clearAndSetSemantics { contentDescription = label },
  ) {
    Box(Modifier.width(3.dp).fillMaxSize().background(color))
  }
}

/** "Anna: busy, 10:00 to 11:00". */
@Composable
private fun blockLabel(block: ColleagueBlock, name: String?): String {
  val format = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
  fun clock(minute: Int): String = format.format(LocalTime.of((minute / 60) % 24, minute % 60))
  val kind = stringResource(
    when (block.kind) {
      "tentative" -> R.string.calendar_colleague_tentative
      "out_of_office" -> R.string.calendar_colleague_away
      else -> R.string.calendar_colleague_busy
    },
  )
  return stringResource(R.string.calendar_colleague_block, name ?: stringResource(R.string.calendar_notice_someone), kind, clock(block.startMinute), clock(block.endMinute))
}

/**
 * The opened people in the drawer: a check box in the person's colour to show or hide them, a
 * button to remove them, and "Open a colleague's calendar…" with the one people picker. Members only.
 */
@Composable
fun ColleaguesDrawerSection(viewModel: MainViewModel, maybeSettings: CalendarSettings?) {
  val scope = rememberCoroutineScope()
  val settings = maybeSettings ?: return
  var isGuest by remember { mutableStateOf(true) }
  var names by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
  LaunchedEffect(settings.colleagueIds) {
    viewModel.readChat { snapshot() }?.let { snapshot ->
      isGuest = snapshot.me.isGuest
      names = snapshot.users.associate { it.id to it.displayName }
    }
  }
  if (isGuest) return
  var isPicking by remember { mutableStateOf(false) }
  val change: (String, String) -> Unit = { userId, kind ->
    scope.launch { viewModel.calendarCommand(CalendarCommands.setSettings(settings.withColleague(userId, kind))) }
  }
  Text(
    stringResource(R.string.calendar_colleagues),
    style = MaterialTheme.typography.labelLarge,
    color = MaterialTheme.colorScheme.primary,
    modifier = Modifier.padding(horizontal = Spacing.xl, vertical = Spacing.s).semantics { heading() },
  )
  val looks = colleagueLooks(settings)
  val hidden = looks.filter { it.second }.map { it.first }.toSet()
  val colors = looks.associate { it.first to it.third }
  settings.colleagueIds.forEach { userId ->
    val name = names[userId] ?: stringResource(R.string.calendar_notice_someone)
    val isShown = userId !in hidden
    Row(
      Modifier
        .fillMaxWidth()
        .toggleable(value = isShown, role = Role.Checkbox) { change(userId, if (it) "show" else "hide") }
        .padding(start = Spacing.l, end = Spacing.s),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Checkbox(checked = isShown, onCheckedChange = null)
      Box(Modifier.padding(horizontal = Spacing.s).size(12.dp).clip(CircleShape).background(colorOf(colors[userId])))
      Text(name, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
      IconButton(onClick = { change(userId, "remove") }) {
        Icon(painterResource(R.drawable.ic_close), contentDescription = stringResource(R.string.calendar_colleague_remove, name))
      }
    }
  }
  TextButton(onClick = { isPicking = true }, modifier = Modifier.padding(horizontal = Spacing.l)) {
    Text(stringResource(R.string.calendar_colleagues_open))
  }
  if (isPicking) {
    OpenColleaguesDialog(viewModel, settings) { isPicking = false }
  }
}

/** "Open a colleague's calendar": the one people picker; the people picked are opened together. */
@Composable
private fun OpenColleaguesDialog(viewModel: MainViewModel, settings: CalendarSettings, onDone: () -> Unit) {
  val scope = rememberCoroutineScope()
  var picked by remember { mutableStateOf<List<String>>(emptyList()) }
  val opened = settings.colleagueIds
  val isOverLimit = opened.size + picked.size > MAX_COLLEAGUES
  AlertDialog(
    onDismissRequest = onDone,
    title = { Text(stringResource(R.string.calendar_colleagues_dialog)) },
    text = {
      Column(verticalArrangement = Arrangement.spacedBy(Spacing.s)) {
        PeoplePicker(
          search = { query -> viewModel.readChat { searchPeople(query, PEOPLE_SHOWN) }?.filterNot { it.isGuest || it.isBot } },
          changes = viewModel.storeChanges.paced,
          picked = picked,
          onPick = { user -> picked = if (user.id in picked) picked - user.id else picked + user.id },
          excluded = opened.toSet() + setOfNotNull(viewModel.maybeMyUserId),
          modifier = Modifier.heightIn(max = 320.dp),
        )
        if (isOverLimit) {
          Text(
            pluralStringResource(R.plurals.calendar_colleagues_limit, MAX_COLLEAGUES, MAX_COLLEAGUES),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
          )
        }
        Text(stringResource(R.string.calendar_colleagues_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
      }
    },
    confirmButton = {
      TextButton(
        enabled = picked.isNotEmpty() && !isOverLimit,
        onClick = {
          val next = picked.fold(settings) { current, userId -> current.withColleague(userId, "open") }
          scope.launch { viewModel.calendarCommand(CalendarCommands.setSettings(next)) }
          onDone()
        },
      ) { Text(stringResource(R.string.calendar_colleagues_confirm)) }
    },
    dismissButton = { TextButton(onClick = onDone) { Text(stringResource(R.string.cancel)) } },
  )
}

/** Each opened person as (ID, is hidden, colour). */
private fun colleagueLooks(settings: CalendarSettings): List<Triple<String, Boolean, String?>> =
  (settings.json["colleagues"] as? JsonArray).orEmpty()
    .mapNotNull { it as? JsonObject }
    .mapNotNull { look ->
      val userId = (look["user_id"] as? JsonPrimitive)?.content ?: return@mapNotNull null
      Triple(userId, (look["is_hidden"] as? JsonPrimitive)?.content == "true", (look["color"] as? JsonPrimitive)?.content)
    }
