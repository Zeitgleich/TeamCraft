package de.zeitgleich.teamcraft.notifications

/**
 * What a conversation's message notification shows and does, worked out from its decrypted lines
 * and [NotificationPrivacy]. Pure, so the mapping is unit-tested; [MessageNotifier] only turns it into a
 * `NotificationCompat` notification.
 *
 * One conversation is one notification (tag = conversation ID): a new message, a late decryption
 * or a changed setting replaces it under the same ID, so watch bridges and Wear OS see one
 * notification per conversation, not one per step (issue #739).
 */
data class MessageNotificationSpec(
  val conversationId: String,
  val channel: String,
  /** `EXTRA_TITLE`: what watch bridges that don't read MessagingStyle show as the headline. */
  val title: String,
  /** `EXTRA_TEXT`: the newest message, or "New message from Alice" when only the sender shows. */
  val text: String,
  /**
   * The lock screen's public version (also what watch bridges show while the phone is locked):
   * the sender, never the text; "New message" only when the setting hides names.
   */
  val publicTitle: String,
  val publicText: String,
  /** MessagingStyle, only when the content shows. */
  val maybeConversation: ConversationStyleSpec?,
  /** The sender whose picture is the large icon (one-to-one chat, sender only). */
  val maybeLargeIconSender: NotificationSender?,
  /** Messages from others this notification stands for. */
  val messageCount: Int,
  val whenMs: Long,
  val alerting: NotificationAlerting,
  /**
   * The newest message is still a placeholder ("New message", not decrypted yet): shown on the
   * phone only. Watch and band bridges and Android Auto skip local-only notifications, so they get
   * the message first once it has its text, never "New message" (notifications.md, "Watches, bands
   * and Android Auto").
   */
  val isLocalOnly: Boolean,
  /** Conversation shortcut and LocusId (the shade's conversation section, bubbles, Wear OS). */
  val maybeShortcut: ShortcutSpec?,
  /** Reply (with remote input), mark as read and mute; empty when the notification may not act. */
  val actions: List<MessageAction>,
  /** The thread a reply goes to: the newest message's. */
  val maybeReplyThreadId: String?,
  /**
   * Floats as a conversation bubble (Android 11+): a direct message the user opted in for, on a
   * notification that shows its content (the bubble shows the conversation, so it never outlives
   * a setting or the app lock that hides it).
   */
  val isBubble: Boolean = false,
  /** An action taken from the notification that runs or failed (#1972); `null`: none. */
  val maybeActionStatus: ActionStatus? = null,
  /**
   * The newest message this notification shows, which "Mark as read" reads through (#2079): the
   * push brings it before the sync, so the store may not hold it yet.
   */
  val maybeNewestMessageId: String? = null,
  /** The newest wake-up mentioned the user in the channel's notes (#2361): a tap opens the page. */
  val maybeNotes: NotesTarget? = null,
) {
  /** The button shows the action as running ("Marking as read…") and does nothing when tapped. */
  val maybeRunningAction: MessageAction?
    get() = maybeActionStatus?.takeIf { !it.isFailed && it.action != MessageAction.REPLY }?.action

  /** The reply shows as sending ("Sending…") until the server took it. */
  val isReplySending: Boolean get() = maybeActionStatus == ActionStatus.SENDING_REPLY

  /** The action that failed: the notification says so, and a tap opens the conversation. */
  val maybeFailedAction: MessageAction? get() = maybeActionStatus?.takeIf { it.isFailed }?.action
}

/** What an action taken from a message notification is doing (#1972). */
enum class ActionStatus(val action: MessageAction, val isFailed: Boolean) {
  SENDING_REPLY(MessageAction.REPLY, isFailed = false),
  REPLY_FAILED(MessageAction.REPLY, isFailed = true),
  MARKING_READ(MessageAction.MARK_READ, isFailed = false),
  MARK_READ_FAILED(MessageAction.MARK_READ, isFailed = true),
  MUTING(MessageAction.MUTE, isFailed = false),
  MUTE_FAILED(MessageAction.MUTE, isFailed = true),
}

