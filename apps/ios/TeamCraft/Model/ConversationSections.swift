import Foundation
import SwiftUI

/// A sidebar section, as the desktop shows them.
enum SectionTitle: Hashable {
  case favorites
  case space(String)
  case channels
  case directMessages
  /// The list layout's one list (#1151), favorites pinned on top (#1786).
  case everything
  /// The Chats tab's one list of DMs (#1786), favorites pinned on top.
  case chats
  /// Archived channels, for guests, who have no channel browser to find them in.
  case archived
  /// Home's DMs with something new, on top of its list (#1488).
  case unreadDirect
  /// The selected space's channels on Home of the spaces layout (#1526); the header names the space.
  case spaceChannels(spaceId: String)
  /// The Activity tab's one list (shown without a header).
  case activity
  /// Home's newest conversations across DMs, groups and channels, on top (#1906).
  case recentActivity

  /// A tab's one list, shown without a header (#1786): Chats, the list layout's mixed list and
  /// Activity.
  var isHeaderless: Bool {
    switch self {
    case .chats, .everything, .activity: return true
    default: return false
    }
  }
}

struct ConversationSection: Identifiable {
  let title: SectionTitle
  let conversations: [ConversationItem]
  /// Set where a space's section comes from the space list rather than its channels: a space
  /// without joined channels (#1526).
  var maybeSpaceId: String? = nil
  var maybeImageVersion: String? = nil

  var id: SectionTitle { title }

  /// The channels of one space, under its name.
  var isSpace: Bool {
    if case .space = title { return true }
    return false
  }

  /// The key the section's collapsed state is remembered under (#1488): a space by its id, so
  /// renaming it keeps the choice; `nil` for sections that can't be collapsed. Same as Android.
  var collapseKey: String? {
    switch title {
    case .favorites: return "favorites"
    case .unreadDirect: return "unread-direct"
    case .recentActivity: return "recent-activity"
    case .channels: return "channels"
    case .archived: return "archived"
    case .directMessages: return "direct"
    case .space(let name):
      if let spaceId { return "space:\(spaceId)" }
      return "space-name:\(name)"
    case .spaceChannels(let spaceId): return "space:\(spaceId)"
    case .chats, .everything, .activity: return nil
    }
  }

  /// The space the section is of, from the space list or its channels; `nil` for other sections.
  var spaceId: String? {
    switch title {
    case .space: return maybeSpaceId ?? conversations.compactMap(\.maybeSpaceId).first
    case .spaceChannels(let spaceId): return spaceId
    default: return nil
    }
  }

  /// The space's picture version, from the space list or its channels.
  var spaceImageVersion: String? { maybeImageVersion ?? conversations.compactMap(\.maybeSpaceImageVersion).first }

  /// The rows the section shows: all while open; while collapsed only those with something new and
  /// the open conversation, as the desktop sidebar does, so nothing new hides.
  func visibleRows(isCollapsed: Bool, selectedId: String?) -> [ConversationItem] {
    guard isCollapsed else { return conversations }
    return conversations.filter { HomeFilter.unread.matches($0) || $0.id == selectedId }
  }
}

/// How the chats screen lists conversations (#1151). A setting of this device.
enum ChatListLayout: String, CaseIterable {
  /// Home for the DMs, a tab for the channels by space.
  case spaces
  /// The DMs and the channels of all spaces in one list.
  case list

  static let key = "chat_list_layout"
}

/// How the list layout orders its channels (#1345). A setting of this device, like the layout.
enum ChatListGrouping: String, CaseIterable {
  /// DMs and channels together, the most recent first.
  case mixed
  /// The DMs, then the channels of each space under its name.
  case bySpace

  static let key = "chat_list_grouping"
}

/// How the Favorites section of Home (the Channels tab of the spaces layout) is ordered. The choice
/// follows the account (the desktop's Favorites sort).
enum FavoritesSort: String, CaseIterable {
  /// By name (what the section did before there was a choice).
  case alphabetical
  /// The favorite with the newest message first.
  case recent

  static let key = "favorites_sort"

