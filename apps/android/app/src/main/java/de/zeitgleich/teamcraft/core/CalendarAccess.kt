package de.zeitgleich.teamcraft.core

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import uniffi.teamcraft_ffi.TeamCraft
import uniffi.teamcraft_ffi.calendarAppPasswordRequestJson
import uniffi.teamcraft_ffi.calendarConnectAddressesJson
import uniffi.teamcraft_ffi.calendarHasAppConnection
import uniffi.teamcraft_ffi.calendarSettingsWithNoticesSeen
import uniffi.teamcraft_ffi.calendarSharedName
import uniffi.teamcraft_ffi.calendarSubscribeLinkRequestJson
import uniffi.teamcraft_ffi.calendarSubscribeUrl
import uniffi.teamcraft_ffi.findTimeGridJson
import uniffi.teamcraft_ffi.findTimeLookupJson

/*
 * Calendars in other apps and "Find a time" (docs/calendar.md §6.3, §7.2): "Use in another app…"
 * shares a calendar, an app password reaches every shared calendar (also those shared later) or
 * chosen ones. The core decides where each calendar stands, checks the form and lays out the day
 * (calendar_connect.rs of teamcraft-ffi); the passwords themselves are plain server calls
 * (`/me/calendar-access`).
 */

/** Where the user's calendars stand for other apps; [json] goes back to the core unchanged for the request. */
class ConnectPlan(val json: String) {
  private val decoded: ConnectPlanWire = WireJson.decodePayload(ConnectPlanWire.serializer(), json)
  val calendars: List<ConnectCalendar> get() = decoded.calendars
  val isCaldavForbidden: Boolean get() = decoded.isCaldavForbidden
  val allowsSubscribeLinks: Boolean get() = decoded.allowsSubscribeLinks
  /** The calendars shared with other apps: what "All shared calendars" reaches now and "Only these" offers. */
  val shared: List<ConnectCalendar> get() = calendars.filter { it.isShared }

  fun calendar(calendarId: String): ConnectCalendar? = calendars.firstOrNull { it.calendarId == calendarId }

  /** The JSON of one calendar of the plan, for a subscribe link or its shared name. */
  fun calendarJson(calendarId: String): String? =
    WireJson.parseToJsonElement(json).jsonObject["calendars"]?.jsonArray?.firstOrNull { (it as? JsonObject)?.get("calendar_id")?.toString()?.trim('"') == calendarId }?.toString()
}

@Serializable
internal data class ConnectPlanWire(
  val calendars: List<ConnectCalendar> = emptyList(),
  @SerialName("is_caldav_forbidden") val isCaldavForbidden: Boolean = false,
  @SerialName("allows_subscribe_links") val allowsSubscribeLinks: Boolean = false,
)

/** One calendar of the dialog. The default calendar's [name] is empty: the app names it. */
@Serializable
data class ConnectCalendar(
  @SerialName("calendar_id") val calendarId: String,
  val name: String = "",
  val scope: CalendarScope = CalendarScope(),
  val standing: CaldavStanding = CaldavStanding(),
  /** The one-time notice "Calendar apps need the server to read this calendar" is still to show. */
  @SerialName("needs_notice") val needsNotice: Boolean = false,
) {
  val isTeam: Boolean get() = scope.kind != "personal"
  /** "Use in another app…" may share it (switch it to readable). */
  val isToSwitch: Boolean get() = standing.isEncrypted && standing.canMakeReadable
  /** Shared with other apps: connected apps show it. */
  val isShared: Boolean get() = standing.isIncluded
}

/** Where a calendar stands for calendar apps: `included`, `encrypted` (maybe switchable) or `not_allowed`. */
@Serializable
data class CaldavStanding(
  val standing: String = "unknown",
  @SerialName("can_make_readable") val canMakeReadable: Boolean = false,
) {
  val isIncluded: Boolean get() = standing == "included"
  val isEncrypted: Boolean get() = standing == "encrypted"
  val isNotAllowed: Boolean get() = standing == "not_allowed"
  val isSharedWithPeople: Boolean get() = standing == "shared_with_people"
}

/** The core's answer to a filled form: the request body, or the problems at their fields. */
class ConnectRequest(val maybeBody: String?, val problems: List<String>) {
  companion object {
    const val NAME_MISSING = "name_missing"
    const val NAME_TOO_LONG = "name_too_long"
    const val NO_CALENDARS = "no_calendars"

    fun of(json: String): ConnectRequest {
      val answer = WireJson.parseToJsonElement(json).jsonObject
      val problems = (answer["problems"] as? JsonArray)?.map { it.toString().trim('"') }.orEmpty()
      return ConnectRequest(answer["request"]?.toString(), problems)
    }
  }
}