/** MessagingStyle: the conversation's lines with their senders. */
data class ConversationStyleSpec(
  val maybeConversationTitle: String?,
  /** A channel or a chat with several senders: Wear OS and the shade then name each sender. */
  val isGroupConversation: Boolean,
  val messages: List<StyleMessage>,
)

/**
 * One line of the MessagingStyle; `maybeSender == null` is the user's own reply. `maybePicture`:
 * the line shows the picture (the system shows the text where it can't, as Android Auto reads it).
 */
data class StyleMessage(
  val text: String,
  val sentAtMs: Long,
  val maybeSender: NotificationSender?,
  val maybePicture: LinePicture? = null,
)

/**
 * A sender as a notification `Person`: the key picks the avatar (picture or initials); a bot's
 * message from an integration source names the source's picture, which goes first (#1956).
 */
data class NotificationSender(val key: String, val name: String, val maybeSourcePicture: String? = null)

/** `maybeChannelImageVersion`: the channel's own picture is the conversation's icon (#1956). */
data class ShortcutSpec(
  val id: String,
  val label: String,
  val maybePerson: NotificationSender?,
  val maybeChannelImageVersion: String? = null,
)

enum class NotificationAlerting {
  /**
   * Sound, vibration and heads-up (once per message). Android Auto announces this, with the text;
   * a placeholder that was held back alerts this way when it gets its text.
   */
  ALERT,

  /** An update of what is shown: replaces it without alerting again (`setOnlyAlertOnce`). */
  SILENT,

  /**
   * A placeholder ("New message", posted local-only) that alerted already and now got its text:
   * silent on the phone, but without `setOnlyAlertOnce`, because watch and band bridges (Garmin,
   * Mi Band apps) skip updates that carry it; so they show the message as new. Android Auto may
   * list this without announcing it, which is why [MessageNotificationSpecs.alerting] alerts
   * instead while the phone projects to a car.
   */
  REFRESH,
}

/**
 * What was posted for a conversation and not seen through yet (see [MessageNotifier]): Android drops
 * updates of an app posting over about 5 a second. Each post has a rising revision the notification
 * carries, so the system's copy tells what got through. One re-post at most, and it alerts only if
 * the post that alerted is what got lost.
 */
data class PostConfirm(
  val latestRevision: Long = 0,
  val maybeAlertRevision: Long? = null,
  val maybeRefreshRevision: Long? = null,
) {
  fun after(revision: Long, alerting: NotificationAlerting): PostConfirm = copy(
    latestRevision = revision,
    maybeAlertRevision = if (alerting == NotificationAlerting.ALERT) revision else maybeAlertRevision,
    maybeRefreshRevision = if (alerting == NotificationAlerting.REFRESH) revision else maybeRefreshRevision,
  )

  /** How to post again when the system shows `activeRevision`; `null`: the newest post got through. */
  fun repostAs(activeRevision: Long): NotificationAlerting? = when {
    activeRevision >= latestRevision -> null
    maybeAlertRevision?.let { activeRevision < it } == true -> NotificationAlerting.ALERT
    maybeRefreshRevision?.let { activeRevision < it } == true -> NotificationAlerting.REFRESH
    else -> NotificationAlerting.SILENT
  }
}

enum class MessageAction {
  REPLY,
  MARK_READ,
  MUTE,
}

/**
 * The group summary. Android shows it only with two or more conversations; it never alerts itself
 * (`GROUP_ALERT_CHILDREN`), and it carries the names or a count, not a second "New message".
 */
data class SummarySpec(
  val title: String,
  val text: String,
  val lines: List<String>,
  val number: Int,
  /** The lock screen's public version: the conversation names, or a count when names are hidden. */
  val publicTitle: String,
  val publicText: String,
)

