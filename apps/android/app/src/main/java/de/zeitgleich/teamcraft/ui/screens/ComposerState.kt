package de.zeitgleich.teamcraft.ui.screens

import androidx.annotation.StringRes
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Job
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ComposerSend
import de.zeitgleich.teamcraft.core.DraftCopy
import de.zeitgleich.teamcraft.core.DraftFileItem
import de.zeitgleich.teamcraft.core.DraftFileState
import de.zeitgleich.teamcraft.core.DraftFiles
import de.zeitgleich.teamcraft.core.LINK_PREVIEW_AS_SHOWN
import de.zeitgleich.teamcraft.core.LinkPreview
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageExtras
import de.zeitgleich.teamcraft.core.PickedFile
import de.zeitgleich.teamcraft.core.SendAttempt
import de.zeitgleich.teamcraft.core.SendContent
import de.zeitgleich.teamcraft.core.SendOptions
import de.zeitgleich.teamcraft.core.ShownSends
import de.zeitgleich.teamcraft.crash.Perf
import de.zeitgleich.teamcraft.ui.entry
import uniffi.teamcraft_ffi.PerfMeasure
import uniffi.teamcraft_ffi.emojiConvert

/**
 * What one composer holds and does, apart from how it looks: the text and its draft, the picked
 * files, the reply and the send options; sending, scheduling and getting everything back when a
 * send fails. One per conversation and thread. [Composer] draws it and passes on what the user does.
 *
 * A send outlives the screen ([ComposerHost.sendFromComposer]): what it changes here afterwards is
 * then seen by nobody, and what must last goes to the draft.
 */
