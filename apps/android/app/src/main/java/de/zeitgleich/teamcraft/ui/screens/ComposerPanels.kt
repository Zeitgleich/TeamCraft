package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R

/** A panel above the composer pill (reply, suggestions): rounder than a card, less than the pill. */
private val COMPOSER_PANEL_CORNER = 20.dp

/**
 * A part of the composer above the field (the reply, the mention suggestions, a hint) on a surface
 * of its own, like the field: the messages run on behind the floating composer (#1966) and its
 * scrim is nearly clear up here, so text without one would sit on top of theirs.
 */
@Composable
internal fun ComposerPanel(content: @Composable () -> Unit) {
  Surface(
    shape = RoundedCornerShape(COMPOSER_PANEL_CORNER),
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 2.dp),
    content = content,
  )
}

/** One row of the mention suggestions: a 48 dp button (A11y #2285). */
@Composable
internal fun SuggestionRow(label: String, onClick: () -> Unit) {
  Text(
    label,
    modifier = Modifier
      .fillMaxWidth()
      .heightIn(min = 48.dp)
      .clickable(role = Role.Button, onClick = onClick)
      .padding(horizontal = 16.dp, vertical = 8.dp)
      .wrapContentHeight(Alignment.CenterVertically),
  )
}

/**
 * Says how many suggestions the list just got, politely, as the list itself appears without a
 * sound (A11y #2285). One pixel-sized node, so the count is a live region of its own.
 */
@Composable
internal fun SuggestionCount(count: Int) {
  val text = pluralStringResource(R.plurals.a11y_suggestions_count, count, count)
  Box(Modifier.size(1.dp).semantics { contentDescription = text; liveRegion = LiveRegionMode.Polite })
}
