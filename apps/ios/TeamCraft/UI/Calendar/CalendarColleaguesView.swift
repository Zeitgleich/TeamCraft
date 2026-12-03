import SwiftUI

// Colleagues' calendars (docs/calendar.md §6.3): a member opens other people's calendars next to
// their own and sees when they are busy, never what they do. The list of opened people is in the
// synced calendar settings; the views draw the core's layout (`CalendarGrids.swift`).

/// The quiet line above the views: looking up, busy times switched off on this server, or failed.
struct ColleaguesNotice: View {
  let maybeColleagues: ColleagueCalendars?

  var body: some View {
    if let colleagues = maybeColleagues, let found = line(colleagues) {
      Text(found.key)
        .font(.app(.footnote))
        .foregroundStyle(found.isError ? Theme.danger : Theme.textMuted)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 16)
        .padding(.vertical, 4)
    }
  }

  private func line(_ colleagues: ColleagueCalendars) -> (key: LocalizedStringKey, isError: Bool)? {
    switch colleagues.maybeNotice {
    case nil:
      return (colleagues.isLoading ?? false) && !colleagues.shown.isEmpty ? ("calendar_find_time_loading", false) : nil
    case "busy_times_off": return ("calendar_colleagues_off", false)
    // Guests have no list to open people from.
    case "not_for_guests": return nil
    default: return ("calendar_colleagues_failed", true)
    }
  }
}

/// The opened people in the calendar list: show or hide each, remove them, and "Open a
/// colleague's calendar…" with the one people picker. Members only.
struct ColleaguesListSection: View {
  @Environment(AppModel.self) private var model
  let store: CalendarStore

  @State private var mayOpen = false
  @State private var names: [String: String] = [:]
  @State private var isPicking = false

  var body: some View {
    Group {
      if mayOpen, let settings = store.maybeSettings {
        Section {
          ForEach(settings.colleagues) { look in
            row(look, settings: settings)
          }
          Button("calendar_colleagues_open", systemImage: "person.2") { isPicking = true }
        } header: {
          Text("calendar_colleagues")
        }
        .sheet(isPresented: $isPicking) {
          OpenColleaguesSheet(store: store, settings: settings)
        }
      }
    }
    .task(id: store.mark) {
      mayOpen = await model.mayOpenColleagues()
      names = await model.displayNames()
    }
  }

  private func row(_ look: ColleagueLook, settings: CalendarSettings) -> some View {
    let name = names[look.userId] ?? String(localized: "calendar_notice_someone")
    return HStack {
      Toggle(
        isOn: Binding(
          get: { !look.isHidden },
          set: { isOn in Task { await store.save(settings.withColleague(look.userId, isOn ? "show" : "hide"), model) } }
        )
      ) {
        HStack(spacing: 8) {
          Circle().fill(calendarColor(look.maybeColor) ?? Theme.accent).frame(width: 12, height: 12)
            .accessibilityHidden(true)
          Text(verbatim: name).lineLimit(1)
        }
      }
      .toggleStyle(.switch)
      Button {
        Task { await store.save(settings.withColleague(look.userId, "remove"), model) }
      } label: {
        Image(systemName: "xmark.circle")
      }
      .buttonStyle(.borderless)
      .accessibilityLabel(Text("calendar_colleague_remove \(name)"))
    }
  }
}

/// "Open a colleague's calendar": the one people picker; the people picked are opened together.
private struct OpenColleaguesSheet: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let store: CalendarStore
  let settings: CalendarSettings

  @State private var picked: [String] = []

  var body: some View {
    let opened = settings.colleagues.map(\.userId)
    let isOverLimit = opened.count + picked.count > maxColleagues
    NavigationStack {
      PeoplePicker(
        picked: $picked,
        excluded: Set(opened + [model.maybeUserId].compactMap { $0 }),
        maybeFooter: "calendar_colleagues_hint",
        maybeFailure: isOverLimit ? "calendar_colleagues_limit \(maxColleagues)" : nil
      )
      .navigationTitle("calendar_colleagues_dialog")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } }
        ToolbarItem(placement: .confirmationAction) {
          Button("calendar_colleagues_confirm") {
            let next = picked.reduce(settings) { current, userId in current.withColleague(userId, "open") }
            Task { await store.save(next, model) }
            dismiss()
          }
          .disabled(picked.isEmpty || isOverLimit)
        }
      }
    }
  }
}