internal class ComposerState(
  private val host: ComposerHost,
  private val conversationId: String,
  private val maybeThread: String?,
  /** Kept by the screen across a rotation, so it is made there. */
  textState: MutableState<String>,
  val options: ComposerOptions,
  /** A message left the composer. */
  private val onSent: () -> Unit,
  private val convertEmoji: (String) -> String = ::emojiConvert,
) {
  /** This composer among all: its picked files and its send are kept under it. */
  val key = host.pickedKey(conversationId, maybeThread)
  var text by textState

  /** Kept in the view model: picked files survive looking at another conversation (until sent). */
  var files by host.pickedFiles.entry(key, emptyList())
  val draftSave = DraftSave()

  /**
   * The draft's files of a send the list shows already (#2729): out of the composer until the core
   * has the message, back in it when the core refused it.
   */
  private var shownDraftIds by mutableStateOf(emptySet<String>())

  /**
   * This text's message ID after a failed try, so a retry after a lost answer holds one message. Gone
   * once the server took it or the text changes: a later message with the same words is another one.
   */
  private var maybeScheduleAttempt: ScheduleAttempt? = null

  /** What the next message answers; a thread's composer has no reply of its own. */
  private val maybeReply: ReplyTarget.Target?
    get() = ReplyTarget.current.value?.takeIf { it.conversation == conversationId && maybeThread == null }

  /** The [draft]'s files not picked here: from another device, or from before the app last started. */
  fun otherFiles(draft: List<DraftFileItem>): List<DraftFileItem> = DraftFiles.others(draft, files, host.goneDraftFiles + shownDraftIds)

  /** The user typed. */
  fun type(typed: String) {
    text = typed
    if (maybeScheduleAttempt?.text != typed) maybeScheduleAttempt = null
  }

  fun saveDraft(body: String) {
    host.act(ChatActions.setDraft(conversationId, maybeThread, body))
  }

  /** The composer or the app goes: a text still waiting for the typing pause is stored at once. */
  fun saveWaitingDraft() {
    draftSave.takePending()?.let(::saveDraft)
  }

  /** The core makes the link preview of [body] (#2073). */
  fun updateLinkPreview(body: String) {
    host.act(ChatActions.updateComposerLink(conversationId, maybeThread, body))
  }

  fun removeFile(file: PickedFile) {
    files = files - file
    host.removePicked(conversationId, maybeThread, file)
  }

  /** The edited picture replaces the one in the draft, which may have joined it meanwhile. */
  fun replaceFile(original: PickedFile, edited: PickedFile) {
    val replaced = files.firstOrNull { it.path == original.path } ?: original
    files = files.map { if (it.path == original.path) edited else it }
    host.removePicked(conversationId, maybeThread, replaced)
  }

  /** A voice message goes alone, with the send options and the reply chosen (#204); the draft stays. */
  fun sendVoice(voice: PickedFile) {
    host.act(ChatActions.send(conversationId, "", sendOptions(listOf(voice))))
    resetOptions()
  }

  fun send(shown: ShownInComposer) {
    val otherFiles = otherFiles(shown.draftFiles)
    // A file the server held too long is gone: the user decides, nothing goes out without it unsaid.
    if (otherFiles.any { it.state == DraftFileState.EXPIRED }) {
      host.showFailure(R.string.composer_draft_files_expired)
      return
    }
    // `:)` and `:tada:` become emoji, as on desktop.
    val body = convertEmoji(text.trim())
    val content = Content(text, maybeReply, options.copy(), files, otherFiles.filter { it.isSendable })
    // The message shows in the list in this frame, as on desktop (#2530), with what the core's row
    // will show besides the text (#2729): the quote, the markers, the files with the draft's
    // thumbnails. A send whose quote or files the composer can't draw yet waits for the core.
    val maybeShownFiles = ShownSends.draftItemsOf(content.files, content.draftFiles, shown.draftFiles)
    val canShow = (content.maybeReply == null || content.maybeReply.maybeShownQuote != null) && maybeShownFiles != null
    val maybeAuthor = shown.maybeMe?.takeIf { canShow }
    // Null while this composer's send runs: a second tap doesn't send twice.
    val attempt = host.composerSend.start(
      key,
      SendContent(body, content.files.map { it.path }, content.draftFiles.map { it.id }),
      isShown = maybeAuthor != null,
    ) ?: return
    val maybeRow = maybeAuthor?.let { shownRow(attempt, it, body, content, maybeShownFiles.orEmpty(), shown.maybeLinkPreview) }
    val sendOptions = sendOptions(content.files, content.draftFiles).copy(
      maybeClientMessageId = attempt.clientMessageId,
      linkPreview = LINK_PREVIEW_AS_SHOWN,
    )
    // The core compares the text sent with the one its preview is for: a link changed in the last
    // pause goes out without a preview, never with one nobody saw (#2073).
    updateLinkPreview(body)
    val shownIds = maybeShownFiles.orEmpty().map { it.id }.toSet()
    maybeRow?.let {
      host.shownSends.show(it)
      text = ""
      // The files go with the row; the draft keeps them until the core has the message.
      files = files.filterNot { file -> file.path in content.paths }
      shownDraftIds = shownDraftIds + shownIds
      resetOptions()
    }
    // Otherwise the composer clears once the core has the message; until then it shows it's
    // sending. A failure comes back here with "Try again" (#1579), with what a shown row took.
    host.sendFromComposer(
      key,
      attempt,
      ChatActions.send(conversationId, body, sendOptions),
      onFailed = {
        maybeRow?.let {
          host.shownSends.withdraw(it.place, it.message.id)
          shownDraftIds = shownDraftIds - shownIds
          restore(content)
        }
      },
    ) {
      // Performance data: from the queued message until the server took it (the feed has no
      // pending message left). Plain messages in the conversation only.
      if (maybeThread == null && content.hasNoFiles) Perf.begin(PerfMeasure.MESSAGE_SEND, conversationId)
      // The core has it: the next read of the list has its row, under either ID.
      maybeRow?.let { host.shownSends.confirm(it.place, it.message.id) }
      host.pickedSent(content.files, content.draftFiles.map { it.id })
      shownDraftIds = shownDraftIds - shownIds
      files = files.filterNot { it.path in content.paths }
      // Typed on while it was sent: that is the next message, it stays.
      if (text == (if (maybeRow == null) content.text else "")) clearText()
      if (maybeRow == null) resetOptions()
    }
  }

  /** The server keeps the message until [dueAtMs]; it can't have files. */
  fun schedule(dueAtMs: Long) {
    val typed = text
    val id = maybeScheduleAttempt?.takeIf { it.text == typed }?.clientMessageId ?: DraftCopy.newId()
    maybeScheduleAttempt = null
    val body = convertEmoji(typed.trim())
    val sendOptions = sendOptions(emptyList()).copy(maybeClientMessageId = id, linkPreview = LINK_PREVIEW_AS_SHOWN)
    updateLinkPreview(body)
    // The server may refuse it: the text comes back, and the failure shows like any other.
    host.act(ChatActions.schedule(conversationId, body, sendOptions, dueAtMs)) {
      text = typed
      maybeScheduleAttempt = ScheduleAttempt(typed, id)
    }
    clearText()
    resetOptions()
  }

  /**
   * The core refused a message the list showed: the text comes back with its quote, markers and
   * files (#2729); what was typed or chosen here since then stays.
   */
  private fun restore(content: Content) {
    if (text.isEmpty()) {
      text = content.text
      saveDraft(content.text)
    }
    if (content.maybeReply != null && ReplyTarget.current.value == null) ReplyTarget.current.value = content.maybeReply
    options.restore(content.options)
    files = content.files + files.filterNot { it.path in content.paths }
  }

  private fun shownRow(
    attempt: SendAttempt,
    author: String,
    body: String,
    content: Content,
    shownFiles: List<DraftFileItem>,
    maybeLinkPreview: LinkPreview?,
  ): ShownSends.Row {
    val id = ShownSends.pendingId(attempt.clientMessageId)
    return ShownSends.Row(
      Message(id = id, conversation = conversationId, author = author, sentAt = System.currentTimeMillis(), body = body, maybeThread = maybeThread),
      MessageExtras(
        message = id,
        maybeReply = content.maybeReply?.maybeShownQuote,
        priority = content.options.priority,
        wantsAcknowledgement = content.options.wantsAcknowledgement,
        isSilent = content.options.isSilent,
        files = shownFiles.map { ShownSends.fileOf(conversationId, id, it) },
        maybeLinkPreview = maybeLinkPreview,
        sendState = "queued",
      ),
    )
  }

  private fun sendOptions(files: List<PickedFile>, draftFiles: List<DraftFileItem> = emptyList()) = SendOptions(
    maybeThread = maybeThread,
    maybeReplyTo = maybeReply?.messageId,
    maybeReplyAttachment = maybeReply?.attachmentId,
    priority = options.priority,
    wantsAcknowledgement = options.wantsAcknowledgement,
    isSilent = options.isSilent,
    alsoSendToChannel = options.alsoToChannel,
    files = files,
    draftFiles = draftFiles,
  )

  private fun clearText() {
    saveDraft("")
    draftSave.stored("")
    text = ""
  }

  private fun resetOptions() {
    options.reset()
    ReplyTarget.current.value = null
    onSent()
  }

  /** What a send took from the composer. */
  private class Content(
    val text: String,
    val maybeReply: ReplyTarget.Target?,
    val options: ComposerOptions,
    val files: List<PickedFile>,
    val draftFiles: List<DraftFileItem>,
  ) {
    val paths = files.map { it.path }.toSet()
    val hasNoFiles: Boolean get() = files.isEmpty() && draftFiles.isEmpty()
  }

  private class ScheduleAttempt(val text: String, val clientMessageId: String)
}

