package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.ui.semantics.contentDescription
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Call
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import uniffi.teamcraft_ffi.MovedCallHint
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.Bookmark
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.Conversation
import de.zeitgleich.teamcraft.ui.ConversationRights
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.channelDeleteText
import de.zeitgleich.teamcraft.ui.rememberChannelAnchorMarks
import uniffi.teamcraft_ffi.LeaveChoice

@Composable
internal fun ConversationMenu(
  viewModel: MainViewModel,
  conversationId: String,
  maybeConversation: Conversation?,
  rights: ConversationRights,
  onOpenFiles: () -> Unit,
  onOpenConversation: (String) -> Unit,
) {
  val isFavorite = maybeConversation?.isFavorite == true
  val name = maybeConversation?.name.orEmpty()
  // Archiving changes the channel itself; DMs have none to archive.
  val canArchive = maybeConversation?.isDirect == false && rights.canManageChannel
  val canDelete = maybeConversation?.isDirect == false && rights.canDeleteChannel
  var leave by remember(conversationId) { mutableStateOf(LeaveChoice.HIDDEN) }
  var isOpen by remember { mutableStateOf(false) }
  LaunchedEffect(conversationId, isOpen) { leave = viewModel.leaveChoice(conversationId) }
  var isNotifying by remember { mutableStateOf(false) }
  var isShowingBookmarks by remember { mutableStateOf(false) }
  // A channel's members with their roles (#1262); DMs and group DMs have no roles.
  val isChannel = maybeConversation?.kind == "Public" || maybeConversation?.kind == "Private"
  var isShowingMembers by remember { mutableStateOf(false) }
  // The shared notes (#1456): channels, DMs, group DMs and meeting chats (#2361); not a log channel
  // or the notes to self.
  val hasNotes = maybeConversation?.let { it.kind != "Integration" && !it.isNotesToSelf } == true
  var isShowingNotes by remember { mutableStateOf(false) }
  // Opened from a mention in them (#2361): on its page, at the mention.
  var maybeNotesRequest by remember { mutableStateOf<NotesRequest?>(null) }
  val maybePendingNotes by NotesToOpen.pending.collectAsState()
  LaunchedEffect(maybePendingNotes, hasNotes) {
    val request = maybePendingNotes?.takeIf { it.conversationId == conversationId && hasNotes } ?: return@LaunchedEffect
    NotesToOpen.pending.value = null
    maybeNotesRequest = request
    isShowingNotes = true
  }
  var maybeConfirming by remember { mutableStateOf<ChannelConfirmation?>(null) }
  // The deletion confirmation names who last named the channel (e2ee.md §4.6.5, D5).
  val maybeAnchorMarks = rememberChannelAnchorMarks(viewModel, conversationId, isShown = maybeConfirming == ChannelConfirmation.Delete)
  var isPreparingCall by remember { mutableStateOf(false) }
  IconButton(onClick = { isPreparingCall = true }) {
    Icon(Icons.Filled.Call, contentDescription = stringResource(R.string.call_start))
  }
  if (isPreparingCall) {
    // Measured while the user picks camera and microphone (#1969).
    LaunchedEffect(conversationId) { viewModel.measureLink() }
    val isNotetakerInCall by produceState(false, conversationId) {
      value = viewModel.isNotetakerInRunningCall(conversationId)
    }
    val runningCount by produceState(0, conversationId) { value = viewModel.runningCalls()[conversationId] ?: 0 }
    // The call moved into a room the user is in, and that room's call runs now (issue #1321).
    val maybeMoved by produceState<MovedCallHint?>(null, conversationId) {
      value = viewModel.movedCallHint(conversationId)
    }
    PreJoinDialog(
      name,
      isNotetakerInCall,
      runningCount,
      onDismiss = { isPreparingCall = false },
      maybeMovedRoom = maybeMoved,
      onOpenRoom = { room ->
        isPreparingCall = false
        onOpenConversation(room)
      },
      onJoin = { options ->
        isPreparingCall = false
        viewModel.startCall(conversationId, name, options)
      },
    )
  }
  IconButton(onClick = { isNotifying = true }) {
    if (maybeConversation?.isMuted == true) {
      Icon(painterResource(R.drawable.ic_notifications_off), contentDescription = stringResource(R.string.notifications_conversation))
    } else {
      Icon(Icons.Filled.Notifications, contentDescription = stringResource(R.string.notifications_conversation))
    }
  }
  IconButton(onClick = { isOpen = true }) {
    Icon(Icons.Filled.MoreVert, contentDescription = stringResource(R.string.more))
  }
  DropdownMenu(expanded = isOpen, onDismissRequest = { isOpen = false }) {
    DropdownMenuItem(
      text = { Text(stringResource(if (isFavorite) R.string.favorite_remove else R.string.favorite_add)) },
      leadingIcon = { Icon(Icons.Filled.Star, contentDescription = null) },
      onClick = {
        isOpen = false
        viewModel.act(ChatActions.setFavorite(conversationId, !isFavorite))
      },
    )
    DropdownMenuItem(text = { Text(stringResource(R.string.files_title)) }, onClick = {
      isOpen = false
      onOpenFiles()
    })
    DropdownMenuItem(text = { Text(stringResource(R.string.channel_bookmarks)) }, onClick = {
      isOpen = false
      isShowingBookmarks = true
    })
    if (hasNotes) {
      DropdownMenuItem(text = { Text(stringResource(R.string.channel_notes_title)) }, onClick = {
        isOpen = false
        isShowingNotes = true
      })
    }
    if (isChannel) {
      DropdownMenuItem(text = { Text(stringResource(R.string.members_title)) }, onClick = {
        isOpen = false
        isShowingMembers = true
      })
    }
    if (canArchive) {
      DropdownMenuItem(text = { Text(stringResource(R.string.channel_archive)) }, onClick = {
        isOpen = false
        maybeConfirming = ChannelConfirmation.Archive
      })
    }
    // The core's rule, as in the list's menu: the last admin of an active channel is told why not.
    when (leave) {
      LeaveChoice.HIDDEN -> Unit
      LeaveChoice.LAST_ADMIN -> DropdownMenuItem(
        text = { Text(stringResource(if (canDelete) R.string.entry_leave_last_channel_admin_or_delete else R.string.entry_leave_last_channel_admin)) },
        enabled = false,
        onClick = {},
      )
      LeaveChoice.ALLOWED, LeaveChoice.LAST_MEMBER -> DropdownMenuItem(text = { Text(stringResource(R.string.leave_channel)) }, onClick = {
        isOpen = false
        maybeConfirming = ChannelConfirmation.Leave
      })
    }
    if (canDelete) {
      DropdownMenuItem(text = { Text(stringResource(R.string.channel_delete)) }, onClick = {
        isOpen = false
        maybeConfirming = ChannelConfirmation.Delete
      })
    }
  }
  if (isNotifying) ConversationNotificationsDialog(viewModel, conversationId) { isNotifying = false }
  if (isShowingMembers) {
    ChannelMembersSheet(viewModel, conversationId, onDismiss = { isShowingMembers = false })
  }
  if (isShowingNotes) {
    ChannelNotesSheet(
      viewModel,
      conversationId,
      maybeRequest = maybeNotesRequest,
      onDismiss = {
        isShowingNotes = false
        maybeNotesRequest = null
      },
    )
  }
  if (isShowingBookmarks) {
    BookmarksDialog(
      bookmarks = maybeConversation?.bookmarks.orEmpty(),
      onOpenFiles = onOpenFiles,
      onDismiss = { isShowingBookmarks = false },
    )
  }
  maybeConfirming?.let { confirmation ->
    ChannelConfirmationDialog(
      confirmation = confirmation,
      name = name,
      leave = leave,
      deleteText = channelDeleteText(maybeAnchorMarks),
      onConfirm = {
        when (confirmation) {
          ChannelConfirmation.Archive -> viewModel.act(ChatActions.archiveChannel(conversationId))
          ChannelConfirmation.Leave -> viewModel.act(ChatActions.leaveChannel(conversationId, leave == LeaveChoice.LAST_MEMBER))
          ChannelConfirmation.Delete -> viewModel.act(ChatActions.deleteChannel(conversationId))
        }
      },
      onDismiss = { maybeConfirming = null },
    )
  }
}

