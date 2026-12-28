package de.zeitgleich.teamcraft.ui.screens

import androidx.compose.material3.IconToggleButton
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import kotlinx.coroutines.NonCancellable
import androidx.compose.foundation.content.consume
import androidx.compose.foundation.content.contentReceiver
import android.net.Uri
import de.zeitgleich.teamcraft.ui.ComposerStyleColors
import de.zeitgleich.teamcraft.ui.ComposerStyleTransformation
import de.zeitgleich.teamcraft.ui.activeFormats
import de.zeitgleich.teamcraft.ui.formatted
import de.zeitgleich.teamcraft.ui.interceptKey
import de.zeitgleich.teamcraft.ui.styledComposerText
import uniffi.teamcraft_ffi.ComposerFormat
import uniffi.teamcraft_ffi.composerStyleSpans
import androidx.compose.ui.text.font.FontWeight
import android.widget.Toast
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.contentDescription
import android.graphics.Paint
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.foundation.layout.offset
import androidx.compose.material.icons.filled.Edit
import de.zeitgleich.teamcraft.ui.PictureEdits
import de.zeitgleich.teamcraft.ui.Pictures
import androidx.compose.material3.Button
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.disabled
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.InputChip
import androidx.compose.material3.InputChipDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.graphics.PaintCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import de.zeitgleich.teamcraft.core.FileInfo
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.ui.ChatShortcuts
import de.zeitgleich.teamcraft.ui.isEditLastShortcut
import de.zeitgleich.teamcraft.ui.isSendShortcut
import de.zeitgleich.teamcraft.ui.CustomEmojiPicture
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ComposerLinkPreview
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.core.ChatSnapshot
import de.zeitgleich.teamcraft.core.ReplyAttachmentPreview
import de.zeitgleich.teamcraft.core.ReplyPreview
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.DraftFileItem
import de.zeitgleich.teamcraft.core.ComposerSendState
import de.zeitgleich.teamcraft.core.DraftFileState
import de.zeitgleich.teamcraft.core.PickedFile
import de.zeitgleich.teamcraft.core.VoiceMessagePolicy
import de.zeitgleich.teamcraft.ui.rememberThumbnail
import de.zeitgleich.teamcraft.ui.Completion
import de.zeitgleich.teamcraft.ui.ComposerPrefs
import de.zeitgleich.teamcraft.ui.MainViewModel
import de.zeitgleich.teamcraft.ui.media.MediaDraftKey
import de.zeitgleich.teamcraft.ui.media.MediaFlow
import de.zeitgleich.teamcraft.ui.media.MediaFlowLaunch
import de.zeitgleich.teamcraft.ui.VoiceOwner
import de.zeitgleich.teamcraft.ui.EmojiInput
import de.zeitgleich.teamcraft.ui.Mentions
import de.zeitgleich.teamcraft.ui.PendingShare
import de.zeitgleich.teamcraft.ui.shouldNotifyTyping
import de.zeitgleich.teamcraft.ui.rememberConversationChanges
import uniffi.teamcraft_ffi.emojiSuggestions
import uniffi.teamcraft_ffi.needsChannelConfirmation
import uniffi.teamcraft_ffi.needsGroupConfirmation
import uniffi.teamcraft_ffi.maxMentionsPerMessage
import uniffi.teamcraft_ffi.GroupMentionReachItem
import uniffi.teamcraft_ffi.MentionableGroupItem

private val ATTACHMENT_THUMB = 64.dp

private val REMOVE_OVERHANG = 20.dp

private const val ATTACHMENT_THUMB_PX = 256

private val PRIORITIES = listOf(
  "normal" to R.string.priority_normal,
  "important" to R.string.priority_important,
  "urgent" to R.string.priority_urgent,
)

/** The composer pill's corner radius: fully round at one line, a soft box when it grows. */
private val COMPOSER_CORNER = 28.dp

/** The round send button beside the composer pill. */
private val SEND_BUTTON_SIZE = 48.dp

/** A workspace emoji's picture in a `:` suggestion chip. */
private val WORKSPACE_SUGGESTION_SIZE = 20.dp

/** Emoji offered for a typed `:name`. */
private const val MAX_EMOJI_SUGGESTIONS = 8

/** Drafts are saved (and synced to the user's other devices) after typing pauses this long. */
private const val DRAFT_SAVE_DELAY_MS = 800L

/** No group mention in the text: nobody to hint at or confirm. */
private val NO_REACH = GroupMentionReachItem(0u, 0u)

/** The message the composer of a conversation replies to (set from the action sheet). */
object ReplyTarget {
  /**
   * [maybeImage]: the one picture of an album the reply answers (#241). A target read back after
   * the app was killed (#1115) names its author by [maybeAuthorId] only and the picture by
   * [maybeAttachmentId]: the core keeps only the IDs, on this device. [maybeAuthorId] is set for
   * every target that knows it: the reply's shown row quotes by it (#2729).
   */
  data class Target(
    val conversation: String,
    val messageId: String,
    val excerpt: String,
    val authorName: String,
    val maybeImage: FileInfo? = null,
    val maybeAttachmentId: String? = null,
    val maybeAuthorId: String? = null,
  ) {
    /** The one picture the reply answers, however the target came. */
    val attachmentId: String? get() = maybeImage?.fileId ?: maybeAttachmentId

    /**
     * The quote the reply's row shows before the core answered (#2729), as the core's extras will
     * name it; null without the author's ID, and then the send waits for the core's row.
     */
    val maybeShownQuote: ReplyPreview?
      get() {
        val author = maybeAuthorId ?: return null
        val maybeAttachment = attachmentId?.let { id ->
          ReplyAttachmentPreview(fileId = id, fileName = excerpt, maybeThumbnail = maybeImage?.maybeThumbnail, canOpen = true)
        }
        return ReplyPreview(maybeMessage = messageId, author = author, excerpt = excerpt, maybeAttachment = maybeAttachment)
      }
  }

  val current = kotlinx.coroutines.flow.MutableStateFlow<Target?>(null)

  /** [excerpt]: the part of the message the reply quotes (#2050); the whole body by default. */
  fun set(conversation: String, message: Message, authorName: String, excerpt: String = message.body) {
    current.value = Target(conversation, message.id, excerpt, authorName, maybeAuthorId = message.author)
  }

