package de.zeitgleich.teamcraft.ui.calendar

import android.text.format.DateUtils
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarRange
import de.zeitgleich.teamcraft.core.ColleagueCalendars
import de.zeitgleich.teamcraft.core.EntryRef
import de.zeitgleich.teamcraft.core.Occurrence
import de.zeitgleich.teamcraft.core.WriteState
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.delay
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle
import java.util.Locale

/** One hour of the time grid. */
internal val HOUR_HEIGHT = 56.dp
private val TIME_GUTTER = 48.dp
private val MONTH_CHIP_HEIGHT = 18.dp

/** What the views do with a tap: open an entry, check a task off, create at a time, open a day. */
class CalendarActions(
  val onOpen: (Occurrence) -> Unit,
  /** Joins a meeting linked to an occurrence (§6.1). */
  val onJoin: (String) -> Unit = {},
  val onToggleDone: (Occurrence) -> Unit,
  val onCreateAt: (LocalDateTime, Boolean) -> Unit,
  val onOpenDay: (LocalDate) -> Unit,
  val onRetry: (Occurrence) -> Unit,
  val onDiscard: (Occurrence) -> Unit,
)

/** The agenda (§10.1): the range's occurrences by day, soonest first, with a heading per day. */
@Composable
fun AgendaList(
  range: CalendarRange?,
  calendars: Map<String, CalendarInfo>,
  defaultName: String,
  zone: ZoneId,
  actions: CalendarActions,
  contentPadding: PaddingValues,
  onLater: () -> Unit,
) {
  val byDay = remember(range, zone) {
    range?.occurrences.orEmpty().filterNot { it.isCancelled }.distinctBy(::occurrenceKey)
      .groupBy { dayOf(it, zone) }.toSortedMap()
  }
  LazyColumn(Modifier.fillMaxSize(), contentPadding = contentPadding) {
    if (range != null && byDay.isEmpty()) {
      item { EmptyHint(stringResource(R.string.calendar_agenda_empty)) }
    }
    byDay.forEach { (day, occurrences) ->
      item(key = "day-$day") { DayHeading(day) }
      items(occurrences, key = ::occurrenceKey) { occurrence ->
        OccurrenceRow(occurrence, calendars, defaultName, zone, actions)
      }
    }
    if (range != null) {
      item(key = "later") {
        TextButton(onClick = onLater, modifier = Modifier.fillMaxWidth().padding(Spacing.l)) { Text(stringResource(R.string.calendar_agenda_later)) }
      }
    }
  }
}

/** The Tasks list (§4.3): overdue, today, upcoming, no date, done. */
@Composable
fun TasksList(
  maybeTasks: List<Occurrence>?,
  calendars: Map<String, CalendarInfo>,
  defaultName: String,
  zone: ZoneId,
  actions: CalendarActions,
  contentPadding: PaddingValues,
) {
  val groups = remember(maybeTasks, zone) { maybeTasks?.let { taskGroups(it, LocalDate.now(zone), zone) } }
  LazyColumn(Modifier.fillMaxSize(), contentPadding = contentPadding) {
    if (groups != null && groups.all { it.second.isEmpty() }) item { EmptyHint(stringResource(R.string.calendar_tasks_empty)) }
    groups?.forEach { (label, tasks) ->
      if (tasks.isNotEmpty()) {
        item(key = "group-$label") { SectionHeading(stringResource(label)) }
        items(tasks, key = ::occurrenceKey) { task ->
          OccurrenceRow(task, calendars, defaultName, zone, actions)
        }
      }
    }
  }
}

/** The groups of the Tasks list, each soonest first; done ones last. */
fun taskGroups(tasks: List<Occurrence>, today: LocalDate, zone: ZoneId): List<Pair<Int, List<Occurrence>>> {
  val (done, open) = tasks.distinctBy(::occurrenceKey).partition { it.isDone }
  val (dated, undated) = open.partition { it.startsAtMs != 0L }
  val sorted = dated.sortedBy { it.startsAtMs }
  return listOf(
    R.string.calendar_tasks_overdue to sorted.filter { dayOf(it, zone) < today },
    R.string.calendar_tasks_today to sorted.filter { dayOf(it, zone) == today },
    R.string.calendar_tasks_upcoming to sorted.filter { dayOf(it, zone) > today },
    R.string.calendar_tasks_no_date to undated.sortedBy { it.title.lowercase() },
    R.string.calendar_tasks_done to done.sortedByDescending { it.startsAtMs },
  )
}

