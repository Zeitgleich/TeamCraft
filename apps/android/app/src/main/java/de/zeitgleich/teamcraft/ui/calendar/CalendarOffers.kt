package de.zeitgleich.teamcraft.ui.calendar

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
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
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.CalendarOffer
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.PersonAvatar
import de.zeitgleich.teamcraft.ui.theme.Spacing
import kotlinx.coroutines.launch
import uniffi.teamcraft_ffi.TeamCraftException

/** How the newest read of the offers went. */
private enum class Reading { Running, Done, Failed }

/**
 * "Add shared calendar" (docs/calendar.md §5.4): the calendars colleagues offer to everyone in the
 * team, by their owners' names (a calendar's own is sealed for the people who have it). Adding one
 * asks the owner's devices for it, which can take until one of them is online; the row says so until
 * then, and the request can be taken back. [added] are the calendars the user has.
 */
@Composable
fun CalendarOffersDialog(viewModel: MainViewModel, added: Set<String>, onDone: () -> Unit) {
  val scope = rememberCoroutineScope()
  var offers by remember { mutableStateOf<List<CalendarOffer>>(emptyList()) }
  var maybeNextAfter by remember { mutableStateOf<String?>(null) }
  var reading by remember { mutableStateOf(Reading.Running) }
  // Read when the dialog opens and per "Show more" or "Try again": no polling.
  suspend fun read() {
    reading = Reading.Running
    viewModel.access { offers(maybeNextAfter) }
      .onSuccess { page ->
        offers = (offers + page.offers).distinctBy { it.calendarId }
        maybeNextAfter = page.maybeNextAfter
        reading = Reading.Done
      }
      .onFailure { reading = Reading.Failed }
  }
  LaunchedEffect(Unit) { read() }
  CalendarDialogPage(title = stringResource(R.string.calendar_offers_title), onBack = onDone) { padding ->
    LazyColumn(Modifier.fillMaxSize().padding(padding).navigationBarsPadding()) {
      item { NoteText(stringResource(R.string.calendar_offers_hint), Modifier.padding(horizontal = Spacing.l, vertical = Spacing.s)) }
      items(offers, key = { it.calendarId }) { offer -> OfferRow(viewModel, offer, isAdded = offer.calendarId in added) }
      item {
        Row(Modifier.padding(horizontal = Spacing.l, vertical = Spacing.s).semantics { liveRegion = LiveRegionMode.Polite }, verticalAlignment = Alignment.CenterVertically) {
          when {
            reading == Reading.Running -> SmallProgress()
            reading == Reading.Failed -> {
              FailureText(R.string.calendar_offers_failed, Modifier.weight(1f))
              TextButton(onClick = { scope.launch { read() } }) { Text(stringResource(R.string.retry)) }
            }
            maybeNextAfter != null -> TextButton(onClick = { scope.launch { read() } }) { Text(stringResource(R.string.calendar_offers_more)) }
            offers.isEmpty() -> Text(stringResource(R.string.calendar_offers_empty), color = MaterialTheme.colorScheme.onSurfaceVariant)
          }
        }
      }
    }
  }
}

@Composable
private fun OfferRow(viewModel: MainViewModel, offer: CalendarOffer, isAdded: Boolean) {
  val scope = rememberCoroutineScope()
  val row = remember { RowChange(scope) }
  var isRequested by remember { mutableStateOf(offer.isRequested) }
  val name = offer.owner.displayName
  val isWaiting = isRequested && !isAdded
  SharingRow(
    leading = { PersonAvatar(offer.owner.id, name, maybeHue = null) },
    title = name,
    maybeNote = if (isWaiting) stringResource(R.string.calendar_offers_requested) else levelText(offer.level),
    maybeFailure = row.maybeFailure,
  ) {
    when {
      isAdded -> Text(stringResource(R.string.calendar_offers_added), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(end = Spacing.s))
      row.isRunning -> SmallProgress(Modifier.padding(horizontal = Spacing.m))
      else -> {
        val label = stringResource(if (isWaiting) R.string.calendar_offers_cancel_of else R.string.calendar_offers_add_of, name)
        TextButton(
          onClick = {
            row.start({ wantsIt -> viewModel.changeRequest(offer.calendarId, wantsIt) }, !isWaiting) { isRequested = !isRequested }
          },
          modifier = Modifier.semantics { contentDescription = label },
        ) { Text(stringResource(if (isWaiting) R.string.cancel else R.string.calendar_offers_add)) }
      }
    }
  }
}

/** Asks for an offered calendar or takes the request back; the failure's text, or `null`. */
private suspend fun MainViewModel.changeRequest(calendarId: String, wantsIt: Boolean): Int? =
  access { if (wantsIt) requestOffered(calendarId) else cancelRequest(calendarId) }
    .exceptionOrNull()
    ?.let { failure -> (failure as? TeamCraftException)?.let(MainViewModel::errorText) ?: R.string.error_generic }