  fun setImage(file: FileInfo, authorName: String) {
    current.value = Target(file.conversation, file.message, file.fileName, authorName, file, maybeAuthorId = file.maybeSender)
  }

  /** The target read back from the core (#1115); null when the quote names no message. */
  fun restored(conversation: String, stored: ReplyPreview): Target? {
    val messageId = stored.maybeMessage ?: return null
    return Target(
      conversation = conversation,
      messageId = messageId,
      excerpt = stored.maybeAttachment?.fileName ?: stored.excerpt,
      authorName = "",
      maybeAttachmentId = stored.maybeAttachment?.fileId,
      maybeAuthorId = stored.author,
    )
  }
}

/** The message field with its suggestions, reply line and attachments (internal: screenshots show it with sample data). */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun Composer(
  viewModel: MainViewModel,
  conversationId: String,
  maybeThread: String?,
  snapshot: ChatSnapshot?,
  /** The user may send a poll here (`create_poll`, #2120); the poll row is left out otherwise. */
  canCreatePoll: Boolean = true,
  onSent: () -> Unit = {},
) {
  val context = LocalContext.current
  val textState = rememberSaveable(conversationId, maybeThread) { mutableStateOf("") }
  val options = rememberSaveable(conversationId, saver = ComposerOptions.Saver) { ComposerOptions() }
  val currentOnSent by rememberUpdatedState(onSent)
  val state = remember(viewModel, conversationId, maybeThread) {
    ComposerState(viewModel, conversationId, maybeThread, textState, options, onSent = { currentOnSent() })
  }
  var isDraftLoaded by remember(conversationId, maybeThread) { mutableStateOf(false) }
  // Picked files join the draft as they come in (#1220): it keeps them after the app was killed.
  // They stay on this phone and go up on Send (#1585).
  LaunchedEffect(state.files) {
    if (state.files.any { it.maybeDraft == null }) viewModel.attachPickedToDraft(conversationId, maybeThread)
  }
  // The draft's files and link preview are the conversation's records and the shared transfers:
  // read again when those moved (#2533), not on every message of a busy channel elsewhere.
  val draftChanges = rememberConversationChanges(viewModel, conversationId)
  // The draft's files that weren't picked in this composer: from another device, or from before the
  // app last started.
  val draftRead = rememberRead(viewModel, key = conversationId to maybeThread, changes = draftChanges) { draftFiles(conversationId, maybeThread) }
  val otherFiles = state.otherFiles(draftRead.maybeValue.orEmpty())
  // The draft's link preview (#2073), made by the core.
  val linkPreviewRead = rememberRead(viewModel, key = conversationId to maybeThread, changes = draftChanges) {
    composerLinkPreview(conversationId, maybeThread)
  }
  val sendableDraftFiles = otherFiles.filter { it.isSendable }
  // Where this composer's send stands (#1579): it keeps its content until the core has the message.
  val sendStates by viewModel.composerSend.all.collectAsState()
  val sendState = sendStates[state.key] ?: ComposerSendState.Idle
  // A message the list shows already (#2530) doesn't make the composer wait.
  val isSending = (sendState as? ComposerSendState.Sending)?.isShown == false
  // The draft's upload state of each picked file: a picture shows it's going up, or that it didn't.
  val draftStates = draftRead.maybeValue.orEmpty().associate { it.id to it.state }
  var isAttachOpen by remember { mutableStateOf(false) }
  var isPollOpen by remember { mutableStateOf(false) }
  var isStickerOpen by remember { mutableStateOf(false) }
  // The button shows only while the workspace has stickers to offer (#2132).
  val stickerPacks by rememberStickerPacks()
  // The picked picture being edited before it is sent.
  var maybeEditing by remember { mutableStateOf<PickedFile?>(null) }
  var isSendOptionsOpen by remember { mutableStateOf(false) }
  val replyTarget by ReplyTarget.current.collectAsState()
  val maybeReply = replyTarget?.takeIf { it.conversation == conversationId && maybeThread == null }
  // The camera, gallery and review flow (#1358); saved so it comes back after the app was killed.
  var maybeMediaFlow by rememberSaveable(conversationId, maybeThread, stateSaver = MediaFlowLaunch.saver) { mutableStateOf<MediaFlowLaunch?>(null) }
  val pickers = rememberAttachmentPickers(viewModel, onMediaFlow = { maybeMediaFlow = it }) { picked -> state.files += picked }
  val focus = remember { FocusRequester() }
  val chatDrop = LocalChatDrop.current
  val dropScope = rememberCoroutineScope()
  // Pasted files being copied; sending waits so the message doesn't leave without them.
  var pastingCount by remember { mutableIntStateOf(0) }
  DisposableEffect(chatDrop, viewModel) {
    chatDrop?.maybeHandler = { event -> acceptDroppedFiles(context, event, dropScope) { uri -> viewModel.importFile(uri)?.let { state.files += it } } }
    onDispose { chatDrop?.maybeHandler = null }
  }
  val composerPrefs = remember { ComposerPrefs.prefs(context) }
  var isFormatBarOpen by remember { mutableStateOf(composerPrefs.isFormatBarOpen) }
  val isSendWithEnter = remember { ComposerPrefs.prefs(context).isSendWithEnter }
  val isSharingTyping = remember { ComposerPrefs.prefs(context).isSharingTyping }
  var maybeLastTypingAt by remember { mutableStateOf<Long?>(null) }
  LaunchedEffect(maybeReply) {
    // Replying starts typing right away.
    if (maybeReply != null) focus.requestFocus()
  }
  LaunchedEffect(conversationId, maybeThread) {
    // A draft from this or another device of the user.
    val stored = viewModel.readChat { query(ChatQueries.draft(conversationId, maybeThread)).maybeBody }.orEmpty()
    if (state.text.isEmpty()) state.text = stored
    state.draftSave.stored(stored)
    // What the user was answering when the app was killed comes back with the text (#1115); a target
    // chosen here since then stays.
    if (maybeThread == null && ReplyTarget.current.value?.conversation != conversationId) {
      val maybeKept = viewModel.readChat { query(ChatQueries.draftReply(conversationId)).maybeReply }
      if (maybeKept != null && ReplyTarget.current.value?.conversation != conversationId) {
        ReplyTarget.current.value = ReplyTarget.restored(conversationId, maybeKept)
      }
    }
    isDraftLoaded = true
    // A preview lost to a restart, or of a draft from another device, is made now.
    if (state.text.isNotBlank()) state.updateLinkPreview(state.text)
    // Opened from "Drafts & sent" to go on writing (#1220).
    if (OpenedDraft.current.value == OpenedDraft.Target(conversationId, maybeThread)) {
      OpenedDraft.current.value = null
      focus.requestFocus()
    }
  }
  // The reply target is kept at once: nothing is typed for it, and the app may be killed any time
  // (#1115). Only a conversation's own composer replies, after the stored target was read.
  LaunchedEffect(isDraftLoaded, maybeReply?.messageId, maybeReply?.attachmentId) {
    if (isDraftLoaded && maybeThread == null) {
      viewModel.act(ChatActions.setDraftReply(conversationId, maybeReply?.messageId, maybeReply?.attachmentId))
    }
  }
  val maybePendingShare by PendingShare.current.collectAsState()
  LaunchedEffect(maybePendingShare, isDraftLoaded) {
    // Text and files shared from another app land in the composer; the user sends them.
    if (!isDraftLoaded || maybeThread != null) return@LaunchedEffect
    if (maybePendingShare?.conversation != conversationId) return@LaunchedEffect
    // Taken before the draft changes: a second copy of this screen (recreated during a transition)
    // finds nothing and can't append the share to the draft this one saves.
    val share = PendingShare.claim(conversationId) ?: return@LaunchedEffect
    // The claim restarts this effect; what was taken is put into the draft all the same.
    withContext(NonCancellable) {
      val (taken, failed) = share.files
        .map { it to viewModel.importSharedFile(share, it) }
        .partition { (_, maybePicked) -> maybePicked != null }
      val imported = taken.mapNotNull { (_, maybePicked) -> maybePicked }
      state.text = listOf(state.text, share.text).filter { it.isNotBlank() }.joinToString("\n")
      state.files += imported
      // At once: when files failed the picker comes back right now, and the draft's pause never ends.
      state.saveDraft(state.text)
      state.updateLinkPreview(state.text)
      state.draftSave.stored(state.text)
      val failedCount = failed.size
      if (failedCount > 0) {
        val failed = context.resources.getQuantityString(R.plurals.share_import_failed, failedCount, failedCount)
        Toast.makeText(context, failed, Toast.LENGTH_LONG).show()
      }
      // What failed stays in the inbox, and the picker comes back with it.
      viewModel.finishShare(share, failed.map { (file, _) -> file })
      // The screen may be gone by now.
      runCatching { focus.requestFocus() }
    }
  }
  LaunchedEffect(state.text) {
    if (!isDraftLoaded) return@LaunchedEffect
    val edit = state.draftSave.edit(state.text)
    delay(DRAFT_SAVE_DELAY_MS)
    state.draftSave.takeDue(edit)?.let {
      state.saveDraft(it)
      // The pause in typing is the link preview's debounce too (#2073).
      state.updateLinkPreview(it)
    }
  }
  // Leaving the app saves at once: the process may be killed before the pause is over (#158).
  LifecycleEventEffect(Lifecycle.Event.ON_STOP) { state.saveWaitingDraft() }
  // So does leaving the conversation or closing the thread: the pause's wait goes with it (#1220).
  DisposableEffect(state) {
    onDispose { state.saveWaitingDraft() }
  }
  // Where the caret is in this text, reported by the field; a text set from outside has it at the end.
  var maybeCaretAt by remember { mutableStateOf<Pair<String, Int>?>(null) }
  val caret = maybeCaretAt?.takeIf { it.first == state.text }?.second ?: state.text.length
  val maybeQuery = Mentions.activeQuery(state.text, caret)
  val members = snapshot?.conversation(conversationId)?.memberIds?.mapNotNull { snapshot.user(it) } ?: emptyList()
  // The groups the user may mention here (#206), read again whenever an `@` starts.
  val groups by produceState(emptyList<MentionableGroupItem>(), conversationId, maybeQuery != null) {
    value = viewModel.mentionableGroups(conversationId)
  }
  // Who the text's group mentions reach: the hint about members outside the conversation.
  val reach by produceState(NO_REACH, conversationId, state.text) {
    value = if ('@' in state.text) viewModel.groupMentionReach(conversationId, state.text) else NO_REACH
  }
  val mentionScope = rememberCoroutineScope()
  fun send() = state.send(ShownInComposer(snapshot?.me?.id, draftRead.maybeValue.orEmpty(), linkPreviewRead.maybeValue?.maybeReady))
  var isSendLaterOpen by remember { mutableStateOf(false) }
  // The time while @channel waits for its confirmation; none for a plain send.
  var maybeSendLaterAt by remember { mutableStateOf<Long?>(null) }
  fun schedule(dueAtMs: Long) {
    state.schedule(dueAtMs)
    maybeSendLaterAt = null
  }
  var isConfirmingChannel by remember { mutableStateOf(false) }
  // Group mentions that notify more people than the @channel setting allows unasked: how many.
  var maybeConfirmingGroups by remember { mutableStateOf<UInt?>(null) }
  maybeConfirmingGroups?.let { notified ->
    val count = notified.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
    val cap = maxMentionsPerMessage().toInt()
    AlertDialog(
      onDismissRequest = {
        maybeConfirmingGroups = null
        maybeSendLaterAt = null
      },
      title = { Text(stringResource(R.string.group_mention_confirm_title)) },
      text = {
        Text(
          if (count > cap) {
            stringResource(R.string.group_mention_confirm_capped, cap, count)
          } else {
            pluralStringResource(R.plurals.group_mention_confirm, count, count)
          },
        )
      },
      confirmButton = {
        TextButton(onClick = {
          maybeConfirmingGroups = null
          val maybeAt = maybeSendLaterAt
          if (maybeAt != null) schedule(maybeAt) else send()
        }) { Text(stringResource(R.string.send)) }
      },
      dismissButton = {
        TextButton(onClick = {
          maybeConfirmingGroups = null
          maybeSendLaterAt = null
        }) { Text(stringResource(R.string.cancel)) }
      },
    )
  }

  /**
   * Sends (or schedules for [maybeAt]) after the confirmations the text needs: @channel, or group
   * mentions notifying more people than the same setting (#206). The reach is read for this text.
   */
  fun confirmThenSend(maybeAt: Long?) {
    val confirmOver = viewModel.confirmChannelOver().toUInt()
    val go = { if (maybeAt != null) schedule(maybeAt) else send() }
    if (needsChannelConfirmation(state.text, members.size.toUInt(), confirmOver)) {
      maybeSendLaterAt = maybeAt
      isConfirmingChannel = true
      return
    }
    if ('@' !in state.text) return go()
    val checked = state.text
    mentionScope.launch {
      val notified = viewModel.groupMentionReach(conversationId, checked).notifiedCount
      // Typed on while it was read: the next tap asks again for the new text.
      if (state.text != checked) return@launch
      if (needsGroupConfirmation(notified, confirmOver)) {
        maybeSendLaterAt = maybeAt
        maybeConfirmingGroups = notified
      } else {
        go()
      }
    }
  }
  if (isConfirmingChannel) {
    AlertDialog(
      onDismissRequest = { isConfirmingChannel = false },
      title = { Text(stringResource(R.string.channel_mention_confirm_title)) },
      text = { Text(pluralStringResource(R.plurals.channel_mention_confirm, members.size, members.size)) },
      confirmButton = {
        TextButton(onClick = {
          isConfirmingChannel = false
          val maybeAt = maybeSendLaterAt
          if (maybeAt != null) schedule(maybeAt) else send()
        }) { Text(stringResource(R.string.send)) }
      },
      dismissButton = {
        TextButton(onClick = {
          isConfirmingChannel = false
          maybeSendLaterAt = null
        }) { Text(stringResource(R.string.cancel)) }
      },
    )
  }
  val canSend = (state.text.isNotBlank() || state.files.isNotEmpty() || sendableDraftFiles.isNotEmpty()) && pastingCount == 0
  val voice = rememberVoiceControls(viewModel, VoiceOwner(conversationId, maybeThread))
  val voicePolicy = snapshot?.security?.voiceMessagePolicy ?: VoiceMessagePolicy()
  // The record button stands in for the send button while there is nothing to send; a recording
  // or take of this composer keeps it whatever the policy says now.
  val showsVoice = voice.isActive || (voicePolicy.enabled && !canSend && !isSending)
  fun trySend() = confirmThenSend(null)
  fun pick(done: Completion) {
    state.text = done.text
    maybeCaretAt = done.text to done.caret
  }
  Column(Modifier.fillMaxWidth()) {
    EmojiSuggestions(state.text, caret) { emoji -> pick(EmojiInput.complete(state.text, emoji, caret)) }
    if (maybeQuery != null) {
      val priority = Mentions.priority(
        viewModel.feedSeed(conversationId)?.messages.orEmpty(),
        snapshot?.me?.id.orEmpty(),
        members,
        composerPrefs.recentMentions,
      )
      val users = Mentions.suggestions(maybeQuery, members, priority = priority)
      val adminsName = stringResource(R.string.group_mention_admins)
      val shownGroups = Mentions.groupSuggestions(maybeQuery, groups, adminsName)
      SuggestionCount(users.size + shownGroups.size)
      if (users.isNotEmpty() || shownGroups.isNotEmpty()) {
        ComposerPanel {
          Column {
            users.forEach { user ->
              SuggestionRow("@${user.username} · ${user.displayName}") {
                composerPrefs.noteMention(user.username)
                pick(Mentions.complete(state.text, user, caret))
              }
            }
            shownGroups.forEach { group ->
              val notified = group.notifiedCount.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
              SuggestionRow(
                "@${group.handle} · ${Mentions.shownName(group, adminsName)} · " +
                  pluralStringResource(R.plurals.group_mention_people, notified, notified),
              ) { pick(Mentions.complete(state.text, group.handle, caret)) }
            }
          }
        }
      }
    }
    if (reach.outsideCount > 0u) {
      val outside = reach.outsideCount.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
      ComposerPanel {
        Text(
          pluralStringResource(R.plurals.group_mention_outside, outside, outside),
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.onSurfaceVariant,
          modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
      }
    }
    ComposerLinkPreviewCard(linkPreviewRead.maybeValue ?: ComposerLinkPreview()) {
      viewModel.act(ChatActions.removeComposerLinkPreview(conversationId, maybeThread))
    }
    maybeReply?.let { reply ->
      ComposerPanel {
        // Marked like a quote in a bubble: the accent bar says what the message will answer.
        Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min), verticalAlignment = Alignment.CenterVertically) {
          Box(
            Modifier
              .padding(start = 12.dp, top = 10.dp, bottom = 10.dp)
              .width(3.dp)
              .fillMaxHeight()
              .background(MaterialTheme.colorScheme.primary),
          )
          reply.maybeImage?.let { image ->
            Box(Modifier.padding(start = 8.dp).size(28.dp).clip(RoundedCornerShape(4.dp))) {
              Thumbnail(image, ContentScale.Crop)
            }
          }
          Text(
            stringResource(R.string.replying_to, reply.authorName.ifEmpty { reply.maybeAuthorId?.let { snapshot?.name(it) }.orEmpty() }) + ": " + reply.excerpt,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.weight(1f).padding(start = 8.dp),
          )
          IconButton(onClick = { ReplyTarget.current.value = null }) {
            Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.cancel))
          }
        }
      }
    }
    if (state.files.isNotEmpty() || otherFiles.isNotEmpty()) {
      FlowRow(
        Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
      ) {
        for (file in state.files) {
          if (PictureEdits.isEditable(file.mediaType)) {
            // Pictures show as themselves: a tap opens the editor, the corner removes them.
            PictureAttachment(
              file = file,
              maybeUpload = file.maybeDraft?.id?.let(draftStates::get),
              onEdit = { maybeEditing = file },
              onRemove = { state.removeFile(file) },
            )
            continue
          }
          val removeLabel = stringResource(R.string.composer_remove_file, file.fileName)
          InputChip(
            selected = false,
            onClick = { state.removeFile(file) },
            label = { Text(file.fileName, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            leadingIcon = { Icon(painterResource(R.drawable.ic_attach_file), contentDescription = null, modifier = Modifier.size(18.dp)) },
            trailingIcon = { Icon(Icons.Filled.Close, contentDescription = removeLabel, modifier = Modifier.size(18.dp)) },
            modifier = Modifier.widthIn(max = 240.dp),
          )
        }
        for (item in otherFiles) {
          DraftFileAttachment(item, onRemove = { viewModel.removeDraftFile(conversationId, maybeThread, item.id) })
        }
      }
    }
    val flags = listOfNotNull(
      stringResource(R.string.priority_urgent).takeIf { options.priority == "urgent" },
      stringResource(R.string.priority_important).takeIf { options.priority == "important" },
      stringResource(R.string.option_acknowledge).takeIf { options.wantsAcknowledgement },
      stringResource(R.string.option_silent).takeIf { options.isSilent },
      stringResource(R.string.option_also_to_channel).takeIf { options.alsoToChannel },
    )
    if (flags.isNotEmpty()) {
      // What the next send carries, as a chip that opens the options again.
      AssistChip(
        onClick = { isSendOptionsOpen = true },
        label = { Text(flags.joinToString(" · "), maxLines = 1, overflow = TextOverflow.Ellipsis) },
        leadingIcon = { Icon(painterResource(R.drawable.ic_notification), contentDescription = null, modifier = Modifier.size(16.dp)) },
        modifier = Modifier.padding(horizontal = 12.dp),
      )
    }
    (sendState as? ComposerSendState.Failed)?.let { failed ->
      SendFailure(
        reason = failed.reason,
        onRetry = ::trySend,
        onDismiss = { viewModel.composerSend.dismiss(state.key) },
      )
    }
    ComposerField(
      text = state.text,
      caret = caret,
      onCaretChange = { maybeCaretAt = state.text to it },
      onTextChange = {
        state.type(it)
        val now = System.currentTimeMillis()
        if (isSharingTyping && shouldNotifyTyping(it, now, maybeLastTypingAt)) {
          maybeLastTypingAt = now
          viewModel.act(ChatActions.typing(conversationId, maybeThread))
        }
      },
      onPasteFiles = { uris ->
        // The keyboard's permission to read these ends when the receiver returns: open them now
        // (cheap), copy in the background. Leaving the conversation cancels the copy.
        val sources = uris.mapNotNull { viewModel.openPasted(it) }
        if (sources.size < uris.size) viewModel.showFailure(R.string.composer_paste_failed)
        if (sources.isNotEmpty()) {
          pastingCount += sources.size
          dropScope.launch {
            try {
              sources.forEach { source ->
                try {
                  val maybePicked = viewModel.importPasted(source)
                  if (maybePicked != null) state.files += maybePicked else viewModel.showFailure(R.string.composer_paste_failed)
                } finally {
                  source.close()
                  pastingCount -= 1
                }
              }
            } finally {
              sources.forEach { it.close() }
            }
          }
        }
      },
      isPasting = pastingCount > 0,
      canSend = canSend,
      isSending = isSending,
      isSendWithEnter = isSendWithEnter,
      focus = focus,
      onAttach = { isAttachOpen = true },
      maybeOnStickers = { isStickerOpen = true }.takeIf { stickerPacks.isNotEmpty() },
      onCamera = pickers.openCamera,
      onSend = ::trySend,
      onSendOptions = { isSendOptionsOpen = true },
      isFormatBarOpen = isFormatBarOpen,
      onFormatBarToggle = {
        isFormatBarOpen = !isFormatBarOpen
        composerPrefs.setFormatBarOpen(isFormatBarOpen)
      },
      maybeVoiceBar = if (voice.isActive) {
        { VoiceBar(viewModel, voice) }
      } else {
        null
      },
      maybeTrailing = if (showsVoice) {
        { modifier -> VoiceButton(viewModel, voice, voicePolicy, SEND_BUTTON_SIZE, state::sendVoice, modifier) }
      } else {
        null
      },
    )
  }
  if (isAttachOpen) {
    // A poll goes to the conversation, not into a thread (#205).
    AttachSheet(pickers, onDismiss = { isAttachOpen = false }, maybeOnPoll = { isPollOpen = true }.takeIf { maybeThread == null && canCreatePoll })
  }
  if (isPollOpen) PollSheet(viewModel, conversationId, onDismiss = { isPollOpen = false })
  if (isStickerOpen) StickerSheet(viewModel, conversationId, maybeThread, stickerPacks, onDismiss = { isStickerOpen = false })
  maybeMediaFlow?.let { launch ->
    MediaFlow(
      viewModel = viewModel,
      key = MediaDraftKey(conversationId, maybeThread),
      launch = launch,
      conversationName = snapshot?.conversation(conversationId)?.name.orEmpty(),
      initialCaption = state.text,
      onClose = { maybeMediaFlow = null },
      onSend = { picked, caption ->
        maybeMediaFlow = null
        // The caption is the message's text: it goes with the pictures as one message.
        state.files += picked
        state.text = caption
        trySend()
      },
    )
  }
  maybeEditing?.let { editing ->
    PictureEditor(
      viewModel = viewModel,
      file = editing,
      onCancel = { maybeEditing = null },
      onDone = { edited ->
        state.replaceFile(editing, edited)
        maybeEditing = null
      },
    )
  }
  if (isSendOptionsOpen) {
    SendOptionsSheet(onDismiss = { isSendOptionsOpen = false }) {
      SendOptionsSection(
        priority = options.priority,
        onPriority = { options.priority = it },
        wantsAcknowledgement = options.wantsAcknowledgement,
        onAcknowledgement = { options.wantsAcknowledgement = it },
        isSilent = options.isSilent,
        onSilent = { options.isSilent = it },
        maybeAlsoToChannel = options.alsoToChannel.takeIf { maybeThread != null },
        onAlsoToChannel = { options.alsoToChannel = it },
      )
      SendLaterRow(
        viewModel = viewModel,
        canSchedule = state.text.isNotBlank() && state.files.isEmpty() && sendableDraftFiles.isEmpty(),
        hasFiles = state.files.isNotEmpty() || sendableDraftFiles.isNotEmpty(),
        onOpen = {
          isSendOptionsOpen = false
          isSendLaterOpen = true
        },
      )
    }
  }
  if (isSendLaterOpen) {
    SendLaterSheet(
      viewModel = viewModel,
      onPick = { dueAtMs ->
        isSendLaterOpen = false
        confirmThenSend(dueAtMs)
      },
      onDismiss = { isSendLaterOpen = false },
    )
  }
}

