package de.zeitgleich.teamcraft.ui.calendar

import android.text.format.DateUtils
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material3.Card
import androidx.compose.material3.DatePicker
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FloatingToolbarDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.rememberDatePickerState
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.foundation.clickable
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarCommands
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.CalendarSettings
import de.zeitgleich.teamcraft.core.ColleagueCalendars
import de.zeitgleich.teamcraft.core.ConflictNotice
import de.zeitgleich.teamcraft.core.Occurrence
import de.zeitgleich.teamcraft.core.RangeLayouts
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.screens.FLOATING_BAR_HEIGHT
import de.zeitgleich.teamcraft.ui.screens.rememberFailureSnackbars
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.launch
import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZoneOffset

/** Pages either side of the start of a swipeable view; far more than anybody swipes. */
private const val PAGE_COUNT = 20_000
private const val CENTER_PAGE = PAGE_COUNT / 2

/** Days the agenda reads at a time; "Show later" adds as many. */
private const val AGENDA_DAYS = 30L

/**
 * The calendar area (docs/calendar.md §10.1), the main navigation's Calendar tab: a header with the
 * drawer, the shown range (a date picker), Today and the view menu; the view (agenda, day, three
 * days or week, month, tasks); "New" for an event, a meeting or a task; the tab bar below.
 * Everything comes from the core's store, read again when the calendar mark moves.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CalendarScreen(
  viewModel: MainViewModel,
  tabBar: @Composable (Modifier) -> Unit,
  onOpenEntry: CalendarOpenRequest? = null,
  onEntryOpened: () -> Unit = {},
) {
  val context = LocalContext.current
  val scope = rememberCoroutineScope()
  val zone = remember { ZoneId.systemDefault() }
  val isWide = LocalConfiguration.current.screenWidthDp >= CALENDAR_WIDE_DP
  val prefs = remember { CalendarViewPrefs.of(context) }
  val storedView by prefs.maybeView.collectAsState()
  val view = remember(storedView, isWide) { prefs.viewFor(isWide) }
  var anchorDay by rememberSaveable { mutableLongStateOf(LocalDate.now(zone).toEpochDay()) }
  val anchor = LocalDate.ofEpochDay(anchorDay)
  val mark = rememberCalendarMark(viewModel)
  var calendars by remember { mutableStateOf<List<CalendarInfo>>(emptyList()) }
  var settings by remember { mutableStateOf<CalendarSettings?>(null) }
  var conflicts by remember { mutableStateOf<List<ConflictNotice>>(emptyList()) }
  var spaceNames by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
  LaunchedEffect(mark) {
    viewModel.readCalendar { calendars() }?.let { read -> calendars = viewModel.withOwnerNames(read) }
    viewModel.readCalendar { settings() }?.let { settings = it }
    viewModel.readCalendar { conflicts() }?.let { conflicts = it }
  }
  LaunchedEffect(Unit) {
    viewModel.readChat { snapshot() }?.let { snapshot -> spaceNames = snapshot.spaces.associate { it.id to it.name } }
  }
  val byId = remember(calendars) { calendars.associateBy { it.id } }
  val locale = context.resources.configuration.locales[0]
  val weekStart = remember(settings, locale) { DayOfWeek.of(settings?.weekStart(locale.toLanguageTag()) ?: 1) }
  var maybeEditor by remember { mutableStateOf<EditorTarget?>(null) }
  var maybeInvitation by remember { mutableStateOf<Occurrence?>(null) }
  LaunchedEffect(onOpenEntry) {
    onOpenEntry?.let { request ->
      if (request.occurrenceStartsAtMs > 0) anchorDay = Instant.ofEpochMilli(request.occurrenceStartsAtMs).atZone(zone).toLocalDate().toEpochDay()
      maybeEditor = EditorTarget.Edit(request.entry)
      onEntryOpened()
    }
  }
  val drawer = rememberDrawerState(DrawerValue.Closed)
  BackHandler(enabled = drawer.isOpen) { scope.launch { drawer.close() } }
  val snackbars = rememberFailureSnackbars(viewModel)
  val defaultName = stringResource(R.string.calendar_default_name)
  val actions = CalendarActions(
    onOpen = { occurrence ->
      if (occurrence.maybeInvitation != null) maybeInvitation = occurrence else maybeEditor = EditorTarget.Edit(occurrence.entry)
    },
    onJoin = { meetingId -> scope.launch { joinMeetingById(viewModel, meetingId) } },
    onToggleDone = { occurrence -> scope.launch { viewModel.calendarCommand(CalendarCommands.setTaskDone(occurrence.entry, !occurrence.isDone)) } },
    onCreateAt = { at, isAllDay -> maybeEditor = EditorTarget.New(NewKind.Event, at, isAllDay) },
    onOpenDay = { day ->
      anchorDay = day.toEpochDay()
      prefs.choose(CalendarViewKind.Day)
    },
    onRetry = { occurrence -> scope.launch { viewModel.calendarCommand(CalendarCommands.retryWrites(occurrence.entry.calendarId)) } },
    onDiscard = { occurrence -> scope.launch { viewModel.calendarCommand(CalendarCommands.discardWrite(occurrence.entry)) } },
  )
  ModalNavigationDrawer(
    drawerState = drawer,
    drawerContent = {
      CalendarDrawer(viewModel, calendars, settings, spaceNames, defaultName, onDone = { scope.launch { drawer.close() } })
    },
  ) {
    val bottomRoom = FLOATING_BAR_HEIGHT + WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() + 72.dp
    Scaffold(
      contentWindowInsets = WindowInsets.navigationBars.only(WindowInsetsSides.Horizontal),
      topBar = {
        TopAppBar(
          navigationIcon = {
            IconButton(onClick = { scope.launch { drawer.open() } }) {
              Icon(Icons.Filled.Menu, contentDescription = stringResource(R.string.calendar_list_open))
            }
          },
          title = { RangeTitle(view, anchor, weekStart, onPick = { anchorDay = it.toEpochDay() }) },
          actions = {
            IconButton(onClick = { anchorDay = LocalDate.now(zone).toEpochDay() }) {
              Icon(painterResource(R.drawable.ic_calendar_today), contentDescription = stringResource(R.string.calendar_today))
            }
            ViewMenu(view, isWide, onChoose = prefs::choose)
          },
        )
      },
      snackbarHost = { SnackbarHost(snackbars) },
    ) { padding ->
      Box(Modifier.fillMaxSize().padding(top = padding.calculateTopPadding())) {
        Column(Modifier.fillMaxSize()) {
          conflicts.firstOrNull()?.let { notice -> ConflictCard(notice) { scope.launch { viewModel.calendarCommand(CalendarCommands.dismissConflict(notice.id)) } } }
          CalendarBody(viewModel, view, anchor, weekStart, isWide, zone, mark, byId, settings, defaultName, actions, bottomRoom, onAnchor = { anchorDay = it.toEpochDay() })
        }
        NewMenuButton(
          onNew = { kind -> maybeEditor = EditorTarget.New(kind, null, false) },
          modifier = Modifier
            .align(Alignment.BottomEnd)
            .windowInsetsPadding(WindowInsets.navigationBars)
            .padding(end = Spacing.l, bottom = FloatingToolbarDefaults.ContainerSize + FloatingToolbarDefaults.ScreenOffset + Spacing.l),
        )
        tabBar(
          Modifier
            .align(Alignment.BottomCenter)
            .windowInsetsPadding(WindowInsets.navigationBars)
            .padding(bottom = FloatingToolbarDefaults.ScreenOffset),
        )
      }
    }
  }
  maybeInvitation?.let { occurrence ->
    InvitationDialog(viewModel, occurrence, spaceNames, onDone = { maybeInvitation = null })
  }
  maybeEditor?.let { target ->
    key(target) {
      CalendarEditorSheet(
        viewModel = viewModel,
        target = target,
        calendars = calendars,
        spaceNames = spaceNames,
        maybeSettings = settings,
        onDone = { maybeEditor = null },
      )
    }
  }
}

/** A reminder notification asked to open an entry ([CalendarScreen]). */
data class CalendarOpenRequest(val entry: de.zeitgleich.teamcraft.core.EntryRef, val occurrenceStartsAtMs: Long)