/** A channel menu action that asks before it runs. */
private enum class ChannelConfirmation { Archive, Leave, Delete }

@Composable
private fun ChannelConfirmationDialog(
  confirmation: ChannelConfirmation,
  name: String,
  leave: LeaveChoice,
  deleteText: String,
  onConfirm: () -> Unit,
  onDismiss: () -> Unit,
) {
  val (title, text, confirmLabel) = when (confirmation) {
    ChannelConfirmation.Archive -> Triple(
      stringResource(R.string.channel_archive_title, name),
      stringResource(R.string.channel_archive_text),
      stringResource(R.string.channel_archive_confirm),
    )
    ChannelConfirmation.Leave -> Triple(
      stringResource(R.string.channel_leave_title, name),
      stringResource(leaveText(leave)),
      stringResource(R.string.channel_leave_confirm),
    )
    ChannelConfirmation.Delete -> Triple(
      stringResource(R.string.channel_delete_title, name),
      deleteText,
      stringResource(R.string.channel_delete_confirm),
    )
  }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(title) },
    text = { Text(text) },
    confirmButton = {
      TextButton(onClick = {
        onConfirm()
        onDismiss()
      }) { Text(confirmLabel, color = MaterialTheme.colorScheme.error) }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
  )
}

/** The conversation's bookmarks: links open in the browser, files open the Files screen. */
@Composable
private fun BookmarksDialog(bookmarks: List<Bookmark>, onOpenFiles: () -> Unit, onDismiss: () -> Unit) {
  val context = LocalContext.current
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(stringResource(R.string.channel_bookmarks)) },
    text = {
      if (bookmarks.isEmpty()) {
        Text(stringResource(R.string.channel_bookmarks_empty))
      } else {
        LazyColumn(Modifier.heightIn(max = 400.dp)) {
          items(bookmarks) { bookmark ->
            BookmarkRow(bookmark) {
              onDismiss()
              if (bookmark.isLink) openLink(context, bookmark.url) else onOpenFiles()
            }
          }
        }
      }
    },
    confirmButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.ok)) } },
  )
}

@Composable
private fun BookmarkRow(bookmark: Bookmark, onClick: () -> Unit) {
  Column(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(vertical = 8.dp)) {
    Text(
      listOf(bookmark.emoji, bookmark.title).filter { it.isNotBlank() }.joinToString(" "),
      style = MaterialTheme.typography.bodyLarge,
    )
    Text(
      if (bookmark.isLink) bookmark.url else stringResource(R.string.channel_bookmark_file),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      maxLines = 1,
      overflow = TextOverflow.Ellipsis,
    )
  }
}