/**
 * The message field as in the common messengers (#315, #704): a rounded pill with attach on the
 * left and the camera on the right inside it, and a round accent send button beside it. While there
 * is nothing to send, the button records a voice message (#204, [maybeTrailing]); a recording or
 * take shows in the pill instead of the field ([maybeVoiceBar]). A long-press on send opens how the
 * message is sent (priority, receipts, silent), as Telegram's and Signal's send buttons do.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ComposerField(
  text: String,
  onTextChange: (String) -> Unit,
  caret: Int,
  onCaretChange: (Int) -> Unit,
  onPasteFiles: (List<Uri>) -> Unit,
  isPasting: Boolean,
  canSend: Boolean,
  isSending: Boolean,
  isSendWithEnter: Boolean,
  focus: FocusRequester,
  onAttach: () -> Unit,
  /** Opens the sticker sheet (#2132); null while the workspace has no stickers. */
  maybeOnStickers: (() -> Unit)?,
  onCamera: () -> Unit,
  onSend: () -> Unit,
  onSendOptions: () -> Unit,
  isFormatBarOpen: Boolean,
  onFormatBarToggle: () -> Unit,
  maybeVoiceBar: (@Composable () -> Unit)? = null,
  maybeTrailing: (@Composable (Modifier) -> Unit)? = null,
) {
  // The field's own text and selection: formatting acts on the selection. A text set from outside
  // (a mention picked, a draft restored, the field cleared) puts the caret at its end.
  var field by remember { mutableStateOf(TextFieldValue(text, TextRange(text.length))) }
  val value = if (field.text == text) field else TextFieldValue(text, TextRange(caret.coerceIn(0, text.length)))
  val scheme = MaterialTheme.colorScheme
  val styleColors = ComposerStyleColors(
    marker = scheme.onSurfaceVariant,
    quote = scheme.onSurfaceVariant,
    link = scheme.primary,
    mention = scheme.primary,
    codeBackground = scheme.onSurface.copy(alpha = 0.08f),
  )
  // Presentation only: the text, the caret and the input method's composition stay as they are.
  val styleTransformation = remember(text, styleColors) {
    ComposerStyleTransformation(styledComposerText(text, composerStyleSpans(text), styleColors))
  }
  fun update(next: TextFieldValue) {
    field = next
    if (next.text != text) onTextChange(next.text)
    if (next.selection.collapsed) onCaretChange(next.selection.end)
  }
  val active = if (isFormatBarOpen) remember(value.text, value.selection) { value.activeFormats() } else emptySet()
  Column {
    if (isPasting) {
      LinearProgressIndicator(Modifier.fillMaxWidth().padding(horizontal = 12.dp))
    }
    if (isFormatBarOpen && maybeVoiceBar == null) {
      FormatBar(ComposerFormat.entries, active = active, onFormat = { format -> update(value.formatted(format)) })
    }
    Row(
      Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, top = 4.dp, bottom = 6.dp),
      verticalAlignment = Alignment.Bottom,
    ) {
      Surface(
        shape = RoundedCornerShape(COMPOSER_CORNER),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        modifier = Modifier.weight(1f),
      ) {
        if (maybeVoiceBar != null) {
          maybeVoiceBar()
          return@Surface
        }
        Row(Modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.Bottom) {
          IconButton(onClick = onAttach, modifier = Modifier.padding(vertical = 4.dp)) {
            Icon(painterResource(R.drawable.ic_attach_file), contentDescription = stringResource(R.string.attach))
          }
          val composerHint = stringResource(R.string.composer_hint)
          TextField(
            value = value,
            // Enter and Backspace at a block carry on or leave it, unless the keyboard is composing.
            onValueChange = { next -> update(interceptKey(value, next) ?: next) },
            visualTransformation = styleTransformation,
            placeholder = { Text(composerHint, style = MaterialTheme.typography.bodyLarge) },
            textStyle = MaterialTheme.typography.bodyLarge,
            modifier = Modifier
              .weight(1f)
              // The placeholder is not a name: TalkBack would read "edit box" only (A11y #2285).
              .semantics { contentDescription = composerHint }
              .focusRequester(focus)
              // Pasted pictures and what the keyboard inserts (GIFs, stickers) become attachments (#2053).
              .contentReceiver { content ->
                val uris = mutableListOf<Uri>()
                val rest = content.consume { item -> item.uri?.also { uris += it } != null }
                if (uris.isNotEmpty()) onPasteFiles(uris)
                rest
              }
              .onPreviewKeyEvent { event ->
                // Hardware keyboards: Enter sends when the user chose so, Ctrl+Enter always; Shift+Enter
                // is a new line; Up in an empty field edits the last message (#2075).
                val isSendKey = isSendShortcut(event, isSendWithEnter)
                if (isSendKey && canSend) onSend()
                val isEditLast = isEditLastShortcut(event, text.isEmpty())
                if (isEditLast) ChatShortcuts.editLast.tryEmit(Unit)
                isSendKey || isEditLast
              },
            maxLines = 6,
            colors = TextFieldDefaults.colors(
              focusedContainerColor = Color.Transparent,
              unfocusedContainerColor = Color.Transparent,
              disabledContainerColor = Color.Transparent,
              focusedIndicatorColor = Color.Transparent,
              unfocusedIndicatorColor = Color.Transparent,
              disabledIndicatorColor = Color.Transparent,
            ),
            keyboardOptions = textKeyboard(imeAction = if (isSendWithEnter) ImeAction.Send else ImeAction.Default),
            keyboardActions = KeyboardActions(onSend = { if (canSend) onSend() }),
          )
          val formatLabel = stringResource(if (isFormatBarOpen) R.string.composer_format_hide else R.string.composer_format_show)
          IconToggleButton(
            checked = isFormatBarOpen,
            onCheckedChange = { onFormatBarToggle() },
            modifier = Modifier.padding(vertical = 4.dp).semantics { contentDescription = formatLabel },
          ) {
            Text("Aa", style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
          }
          // While typing the field needs the room; stickers and the camera come back when it is empty.
          if (text.isEmpty() && maybeOnStickers != null) {
            IconButton(onClick = maybeOnStickers, modifier = Modifier.padding(vertical = 4.dp)) {
              Icon(painterResource(R.drawable.ic_sticky_note), contentDescription = stringResource(R.string.stickers))
            }
          }
          if (text.isEmpty()) {
            IconButton(onClick = onCamera, modifier = Modifier.padding(vertical = 4.dp)) {
              Icon(painterResource(R.drawable.ic_photo_camera), contentDescription = stringResource(R.string.attach_camera))
            }
          }
        }
      }
      if (maybeTrailing != null) {
        maybeTrailing(Modifier.padding(start = 6.dp, bottom = 4.dp))
        return@Row
      }
      SendButton(canSend, isSending, onSend, onSendOptions)
    }
  }
}