/**
 * A lazy list key for an occurrence. The entry alone isn't unique: the occurrences of a series
 * share it (only a changed occurrence has a recurrence key), so the start is part of it. A
 * LazyColumn throws on a key it has seen, so the lists also drop exact repeats by this key.
 */
fun occurrenceKey(occurrence: Occurrence): String =
  "${occurrence.entry.calendarId}/${occurrence.entry.eventId}/${occurrence.entry.maybeRecurrenceKey}/${occurrence.startsAtMs}"

/** The day an occurrence starts on, as the viewer sees it; all-day ones by their date. */
fun dayOf(occurrence: Occurrence, zone: ZoneId): LocalDate =
  occurrence.firstDay.takeIf { it.isNotEmpty() }?.let { runCatching { LocalDate.parse(it) }.getOrNull() }
    ?: Instant.ofEpochMilli(occurrence.startsAtMs).atZone(zone).toLocalDate()

/** The days an occurrence covers in [zone] (an end at midnight belongs to the day before). */
fun daysOf(occurrence: Occurrence, zone: ZoneId): ClosedRange<LocalDate> {
  val first = dayOf(occurrence, zone)
  val last = occurrence.lastDay.takeIf { it.isNotEmpty() }?.let { runCatching { LocalDate.parse(it) }.getOrNull() }
    ?: Instant.ofEpochMilli((occurrence.endsAtMs - 1).coerceAtLeast(occurrence.startsAtMs)).atZone(zone).toLocalDate()
  return first..maxOf(first, last)
}

@Composable
private fun DayHeading(day: LocalDate) {
  val context = LocalContext.current
  val isToday = day == LocalDate.now()
  val text = DateUtils.formatDateTime(
    context,
    day.atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli(),
    DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_WEEKDAY or DateUtils.FORMAT_ABBREV_MONTH,
  )
  SectionHeading(if (isToday) stringResource(R.string.calendar_today_heading, text) else text, isAccent = isToday)
}

@Composable
private fun SectionHeading(text: String, isAccent: Boolean = false) {
  Text(
    text,
    style = MaterialTheme.typography.titleSmall,
    color = if (isAccent) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier
      .fillMaxWidth()
      .background(MaterialTheme.colorScheme.background)
      .padding(start = Spacing.l, end = Spacing.l, top = Spacing.l, bottom = Spacing.xs)
      .semantics { heading() },
  )
}

@Composable
private fun EmptyHint(text: String) {
  Text(
    text,
    style = MaterialTheme.typography.bodyLarge,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.fillMaxWidth().padding(Spacing.xxl),
  )
}

/**
 * A row of the agenda and the Tasks list: the calendar's colour, the time, the title (struck through
 * when done or cancelled), the location and calendar, and the marks: pending, failed with Retry and
 * Discard, and the author marks (§10.1, never hidden for a mark).
 */
