package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.theme.Spacing

/**
 * After an admin reset this user's encryption (docs/e2ee.md §6.7): the code of the new key, which
 * they read to an admin to get back into their chats. The core stops giving it once the key is
 * confirmed. Desktop and web show the same line (`RosterBanner`).
 */
@Composable
fun ResetCodeBanner(viewModel: MainViewModel) {
  val changes by viewModel.storeChanges.any.collectAsState()
  var maybeCode by remember { mutableStateOf<String?>(null) }
  LaunchedEffect(changes) { maybeCode = viewModel.readChat { snapshot() }?.security?.maybeResetCode }
  val code = maybeCode ?: return
  Surface(color = MaterialTheme.colorScheme.secondaryContainer, modifier = Modifier.fillMaxWidth()) {
    Column(
      Modifier
        .padding(horizontal = Spacing.l, vertical = Spacing.s)
        .semantics { liveRegion = LiveRegionMode.Polite },
    ) {
      Text(
        stringResource(R.string.reset_code_notice),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSecondaryContainer,
      )
      SelectionContainer {
        Text(
          code,
          style = MaterialTheme.typography.bodyLarge,
          fontFamily = FontFamily.Monospace,
          color = MaterialTheme.colorScheme.onSecondaryContainer,
          modifier = Modifier.padding(top = Spacing.xs),
        )
      }
    }
  }
}