  static func stored(_ maybeRaw: String?) -> FavoritesSort {
    maybeRaw.flatMap(FavoritesSort.init(rawValue:)) ?? .alphabetical
  }
}

/// The floating bottom bar of the chats screen (#1786): Chats (the DMs, the tab the app starts on),
/// Channels (the selected space's channels, Home before), Meetings and Activity (what waits for the
/// user). iOS only for now; Android keeps Home, DMs and Activity (#1488).
enum ChatTab: Hashable, CaseIterable {
  case chats, channels, meetings, calendar, activity

  /// The bar's items: the list layout has every conversation on Chats and no Channels tab.
  static func barItems(isList: Bool) -> [ChatTab] {
    isList ? allCases.filter { $0 != .channels } : allCases
  }

  /// The tab on screen for the one picked: the list layout shows its channels on Chats.
  func shown(isList: Bool) -> ChatTab {
    isList && self == .channels ? .chats : self
  }

  /// The tab a conversation opened from elsewhere (a notification, a link, a meeting) lands on: one
  /// that lists it. Channels lists the DMs with something new too and Activity both, so a DM opened
  /// from there stays highlighted there.
  func opening(_ item: ConversationItem, isList: Bool) -> ChatTab {
    let tab = shown(isList: isList)
    switch tab {
    case .chats where !isList && !item.isDirect: return .channels
    case .meetings, .calendar: return isList || item.isDirect ? .chats : .channels
    default: return tab
    }
  }

  /// What the bar shows on the item, from the core's totals (docs/unread-model.md §4.5), which count
  /// as desktop and web do: a number for what is addressed to the user (mentions, DMs, requests to
  /// join), `hasNew` (a dot) for new channel messages. Channels counts the spaces' mentions; Chats
  /// every unread DM and the mentions outside spaces, in the list layout everywhere; Activity the
  /// mentions and the requests. Meetings has no mark. No totals yet: only the requests.
  func mark(_ maybeTotals: AttentionTotals?, isList: Bool, joinRequests: Int) -> (count: Int, hasNew: Bool) {
    guard let totals = maybeTotals else { return (shown(isList: isList) == .activity ? joinRequests : 0, false) }
    switch shown(isList: isList) {
    case .chats where isList: return (Int(totals.everywhere), totals.quiet > 0)
    case .chats: return (Int(totals.chats), false)
    case .channels: return (Int(totals.spaceMentions), totals.quiet > 0)
    case .meetings, .calendar: return (0, false)
    case .activity: return (Int(totals.mentions) + joinRequests, false)
    }
  }
}

/// The filter chips of the Chats tab (as in Element): one at a time, "All" selected by default.
enum HomeFilter: Hashable, CaseIterable {
  case all, unread, people, groups, channels

  /// The chips, in display order (#1786: "All" is a chip of its own).
  static let chips: [HomeFilter] = [.all, .unread, .people, .groups]
  /// The chips of the list layout, where channels are in the list too.
  static let listChips: [HomeFilter] = [.all, .unread, .people, .groups, .channels]

  func matches(_ item: ConversationItem) -> Bool {
    switch self {
    case .all: return true
    case .unread: return item.mentionCount > 0 || (item.unreadCount > 0 && !item.isMuted)
    case .people: return item.kind == .direct
    case .groups: return item.kind == .group
    case .channels: return !item.isDirect
    }
  }

  /// The number on the Unread chip (#1786): the conversations of the Chats tab it lets through, the
  /// DMs or in the list layout every listed conversation, each counted once.
  static func unreadCount(_ conversations: [ConversationItem], isList: Bool) -> Int {
    var seen = Set<String>()
    return conversations.filter {
      seen.insert($0.id).inserted && ($0.isDirect || (isList && !$0.isArchived)) && unread.matches($0)
    }.count
  }
}

/// How loud a counter is: red means someone needs you, plain is quiet. The chat list's badge takes
/// its tone from the shared rule (`rowBadge`).
enum BadgeTone: Equatable {
  case mention
  case unread
}

