package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.ChannelOrders
import uniffi.teamcraft_ffi.AppChannelRow
import uniffi.teamcraft_ffi.AppChannelSort
import uniffi.teamcraft_ffi.spaceChannelSort
import uniffi.teamcraft_ffi.spaceChannelSortChoices

/**
 * Where a channel's menu can sort its space's channels and move it (#2720): the space, all its
 * channels as the core sorts them ([de.zeitgleich.teamcraft.ui.channelRows]), and the ones its
 * section shows, in order.
 */
class ChannelSortScope(val spaceId: String, val spaceName: String, val rows: List<AppChannelRow>, val section: List<String>)

/**
 * "Sort channels" of a space: one choice, applied at once, so the list behind can be seen
 * changing. "Custom" says how to put channels in order.
 */
@Composable
fun ChannelSortDialog(spaceId: String, spaceName: String, rows: List<AppChannelRow>, onDismiss: () -> Unit) {
  val context = LocalContext.current
  val orders = remember { ChannelOrders.of(context) }
  val text by orders.text.collectAsState()
  val current = spaceChannelSort(text, spaceId)
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.channel_sort_title, spaceName)) },
    text = {
      Column(Modifier.selectableGroup()) {
        for (sort in spaceChannelSortChoices()) {
          Row(
            Modifier
              .fillMaxWidth()
              .heightIn(min = 48.dp)
              .selectable(selected = sort == current, role = Role.RadioButton, onClick = { orders.choose(spaceId, sort, rows) }),
            verticalAlignment = Alignment.CenterVertically,
          ) {
            RadioButton(selected = sort == current, onClick = null)
            Spacer(Modifier.width(12.dp))
            Text(stringResource(label(sort)), style = MaterialTheme.typography.bodyLarge)
          }
        }
        Text(
          stringResource(R.string.channel_sort_custom_hint),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          modifier = Modifier.padding(top = 8.dp),
        )
      }
    },
    confirmButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.ok)) } },
  )
}

private fun label(sort: AppChannelSort): Int = when (sort) {
  AppChannelSort.STANDARD -> R.string.channel_sort_default
  AppChannelSort.RECENT -> R.string.channel_sort_recent
  AppChannelSort.NAME_ASCENDING -> R.string.channel_sort_name_ascending
  AppChannelSort.NAME_DESCENDING -> R.string.channel_sort_name_descending
  AppChannelSort.CUSTOM -> R.string.channel_sort_custom
}