/**
 * A send the core didn't take (#1579): why, at the composer, with "Try again". The text and files
 * are still in the composer; the retry sends them as the same message.
 */
@Composable
private fun SendFailure(@StringRes reason: Int, onRetry: () -> Unit, onDismiss: () -> Unit) {
  Row(
    Modifier
      .fillMaxWidth()
      .padding(horizontal = 16.dp)
      .semantics { liveRegion = LiveRegionMode.Polite },
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(
      stringResource(R.string.composer_send_failed, stringResource(reason)),
      style = MaterialTheme.typography.bodySmall,
      color = MaterialTheme.colorScheme.error,
      modifier = Modifier.weight(1f),
    )
    TextButton(onClick = onRetry) { Text(stringResource(R.string.retry)) }
    IconButton(onClick = onDismiss) {
      Icon(Icons.Filled.Close, contentDescription = stringResource(R.string.composer_send_failed_dismiss))
    }
  }
}

/**
 * Emoji for the `:name` being typed, from the core's catalog (all of Unicode); a tap puts the
 * emoji in. Emoji newer than the device's font are left out: they would show as empty boxes.
 */
@Composable
private fun EmojiSuggestions(text: String, caret: Int, onPick: (String) -> Unit) {
  val maybeQuery = EmojiInput.activeQuery(text, caret) ?: return
  val suggestions = remember(maybeQuery) {
    val paint = Paint()
    emojiSuggestions(maybeQuery, (MAX_EMOJI_SUGGESTIONS * 4).toUInt())
      .filter { PaintCompat.hasGlyph(paint, it.emoji) }
      .take(MAX_EMOJI_SUGGESTIONS)
  }
  // The workspace's own emoji first (issue #207): they are what somebody typing a name there means.
  val custom by rememberWorkspaceEmoji(maybeQuery, MAX_EMOJI_SUGGESTIONS)
  if (suggestions.isEmpty() && custom.isEmpty()) return
  SuggestionCount(suggestions.size + custom.size)
  // The workspace emoji arrive after the built-in ones are composed: without this the row keeps
  // the first built-in chip as its anchor and the new ones land out of view on the left.
  val listState = rememberLazyListState()
  LaunchedEffect(maybeQuery, custom) { listState.scrollToItem(0) }
  // Filled like the composer: messages run on behind it (#1966) and must not show through.
  val chipColors = AssistChipDefaults.assistChipColors(containerColor = MaterialTheme.colorScheme.surfaceContainerHigh)
  LazyRow(
    state = listState,
    modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    horizontalArrangement = Arrangement.spacedBy(6.dp),
  ) {
    items(custom, key = { "custom:" + it.sha256 + it.shortcode }) { item ->
      val name = ":${item.shortcode}:"
      AssistChip(
        onClick = { onPick(name) },
        leadingIcon = {
          CustomEmojiPicture(item.sha256, name, Modifier.size(WORKSPACE_SUGGESTION_SIZE))
        },
        label = { Text(name) },
        colors = chipColors,
      )
    }
    items(suggestions, key = { it.emoji }) { suggestion ->
      AssistChip(
        onClick = { onPick(suggestion.emoji) },
        label = { Text("${suggestion.emoji} :${suggestion.shortcode}:") },
        colors = chipColors,
      )
    }
  }
}

