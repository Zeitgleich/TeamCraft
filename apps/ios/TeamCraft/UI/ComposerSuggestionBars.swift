import SwiftUI

/// Emoji for the `:name` being typed, from the core's catalog; a tap puts the emoji in.
struct EmojiSuggestionBar: View {
  @Environment(AppModel.self) private var model
  let text: String
  var caret: Int?
  let onPick: (String) -> Void
  /// The workspace's emoji whose names match what is typed (issue #207), first in the bar.
  @State private var workspace: [CustomEmojiItem] = []

  private var maybeQuery: String? { activeEmojiQuery(text, caret: caret) }

  var body: some View {
    content
      // Reads again when what every screen reads changed: an emoji or picture can arrive after the
      // first read.
      .task(id: "\(maybeQuery ?? "")/\(model.storeChanges.sharedCount)") {
        guard let query = maybeQuery, let core = try? await model.core() else {
          workspace = []
          return
        }
        workspace = (try? await core.customEmoji(query: query, limit: 8)) ?? []
        await CustomEmojiPictures.want(core: core)
      }
  }

  @ViewBuilder
  private var content: some View {
    if let query = maybeQuery {
      let suggestions = emojiSuggestions(query: query, limit: 8)
      if !suggestions.isEmpty || !workspace.isEmpty {
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 6) {
            ForEach(workspace, id: \.sha256) { item in
              Button { onPick(":\(item.shortcode):") } label: {
                HStack(spacing: 4) {
                  CustomEmojiGlyph(reference: CustomEmojiRef(shortcode: item.shortcode, sha256: item.sha256), height: 18)
                  Text(verbatim: ":\(item.shortcode):").font(.app(.caption))
                }
                .padding(.horizontal, 10).padding(.vertical, 6)
                .background(Theme.surface)
                .clipShape(Capsule())
              }
              .buttonStyle(.plain)
            }
            ForEach(suggestions, id: \.emoji) { suggestion in
              Button { onPick(suggestion.emoji) } label: {
                Text("\(suggestion.emoji) :\(suggestion.shortcode):")
                  .font(.app(.caption))
                  .padding(.horizontal, 10).padding(.vertical, 6)
                  .background(Theme.surface)
                  .clipShape(Capsule())
              }
              .buttonStyle(.plain)
            }
          }
        }
      }
    }
  }
}

/// A send that waits for the user's yes (issue #1619).
struct PendingMention: Equatable {
  let confirmation: MentionConfirmation
  let dueAtMs: Int64?

  var titleKey: LocalizedStringKey {
    switch confirmation {
    case .channel: "channel_mention_confirm_title"
    case .groups: "group_mention_confirm_title"
    }
  }

  var message: Text {
    switch confirmation {
    case .channel(let count): Text("channel_mention_confirm \(count)")
    case .groups(let notified):
      notified > Int(maxMentionsPerMessage())
        ? Text("group_mention_confirm_capped \(Int(maxMentionsPerMessage())) \(notified)")
        : Text("group_mention_confirm \(notified)")
    }
  }
}

/// Asks before a send that notifies many people (issue #1619); a modifier of its own keeps the
/// conversation view's body light enough for the type checker.
struct MentionConfirmationAlert: ViewModifier {
  @Binding var pending: PendingMention?
  let onSend: (PendingMention) async -> Void

  private var isShown: Binding<Bool> {
    Binding<Bool>(get: { pending != nil }, set: { if !$0 { pending = nil } })
  }

  func body(content: Content) -> some View {
    let title: LocalizedStringKey = pending?.titleKey ?? "channel_mention_confirm_title"
    content.alert(title, isPresented: isShown, presenting: pending) { (item: PendingMention) in
      Button("send") { Task { await onSend(item) } }
      Button("cancel", role: .cancel) {}
    } message: { (item: PendingMention) in
      item.message
    }
  }
}

/// People and groups to mention after `@` (issues #206, #1619), the groups with how many they notify here.
struct MentionSuggestionBar: View {
  let text: String
  var caret: Int?
  let people: [PeopleSnapshot.Person]
  let groups: [MentionableGroupItem]
  var priority: [String] = []
  let onPick: (String) -> Void

  var body: some View {
    if let query = activeMentionQuery(text, caret: caret) {
      let adminsName = String(localized: "group_mention_admins")
      let shownPeople = personSuggestions(query: query, people: people, priority: priority)
      let shownGroups = groupSuggestions(query: query, groups: groups, adminsName: adminsName)
      if !shownPeople.isEmpty || !shownGroups.isEmpty {
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 6) {
            ForEach(shownPeople, id: \.id) { person in
              Button { onPick(person.username) } label: {
                Text(verbatim: "@\(person.username) · \(person.displayName)").chip()
              }
              .buttonStyle(.plain)
            }
            ForEach(shownGroups, id: \.handle) { group in
              Button { onPick(group.handle) } label: {
                HStack(spacing: 4) {
                  Text(verbatim: "@\(group.handle) · \(shownGroupName(group, adminsName: adminsName)) ·")
                  Text("group_mention_people \(Int(group.notifiedCount))")
                }
                .chip()
              }
              .buttonStyle(.plain)
            }
          }
        }
      }
    }
  }
}

private extension View {
  func chip() -> some View {
    font(.app(.caption))
      .padding(.horizontal, 10).padding(.vertical, 6)
      .background(Theme.surface)
      .clipShape(Capsule())
  }
}