@Composable
fun OccurrenceRow(occurrence: Occurrence, calendars: Map<String, CalendarInfo>, defaultName: String, zone: ZoneId, actions: CalendarActions) {
  val color = colorOf(occurrenceColor(occurrence, calendars))
  val time = timeText(occurrence, zone)
  val calendar = calendarLabel(calendars[occurrence.entry.calendarId], defaultName)
  val marks = markTexts(occurrence)
  Row(
    Modifier
      .fillMaxWidth()
      .clickable(role = Role.Button) { actions.onOpen(occurrence) }
      .padding(horizontal = Spacing.l, vertical = Spacing.s),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(Spacing.m),
  ) {
    if (occurrence.isTask) {
      val label = stringResource(if (occurrence.isDone) R.string.calendar_task_undo else R.string.calendar_task_done, occurrence.title)
      Checkbox(
        checked = occurrence.isDone,
        onCheckedChange = { actions.onToggleDone(occurrence) },
        modifier = Modifier.semantics { contentDescription = label },
      )
    } else {
      Box(Modifier.width(4.dp).height(40.dp).clip(RoundedCornerShape(2.dp)).background(color))
    }
    Column(Modifier.weight(1f)) {
      Text(
        occurrence.title.ifBlank { stringResource(R.string.calendar_untitled) },
        style = MaterialTheme.typography.bodyLarge,
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
        textDecoration = if (occurrence.isDone || occurrence.isCancelled) TextDecoration.LineThrough else null,
      )
      Text(
        listOfNotNull(time, occurrence.maybeLocation?.takeIf { it.isNotBlank() }, calendar).joinToString(" · "),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
      )
      marks.forEach { mark -> MarkLine(mark) }
    }
    if (occurrence.isRecurring) {
      Icon(painterResource(R.drawable.ic_repeat), contentDescription = stringResource(R.string.calendar_mark_repeats), modifier = Modifier.size(16.dp))
    }
    val maybeMeetingId = occurrence.maybeMeetingId
    if (maybeMeetingId != null && canJoin(occurrence.startsAtMs, occurrence.endsAtMs, System.currentTimeMillis())) {
      TextButton(onClick = { actions.onJoin(maybeMeetingId) }) { Text(stringResource(R.string.calendar_join)) }
    } else if (occurrence.hasMeeting) {
      Icon(painterResource(R.drawable.ic_videocam), contentDescription = stringResource(R.string.calendar_mark_not_e2ee), modifier = Modifier.size(16.dp))
    }
  }
  if (occurrence.writeState.isFailed) {
    Row(Modifier.padding(start = 56.dp), horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
      TextButton(onClick = { actions.onRetry(occurrence) }) { Text(stringResource(R.string.calendar_write_retry)) }
      TextButton(onClick = { actions.onDiscard(occurrence) }) { Text(stringResource(R.string.calendar_write_discard)) }
    }
  }
}

/** A mark under an entry: what it says and whether it is a warning. */
class EntryMark(val text: Int, val isWarning: Boolean)

/** The marks of an occurrence (§10.1): its write state, who wrote it, an unanswered invitation, a meeting's missing encryption (§5.3). */
fun markTexts(occurrence: Occurrence): List<EntryMark> = listOfNotNull(
  when {
    occurrence.writeState.isFailed -> EntryMark(failureText(occurrence.writeState.maybeReason), isWarning = true)
    occurrence.writeState.state == WriteState.NEEDS_CONFIRMATION -> EntryMark(R.string.calendar_mark_needs_confirmation, isWarning = false)
    occurrence.writeState.isPending -> EntryMark(R.string.calendar_mark_pending, isWarning = false)
    else -> null
  },
  authorMark(occurrence.author),
  EntryMark(R.string.calendar_mark_unanswered, isWarning = false).takeIf {
    occurrence.maybeInvitation?.answer == de.zeitgleich.teamcraft.core.Invitation.ANSWER_NEEDS_ACTION
  },
  EntryMark(R.string.calendar_mark_not_e2ee, isWarning = false).takeIf { occurrence.hasMeeting },
)

fun authorMark(author: String): EntryMark? = when (author) {
  Occurrence.AUTHOR_VERIFIED -> null
  Occurrence.AUTHOR_UNSIGNED -> EntryMark(R.string.calendar_mark_unsigned, isWarning = false)
  Occurrence.AUTHOR_UNVERIFIABLE -> EntryMark(R.string.calendar_mark_unverifiable, isWarning = false)
  Occurrence.AUTHOR_SUSPICIOUS -> EntryMark(R.string.calendar_mark_suspicious, isWarning = true)
  else -> EntryMark(R.string.calendar_mark_unverifiable, isWarning = false)
}

private fun failureText(maybeReason: String?): Int = when (maybeReason) {
  "not_allowed" -> R.string.calendar_failed_not_allowed
  "calendar_gone" -> R.string.calendar_failed_gone
  "archived" -> R.string.calendar_failed_archived
  "too_large" -> R.string.calendar_failed_too_large
  "full" -> R.string.calendar_failed_full
  "no_keys" -> R.string.calendar_failed_no_keys
  else -> R.string.calendar_failed_refused
}

@Composable
fun MarkLine(mark: EntryMark) {
  Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Spacing.xs)) {
    Icon(
      painterResource(if (mark.isWarning) R.drawable.ic_warning else R.drawable.ic_schedule),
      contentDescription = null,
      tint = if (mark.isWarning) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.size(14.dp),
    )
    Text(
      stringResource(mark.text),
      style = MaterialTheme.typography.labelSmall,
      color = if (mark.isWarning) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
    )
  }
}