/** A picked picture in the composer: its thumbnail opens the editor, the corner button removes it. */
@Composable
private fun PictureAttachment(file: PickedFile, maybeUpload: DraftFileState?, onEdit: () -> Unit, onRemove: () -> Unit) {
  val maybePicture by produceState<ImageBitmap?>(null, file.path) { value = Pictures.file(file.path, ATTACHMENT_THUMB_PX) }
  val editLabel = stringResource(R.string.composer_edit_picture, file.fileName)
  Box(Modifier.size(ATTACHMENT_THUMB + REMOVE_OVERHANG)) {
    Box(
      Modifier
        .align(Alignment.BottomStart)
        .size(ATTACHMENT_THUMB)
        .clip(RoundedCornerShape(12.dp))
        .background(MaterialTheme.colorScheme.surfaceContainerHighest)
        .clickable(onClickLabel = editLabel, onClick = onEdit),
    ) {
      maybePicture?.let { Image(it, contentDescription = file.fileName, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize()) }
      UploadMark(maybeUpload, Modifier.align(Alignment.Center))
      Icon(
        Icons.Filled.Edit,
        contentDescription = null,
        tint = Color.White,
        modifier = Modifier
          .align(Alignment.BottomStart)
          .padding(4.dp)
          .background(Color.Black.copy(alpha = 0.5f), CircleShape)
          .padding(3.dp)
          .size(14.dp),
      )
    }
    // A 48 dp target (A11y #2285) that reaches past the thumbnail, so its middle still opens the
    // editor; the 24 dp badge sits on the thumbnail's corner.
    Box(
      Modifier
        .align(Alignment.TopEnd)
        .size(48.dp)
        .clickable(role = Role.Button, onClickLabel = stringResource(R.string.composer_remove_file, file.fileName), onClick = onRemove),
    ) {
      Box(
        Modifier
          .align(Alignment.TopEnd)
          .offset(x = -(REMOVE_OVERHANG - 6.dp), y = REMOVE_OVERHANG - 6.dp)
          .size(24.dp)
          .clip(CircleShape)
          .background(MaterialTheme.colorScheme.inverseSurface),
        contentAlignment = Alignment.Center,
      ) {
        Icon(
          Icons.Filled.Close,
          contentDescription = stringResource(R.string.composer_remove_file, file.fileName),
          tint = MaterialTheme.colorScheme.inverseOnSurface,
          modifier = Modifier.size(16.dp),
        )
      }
    }
  }
}

