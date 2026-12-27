package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.IconToggleButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import uniffi.teamcraft_ffi.ComposerFormat

/** The formats of the toolbar, with the glyph each button shows and its name. */
private val FORMAT_BUTTONS = listOf(
  Triple(ComposerFormat.BOLD, "B", R.string.composer_format_bold),
  Triple(ComposerFormat.ITALIC, "I", R.string.composer_format_italic),
  Triple(ComposerFormat.STRIKE, "S", R.string.composer_format_strike),
  Triple(ComposerFormat.CODE, "<>", R.string.composer_format_code),
  Triple(ComposerFormat.CODE_BLOCK, "{ }", R.string.composer_format_code_block),
  Triple(ComposerFormat.QUOTE, ">", R.string.composer_format_quote),
  Triple(ComposerFormat.BULLETED, "\u2022", R.string.composer_format_bulleted),
  Triple(ComposerFormat.NUMBERED, "1.", R.string.composer_format_numbered),
  Triple(ComposerFormat.LINK, "[ ]", R.string.composer_format_link),
)

/**
 * The formatting toolbar of the composer (#1051) and the notes (#2361): a button for each of
 * [formats], as on desktop and web. A pressed button is on at the selection; pressing it
 * again takes the format off. The buttons announce their state to screen readers.
 */
@Composable
internal fun FormatBar(formats: Collection<ComposerFormat>, active: Set<ComposerFormat>, onFormat: (ComposerFormat) -> Unit) {
  val on = stringResource(R.string.composer_format_state_on)
  val off = stringResource(R.string.composer_format_state_off)
  Row(
    Modifier
      .fillMaxWidth()
      .horizontalScroll(rememberScrollState())
      .padding(horizontal = 8.dp)
      .semantics { isTraversalGroup = true },
    horizontalArrangement = Arrangement.spacedBy(2.dp),
  ) {
    for ((format, glyph, label) in FORMAT_BUTTONS) {
      if (format !in formats) continue
      val name = stringResource(label)
      val isOn = format in active
      IconToggleButton(
        checked = isOn,
        onCheckedChange = { onFormat(format) },
        modifier = Modifier.semantics {
          contentDescription = name
          stateDescription = if (isOn) on else off
        },
        colors = IconButtonDefaults.iconToggleButtonColors(
          checkedContainerColor = MaterialTheme.colorScheme.secondaryContainer,
          checkedContentColor = MaterialTheme.colorScheme.onSecondaryContainer,
        ),
      ) {
        Text(
          glyph,
          style = MaterialTheme.typography.titleMedium,
          fontFamily = if (format == ComposerFormat.CODE || format == ComposerFormat.CODE_BLOCK) FontFamily.Monospace else null,
          fontWeight = if (format == ComposerFormat.BOLD) FontWeight.Bold else null,
          fontStyle = if (format == ComposerFormat.ITALIC) FontStyle.Italic else null,
          textDecoration = if (format == ComposerFormat.STRIKE) TextDecoration.LineThrough else null,
        )
      }
    }
  }
}