/** A new app password or subscribe link as the server answered it: [secret] is shown this once. */
@Serializable
data class CreatedCalendarAccess(
  val access: CalendarAccessToken,
  val secret: String,
  val username: String = "",
  val path: String = "",
)

/** An app password or subscribe link, without its secret. */
@Serializable
data class CalendarAccessToken(
  val id: String,
  val kind: String = KIND_APP_PASSWORD,
  val name: String = "",
  val mode: String = "read_write",
  val reach: CalendarAccessReach = CalendarAccessReach(),
  @SerialName("created_at") val createdAt: Long = 0,
  @SerialName("last_used_at") val maybeLastUsedAt: Long? = null,
) {
  val isLink: Boolean get() = kind == KIND_SUBSCRIBE_LINK

  companion object {
    const val KIND_APP_PASSWORD = "app_password"
    const val KIND_SUBSCRIBE_LINK = "subscribe_link"
  }
}

/** What a token reaches: `all_shared` (every shared calendar, also later ones) or `selected` [calendars]. */
@Serializable
data class CalendarAccessReach(
  val kind: String = "all_shared",
  val calendars: List<String> = emptyList(),
) {
  val isAllShared: Boolean get() = kind == "all_shared"
}

@Serializable
private data class CalendarAccessList(val tokens: List<CalendarAccessToken> = emptyList())

/** The addresses shown once with a new app password. */
@Serializable
data class ConnectAddresses(
  @SerialName("server_url") val serverUrl: String,
  @SerialName("calendar_urls") val calendarUrls: List<CalendarUrl> = emptyList(),
)

@Serializable
data class CalendarUrl(@SerialName("calendar_id") val calendarId: String, val url: String)

/** "Find a time": one day laid out per person, minutes after midnight. */
@Serializable
data class FindTimeGrid(
  @SerialName("from_minute") val fromMinute: Int = 8 * 60,
  @SerialName("to_minute") val toMinute: Int = 18 * 60,
  @SerialName("working") val maybeWorking: MinuteSpan? = null,
  val rows: List<FindTimeRow> = emptyList(),
  @SerialName("free_starts") val freeStarts: List<Int> = emptyList(),
)

@Serializable
data class MinuteSpan(val start: Int, val end: Int)

@Serializable
data class FindTimeRow(
  @SerialName("user_id") val userId: String,
  val blocks: List<BusyBlock> = emptyList(),
  @SerialName("is_truncated") val isTruncated: Boolean = false,
)

@Serializable
data class BusyBlock(val span: MinuteSpan, val kind: String = "busy")

/** The free/busy answer as far as it is in: `loading` until the server answered (the calendar mark moves then). */
@Serializable
internal data class FreeBusyView(val state: String = "failed", val users: kotlinx.serialization.json.JsonElement = JsonArray(emptyList()))

/** What "Find a time" shows: where the answer stands and the day's grid. */
class FindTimeDay(val state: String, val grid: FindTimeGrid) {
  val isLoading: Boolean get() = state == "loading"
  val isFailed: Boolean get() = state != "loading" && state != "ready"
}

/** The calls of the connect dialog, App passwords and Find a time; every one suspends off the UI thread. */
class CalendarAccessClient(private val core: suspend () -> TeamCraft) {
  suspend fun plan(maybeCalendarId: String?): ConnectPlan = ConnectPlan(core().calendarConnectPlanJson(maybeCalendarId))

  /** The settings after the user confirmed the notices of [plan]: each is shown once. */
  fun settingsWithNoticesSeen(settings: CalendarSettings, plan: ConnectPlan): CalendarSettings =
    CalendarSettings(WireJson.parseToJsonElement(calendarSettingsWithNoticesSeen(settings.json.toString(), plan.json)).jsonObject)

  /** An app password for every shared calendar ([maybeOnly] null) or only the chosen, shared ones. */
  fun appPasswordRequest(name: String, isReadOnly: Boolean, maybeOnly: List<String>?, plan: ConnectPlan): ConnectRequest =
    ConnectRequest.of(calendarAppPasswordRequestJson(name, isReadOnly, maybeOnly, plan.json))

  fun subscribeLinkRequest(name: String, calendarJson: String): ConnectRequest =
    ConnectRequest.of(calendarSubscribeLinkRequestJson(name, calendarJson))