/** The calendar mark (§11): moves when anything the screens show changed; read on each store change. */
@Composable
fun rememberCalendarMark(viewModel: MainViewModel): Long {
  val changes by viewModel.storeChanges.any.collectAsState()
  var mark by remember { mutableLongStateOf(-1L) }
  LaunchedEffect(changes) {
    viewModel.readCalendar { marks() }?.let { mark = it.calendars.toLong() }
  }
  return mark
}

@Composable
private fun CalendarBody(
  viewModel: MainViewModel,
  view: CalendarViewKind,
  anchor: LocalDate,
  weekStart: DayOfWeek,
  isWide: Boolean,
  zone: ZoneId,
  mark: Long,
  calendars: Map<String, CalendarInfo>,
  settings: CalendarSettings?,
  defaultName: String,
  actions: CalendarActions,
  bottomRoom: androidx.compose.ui.unit.Dp,
  onAnchor: (LocalDate) -> Unit,
) {
  val contentPadding = PaddingValues(bottom = bottomRoom)
  val names = rememberPeopleNames(viewModel)
  when (view) {
    CalendarViewKind.Agenda -> {
      var days by rememberSaveable { mutableLongStateOf(AGENDA_DAYS) }
      val fromMs = anchor.startMs(zone)
      val toMs = anchor.plusDays(days).startMs(zone)
      val range = rememberRange(RangeKey(fromMs, toMs, mark)) { viewModel.readCalendar { range(fromMs, toMs, zone.id, RangeLayouts.agenda) } }
      LoadingOlder(range?.isLoadingOlder == true)
      AgendaList(range, calendars, defaultName, zone, actions, contentPadding, onLater = { days += AGENDA_DAYS })
    }
    CalendarViewKind.Tasks -> {
      var maybeTasks by remember { mutableStateOf<List<Occurrence>?>(null) }
      LaunchedEffect(mark) { viewModel.readCalendar { tasks() }?.let { maybeTasks = it } }
      TasksList(maybeTasks, calendars, defaultName, zone, actions, contentPadding)
    }
    else -> SwipePages(view, anchor, onAnchor) { pageAnchor ->
      val allDays = shownDays(view, pageAnchor, weekStart)
      val days = if (view == CalendarViewKind.WorkWeek) {
        val work = settings?.workDays.orEmpty().mapNotNull(::dayOfWeekOfWire).toSet()
        allDays.filter { it.dayOfWeek in work }.ifEmpty { allDays }
      } else {
        allDays
      }
      val fromMs = allDays.first().startMs(zone)
      val toMs = allDays.last().plusDays(1).startMs(zone)
      val layout = if (view == CalendarViewKind.Month) RangeLayouts.month(if (isWide) 3 else 0) else RangeLayouts.days
      val range = rememberRange(RangeKey(fromMs, toMs, mark)) { viewModel.readCalendar { range(fromMs, toMs, zone.id, layout) } }
      // Colleagues' calendars (§6.3): read again with the range and the mark, which the server's answer moves.
      var colleagues by remember(fromMs, toMs) { mutableStateOf<ColleagueCalendars?>(null) }
      LaunchedEffect(fromMs, toMs, mark) { viewModel.readCalendar { colleagues(fromMs, toMs, zone.id) }?.let { colleagues = it } }
      Column(Modifier.fillMaxSize()) {
        LoadingOlder(range?.isLoadingOlder == true)
        ColleaguesNotice(colleagues)
        if (view == CalendarViewKind.Month) {
          MonthGrid(allDays, pageAnchor.monthValue, range, calendars, zone, isWide, actions, bottomRoom, colleagues, names)
        } else {
          DayGrid(days, range, calendars, zone, settings?.workStartMinute ?: 8 * 60, actions, bottomRoom, colleagues, names, isDayView = view == CalendarViewKind.Day)
        }
      }
    }
  }
}