/** Builds [MessageNotificationSpec] and [SummarySpec]. */
object MessageNotificationSpecs {
  /** Summary lines shown at most (InboxStyle shows about that many). */
  private const val MAX_SUMMARY_LINES = 6

  /** The conversation's notification, or `null` when it has no message from somebody else. */
  fun conversation(
    entry: ConversationNotification,
    privacy: NotificationPrivacy,
    isAlerting: Boolean,
    labels: NotificationText.Labels,
    /** The user opted in for this conversation and the system allows bubbles (see [BubblePrefs]). */
    canBubble: Boolean = false,
    /** An action taken from the notification that runs or failed ([NotificationActions]). */
    maybeActionStatus: ActionStatus? = null,
  ): MessageNotificationSpec? {
    val received = entry.lines.filter { !it.isOwn }
    val newest = received.lastOrNull() ?: return null
    val senders = received.mapNotNull(::sender).distinct()
    val isGroup = entry.maybeTitle != null || senders.map { it.key }.distinct().size > 1
    val newestSender = sender(newest)
    val headline = entry.maybeTitle ?: newest.senderName.ifBlank { labels.appName }
    val (publicTitle, publicText) = if (privacy.showsNames) {
      headline to NotificationText.senderOnly(entry.lines, labels)
    } else {
      labels.appName to newMessages(entry.lines.count { it.isCounted }.coerceAtLeast(1), labels)
    }
    val (title, text) = when {
      privacy.showsContent -> headline to if (isGroup && entry.maybeTitle != null && newest.senderName.isNotBlank()) {
        "${newest.senderName}: ${newest.text}"
      } else {
        newest.text
      }
      else -> publicTitle to publicText
    }
    val conversation = if (privacy.showsContent) {
      ConversationStyleSpec(
        maybeConversationTitle = entry.maybeTitle,
        isGroupConversation = isGroup,
        messages = entry.lines.flatMap(::styleMessages),
      )
    } else {
      null
    }
    val shortcut = if (privacy.pushesShortcut) {
      ShortcutSpec(
        id = entry.conversationId,
        label = headline,
        maybePerson = newestSender.takeIf { entry.maybeTitle == null },
        maybeChannelImageVersion = entry.maybeChannelImageVersion.takeIf { entry.maybeTitle != null && !entry.isDirect },
      )
    } else {
      null
    }
    return MessageNotificationSpec(
      conversationId = entry.conversationId,
      channel = when {
        entry.isMention -> NotificationChannels.MENTIONS
        entry.isDirect -> NotificationChannels.DIRECT_MESSAGES
        else -> NotificationChannels.MESSAGES
      },
      title = title,
      text = text,
      publicTitle = publicTitle,
      publicText = publicText,
      maybeConversation = conversation,
      maybeLargeIconSender = newestSender.takeIf { !privacy.showsContent && privacy.showsNames && entry.maybeTitle == null },
      messageCount = entry.lines.count { it.isCounted },
      whenMs = newest.sentAtMs,
      alerting = if (isAlerting) NotificationAlerting.ALERT else NotificationAlerting.SILENT,
      isLocalOnly = newest.isPlaceholder,
      maybeShortcut = shortcut,
      actions = if (privacy.offersActions) listOf(MessageAction.REPLY, MessageAction.MARK_READ, MessageAction.MUTE) else emptyList(),
      maybeReplyThreadId = newest.maybeThreadId,
      isBubble = canBubble && entry.isDirect && privacy.showsContent && shortcut != null && conversation != null,
      // Only on a notification that acts: one without actions has nothing to show a state for.
      maybeActionStatus = maybeActionStatus.takeIf { privacy.offersActions },
      maybeNewestMessageId = newestMessageId(entry.lines),
      maybeNotes = entry.maybeNotes,
    )
  }