  /** The name calendar apps show for a personal calendar shared with them (its own is sealed); null for team calendars. */
  fun sharedName(calendarJson: String, defaultName: String): String? = calendarSharedName(calendarJson, defaultName)

  suspend fun list(): List<CalendarAccessToken> = listJson().let { WireJson.decodePayload(CalendarAccessList.serializer(), it).tokens }

  /** Whether an app connection shows every shared calendar: "Use in another app…" then only shares. */
  suspend fun hasAppConnection(): Boolean = calendarHasAppConnection(listJson())

  private suspend fun listJson(): String = core().apiRequest("GET", ACCESS_PATH, null)

  /** The calendars colleagues offer to everyone in the team, after [maybeAfter] (§5.4). */
  suspend fun offers(maybeAfter: String?): CalendarOffers =
    WireJson.decodePayload(CalendarOffers.serializer(), core().apiRequest("GET", "/calendar-offers" + maybeAfter?.let { "?after=$it" }.orEmpty(), null))

  /** Asks the owner's devices for an offered calendar; asking again changes nothing. */
  suspend fun requestOffered(calendarId: String) {
    core().apiRequest("PUT", "/calendars/$calendarId/share-request", null)
  }

  suspend fun cancelRequest(calendarId: String) {
    core().apiRequest("DELETE", "/calendars/$calendarId/share-request", null)
  }

  suspend fun createAppPassword(body: String): CreatedCalendarAccess =
    WireJson.decodePayload(CreatedCalendarAccess.serializer(), core().apiRequest("POST", "$ACCESS_PATH/app-passwords", body))

  suspend fun createSubscribeLink(body: String): CreatedCalendarAccess =
    WireJson.decodePayload(CreatedCalendarAccess.serializer(), core().apiRequest("POST", "$ACCESS_PATH/subscribe-links", body))

  /** Revokes one; one already gone counts as revoked. */
  suspend fun revoke(id: String) {
    try {
      core().apiRequest("DELETE", "$ACCESS_PATH/$id", null)
    } catch (failure: uniffi.teamcraft_ffi.TeamCraftException) {
      if (failure.message?.contains("calendar_access_not_found") != true) throw failure
    }
  }

  /** The addresses of a new password; [sharedNow] are the calendars an all-shared one reaches now. */
  fun addresses(origin: String, created: CreatedCalendarAccess, userId: String, sharedNow: List<String>): ConnectAddresses {
    val reach = created.access.reach
    val calendars = if (reach.isAllShared) sharedNow else reach.calendars
    return WireJson.decodePayload(ConnectAddresses.serializer(), calendarConnectAddressesJson(origin, created.path, created.username, userId, calendars))
  }

  fun subscribeUrl(origin: String, path: String): String = calendarSubscribeUrl(origin, path)

  /** The day [day] (`YYYY-MM-DD`) in [zone] for [userIds], laid out for an entry of [lengthMinutes]. */
  suspend fun findTime(day: String, zone: String, userIds: List<String>, settings: CalendarSettings, lengthMinutes: Int): FindTimeDay {
    val lookup = findTimeLookupJson(day, zone, userIds)
    val view = WireJson.decodePayload(FreeBusyView.serializer(), core().freeBusyJson(lookup))
    val grid = WireJson.decodePayload(FindTimeGrid.serializer(), findTimeGridJson(day, zone, view.users.toString(), settings.json.toString(), lengthMinutes.coerceAtLeast(1).toUInt()))
    return FindTimeDay(view.state, grid)
  }

  private companion object {
    const val ACCESS_PATH = "/me/calendar-access"
  }
}

/** Whether a refusal says the policy doesn't allow calendar apps (`caldav_not_allowed`). */
fun isCaldavNotAllowed(failure: Throwable): Boolean = failure.message?.contains("caldav_not_allowed") == true

/** The user's own "Keep private" of a calendar (§6.3): left out of the busy times colleagues see. */
fun CalendarSettings.isFreeBusyExcluded(calendarId: String): Boolean =
  ((json["calendars"] as? JsonObject)?.get(calendarId) as? JsonObject)?.get("is_free_busy_excluded")?.toString() == "true"

fun CalendarSettings.withFreeBusyExcluded(calendarId: String, isExcluded: Boolean): CalendarSettings {
  val calendars = json["calendars"] as? JsonObject ?: JsonObject(emptyMap())
  val look = (calendars[calendarId] as? JsonObject) ?: JsonObject(emptyMap())
  return with("calendars", JsonObject(calendars + (calendarId to JsonObject(look + ("is_free_busy_excluded" to kotlinx.serialization.json.JsonPrimitive(isExcluded))))))
}
