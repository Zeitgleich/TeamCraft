package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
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
 * Under the loading mark while the local data moves to its new format, once after the update (store
 * plan S3): a title and how far it got, so a start that takes longer than usual says why. Nothing
 * while no move runs.
 */
@Composable
fun StoreMoveNotice(modifier: Modifier = Modifier) {
  val maybePercent by StoreMoves.percent.collectAsState()
  val percent = maybePercent ?: return
  val title = stringResource(R.string.store_move_title)
  val amount = stringResource(R.string.store_move_percent, percent)
  Column(
    modifier
      .navigationBarsPadding()
      .padding(horizontal = 32.dp, vertical = 48.dp)
      .widthIn(max = 320.dp)
      .fillMaxWidth()
      .clearAndSetSemantics {
        contentDescription = "$title, $amount"
        progressBarRangeInfo = ProgressBarRangeInfo(percent / 100f, 0f..1f)
      },
    horizontalAlignment = Alignment.CenterHorizontally,
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    Text(title, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    LinearProgressIndicator(progress = { percent / 100f }, modifier = Modifier.fillMaxWidth())
    Text(amount, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
  }
}