/** "All day", "09:00 – 10:30", a task's "Due 17:00" or nothing for a task without a date. */
@Composable
fun timeText(occurrence: Occurrence, zone: ZoneId): String? {
  val format = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
  return when {
    occurrence.isTask && occurrence.startsAtMs == 0L -> null
    occurrence.isAllDay -> stringResource(R.string.calendar_all_day)
    occurrence.isTask -> stringResource(R.string.calendar_due_at, format.format(Instant.ofEpochMilli(occurrence.startsAtMs).atZone(zone)))
    else -> stringResource(
      R.string.calendar_time_range,
      format.format(Instant.ofEpochMilli(occurrence.startsAtMs).atZone(zone)),
      format.format(Instant.ofEpochMilli(occurrence.endsAtMs).atZone(zone)),
    )
  }
}

@Composable
fun colorOf(maybeHex: String?): Color = parseHexColor(maybeHex)?.let { Color(it) } ?: MaterialTheme.colorScheme.primary

/**
 * Day columns with a time grid (day, three days, week): all-day rows on top, timed occurrences
 * placed side by side as the core laid them out, working hours first in view, a line at now in
 * today's column, and a tap on empty time creating an event there.
 */
@Composable
fun DayGrid(
  days: List<LocalDate>,
  range: CalendarRange?,
  calendars: Map<String, CalendarInfo>,
  zone: ZoneId,
  workStartMinute: Int,
  actions: CalendarActions,
  bottomPadding: Dp,
  colleagues: ColleagueCalendars? = null,
  names: Map<String, String> = emptyMap(),
  isDayView: Boolean = false,
) {
  val columns = remember(range, days) { days.map { day -> range?.days?.firstOrNull { it.day == day.toString() } } }
  // The day view gives each shown colleague a column of their own; the other views lay their blocks under the events (§6.3).
  val people = if (isDayView) colleagues?.shown?.map { it.value }.orEmpty() else emptyList()
  val occurrences = range?.occurrences.orEmpty()
  val locale = Locale.getDefault()
  val today = LocalDate.now(zone)
  Column(Modifier.fillMaxSize()) {
    Row(Modifier.fillMaxWidth().padding(start = TIME_GUTTER)) {
      days.forEach { day ->
        val isToday = day == today
        Column(
          Modifier.weight(1f).clickable(role = Role.Button) { actions.onOpenDay(day) }.padding(vertical = Spacing.xs),
          horizontalAlignment = Alignment.CenterHorizontally,
        ) {
          Text(day.dayOfWeek.getDisplayName(TextStyle.SHORT, locale), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
          Box(
            Modifier.size(32.dp).clip(CircleShape).background(if (isToday) MaterialTheme.colorScheme.primary else Color.Transparent),
            contentAlignment = Alignment.Center,
          ) {
            Text(
              day.dayOfMonth.toString(),
              style = MaterialTheme.typography.titleMedium,
              color = if (isToday) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurface,
            )
          }
        }
      }
      people.forEach { person -> ColleagueHead(person, names[person.userId], Modifier.weight(1f)) }
    }
    // All-day entries and dated tasks of each day.
    if (columns.any { it?.allDay?.isNotEmpty() == true }) {
      Row(Modifier.fillMaxWidth().padding(start = TIME_GUTTER, bottom = Spacing.xs)) {
        columns.forEach { column ->
          Column(Modifier.weight(1f).padding(horizontal = 1.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            column?.allDay.orEmpty().mapNotNull(occurrences::getOrNull).forEach { occurrence ->
              EventBlock(occurrence, calendars, zone, actions, Modifier.fillMaxWidth().height(22.dp), isCompact = true)
            }
          }
        }
        people.forEach { _ -> Spacer(Modifier.weight(1f)) }
      }
    }
    HorizontalDivider()
    val scroll = rememberScrollState()
    val density = LocalDensity.current
    LaunchedEffect(Unit) {
      // Working hours first in view, or now when it is later (§10.1).
      val nowMinute = LocalTime.now(zone).let { it.hour * 60 + it.minute }
      val firstMinute = if (days.contains(today) && nowMinute > workStartMinute + 180) nowMinute - 60 else workStartMinute
      scroll.scrollTo(with(density) { (HOUR_HEIGHT * (firstMinute / 60f)).roundToPx() })
    }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    // The line at now moves each minute while the grid shows.
    LaunchedEffect(Unit) {
      while (true) {
        delay(60_000L - System.currentTimeMillis() % 60_000L)
        nowMs = System.currentTimeMillis()
      }
    }
    Row(Modifier.fillMaxSize().verticalScroll(scroll).padding(bottom = bottomPadding)) {
      Column(Modifier.width(TIME_GUTTER)) {
        val format = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
        (0 until 24).forEach { hour ->
          Box(Modifier.height(HOUR_HEIGHT).fillMaxWidth().clearAndSetSemantics {}) {
            if (hour > 0) {
              Text(
                format.format(LocalTime.of(hour, 0)),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.offset(y = (-7).dp).padding(start = Spacing.xs),
              )
            }
          }
        }
      }
      days.forEachIndexed { index, day ->
        DayColumnBox(day, columns[index], occurrences, calendars, zone, actions, isToday = day == today, nowMs = nowMs, modifier = Modifier.weight(1f), overlay = colleagues.takeUnless { isDayView }, names = names)
      }
      days.firstOrNull()?.let { day ->
        people.forEach { person -> ColleagueDayColumn(person, day, names[person.userId], Modifier.weight(1f)) }
      }
    }
  }
}

@Composable
private fun DayColumnBox(
  day: LocalDate,
  maybeColumn: de.zeitgleich.teamcraft.core.DayColumn?,
  occurrences: List<Occurrence>,
  calendars: Map<String, CalendarInfo>,
  zone: ZoneId,
  actions: CalendarActions,
  isToday: Boolean,
  nowMs: Long,
  modifier: Modifier,
  overlay: ColleagueCalendars? = null,
  names: Map<String, String> = emptyMap(),
) {
  val lineColor = MaterialTheme.colorScheme.outlineVariant
  val nowColor = MaterialTheme.colorScheme.error
  val createLabel = stringResource(R.string.calendar_create_here)
  BoxWithConstraints(
    modifier
      .height(HOUR_HEIGHT * 24)
      .background(if (isToday) MaterialTheme.colorScheme.primary.copy(alpha = 0.04f) else Color.Transparent),
  ) {
    val width = maxWidth
    // Hour lines; a tap on an hour creates an event there.
    Column(Modifier.fillMaxSize()) {
      (0 until 24).forEach { hour ->
        Box(
          Modifier
            .fillMaxWidth()
            .height(HOUR_HEIGHT)
            .clickable(onClickLabel = createLabel) { actions.onCreateAt(day.atTime(hour, 0), false) },
        )
      }
    }
    Canvas(Modifier.fillMaxSize()) {
      val hour = HOUR_HEIGHT.toPx()
      for (index in 0..24) drawLine(lineColor, androidx.compose.ui.geometry.Offset(0f, index * hour), androidx.compose.ui.geometry.Offset(size.width, index * hour))
      drawLine(lineColor, androidx.compose.ui.geometry.Offset(0f, 0f), androidx.compose.ui.geometry.Offset(0f, size.height))
    }
    ColleagueOverlay(overlay, day, width, names)
    maybeColumn?.timed.orEmpty().forEach { placement ->
      val occurrence = occurrences.getOrNull(placement.occurrence) ?: return@forEach
      val columnWidth = width / placement.columns.coerceAtLeast(1)
      val top = HOUR_HEIGHT * (placement.startMinute / 60f)
      val height = (HOUR_HEIGHT * ((placement.endMinute - placement.startMinute) / 60f)).coerceAtLeast(20.dp)
      EventBlock(
        occurrence,
        calendars,
        zone,
        actions,
        Modifier
          .offset(x = columnWidth * placement.column, y = top)
          .width(columnWidth * placement.span.coerceAtLeast(1))
          .height(height)
          .padding(1.dp),
        isCompact = height < 40.dp,
      )
    }
    if (isToday) {
      val now = Instant.ofEpochMilli(nowMs).atZone(zone)
      if (now.toLocalDate() == day) {
        val y = HOUR_HEIGHT * ((now.hour * 60 + now.minute) / 60f)
        Box(Modifier.offset(y = y - 1.dp).fillMaxWidth().height(2.dp).background(nowColor).clearAndSetSemantics {})
        Box(Modifier.offset(x = (-4).dp, y = y - 5.dp).size(10.dp).clip(CircleShape).background(nowColor).clearAndSetSemantics {})
      }
    }
  }
}

/** An occurrence in the grid: tinted with its calendar's colour, read out with its time and calendar. */
@Composable
private fun EventBlock(occurrence: Occurrence, calendars: Map<String, CalendarInfo>, zone: ZoneId, actions: CalendarActions, modifier: Modifier, isCompact: Boolean) {
  val color = colorOf(occurrenceColor(occurrence, calendars))
  val time = timeText(occurrence, zone)
  val marks = markTexts(occurrence).map { stringResource(it.text) }
  val spoken = listOfNotNull(occurrence.title, time).plus(marks).joinToString(", ")
  Column(
    modifier
      .clip(RoundedCornerShape(6.dp))
      .background(color.copy(alpha = if (occurrence.isDone || occurrence.isCancelled) 0.12f else 0.22f))
      .clickable(role = Role.Button) { actions.onOpen(occurrence) }
      .clearAndSetSemantics { contentDescription = spoken }
      .padding(horizontal = 4.dp, vertical = 2.dp),
  ) {
    Row(verticalAlignment = Alignment.CenterVertically) {
      if (occurrence.writeState.isFailed || occurrence.author == Occurrence.AUTHOR_SUSPICIOUS) {
        Icon(painterResource(R.drawable.ic_warning), contentDescription = null, tint = MaterialTheme.colorScheme.error, modifier = Modifier.size(12.dp))
      } else if (occurrence.writeState.isPending) {
        Icon(painterResource(R.drawable.ic_schedule), contentDescription = null, modifier = Modifier.size(12.dp))
      }
      Text(
        occurrence.title.ifBlank { stringResource(R.string.calendar_untitled) },
        style = MaterialTheme.typography.labelMedium,
        fontWeight = FontWeight.SemiBold,
        maxLines = if (isCompact) 1 else 2,
        overflow = TextOverflow.Ellipsis,
        textDecoration = if (occurrence.isDone || occurrence.isCancelled) TextDecoration.LineThrough else null,
      )
    }
    if (!isCompact && time != null) Text(time, style = MaterialTheme.typography.labelSmall, maxLines = 1)
  }
}

/**
 * The month (§10.1): six weeks from the first day of the week. Phones show dots per day (up to
 * three and a count), tablets the core's chips in lanes with "+n". A tap on a day opens it.
 */
@Composable
fun MonthGrid(
  days: List<LocalDate>,
  month: Int,
  range: CalendarRange?,
  calendars: Map<String, CalendarInfo>,
  zone: ZoneId,
  isWide: Boolean,
  actions: CalendarActions,
  bottomPadding: Dp,
  colleagues: ColleagueCalendars? = null,
  names: Map<String, String> = emptyMap(),
) {
  val locale = Locale.getDefault()
  val today = LocalDate.now(zone)
  val occurrences = range?.occurrences.orEmpty().filterNot { it.isCancelled }
  val perDay = remember(range, days) {
    days.associateWith { day -> occurrences.filter { day in daysOf(it, zone) } }
  }
  Column(Modifier.fillMaxSize().padding(bottom = bottomPadding)) {
    Row(Modifier.fillMaxWidth()) {
      days.take(7).forEach { day ->
        Text(
          day.dayOfWeek.getDisplayName(TextStyle.SHORT, locale),
          style = MaterialTheme.typography.labelSmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          modifier = Modifier.weight(1f).padding(vertical = Spacing.xs),
          textAlign = androidx.compose.ui.text.style.TextAlign.Center,
        )
      }
    }
    days.chunked(7).forEachIndexed { weekIndex, week ->
      HorizontalDivider()
      BoxWithConstraints(Modifier.fillMaxWidth().weight(1f)) {
        val dayWidth = maxWidth / 7
        Row(Modifier.fillMaxSize()) {
          week.forEach { day ->
            val dayOccurrences = perDay[day].orEmpty()
            val description = DateUtils.formatDateTime(LocalContext.current, day.startMs(zone), DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_WEEKDAY) +
              ", " + pluralStringResource(R.plurals.calendar_entries_count, dayOccurrences.size, dayOccurrences.size) +
              (colleagueMonthText(colleagues, day, names)?.let { ", $it" } ?: "")
            Column(
              Modifier
                .weight(1f)
                .fillMaxHeight()
                .clickable(role = Role.Button) { actions.onOpenDay(day) }
                .clearAndSetSemantics { contentDescription = description }
                .padding(2.dp),
              horizontalAlignment = Alignment.CenterHorizontally,
            ) {
              val isToday = day == today
              Box(
                Modifier.size(24.dp).clip(CircleShape).background(if (isToday) MaterialTheme.colorScheme.primary else Color.Transparent),
                contentAlignment = Alignment.Center,
              ) {
                Text(
                  day.dayOfMonth.toString(),
                  style = MaterialTheme.typography.labelMedium,
                  color = when {
                    isToday -> MaterialTheme.colorScheme.onPrimary
                    day.monthValue != month -> MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.5f)
                    else -> MaterialTheme.colorScheme.onSurface
                  },
                )
              }
              ColleagueMonthMarks(colleagues, day)
              if (!isWide && dayOccurrences.isNotEmpty()) {
                Spacer(Modifier.height(2.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                  dayOccurrences.take(3).forEach { occurrence ->
                    Box(Modifier.size(6.dp).clip(CircleShape).background(colorOf(occurrenceColor(occurrence, calendars))))
                  }
                }
                if (dayOccurrences.size > 3) Text("+${dayOccurrences.size - 3}", style = MaterialTheme.typography.labelSmall)
              }
            }
          }
        }
        if (isWide) {
          val row = range?.weeks?.getOrNull(weekIndex)
          row?.chips.orEmpty().forEach { chip ->
            val occurrence = range?.occurrences?.getOrNull(chip.occurrence) ?: return@forEach
            Box(
              Modifier
                .offset(x = dayWidth * chip.firstColumn, y = 28.dp + (MONTH_CHIP_HEIGHT + 2.dp) * chip.lane)
                .width(dayWidth * chip.span)
                .height(MONTH_CHIP_HEIGHT)
                .padding(horizontal = 1.dp)
                .clip(RoundedCornerShape(4.dp))
                .background(colorOf(occurrenceColor(occurrence, calendars)).copy(alpha = 0.25f))
                .clickable(role = Role.Button) { actions.onOpen(occurrence) }
                .padding(horizontal = 4.dp),
              contentAlignment = Alignment.CenterStart,
            ) {
              Text(occurrence.title.ifBlank { stringResource(R.string.calendar_untitled) }, style = MaterialTheme.typography.labelSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
          }
          // "+n" per day of what didn't fit.
          val more = row?.more.orEmpty().mapNotNull { range?.occurrences?.getOrNull(it) }
          week.forEachIndexed { column, day ->
            val count = more.count { day in daysOf(it, zone) }
            if (count > 0) {
              Text(
                stringResource(R.string.calendar_month_more, count),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.align(Alignment.BottomStart).offset(x = dayWidth * column).padding(start = 4.dp, bottom = 2.dp).clearAndSetSemantics {},
              )
            }
          }
        }
      }
    }
  }
}

/** A day of the drawer and the editor's calendar picker: a dot in the calendar's colour. */
@Composable
fun ColorDot(maybeHex: String?, size: Dp = 12.dp) {
  Box(Modifier.size(size).clip(CircleShape).background(colorOf(maybeHex)))
}

/** The task check box row used outside the lists (editor), toggling with the whole row. */
@Composable
fun DoneRow(isDone: Boolean, isEnabled: Boolean, onChange: (Boolean) -> Unit) {
  Row(
    Modifier.fillMaxWidth().toggleable(value = isDone, enabled = isEnabled, role = Role.Checkbox, onValueChange = onChange).padding(horizontal = Spacing.l, vertical = Spacing.s),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Checkbox(checked = isDone, onCheckedChange = null, enabled = isEnabled)
    Text(stringResource(R.string.calendar_task_is_done), modifier = Modifier.padding(start = Spacing.m))
  }
}

/** The key a range read waits on: changes of the calendar mark. */
data class RangeKey(val fromMs: Long, val toMs: Long, val mark: Long)

/** Holds a range read, kept while the next one loads so the screen never blanks. */
@Composable
fun rememberRange(key: RangeKey, read: suspend () -> CalendarRange?): CalendarRange? {
  var maybeRange by remember(key.fromMs, key.toMs) { mutableStateOf<CalendarRange?>(null) }
  LaunchedEffect(key) { read()?.let { maybeRange = it } }
  return maybeRange
}

/** The bounds of [EntryRef] as a list key. */
fun EntryRef.key(): String = "$calendarId/$eventId/${maybeRecurrenceKey.orEmpty()}"