/**
 * Swipe between days, weeks or months (§10.1): the pager starts at [anchor]; a settled swipe moves
 * the anchor, and a new anchor from outside (Today, the date picker) starts over from it.
 */
@Composable
private fun SwipePages(view: CalendarViewKind, anchor: LocalDate, onAnchor: (LocalDate) -> Unit, page: @Composable (LocalDate) -> Unit) {
  var base by remember(view) { mutableStateOf(anchor) }
  var expected by remember(view) { mutableStateOf(anchor) }
  if (anchor != expected) {
    base = anchor
    expected = anchor
  }
  key(view, base) {
    val pager = rememberPagerState(initialPage = CENTER_PAGE) { PAGE_COUNT }
    LaunchedEffect(pager.settledPage) {
      val moved = pageMoved(view, base, (pager.settledPage - CENTER_PAGE).toLong())
      if (moved != expected) {
        expected = moved
        onAnchor(moved)
      }
    }
    HorizontalPager(pager, Modifier.fillMaxSize(), key = { it }) { index ->
      page(pageMoved(view, base, (index - CENTER_PAGE).toLong()))
    }
  }
}

@Composable
private fun LoadingOlder(isLoading: Boolean) {
  if (isLoading) {
    val label = stringResource(R.string.calendar_loading_older)
    LinearProgressIndicator(
      Modifier.fillMaxWidth().semantics {
        liveRegion = LiveRegionMode.Polite
        contentDescription = label
      },
    )
  }
}