  /**
   * The group summary, or `null` while one conversation shows: a lone conversation needs none, and
   * watch bridges mirror a summary as a second notification. `isShown`: a summary is up already;
   * it then stays until no conversation is left (cancelling a summary cancels its children too).
   * `conversationsTitle`: "2 conversations".
   */
  fun summary(
    conversations: Collection<ConversationNotification>,
    privacy: NotificationPrivacy,
    maybeBadge: Int?,
    isShown: Boolean,
    labels: NotificationText.Labels,
    conversationsTitle: (Int) -> String,
  ): SummarySpec? {
    if (conversations.isEmpty()) return null
    if (conversations.size < 2 && !isShown) return null
    val messageCount = conversations.sumOf { entry -> entry.lines.count { it.isCounted } }
    val names = NotificationPrivacy.summaryLines(privacy, conversations).filter { it.isNotBlank() }
    val title = conversationsTitle(conversations.size)
    val text = if (names.isEmpty()) newMessages(messageCount.coerceAtLeast(1), labels) else names.joinToString(", ")
    return SummarySpec(
      title = title,
      text = text,
      lines = names.take(MAX_SUMMARY_LINES),
      number = maybeBadge ?: messageCount,
      publicTitle = if (names.isEmpty()) labels.appName else title,
      publicText = text,
    )
  }

  /**
   * How a conversation's notification is posted again. A new message alerts. A placeholder that
   * got its text alerts now if it was held back, so the phone, bridges and Android Auto announce
   * one message once and with its text; if the phone already alerted for it, it stays silent
   * there ([NotificationAlerting.REFRESH]) unless the phone projects to a car, where being
   * announced matters more than a second sound. A text that comes late doesn't alert any more, and
   * a muted one or one the sender sent silently never does. Everything else is a silent update.
   */
  fun alerting(
    isAlerting: Boolean,
    maybePrevious: ConversationNotification?,
    entry: ConversationNotification,
    nowMs: Long,
    isInCar: Boolean = false,
    isSenderSilent: Boolean = false,
    isSuppressed: Boolean = false,
  ): NotificationAlerting {
    val read = maybePrevious?.lines.orEmpty().filter { before ->
      before.isPlaceholder && entry.lines.any { it.maybeMessageId == before.maybeMessageId && !it.isPlaceholder }
    }
    val canStillAlert = read.filter { !PushRetry.isTooLateToAlert(it.maybeArrivedAtMs, nowMs) }
    return when {
      isAlerting -> NotificationAlerting.ALERT
      read.isEmpty() || isSuppressed -> NotificationAlerting.SILENT
      isSenderSilent || canStillAlert.isEmpty() -> NotificationAlerting.REFRESH
      isInCar || canStillAlert.any { it.isAlertHeld } -> NotificationAlerting.ALERT
      else -> NotificationAlerting.REFRESH
    }
  }

  /**
   * A line's MessagingStyle messages. A picture shows as a message of its own, with its label as
   * the text; the system shows a picture message without its text, so a caption follows it.
   */
  private fun styleMessages(line: NotificationLine): List<StyleMessage> {
    val sender = sender(line)
    val picture = line.maybePicture ?: return listOf(StyleMessage(line.text, line.sentAtMs, sender))
    val shown = StyleMessage(picture.label, line.sentAtMs, sender, picture)
    return if (line.text == picture.label) listOf(shown) else listOf(shown, StyleMessage(line.text, line.sentAtMs, sender))
  }

  /** The newest message a notification's lines name (IDs grow with time), for "Mark as read" (#2079). */
  internal fun newestMessageId(lines: List<NotificationLine>): String? =
    lines.mapNotNull { it.maybeMessageId }.maxByOrNull { it.toLongOrNull() ?: Long.MIN_VALUE }

  private fun newMessages(count: Int, labels: NotificationText.Labels): String =
    if (count <= 1) labels.newMessage else labels.newMessages(count)

  /** Who wrote `line`; `null` for the user's own replies. */
  private fun sender(line: NotificationLine): NotificationSender? =
    line.maybeSenderKey?.let { NotificationSender(it, line.senderName, line.maybeSourcePicture) }
}