/**
 * How a picked picture's draft upload stands (#1579): a ring while it goes up, a mark when it
 * didn't (the message then sends it again). Nothing once it is up, or while it isn't in the draft.
 */
@Composable
private fun UploadMark(maybeUpload: DraftFileState?, modifier: Modifier) {
  when (maybeUpload) {
    DraftFileState.UPLOADING -> {
      val label = stringResource(R.string.composer_file_uploading)
      CircularProgressIndicator(
        modifier = modifier
          .size(24.dp)
          .background(Color.Black.copy(alpha = 0.4f), CircleShape)
          .padding(3.dp)
          .semantics { contentDescription = label },
        color = Color.White,
        strokeWidth = 2.dp,
      )
    }
    DraftFileState.FAILED, DraftFileState.UNKNOWN -> Icon(
      painterResource(R.drawable.ic_warning),
      contentDescription = stringResource(R.string.composer_draft_file_failed),
      tint = MaterialTheme.colorScheme.onError,
      modifier = modifier
        .size(24.dp)
        .background(MaterialTheme.colorScheme.error, CircleShape)
        .padding(3.dp),
    )
    else -> {}
  }
}

/**
 * A file of the draft that wasn't picked here (#1220): attached on another device, or before the app
 * last started. A tap removes it, as with the picked files; one that won't go out says why.
 */