/** The shown range as the header's title ("30 Nov – 6 Dec 2026"); a tap opens a date picker. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RangeTitle(view: CalendarViewKind, anchor: LocalDate, weekStart: DayOfWeek, onPick: (LocalDate) -> Unit) {
  val context = LocalContext.current
  val zone = ZoneId.systemDefault()
  var isPicking by remember { mutableStateOf(false) }
  val days = shownDays(view, anchor, weekStart)
  val text = when (view) {
    CalendarViewKind.Month -> DateUtils.formatDateTime(context, anchor.startMs(zone), DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_NO_MONTH_DAY or DateUtils.FORMAT_SHOW_YEAR)
    CalendarViewKind.Day, CalendarViewKind.Agenda, CalendarViewKind.Tasks ->
      DateUtils.formatDateTime(context, anchor.startMs(zone), DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_WEEKDAY or DateUtils.FORMAT_ABBREV_ALL)
    else -> DateUtils.formatDateRange(context, days.first().startMs(zone), days.last().plusDays(1).startMs(zone) - 1, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH)
  }
  val pickLabel = stringResource(R.string.calendar_pick_date)
  Row(
    Modifier.clickable(onClickLabel = pickLabel, role = Role.Button) { isPicking = true }.padding(vertical = Spacing.s),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(text, style = MaterialTheme.typography.titleMedium, maxLines = 1)
    Icon(Icons.Filled.ArrowDropDown, contentDescription = null)
  }
  if (isPicking) {
    val state = rememberDatePickerState(initialSelectedDateMillis = anchor.atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli())
    DatePickerDialog(
      onDismissRequest = { isPicking = false },
      confirmButton = {
        TextButton(onClick = {
          state.selectedDateMillis?.let { onPick(Instant.ofEpochMilli(it).atZone(ZoneOffset.UTC).toLocalDate()) }
          isPicking = false
        }) { Text(stringResource(R.string.ok)) }
      },
      dismissButton = { TextButton(onClick = { isPicking = false }) { Text(stringResource(R.string.cancel)) } },
    ) { DatePicker(state = state) }
  }
}

/** The view menu (§10.1): names the current view with its icon; a check mark at the current one. */
@Composable
private fun ViewMenu(view: CalendarViewKind, isWide: Boolean, onChoose: (CalendarViewKind) -> Unit) {
  var isOpen by remember { mutableStateOf(false) }
  Box {
    val label = stringResource(R.string.calendar_view_menu, stringResource(view.label))
    if (isWide) {
      TextButton(onClick = { isOpen = true }, modifier = Modifier.semantics { contentDescription = label }) {
        Icon(painterResource(view.icon), contentDescription = null, modifier = Modifier.size(18.dp))
        Text(stringResource(view.label), modifier = Modifier.padding(start = Spacing.xs))
      }
    } else {
      IconButton(onClick = { isOpen = true }) { Icon(painterResource(view.icon), contentDescription = label) }
    }
    DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
      CalendarViewKind.offered(isWide).forEach { choice ->
        DropdownMenuItem(
          text = { Text(stringResource(choice.label)) },
          leadingIcon = { Icon(painterResource(choice.icon), contentDescription = null) },
          trailingIcon = { if (choice == view) Icon(Icons.Filled.Check, contentDescription = stringResource(R.string.calendar_view_current)) },
          onClick = {
            isOpen = false
            onChoose(choice)
          },
        )
      }
    }
  }
}

