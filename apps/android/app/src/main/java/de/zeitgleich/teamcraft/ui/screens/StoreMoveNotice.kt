package de.zeitgleich.teamcraft.ui.screens

import android.text.format.Formatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.StoreMoves
import uniffi.teamcraft_ffi.StoreMoveState

/**
 * While the local data moves to its new format, once after the update (store plan S3): a card above
 * the tab bar with a title and how far it got, so a start that takes longer than usual says why; or,
 * when the device lacks the room for the move, how much to free. It floats over the loading mark or
 * the chat list kept from the last start, whichever shows. Nothing otherwise.
 */
@Composable
fun StoreMoveNotice(modifier: Modifier = Modifier) {
  val maybeState by StoreMoves.shown.collectAsState()
  when (val state = maybeState) {
    is StoreMoveState.Moving -> MovingCard(state.percent.toInt(), modifier)
    is StoreMoveState.NeedsSpace -> NeedsSpaceCard(state.missingBytes.toLong(), modifier)
    else -> Unit
  }
}

@Composable
private fun MovingCard(percent: Int, modifier: Modifier) {
  val title = stringResource(R.string.store_move_title)
  val amount = stringResource(R.string.store_move_percent, percent)
  NoticeCard(
    modifier.clearAndSetSemantics {
      contentDescription = "$title, $amount"
      progressBarRangeInfo = ProgressBarRangeInfo(percent / 100f, 0f..1f)
    },
  ) {
    Row(verticalAlignment = Alignment.CenterVertically) {
      Text(
        title,
        modifier = Modifier.weight(1f),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurface,
      )
      Text(amount, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    LinearProgressIndicator(progress = { percent / 100f }, modifier = Modifier.fillMaxWidth())
  }
}

@Composable
private fun NeedsSpaceCard(missingBytes: Long, modifier: Modifier) {
  val context = LocalContext.current
  val size = remember(missingBytes) { Formatter.formatShortFileSize(context, missingBytes) }
  NoticeCard(modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }) {
    Text(
      stringResource(R.string.store_move_no_space_title),
      style = MaterialTheme.typography.bodyMedium,
      color = MaterialTheme.colorScheme.onSurface,
    )
    Text(
      stringResource(R.string.store_move_no_space_body, size),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
  }
}

@Composable
private fun NoticeCard(modifier: Modifier, content: @Composable ColumnScope.() -> Unit) {
  Surface(
    modifier
      .navigationBarsPadding()
      .padding(start = 16.dp, end = 16.dp, bottom = 104.dp)
      .widthIn(max = 360.dp)
      .fillMaxWidth(),
    shape = RoundedCornerShape(16.dp),
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    shadowElevation = 6.dp,
  ) {
    Column(
      Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
      verticalArrangement = Arrangement.spacedBy(10.dp),
      content = content,
    )
  }
}