/** How the next message goes out. Kept per conversation, across a rotation too. */
internal class ComposerOptions(
  priority: String = PRIORITY_NORMAL,
  wantsAcknowledgement: Boolean = false,
  isSilent: Boolean = false,
  alsoToChannel: Boolean = false,
) {
  var priority by mutableStateOf(priority)
  var wantsAcknowledgement by mutableStateOf(wantsAcknowledgement)
  var isSilent by mutableStateOf(isSilent)
  var alsoToChannel by mutableStateOf(alsoToChannel)

  fun copy() = ComposerOptions(priority, wantsAcknowledgement, isSilent, alsoToChannel)

  /** After a send: the next message is a plain one. Whether a thread's messages go to the channel stays. */
  fun reset() {
    priority = PRIORITY_NORMAL
    wantsAcknowledgement = false
    isSilent = false
  }

  /** Takes back what a refused message had, where nothing else was chosen since. */
  fun restore(sent: ComposerOptions) {
    if (priority == PRIORITY_NORMAL) priority = sent.priority
    if (!wantsAcknowledgement) wantsAcknowledgement = sent.wantsAcknowledgement
    if (!isSilent) isSilent = sent.isSilent
  }

  companion object {
    private const val PRIORITY_NORMAL = "normal"

    val Saver = listSaver<ComposerOptions, Any>(
      save = { listOf(it.priority, it.wantsAcknowledgement, it.isSilent, it.alsoToChannel) },
      restore = { ComposerOptions(it[0] as String, it[1] as Boolean, it[2] as Boolean, it[3] as Boolean) },
    )
  }
}

/** What the screen read from the core for this composer and shows in it now. */
internal class ShownInComposer(
  val maybeMe: String?,
  /** All files of the draft, the ones picked here too. */
  val draftFiles: List<DraftFileItem>,
  val maybeLinkPreview: LinkPreview?,
)

/** What a composer needs of the app: the view model, or a fake in the tests. */
interface ComposerHost {
  val pickedFiles: MutableMap<String, List<PickedFile>>
  val goneDraftFiles: List<String>
  val composerSend: ComposerSend
  val shownSends: ShownSends

  fun pickedKey(conversation: String, maybeThread: String?): String

  fun act(action: String, onRefused: () -> Unit = {}): Job

  fun sendFromComposer(key: String, attempt: SendAttempt, action: String, onFailed: () -> Unit = {}, onSent: () -> Unit): Job

  fun removePicked(conversation: String, maybeThread: String?, file: PickedFile)

  fun pickedSent(sent: List<PickedFile>, draftIds: List<String>)

  fun showFailure(@StringRes message: Int)
}