@Composable
private fun DraftFileAttachment(item: DraftFileItem, onRemove: () -> Unit) {
  val maybeStatus = when (item.state) {
    DraftFileState.FAILED, DraftFileState.UNKNOWN -> R.string.composer_draft_file_failed
    DraftFileState.EXPIRED -> R.string.composer_draft_file_expired
    DraftFileState.UPLOADING, DraftFileState.READY, DraftFileState.ON_THIS_DEVICE -> null
  }
  val maybePicture by rememberThumbnail(item.maybeThumbnail, ATTACHMENT_THUMB_PX)
  val removeLabel = stringResource(R.string.composer_remove_file, item.fileName)
  InputChip(
    selected = false,
    onClick = onRemove,
    label = {
      Column {
        Text(item.fileName, maxLines = 1, overflow = TextOverflow.Ellipsis)
        maybeStatus?.let {
          Text(stringResource(it), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error, maxLines = 1)
        }
      }
    },
    leadingIcon = {
      val picture = maybePicture
      if (picture != null) {
        Image(picture, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.size(24.dp).clip(RoundedCornerShape(4.dp)))
      } else {
        Icon(painterResource(R.drawable.ic_attach_file), contentDescription = null, modifier = Modifier.size(18.dp))
      }
    },
    trailingIcon = { Icon(Icons.Filled.Close, contentDescription = removeLabel, modifier = Modifier.size(18.dp)) },
    border = if (maybeStatus != null) {
      BorderStroke(1.dp, MaterialTheme.colorScheme.error)
    } else {
      InputChipDefaults.inputChipBorder(enabled = true, selected = false)
    },
    modifier = Modifier.widthIn(max = 240.dp),
  )
}

