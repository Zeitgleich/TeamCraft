package de.zeitgleich.teamcraft.ui

import uniffi.teamcraft_ffi.ConversationItem
import uniffi.teamcraft_ffi.LeaveChoice

/** What a long-press menu entry does. */
enum class EntryAction {
  /** Starts the multi-selection of the chat list. */
  Select,
  MarkRead,
  /** The conversation's level (all, mentions, nothing) and mute time. */
  Notifications,
  CopyLink,
  /** Moves a favorite one place up or down (#2057): the way to reorder without dragging. */
  MoveFavoriteUp,
  MoveFavoriteDown,
  /** How the space's channels are sorted (#2720): newest first, by name, or the person's own order. */
  SortChannels,
  /** Moves a channel one place in the space's own order: the way to reorder without dragging. */
  MoveChannelUp,
  MoveChannelDown,
  LeaveChannel,
  DeleteChannel,
  MuteSpace,
  MarkSpaceRead,
  LeaveSpace,
  DeleteSpace,
}

/** One entry of the menu: [isEnabled] is false where the user is told why instead (last admin). */
data class EntryItem(val action: EntryAction, val isEnabled: Boolean = true)

/**
 * The menu of a channel or chat, only with what the user may do (#691). The leave rule is the
 * core's ([LeaveChoice]); this only turns it into entries.
 */
fun conversationMenu(
  conversation: ConversationItem,
  leave: LeaveChoice,
  hasLink: Boolean,
  /** The favorites as shown, when this conversation is among them. */
  favoritesShown: List<String> = emptyList(),
  /** Whether the space's channels can be sorted from here (a channel on Home of the spaces layout). */
  canSortChannels: Boolean = false,
  /** The space's channels as shown, while the space is in its own order and this one is among them. */
  channelsShown: List<String> = emptyList(),
): List<EntryItem> = buildList {
  add(EntryItem(EntryAction.Select))
  if (conversation.unreadCount > 0u || conversation.mentionCount > 0u) add(EntryItem(EntryAction.MarkRead))
  add(EntryItem(EntryAction.Notifications))
  if (hasLink) add(EntryItem(EntryAction.CopyLink))
  val favoriteAt = favoritesShown.indexOf(conversation.id)
  if (favoriteAt > 0) add(EntryItem(EntryAction.MoveFavoriteUp))
  if (favoriteAt >= 0 && favoriteAt < favoritesShown.lastIndex) add(EntryItem(EntryAction.MoveFavoriteDown))
  if (canSortChannels) add(EntryItem(EntryAction.SortChannels))
  val channelAt = channelsShown.indexOf(conversation.id)
  if (channelAt > 0) add(EntryItem(EntryAction.MoveChannelUp))
  if (channelAt >= 0 && channelAt < channelsShown.lastIndex) add(EntryItem(EntryAction.MoveChannelDown))
  leaveEntry(EntryAction.LeaveChannel, leave)?.let(::add)
  if (conversation.canDeleteChannel) add(EntryItem(EntryAction.DeleteChannel))
}

/** The menu of a space's header. */
fun spaceMenu(
  hasUnread: Boolean,
  leave: LeaveChoice,
  canDelete: Boolean = false,
  canSortChannels: Boolean = false,
): List<EntryItem> = buildList {
  add(EntryItem(EntryAction.MuteSpace))
  if (canSortChannels) add(EntryItem(EntryAction.SortChannels))
  if (hasUnread) add(EntryItem(EntryAction.MarkSpaceRead))
  leaveEntry(EntryAction.LeaveSpace, leave)?.let(::add)
  if (canDelete) add(EntryItem(EntryAction.DeleteSpace))
}

private fun leaveEntry(action: EntryAction, leave: LeaveChoice): EntryItem? = when (leave) {
  LeaveChoice.HIDDEN -> null
  LeaveChoice.ALLOWED, LeaveChoice.LAST_MEMBER -> EntryItem(action)
  LeaveChoice.LAST_ADMIN -> EntryItem(action, isEnabled = false)
}