extension ConversationItem {
  /// DMs and group DMs live outside spaces and have their own tab.
  var isDirect: Bool { kind == .direct || kind == .group }

  /// The name lists and titles show: the notes to self have none of their own (they are named
  /// after the other people, and there are none), so they are called "Notes" in the user's
  /// language, like the web and desktop (`notes-title`, issue #829).
  var listName: String { conversationListName(name, isNotesToSelf: isNotesToSelf) }
}

/// The name of a conversation as lists show it: the notes to self have an empty name of their
/// own, so they are called "Notes" in the user's language (`notes-title`, issue #1041).
func conversationListName(_ name: String, isNotesToSelf: Bool) -> String {
  isNotesToSelf ? String(localized: "notes_title") : name
}

private func byName(_ lhs: ConversationItem, _ rhs: ConversationItem) -> Bool {
  lhs.listName.localizedCaseInsensitiveCompare(rhs.listName) == .orderedAscending
}

/// The favorites in the order the user chose: by name, or the newest message first (one without a
/// message last, ties by name). The one ordering of every Favorites section of the spaces layout.
func sortedFavorites(
  _ favorites: [ConversationItem], by sort: FavoritesSort, lastActivity: [String: Date], order: [String] = []
) -> [ConversationItem] {
  let sorted: [ConversationItem]
  switch sort {
  case .alphabetical:
    sorted = favorites.sorted(by: byName)
  case .recent:
    sorted = favorites.sorted { lhs, rhs in
      let left = lastActivity[lhs.id] ?? .distantPast
      let right = lastActivity[rhs.id] ?? .distantPast
      return left == right ? byName(lhs, rhs) : left > right
    }
  }
  guard !order.isEmpty else { return sorted }
  // The order the user chose by hand (#2057): those in it first, the rest behind them as sorted.
  let rank = Dictionary(order.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
  return sorted.enumerated().sorted { left, right in
    let (l, r) = (rank[left.element.id] ?? Int.max, rank[right.element.id] ?? Int.max)
    return l != r ? l < r : left.offset < right.offset
  }.map(\.element)
}

/// The order the user put their favorites in (issue #2057), the list desktop and web keep: it follows
/// the account (`favorite_order`). One conversation ID per line in `UserDefaults`.
enum FavoriteOrder {
  static let key = "favorite_order"

  static func ids(_ raw: String) -> [String] { raw.split(separator: "\n").map(String.init) }

  static func raw(_ ids: [String]) -> String { ids.joined(separator: "\n") }

  /// The order after `id` moved one place up or down among `displayed` (the favorites as shown), or
  /// nil when it can't (not shown, or already at that end).
  static func moved(_ displayed: [String], id: String, up: Bool) -> [String]? {
    guard let at = displayed.firstIndex(of: id) else { return nil }
    let to = up ? at - 1 : at + 1
    guard displayed.indices.contains(to) else { return nil }
    var next = displayed
    next.swapAt(at, to)
    return next
  }
}

/// `ids` after the rows at `source` were dragged to `destination` (the offsets `onMove` reports).
func movedFavorites(_ ids: [String], from source: IndexSet, to destination: Int) -> [String] {
  var next = ids
  next.move(fromOffsets: source, toOffset: destination)
  return next
}

/// Channels of the spaces: favorite channels first, then each space (spaces by name, channels by
/// name or in the order chosen for the space, `channelOrders`, #2720). Same grouping as Android.
func channelSections(
  _ conversations: [ConversationItem], listsArchived: Bool = false, favoritesSort: FavoritesSort = .alphabetical,
  lastActivity: [String: Date] = [:], channelOrders: String = ""
) -> [ConversationSection] {
  // Archived channels leave the lists; Browse finds them (issue #212).
  let channels = conversations.filter { !$0.isDirect && !$0.isArchived }
  let favorites = sortedFavorites(channels.filter(\.isFavorite), by: favoritesSort, lastActivity: lastActivity)
  let spaces = Dictionary(grouping: channels.filter { !$0.isFavorite }, by: \.maybeSpaceName)
  let orderedSpaces = spaces.keys.sorted { lhs, rhs in
    switch (lhs, rhs) {
    case (nil, nil): return false
    case (nil, _): return false  // channels without a space last
    case (_, nil): return true
    case (let left?, let right?): return left.localizedCaseInsensitiveCompare(right) == .orderedAscending
    }
  }
  var sections: [ConversationSection] = []
  if !favorites.isEmpty { sections.append(ConversationSection(title: .favorites, conversations: favorites)) }
  for space in orderedSpaces {
    let title: SectionTitle = space.map(SectionTitle.space) ?? .channels
    let byNameOrder = (spaces[space] ?? []).sorted(by: byName)
    sections.append(
      ConversationSection(
        title: title, conversations: spaceOrder(byNameOrder, channelOrders: channelOrders, lastActivity: lastActivity)))
  }
  let archived = conversations.filter { !$0.isDirect && $0.isArchived }
  if listsArchived && !archived.isEmpty {
    sections.append(ConversationSection(title: .archived, conversations: archived.sorted(by: byName)))
  }
  return sections
}

/// `byName` (one space's channels by name) in the order chosen for their space (#2720): one sort in
/// the core. Without any choice, nothing to do.
func spaceOrder(
  _ byName: [ConversationItem], channelOrders: String, lastActivity: [String: Date]
) -> [ConversationItem] {
  guard !channelOrders.isEmpty, let spaceId = byName.first?.maybeSpaceId else { return byName }
  let byId = Dictionary(byName.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
  let ids = sortSpaceChannels(
    channelOrders: channelOrders, spaceId: spaceId, channels: channelRows(byName, lastActivity: lastActivity))
  return ids.compactMap { byId[$0] }
}

/// Channels as the core's sort and moves take them, in the order given.
func channelRows(_ channels: [ConversationItem], lastActivity: [String: Date]) -> [AppChannelRow] {
  channels.map { channel in
    AppChannelRow(
      id: channel.id, name: channel.name,
      maybeLastActivityMs: lastActivity[channel.id].map { Int64($0.timeIntervalSince1970 * 1000) })
  }
}

/// Every listed channel of `spaceId`, favorites too, by name: what the core sorts and moves
/// against, so channels shown in another section keep their place.
func spaceChannelRows(
  _ conversations: [ConversationItem], spaceId: String, lastActivity: [String: Date]
) -> [AppChannelRow] {
  var seen = Set<String>()
  let channels = conversations
    .filter { !$0.isDirect && !$0.isArchived && $0.maybeSpaceId == spaceId && seen.insert($0.id).inserted }
    .sorted(by: byName)
  return channelRows(channels, lastActivity: lastActivity)
}

/// Home of the spaces layout (#1488): the DMs with something new (not favorites, the most recent
/// first), then the favorites (DMs and channels, by name or the newest first, as chosen), then each space with its channels, as
/// `channelSections` has them. Read DMs are on the DMs tab. Empty sections are left out.
func homeSections(
  _ conversations: [ConversationItem], lastActivity: [String: Date] = [:], listsArchived: Bool = false,
  favoritesSort: FavoritesSort = .alphabetical, favoriteOrder: [String] = [], channelOrders: String = ""
) -> [ConversationSection] {
  var seen = Set<String>()
  let unique = conversations.filter { seen.insert($0.id).inserted }
  let unreadDirect = unique
    .filter { $0.isDirect && !$0.isFavorite && HomeFilter.unread.matches($0) }
    .sorted { lhs, rhs in
      let left = lastActivity[lhs.id] ?? .distantPast
      let right = lastActivity[rhs.id] ?? .distantPast
      return left == right ? byName(lhs, rhs) : left > right
    }
  let favorites = sortedFavorites(
    unique.filter { $0.isFavorite && !$0.isArchived }, by: favoritesSort, lastActivity: lastActivity,
    order: favoriteOrder)
  var sections: [ConversationSection] = []
  if !unreadDirect.isEmpty { sections.append(ConversationSection(title: .unreadDirect, conversations: unreadDirect)) }
  if !favorites.isEmpty { sections.append(ConversationSection(title: .favorites, conversations: favorites)) }
  sections += channelSections(
    unique, listsArchived: listsArchived, lastActivity: lastActivity, channelOrders: channelOrders
  ).filter { $0.title != .favorites }
  return sections
}

/// The Activity tab: every conversation with a mention, or unread and not muted, mentions first,
/// then the most recent. Same as Android.
func activityConversations(_ conversations: [ConversationItem], lastActivity: [String: Date] = [:]) -> [ConversationItem] {
  unreadOrder(conversations.filter { HomeFilter.unread.matches($0) }, lastActivity: lastActivity)
}

/// Unread conversations as Activity and the widget order them: mentions, then the newest message.
func unreadOrder(_ conversations: [ConversationItem], lastActivity: [String: Date] = [:]) -> [ConversationItem] {
  conversations
    .sorted { lhs, rhs in
      if lhs.mentionCount != rhs.mentionCount { return lhs.mentionCount > rhs.mentionCount }
      let left = lastActivity[lhs.id] ?? .distantPast
      let right = lastActivity[rhs.id] ?? .distantPast
      return left == right ? byName(lhs, rhs) : left > right
    }
}

/// The Chats tab (#1786): one list of the DMs, the favorites pinned on top, then the rest, each part
/// the most recent first (`lastActivity`: newest message per conversation; by name without one). Only
/// conversations `chip` lets through whose names contain `filter` (any case) are kept. No section
/// without rows.
func directSections(
  _ conversations: [ConversationItem], lastActivity: [String: Date] = [:], filter: String = "",
  chip: HomeFilter = .all
) -> [ConversationSection] {
  let direct = pinnedByRecency(
    conversations.filter { $0.isDirect && chip.matches($0) && nameContains($0, filter) }, lastActivity: lastActivity)
  return direct.isEmpty ? [] : [ConversationSection(title: .chats, conversations: direct)]
}

/// What the one search field finds by name (#1786), above the message hits: every listed DM and
/// channel whose name contains `query` (any case), the favorites first, then the most recent.
/// Archived channels only where they are listed (`listsArchived`: guests, who can't browse them).
func nameMatches(
  _ conversations: [ConversationItem], query: String, lastActivity: [String: Date] = [:], listsArchived: Bool = false
) -> [ConversationItem] {
  guard !query.trimmingCharacters(in: .whitespaces).isEmpty else { return [] }
  return pinnedByRecency(
    conversations.filter { (listsArchived || !$0.isArchived) && nameContains($0, query) }, lastActivity: lastActivity)
}

private func nameContains(_ item: ConversationItem, _ filter: String) -> Bool {
  let needle = filter.trimmingCharacters(in: .whitespaces)
  return needle.isEmpty || item.listName.localizedCaseInsensitiveContains(needle)
}

/// Each conversation once, however often a caller hands it over; the favorites first, each part the
/// most recent first (by name without a message).
private func pinnedByRecency(_ conversations: [ConversationItem], lastActivity: [String: Date]) -> [ConversationItem] {
  var seen = Set<String>()
  return conversations
    .filter { seen.insert($0.id).inserted }
    .sorted { lhs, rhs in
      if lhs.isFavorite != rhs.isFavorite { return lhs.isFavorite }
      let left = lastActivity[lhs.id] ?? .distantPast
      let right = lastActivity[rhs.id] ?? .distantPast
      return left == right ? byName(lhs, rhs) : left > right
    }
}

/// The list layout's one list (#1151): every DM and channel, the favorites pinned on top (#1786),
/// then the rest, each part the most recent first. Only conversations `chip` lets through whose
/// names contain `filter` (any case) are kept. No section without rows.
///
/// `bySpace` (#1345): the favorites in a section of their own, then the DMs, then the other channels
/// of each space under its name (spaces by name, as in the Spaces tab), each still the most recent
/// first. Favorites stay on top, across spaces; a space whose channels are all favorites has no
/// section. Same as Android.
func listSections(
  _ conversations: [ConversationItem], lastActivity: [String: Date] = [:], filter: String = "",
  chip: HomeFilter = .all, bySpace: Bool = false
) -> [ConversationSection] {
  let shown = pinnedByRecency(
    conversations.filter { chip.matches($0) && nameContains($0, filter) }, lastActivity: lastActivity)
  guard bySpace else {
    return shown.isEmpty ? [] : [ConversationSection(title: .everything, conversations: shown)]
  }
  let favorites = shown.filter(\.isFavorite)
  let rest = shown.filter { !$0.isFavorite }
  var sections: [ConversationSection] = []
  if !favorites.isEmpty { sections.append(ConversationSection(title: .favorites, conversations: favorites)) }
  let direct = rest.filter(\.isDirect)
  if !direct.isEmpty { sections.append(ConversationSection(title: .directMessages, conversations: direct)) }
  // Grouping keeps the recency order inside each space.
  let channels = rest.filter { !$0.isDirect }
  let bySpaceName = Dictionary(grouping: channels, by: \.maybeSpaceName)
  let names = bySpaceName.keys.compactMap { $0 }.sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending }
  for name in names {
    sections.append(ConversationSection(title: .space(name), conversations: bySpaceName[name] ?? []))
  }
  if let homeless = bySpaceName[nil], !homeless.isEmpty {
    sections.append(ConversationSection(title: .channels, conversations: homeless))
  }
  return sections
}

/// A space the user belongs to, as the space switcher and the lists name it (#1526).
struct HomeSpace: Equatable, Identifiable, Sendable {
  let id: String
  var name: String
  var maybeImageVersion: String?
  /// Mentions in its channels.
  var mentionCount = 0
  /// Something new in a channel that isn't muted.
  var hasUnread = false
}

/// Every space of the snapshot by name, with what is new in its channels counted from the live
/// `conversations`, so the badges follow each change without a new snapshot read (#1466); so are its
/// name and picture, where it has a channel. Spaces without joined channels are listed too. Same as
/// Android.
func homeSpaces(_ spaces: [HomeSpace], conversations: [ConversationItem]) -> [HomeSpace] {
  var seenChannels = Set<String>()
  let channels = conversations.filter { !$0.isDirect && !$0.isArchived && seenChannels.insert($0.id).inserted }
  let bySpace = Dictionary(grouping: channels.filter { $0.maybeSpaceId != nil }, by: { $0.maybeSpaceId ?? "" })
  var seen = Set<String>()
  return spaces
    .filter { seen.insert($0.id).inserted }
    .map { space in
      let own = bySpace[space.id] ?? []
      var result = space
      // A rename or a new picture reaches the channels before the next snapshot read.
      if let live = own.first {
        result.name = live.maybeSpaceName ?? space.name
        result.maybeImageVersion = live.maybeSpaceImageVersion ?? space.maybeImageVersion
      }
      result.mentionCount = own.reduce(0) { $0 + Int($1.mentionCount) }
      result.hasUnread = own.contains { $0.unreadCount > 0 && !$0.isMuted }
      return result
    }
    .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
}

/// The space Home of the spaces layout shows: the remembered one while the user still belongs to
/// it, otherwise the first by name; `nil` without spaces.
func selectedSpace(_ spaces: [HomeSpace], remembered: String?) -> HomeSpace? {
  spaces.first { $0.id == remembered } ?? spaces.first
}

/// Whether a space other than `selectedId` has something new: the switcher shows a dot then.
func hasNewElsewhere(_ spaces: [HomeSpace], selectedId: String?) -> Bool {
  spaces.contains { $0.id != selectedId && ($0.mentionCount > 0 || $0.hasUnread) }
}

/// Home of the spaces layout with a space selected (#1526), as desktop's sidebar shows one space at
/// a time: the DMs with something new, the favorites (of every space, as on desktop), then the
/// selected space's channels under `.spaceChannels`, also when it has none yet. Channels outside any
/// space stay listed. Same as Android.
func spaceHomeSections(
  _ conversations: [ConversationItem], spaceId: String, lastActivity: [String: Date] = [:], listsArchived: Bool = false,
  favoritesSort: FavoritesSort = .alphabetical, favoriteOrder: [String] = [], channelOrders: String = ""
) -> [ConversationSection] {
  let shown = conversations.filter {
    $0.isDirect || $0.isFavorite || $0.maybeSpaceId == nil || $0.maybeSpaceId == spaceId
  }
  let sections = homeSections(
    shown, lastActivity: lastActivity, listsArchived: listsArchived, favoritesSort: favoritesSort,
    favoriteOrder: favoriteOrder, channelOrders: channelOrders)
  let channels = sections.filter(\.isSpace).flatMap(\.conversations)
  let head = sections.filter { $0.title == .unreadDirect || $0.title == .favorites }
  let tail = sections.filter { $0.title == .channels || $0.title == .archived }
  return head + [ConversationSection(title: .spaceChannels(spaceId: spaceId), conversations: channels)] + tail
}

/// How many conversations Home's "Recent activity" shows before "Show all" (#1906): the core's number.
let recentActivityHomeRowCount = Int(recentActivityHomeRows())

/// Home's "Recent activity" (#1906): DMs, groups and channels with a message on the device, the
/// newest first, in the core's order (`recentActivity`, the same on Android); the first
/// `recentActivityHomeRowCount` unless `isShowingAll`. `lastActivity`: the previews' message times.
func recentActivitySection(
  _ conversations: [ConversationItem], lastActivity: [String: Date], isShowingAll: Bool
) -> ConversationSection {
  var byId: [String: ConversationItem] = [:]
  for conversation in conversations where byId[conversation.id] == nil { byId[conversation.id] = conversation }
  let candidates = conversations.map {
    RecentActivityCandidate(
      id: $0.id, name: $0.name,
      maybeLastActivityMs: lastActivity[$0.id].map { Int64(($0.timeIntervalSince1970 * 1000).rounded()) },
      isArchived: $0.isArchived)
  }
  let ids = recentActivity(candidates: candidates, maybeLimit: isShowingAll ? nil : UInt32(recentActivityHomeRowCount))
  return ConversationSection(title: .recentActivity, conversations: ids.compactMap { byId[$0] })
}

/// The list layout grouped by space (#1526): `sections` as `listSections` made them, plus a section
/// for each space that has none (no joined channels, or all of them favorites), so every space can
/// be found, its menu opened and its channels browsed. Spaces stay ordered by name. Same as Android.
func withEmptySpaces(_ sections: [ConversationSection], spaces: [HomeSpace]) -> [ConversationSection] {
  let listed = Set(sections.filter(\.isSpace).compactMap(\.spaceId))
  let missing = spaces.filter { !listed.contains($0.id) }.map {
    ConversationSection(title: .space($0.name), conversations: [], maybeSpaceId: $0.id, maybeImageVersion: $0.maybeImageVersion)
  }
  guard !missing.isEmpty else { return sections }
  let head = sections.filter { !$0.isSpace && $0.title != .channels }
  let tail = sections.filter { $0.title == .channels }
  let merged = (sections.filter(\.isSpace) + missing).sorted { lhs, rhs in
    guard case .space(let left) = lhs.title, case .space(let right) = rhs.title else { return false }
    return left.localizedCaseInsensitiveCompare(right) == .orderedAscending
  }
  return head + merged + tail
}


/// Where the order of each space's channels is kept (#2720): the account's `sidebar.channel_orders`,
/// as the text the core's `channel_order` functions read and return.
enum ChannelOrdersSetting {
  static let key = "channel_orders"
}

/// The menu's words for a space's channel sort.
enum ChannelSortLabel {
  static func key(_ sort: AppChannelSort) -> LocalizedStringKey {
    switch sort {
    case .standard: return "channel_sort_default"
    case .recent: return "channel_sort_recent"
    case .nameAscending: return "channel_sort_name_ascending"
    case .nameDescending: return "channel_sort_name_descending"
    case .custom: return "channel_sort_custom"
    }
  }
}
