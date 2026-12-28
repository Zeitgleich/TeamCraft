package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.foundation.layout.Box
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material3.Button
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.semantics.Role
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.key
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.TeamCraftApplication
import de.zeitgleich.teamcraft.ui.CustomEmoji
import de.zeitgleich.teamcraft.ui.CustomEmojiPicture
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageExtras
import de.zeitgleich.teamcraft.ui.ConversationRights
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.MessageAction
import de.zeitgleich.teamcraft.ui.messageActions
import de.zeitgleich.teamcraft.ui.findActionable
import de.zeitgleich.teamcraft.ui.copyText
import uniffi.teamcraft_ffi.CustomEmojiItem
import android.os.Build

/** Quick reactions in the action sheet. */
private val QUICK_REACTIONS = listOf("👍", "❤️", "😂", "🎉", "😮", "🙏")

/** A tap target of a workspace emoji in the sheet, and the picture inside it. */
private val WORKSPACE_EMOJI_TARGET = 48.dp

private val WORKSPACE_EMOJI_SIZE = 32.dp

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun MessageActions(
  viewModel: MainViewModel,
  conversationId: String,
  message: Message,
  maybeExtras: MessageExtras?,
  snapshot: ChatSnapshot?,
  rights: ConversationRights,
  onOpenThread: ((String) -> Unit)?,
  onDismiss: () -> Unit,
  /** Starts selection mode with this message (issue #2070); null where it isn't on offer. */
  maybeOnSelect: (() -> Unit)? = null,
) {
  val context = LocalContext.current
  val haptics = LocalHapticFeedback.current
  val scope = rememberCoroutineScope()
  val isMine = message.author == snapshot?.me?.id
  var isEditing by remember { mutableStateOf(false) }
  var isForwarding by remember { mutableStateOf(false) }
  var isSelectingText by remember { mutableStateOf(false) }
  var isConfirmingDelete by remember { mutableStateOf(false) }
  var isSettingReminder by remember { mutableStateOf(false) }
  val actions = messageActions(
    rights = rights,
    isMine = isMine,
    isDeleted = maybeExtras?.isDeleted == true,
    hasThreads = onOpenThread != null,
    wantsAcknowledgement = maybeExtras?.wantsAcknowledgement == true,
    canSelect = maybeOnSelect != null,
    hasFallbackBody = message.maybePoll != null || message.maybeSticker != null,
  )
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.padding(bottom = 24.dp)) {
      // One row, spread over the width: the reactions are the sheet's most used part.
      if (rights.canReact) {
        QuickReactions { emoji ->
          haptics.performHapticFeedback(HapticFeedbackType.Confirm)
          viewModel.act(ChatActions.react(conversationId, message.id, emoji))
          onDismiss()
        }
        WorkspaceReactions { emoji ->
          haptics.performHapticFeedback(HapticFeedbackType.Confirm)
          viewModel.act(ChatActions.react(conversationId, message.id, emoji))
          onDismiss()
        }
      }
      for (action in actions) {
        when (action) {
          MessageAction.Reply -> SheetItem(R.string.action_reply) {
            ReplyTarget.set(conversationId, message, snapshot?.name(message.author).orEmpty())
            onDismiss()
          }
          MessageAction.ReplyInThread -> SheetItem(R.string.reply_in_thread) {
            onOpenThread?.invoke(message.id)
            onDismiss()
          }
          MessageAction.Edit -> SheetItem(R.string.action_edit) { isEditing = true }
          MessageAction.Delete -> SheetItem(R.string.action_delete) { isConfirmingDelete = true }
          MessageAction.Forward -> SheetItem(R.string.action_forward) { isForwarding = true }
          MessageAction.Select -> SheetItem(R.string.action_select) {
            maybeOnSelect?.invoke()
            onDismiss()
          }
          MessageAction.Pin -> SheetItem(if (maybeExtras?.isPinned == true) R.string.action_unpin else R.string.action_pin) {
            viewModel.act(ChatActions.setPinned(conversationId, message.id, maybeExtras?.isPinned != true))
            onDismiss()
          }
          MessageAction.Save -> SheetItem(if (maybeExtras?.isSaved == true) R.string.action_unsave else R.string.action_save) {
            viewModel.act(ChatActions.setSaved(conversationId, message.id, maybeExtras?.isSaved != true))
            onDismiss()
          }
          MessageAction.Remind -> SheetItem(R.string.action_remind) { isSettingReminder = true }
          MessageAction.Acknowledge -> SheetItem(R.string.action_acknowledge) {
            viewModel.act(ChatActions.acknowledge(conversationId, message.id))
            onDismiss()
          }
          MessageAction.CopyLink -> SheetItem(R.string.action_copy_link) {
            scope.launch {
              viewModel.readChat { query(ChatQueries.permalink(conversationId, message.id)).maybeLink }?.let { link ->
                copyText(context, link)
              }
              onDismiss()
            }
          }
          MessageAction.CopyText -> {
            SheetItem(R.string.action_copy_text) {
              copyText(context, message.body)
              onDismiss()
            }
            SheetItem(R.string.action_select_text) { isSelectingText = true }
            DetectedRows(remember(message.body) { findActionable(message.body) }, onDone = onDismiss)
          }
          MessageAction.MarkUnread -> SheetItem(R.string.action_mark_unread) {
            viewModel.act(ChatActions.markUnread(conversationId, message.id))
            onDismiss()
          }
        }
      }
      if (!maybeExtras?.edits.isNullOrEmpty()) {
        Text(
          stringResource(R.string.edit_history),
          style = MaterialTheme.typography.titleSmall,
          modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
        maybeExtras.edits.forEach { edit ->
          Text(edit.body, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 16.dp))
        }
      }
    }
  }
  if (isSettingReminder) RemindMeSheet(viewModel, conversationId, message.id, onDismiss)
  if (isConfirmingDelete) {
    AlertDialog(
      onDismissRequest = { isConfirmingDelete = false },
      title = { Text(stringResource(R.string.delete_confirm_title)) },
      text = { Text(stringResource(R.string.delete_confirm_text)) },
      confirmButton = {
        TextButton(onClick = {
          viewModel.act(ChatActions.delete(conversationId, message.id))
          onDismiss()
        }) { Text(stringResource(R.string.action_delete), color = MaterialTheme.colorScheme.error) }
      },
      dismissButton = { TextButton(onClick = { isConfirmingDelete = false }) { Text(stringResource(R.string.cancel)) } },
    )
  }
  if (isEditing) {
    TextDialog(
      title = R.string.action_edit,
      label = R.string.message_edit_label,
      whenEmpty = R.string.message_edit_empty,
      initial = message.body,
      onConfirm = { body ->
        viewModel.tryAct(ChatActions.edit(conversationId, message.id, body)).also { if (it == null) onDismiss() }
      },
      onDismiss = { isEditing = false },
    )
  }
  if (isSelectingText) {
    SelectTextDialog(
      body = message.body,
      onQuote = { quoted ->
        ReplyTarget.set(conversationId, message, snapshot?.name(message.author).orEmpty(), excerpt = quoted)
        onDismiss()
      },
      onDismiss = { isSelectingText = false },
    )
  }
  if (isForwarding && snapshot != null) {
    ForwardDialog(snapshot, onPick = { target ->
      viewModel.act(ChatActions.forward(conversationId, message.id, target, ""))
      onDismiss()
    }, onDismiss = { isForwarding = false })
  }
}

