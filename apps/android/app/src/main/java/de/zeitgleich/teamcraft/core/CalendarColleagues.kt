package de.zeitgleich.teamcraft.core

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import uniffi.teamcraft_ffi.calendarSettingsWithColleague

/*
 * Colleagues' calendars (docs/calendar.md §6.3): the people the user opened next to their own
 * calendar, with their busy blocks laid out by the core (`colleague_calendars_json`). The list is
 * part of the synced calendar settings, so it follows the user to every device.
 */

/** What the views draw for the opened people. */
@Serializable
data class ColleagueCalendars(
  val people: List<ColleagueCalendar> = emptyList(),
  /** Per day of the range, the shown people's blocks laid out together (three days, week, month). */
  val overlay: List<ColleagueDay> = emptyList(),
  @SerialName("is_loading") val isLoading: Boolean = false,
  /** `busy_times_off`, `not_for_guests`, `failed` or a newer one. */
  @SerialName("notice") val maybeNotice: String? = null,
) {
  val shown: List<IndexedValue<ColleagueCalendar>> get() = people.withIndex().filterNot { it.value.isHidden }
}

/** One opened person; [days] is their own column per day (day view), empty while hidden. */
@Serializable
data class ColleagueCalendar(
  @SerialName("user_id") val userId: String,
  val color: String = "#0090ff",
  @SerialName("is_hidden") val isHidden: Boolean = false,
  @SerialName("is_truncated") val isTruncated: Boolean = false,
  val days: List<ColleagueDay> = emptyList(),
)

/** The blocks of one day (`YYYY-MM-DD`). */
@Serializable
data class ColleagueDay(val day: String, val blocks: List<ColleagueBlock> = emptyList())

/** A busy time placed like an event: minutes after midnight, the person (index into the people) and its column. */
@Serializable
data class ColleagueBlock(
  @SerialName("start_minute") val startMinute: Int,
  @SerialName("end_minute") val endMinute: Int,
  /** `busy`, `tentative`, `out_of_office`. */
  val kind: String = "busy",
  val person: Int = 0,
  val column: Int = 0,
  val span: Int = 1,
  val columns: Int = 1,
)

/** The people opened in the settings, in order. */
val CalendarSettings.colleagueIds: List<String>
  get() = (json["colleagues"] as? JsonArray).orEmpty().mapNotNull { ((it as? JsonObject)?.get("user_id") as? JsonPrimitive)?.content }

/** The settings with a person's calendar opened, removed, shown or hidden ([change]: `open`, `remove`, `show`, `hide`). */
fun CalendarSettings.withColleague(userId: String, change: String): CalendarSettings =
  CalendarSettings(WireJson.parseToJsonElement(calendarSettingsWithColleague(json.toString(), userId, "\"$change\"")).jsonObject)

/** How many calendars can be open at once (`MAX_COLLEAGUES` of the core). */
const val MAX_COLLEAGUES = 20