/** "New" (§10.1): a meeting, an event or a task. */
@Composable
private fun NewMenuButton(onNew: (NewKind) -> Unit, modifier: Modifier) {
  var isOpen by remember { mutableStateOf(false) }
  Box(modifier) {
    val label = stringResource(R.string.calendar_new)
    ExtendedFloatingActionButton(
      onClick = { isOpen = true },
      icon = { Icon(Icons.Filled.Add, contentDescription = label) },
      text = { Text(label) },
    )
    DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
      listOf(
        Triple(NewKind.Meeting, R.string.calendar_new_meeting, R.drawable.ic_videocam),
        Triple(NewKind.Event, R.string.calendar_new_event, R.drawable.ic_event),
        Triple(NewKind.Task, R.string.calendar_new_task, R.drawable.ic_task_alt),
      ).forEach { (kind, text, icon) ->
        DropdownMenuItem(
          text = { Text(stringResource(text)) },
          leadingIcon = { Icon(painterResource(icon), contentDescription = null) },
          onClick = {
            isOpen = false
            onNew(kind)
          },
        )
      }
    }
  }
}

/** "Changed by someone else while you edited" (§11): once, until dismissed. */
@Composable
private fun ConflictCard(notice: ConflictNotice, onDismiss: () -> Unit) {
  Card(Modifier.fillMaxWidth().padding(horizontal = Spacing.l, vertical = Spacing.xs).semantics { liveRegion = LiveRegionMode.Polite }) {
    Row(Modifier.padding(start = Spacing.l), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Spacing.s)) {
      Text(
        stringResource(R.string.calendar_conflict, notice.title.ifBlank { stringResource(R.string.calendar_untitled) }),
        style = MaterialTheme.typography.bodyMedium,
        modifier = Modifier.weight(1f).padding(vertical = Spacing.s),
      )
      TextButton(onClick = onDismiss) { Text(stringResource(R.string.calendar_conflict_dismiss)) }
    }
  }
}

/** What "New" makes. */
enum class NewKind { Event, Meeting, Task }

/** What the editor opens: a new entry (at a time from the grid), an entry, or a meeting of the meetings list. */
sealed interface EditorTarget {
  data class New(val kind: NewKind, val maybeAt: LocalDateTime?, val isAllDay: Boolean, val maybeSpaceId: String? = null) : EditorTarget

  data class Edit(val entry: de.zeitgleich.teamcraft.core.EntryRef) : EditorTarget

  data class EditMeeting(val meeting: de.zeitgleich.teamcraft.core.Meeting) : EditorTarget
}
