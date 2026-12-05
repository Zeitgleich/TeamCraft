package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.StoreMoves

/**
 * While the local data moves to its new format, once after the update (store plan S3): a card above
 * the tab bar with a title and how far it got, so a start that takes longer than usual says why. It
 * floats over the loading mark or the chat list kept from the last start, whichever shows. Nothing
 * while no move runs.
 */
@Composable
fun StoreMoveNotice(modifier: Modifier = Modifier) {
  val maybePercent by StoreMoves.percent.collectAsState()
  val percent = maybePercent ?: return
  val title = stringResource(R.string.store_move_title)
  val amount = stringResource(R.string.store_move_percent, percent)
  Surface(
    modifier
      .navigationBarsPadding()
      .padding(start = 16.dp, end = 16.dp, bottom = 104.dp)
      .widthIn(max = 360.dp)
      .fillMaxWidth()
      .clearAndSetSemantics {
        contentDescription = "$title, $amount"
        progressBarRangeInfo = ProgressBarRangeInfo(percent / 100f, 0f..1f)
      },
    shape = RoundedCornerShape(16.dp),
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    shadowElevation = 6.dp,
  ) {
    Column(
      Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
      verticalArrangement = Arrangement.spacedBy(10.dp),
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
}