/** What can be done with one picture of an album (#241): a long press on its tile. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ImageActions(
  viewModel: MainViewModel,
  snapshot: ChatSnapshot?,
  image: FileInfo,
  maybeOnReply: ((FileInfo) -> Unit)?,
  onSave: () -> Unit,
  onOpen: () -> Unit,
  onDismiss: () -> Unit,
) {
  var isForwarding by remember { mutableStateOf(false) }
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.padding(bottom = 24.dp)) {
      maybeOnReply?.let { reply ->
        SheetItem(R.string.image_reply) {
          reply(image)
          onDismiss()
        }
      }
      SheetItem(R.string.image_forward_one) { isForwarding = true }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        SheetItem(R.string.image_save) {
          onSave()
          onDismiss()
        }
      }
      SheetItem(R.string.file_open) {
        onOpen()
        onDismiss()
      }
    }
  }
  if (isForwarding && snapshot != null) {
    ForwardDialog(snapshot, onPick = { target ->
      viewModel.forwardFile(image, target)
      onDismiss()
    }, onDismiss = { isForwarding = false })
  }
}

/** The quick reactions at the top of a message's action sheet, spread over the width. */
@Composable
private fun QuickReactions(onReact: (String) -> Unit) {
  Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), horizontalArrangement = Arrangement.SpaceEvenly) {
    for (emoji in QUICK_REACTIONS) {
      val label = stringResource(R.string.react_quick, emoji)
      TextButton(
        onClick = { onReact(emoji) },
        contentPadding = PaddingValues(4.dp),
        // "React with 👍": TalkBack names the emoji and says what the button does.
        modifier = Modifier.weight(1f).semantics(mergeDescendants = true) { contentDescription = label },
      ) { Text(emoji, style = MaterialTheme.typography.titleLarge) }
    }
  }
}

