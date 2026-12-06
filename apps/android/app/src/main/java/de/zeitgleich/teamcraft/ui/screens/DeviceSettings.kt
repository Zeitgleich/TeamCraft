package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.notifications.BadgePrefs
import de.zeitgleich.teamcraft.notifications.MentionPrefs
import de.zeitgleich.teamcraft.search.SegmentPrefetch
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.forms.confirmOverCount
import de.zeitgleich.teamcraft.ui.forms.fieldError
import de.zeitgleich.teamcraft.ui.forms.supportingText
import uniffi.teamcraft_ffi.MentionSettings

/** What the app badge counts (docs/unread-model.md §7.8), as on desktop and web; follows the account. */
@Composable
fun BadgeSettingsGroup() {
  val prefs = BadgePrefs.prefs(LocalContext.current)
  val countsMuted by prefs.countsMutedConversations.collectAsState()
  SettingsGroup(R.string.badge_title) {
    row { shapes ->
      SettingsSwitchRow(
        shapes,
        stringResource(R.string.badge_count_muted),
        countsMuted,
        maybeSummary = stringResource(R.string.badge_count_muted_hint),
        onChange = prefs::setCountsMutedConversations,
      )
    }
  }
}

/** Mentions decided on this device, as on desktop: keywords, first name, `@channel`. */
@Composable
fun MentionSettingsGroup(viewModel: MainViewModel) {
  val prefs = viewModel.mentionPrefs
  val settings by prefs.settings.collectAsState()
  var keywords by remember { mutableStateOf(settings.keywords.joinToString(", ")) }
  var confirmOver by remember { mutableStateOf(prefs.confirmChannelOver.toString()) }
  SettingsGroup(R.string.mention_title) {
    row { shapes ->
      SettingsSwitchRow(shapes, stringResource(R.string.mention_first_name), settings.isFirstNameMention) {
        prefs.update(settings.copy(isFirstNameMention = it))
      }
    }
    row { shapes ->
      SettingsSwitchRow(shapes, stringResource(R.string.mention_channel), settings.doChannelMentionsNotify) {
        prefs.update(settings.copy(doChannelMentionsNotify = it))
      }
    }
    row { shapes -> SettingsContentRow(shapes) { MentionFields(prefs, settings, keywords, { keywords = it }, confirmOver, { confirmOver = it }) } }
  }
}

@Composable
private fun MentionFields(
  prefs: MentionPrefs,
  settings: MentionSettings,
  keywords: String,
  onKeywords: (String) -> Unit,
  confirmOver: String,
  onConfirmOver: (String) -> Unit,
) {
  OutlinedTextField(
    value = keywords,
    onValueChange = {
      onKeywords(it)
      prefs.update(settings.copy(keywords = MentionPrefs.parseKeywords(it)))
    },
    label = { Text(stringResource(R.string.mention_keywords)) },
    supportingText = { Text(stringResource(R.string.mention_keywords_hint)) },
    keyboardOptions = textKeyboard(KeyboardCapitalization.None),
    modifier = Modifier.fillMaxWidth(),
  )
  // Saved as typed; an empty field keeps the last count and says what it takes.
  val maybeCount = confirmOverCount(confirmOver)
  val maybeError = if (maybeCount == null) R.string.mention_confirm_over_range else null
  OutlinedTextField(
    value = confirmOver,
    onValueChange = { text ->
      val digits = text.filter { it.isDigit() }.take(MAX_COUNT_DIGITS)
      onConfirmOver(digits)
      confirmOverCount(digits)?.let(prefs::setConfirmChannelOver)
    },
    label = { Text(stringResource(R.string.mention_confirm_over)) },
    suffix = {
      Text(pluralStringResource(R.plurals.mention_confirm_over_unit, maybeCount ?: prefs.confirmChannelOver))
    },
    isError = maybeError != null,
    supportingText = supportingText(maybeError, R.string.mention_confirm_over_hint),
    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
    singleLine = true,
    modifier = Modifier.fillMaxWidth().fieldError(maybeError),
  )
}

/** Older history searchable offline: segments downloaded on Wi-Fi while charging, with a cap. */
@Composable
fun SearchPrefetchGroup(prefetch: SegmentPrefetch) {
  var isEnabled by remember { mutableStateOf(prefetch.isEnabled) }
  var maxMegabytes by remember { mutableStateOf(prefetch.maxMegabytes) }
  SettingsGroup(R.string.search_prefetch_title) {
    row { shapes ->
      SettingsSwitchRow(shapes, stringResource(R.string.search_prefetch), isEnabled, maybeSummary = stringResource(R.string.search_prefetch_hint)) {
        isEnabled = it
        prefetch.update(it, maxMegabytes)
      }
    }
    if (isEnabled) {
      row { shapes ->
        SettingsChoiceRow(
          shapes,
          stringResource(R.string.search_prefetch_limit),
          SegmentPrefetch.CHOICES_MB,
          maxMegabytes,
          label = { stringResource(R.string.search_prefetch_cap, it) },
        ) {
          maxMegabytes = it
          prefetch.update(isEnabled, it)
        }
      }
    }
  }
}

private const val MAX_COUNT_DIGITS = 5
