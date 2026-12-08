import SwiftUI

/// The content of the chat list's detail column, put in once the column is on screen
/// (`DetailMount` says why). `key` names what the content shows: content for another key is new.
struct DetailColumn<Key: Hashable, Content: View>: View {
  let key: Key
  @ViewBuilder let content: () -> Content

  @State private var mount = DetailMount<Key>()

  var body: some View {
    // A container of its own: it is told when the column appears and disappears, whatever is in it.
    ZStack {
      Color.clear
      if mount.shows(key) { content() }
    }
    .onAppear { mount.appeared(showing: key) }
    .onDisappear { mount.disappeared() }
    .onChange(of: key, initial: true) { _, key in
      guard mount.changed(to: key) else { return }
      // Not a task: the tasks of a view iOS counts as gone don't run.
      DispatchQueue.main.asyncAfter(deadline: .now() + DetailMount<Key>.longestWait) {
        mount.waitedOut(for: key)
      }
    }
  }
}
