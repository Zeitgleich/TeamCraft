package de.zeitgleich.teamcraft.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import kotlinx.coroutines.flow.Flow
import de.zeitgleich.teamcraft.core.StoreChanges

/**
 * [StoreChanges.conversation] of [conversationId] for a composable (#2533): one flow while the
 * conversation stays, so an effect keyed by it restarts only with another one. Collected in an
 * effect, never read as state: read as state, the global counter recomposed the whole conversation
 * screen on every change of the store.
 */
@Composable
fun rememberConversationChanges(viewModel: MainViewModel, conversationId: String): Flow<Long> =
  remember(viewModel, conversationId) { viewModel.storeChanges.conversation(conversationId) }