/** The round send button: tap sends, long-press (also with nothing typed yet) sets how. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SendButton(canSend: Boolean, isSending: Boolean, onSend: () -> Unit, onSendOptions: () -> Unit) {
  val haptics = LocalHapticFeedback.current
  val scheme = MaterialTheme.colorScheme
  Box(
    Modifier
      .padding(start = 6.dp, bottom = 4.dp)
      .size(SEND_BUTTON_SIZE)
      .clip(CircleShape)
      .background(if (canSend) scheme.primary else scheme.surfaceContainerHigh)
      .combinedClickable(
        role = Role.Button,
        onClickLabel = stringResource(R.string.send),
        onLongClickLabel = stringResource(R.string.send_options),
        onClick = {
          if (canSend && !isSending) {
            // A light tap as the message leaves; the system's touch-feedback setting decides if it is felt (#2004).
            haptics.performHapticFeedback(HapticFeedbackType.ContextClick)
            onSend()
          }
        },
        onLongClick = {
          haptics.performHapticFeedback(HapticFeedbackType.LongPress)
          onSendOptions()
        },
      )
      .semantics { if (!canSend || isSending) disabled() },
    contentAlignment = Alignment.Center,
  ) {
    if (isSending) {
      // The core hasn't taken the message yet (#1579): the button says so instead of going blank.
      val label = stringResource(R.string.composer_sending)
      CircularProgressIndicator(
        modifier = Modifier.size(22.dp).semantics { contentDescription = label },
        color = scheme.onPrimary,
        strokeWidth = 2.dp,
      )
    } else {
      Icon(
        Icons.AutoMirrored.Filled.Send,
        contentDescription = stringResource(R.string.send),
        tint = if (canSend) scheme.onPrimary else scheme.onSurfaceVariant.copy(alpha = 0.6f),
      )
    }
  }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SendOptionsSheet(onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
  ModalBottomSheet(onDismissRequest = onDismiss) {
    Column(Modifier.padding(bottom = 24.dp), content = content)
  }
}

/** Priority, read confirmation, silent and "also send to channel": the send button's long-press. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SendOptionsSection(
  priority: String,
  onPriority: (String) -> Unit,
  wantsAcknowledgement: Boolean,
  onAcknowledgement: (Boolean) -> Unit,
  isSilent: Boolean,
  onSilent: (Boolean) -> Unit,
  maybeAlsoToChannel: Boolean?,
  onAlsoToChannel: (Boolean) -> Unit,
) {
  Text(
    stringResource(R.string.send_options),
    style = MaterialTheme.typography.titleSmall,
    modifier = Modifier.padding(horizontal = 24.dp, vertical = 4.dp),
  )
  FlowRow(Modifier.padding(horizontal = 24.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
    for ((value, label) in PRIORITIES) {
      FilterChip(selected = priority == value, onClick = { onPriority(value) }, label = { Text(stringResource(label)) })
    }
  }
  OptionSwitch(R.string.option_acknowledge, wantsAcknowledgement, onAcknowledgement)
  OptionSwitch(R.string.option_silent, isSilent, onSilent)
  maybeAlsoToChannel?.let { OptionSwitch(R.string.option_also_to_channel, it, onAlsoToChannel) }
}

@Composable
private fun OptionSwitch(label: Int, isOn: Boolean, onChange: (Boolean) -> Unit) {
  Row(
    Modifier
      .fillMaxWidth()
      .heightIn(min = 48.dp)
      .toggleable(value = isOn, role = Role.Switch, onValueChange = onChange)
      .padding(horizontal = 24.dp, vertical = 8.dp),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    Text(stringResource(label), modifier = Modifier.weight(1f))
    Switch(checked = isOn, onCheckedChange = null)
  }
}
