package de.zeitgleich.teamcraft.ui.calendar

import android.content.Context
import android.content.SharedPreferences
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarInfo
import de.zeitgleich.teamcraft.core.Occurrence
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.time.DayOfWeek
import java.time.LocalDate
import java.time.ZoneId
import java.time.temporal.TemporalAdjusters

/** From this window width on the calendar is laid out for a tablet: week instead of three days, chips in the month. */
const val CALENDAR_WIDE_DP = 600

/** The calendar's views (docs/calendar.md §10.1), with their menu label and icon. */
enum class CalendarViewKind(@StringRes val label: Int, @DrawableRes val icon: Int) {
  Agenda(R.string.calendar_view_agenda, R.drawable.ic_view_agenda),
  Day(R.string.calendar_view_day, R.drawable.ic_view_day),
  ThreeDays(R.string.calendar_view_three_days, R.drawable.ic_view_week),
  WorkWeek(R.string.calendar_view_work_week, R.drawable.ic_view_week),
  Week(R.string.calendar_view_week, R.drawable.ic_view_week),
  Month(R.string.calendar_view_month, R.drawable.ic_view_module),
  Tasks(R.string.calendar_view_tasks, R.drawable.ic_task_alt);

  /** Whether it shows day columns with a time grid. */
  val isGrid: Boolean get() = this == Day || this == ThreeDays || this == WorkWeek || this == Week

  companion object {
    /** What the view menu offers on a phone and on a tablet. */
    fun offered(isWide: Boolean): List<CalendarViewKind> =
      if (isWide) listOf(Agenda, Day, WorkWeek, Week, Month, Tasks) else listOf(Agenda, Day, ThreeDays, Month, Tasks)

    /** Agenda on phones, the week on tablets (§10.1). */
    fun default(isWide: Boolean): CalendarViewKind = if (isWide) Week else Agenda
  }
}

/**
 * The calendar's view, remembered per device (a phone and a tablet want different ones, §10.1):
 * a phone's choice that a tablet doesn't offer falls back to the tablet's default, and the other way.
 */
class CalendarViewPrefs private constructor(private val prefs: SharedPreferences) {
  private val stored = MutableStateFlow(prefs.getString(KEY_VIEW, null))

  val maybeView: StateFlow<String?> = stored

  fun viewFor(isWide: Boolean): CalendarViewKind {
    val offered = CalendarViewKind.offered(isWide)
    return offered.firstOrNull { it.name == stored.value } ?: CalendarViewKind.default(isWide)
  }

  fun choose(view: CalendarViewKind) {
    stored.value = view.name
    prefs.edit().putString(KEY_VIEW, view.name).apply()
  }

  companion object {
    private const val KEY_VIEW = "view"

    @Volatile private var maybeInstance: CalendarViewPrefs? = null

    fun of(context: Context): CalendarViewPrefs = maybeInstance ?: synchronized(this) {
      maybeInstance ?: CalendarViewPrefs(context.applicationContext.getSharedPreferences("calendar", Context.MODE_PRIVATE)).also { maybeInstance = it }
    }
  }
}

/** The days a view shows around [anchor]: the day, three days from it, the week or work week it is in, the month's weeks. */
fun shownDays(view: CalendarViewKind, anchor: LocalDate, weekStart: DayOfWeek): List<LocalDate> = when (view) {
  CalendarViewKind.Day -> listOf(anchor)
  CalendarViewKind.ThreeDays -> (0L until 3L).map(anchor::plusDays)
  CalendarViewKind.Week, CalendarViewKind.WorkWeek -> {
    val first = anchor.with(TemporalAdjusters.previousOrSame(weekStart))
    (0L until 7L).map(first::plusDays)
  }
  CalendarViewKind.Month -> {
    val first = anchor.withDayOfMonth(1).with(TemporalAdjusters.previousOrSame(weekStart))
    (0L until 42L).map(first::plusDays)
  }
  CalendarViewKind.Agenda, CalendarViewKind.Tasks -> listOf(anchor)
}

/** [anchor] moved by one page of [view]: a day, three days, a week or a month. */
fun pageMoved(view: CalendarViewKind, anchor: LocalDate, pages: Long): LocalDate = when (view) {
  CalendarViewKind.Day, CalendarViewKind.Agenda, CalendarViewKind.Tasks -> anchor.plusDays(pages)
  CalendarViewKind.ThreeDays -> anchor.plusDays(3 * pages)
  CalendarViewKind.Week, CalendarViewKind.WorkWeek -> anchor.plusWeeks(pages)
  CalendarViewKind.Month -> anchor.plusMonths(pages)
}

fun DayOfWeek.wire(): String = name.take(3).lowercase()

fun dayOfWeekOfWire(day: String): DayOfWeek? = DayOfWeek.entries.firstOrNull { it.wire() == day }

fun LocalDate.startMs(zone: ZoneId): Long = atStartOfDay(zone).toInstant().toEpochMilli()

/** The colour an occurrence is drawn in: its own, else its calendar's. */
fun occurrenceColor(occurrence: Occurrence, calendars: Map<String, CalendarInfo>): String? =
  occurrence.maybeColor ?: calendars[occurrence.entry.calendarId]?.maybeColor

/** The name of a calendar as the user sees it: the default one has the app's word for it. */
fun calendarName(calendar: CalendarInfo?, defaultName: String): String =
  calendar?.name?.takeIf { it.isNotBlank() } ?: defaultName

/** [calendarName] where it stands alone: somebody else's says whose it is, unless its name does. */
fun calendarLabel(calendar: CalendarInfo?, defaultName: String): String {
  val name = calendarName(calendar, defaultName)
  return calendar?.maybeOwnerName?.takeIf { it != name }?.let { "$name ($it)" } ?: name
}

/** The colours a calendar can take in the drawer, as `#rrggbb` (readable in light and dark). */
val CALENDAR_COLORS = listOf("#1a73e8", "#0b8043", "#d50000", "#f4511e", "#f6bf26", "#8e24aa", "#039be5", "#616161")

/** `#rrggbb` as an ARGB colour; `null` for anything else. */
fun parseHexColor(maybeHex: String?): Long? {
  val hex = maybeHex?.removePrefix("#")?.takeIf { it.length == 6 } ?: return null
  return hex.toLongOrNull(16)?.let { 0xFF000000 or it }
}
