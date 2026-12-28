import SwiftUI

/// A message as the item of a sheet.
struct MessageTarget: Identifiable {
  let message: Message

  var id: String { message.id }
}

/// Pick where to forward a message; it is sent as a copy, re-encrypted for the target.
struct ForwardSheet: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let fromConversationId: String
  let messageId: String
  /// Only this file of the message (#241).
  var maybeAttachmentId: String?
  /// The messages of a selection (#2070), oldest first: each goes through the single-message forward.
  var batchIds: [String] = []
  var onForwarded: () -> Void = {}

  @State private var targets: [ConversationItem] = []
  @State private var isFileGone = false

  var body: some View {
    NavigationStack {
      List(targets, id: \.id) { target in
        Button(target.listName) {
          Task { await forward(to: target.id) }
        }
      }
      .navigationTitle(forwardTitle)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } } }
      .alert("file_gone", isPresented: $isFileGone) { Button("done", role: .cancel) { dismiss() } }
    }
    .task { targets = await model.conversations().filter(\.canPost) }
  }

  private var forwardTitle: LocalizedStringKey {
    if batchIds.count > 1 { return "forward_many \(batchIds.count)" }
    return maybeAttachmentId == nil ? "forward" : "image_forward_one"
  }

  /// The core sends nothing for a file that went meanwhile (never the album instead): says so here.
  private func forward(to target: String) async {
    if batchIds.count > 1 {
      for id in batchIds {
        await model.perform(.forward(fromConversationId: fromConversationId, messageId: id, toConversationId: target))
      }
      onForwarded()
      dismiss()
      return
    }
    guard let attachmentId = maybeAttachmentId else {
      await model.perform(
        .forward(fromConversationId: fromConversationId, messageId: messageId, toConversationId: target))
      onForwarded()
      dismiss()
      return
    }
    let extras = await model.extras(conversationId: fromConversationId, messageIds: [messageId])
    guard extras[messageId]?.files?.contains(where: { $0.fileId == attachmentId }) == true else {
      isFileGone = true
      return
    }
    await model.perform(
      .forwardAttachment(
        fromConversationId: fromConversationId, messageId: messageId, fileId: attachmentId, toConversationId: target))
    dismiss()
  }
}

/// Earlier versions of an edited message, oldest first, then the current text.
struct EditHistorySheet: View {
  @Environment(\.dismiss) private var dismiss
  let edits: [MessageEdit]
  let current: String

  var body: some View {
    NavigationStack {
      List {
        ForEach(Array(edits.enumerated()), id: \.offset) { _, edit in
          VStack(alignment: .leading, spacing: 4) {
            Text(edit.body)
            Text(Date(timeIntervalSince1970: TimeInterval(edit.replacedAt) / 1000), style: .date)
              .font(.app(.caption)).foregroundStyle(Theme.textMuted)
          }
        }
        Text(current).fontWeight(.semibold)
      }
      .navigationTitle("edit_history")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } } }
    }
  }
}