/**
 * The workspace's own emoji (issue #207) under the quick reactions, scrolled sideways, when it has
 * any. A tap reacts with its `:shortcode:`; the core adds the picture's hash for the others.
 */
@Composable
private fun WorkspaceReactions(onReact: (String) -> Unit) {
  val emoji by rememberWorkspaceEmoji("", CustomEmoji.SHEET_LIMIT)
  if (emoji.isEmpty()) return
  Column(Modifier.padding(top = 4.dp)) {
    Text(
      stringResource(R.string.react_workspace_emoji),
      style = MaterialTheme.typography.labelMedium,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.padding(horizontal = 24.dp, vertical = 4.dp),
    )
    LazyRow(
      contentPadding = PaddingValues(horizontal = 16.dp),
      horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
      items(emoji, key = { it.sha256 + it.shortcode }) { item ->
        val name = ":${item.shortcode}:"
        val label = stringResource(R.string.react_quick, name)
        Box(
          Modifier
            .size(WORKSPACE_EMOJI_TARGET)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClickLabel = label) { onReact(name) },
          contentAlignment = Alignment.Center,
        ) {
          CustomEmojiPicture(
            item.sha256,
            name,
            Modifier.size(WORKSPACE_EMOJI_SIZE),
            fallback = { Text(name, style = MaterialTheme.typography.labelSmall, maxLines = 1) },
          )
        }
      }
    }
  }
}

/**
 * The workspace emoji whose names match [query] (all by name when empty), from what the core
 * holds: asks it to read the set again (it paces itself) and reads again when what every screen
 * shows changed (the set is the workspace's record, #2533), so a picture or emoji that arrives
 * later shows without reopening.
 */
@Composable
internal fun rememberWorkspaceEmoji(query: String, limit: Int): State<List<CustomEmojiItem>> {
  val graph = TeamCraftApplication.graph(LocalContext.current)
  return produceState(emptyList(), query, limit) {
    try {
      val core = graph.core.core()
      launch { CustomEmoji.want(core) }
      graph.core.storeChanges.shared.collect { value = core.customEmoji(query, limit.toUInt()) }
    } catch (cancelled: CancellationException) {
      throw cancelled
    } catch (_: Exception) {
      // Not signed in, or the core closed: no workspace emoji to offer.
    }
  }
}

@Composable
private fun SheetItem(label: Int, onClick: () -> Unit) {
  Text(
    stringResource(label),
    modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 24.dp, vertical = 14.dp),
  )
}
