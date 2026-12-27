import SwiftUI

// Sharing a personal calendar with people (docs/calendar.md §5.4). Everything shown is what the
// core has; a change shows once it is through, and a failure at the row it was made in.

/// The levels on offer, the weaker one first (wire values of `CalendarShareLevel`).
enum ShareLevel: String, CaseIterable, Identifiable {
  case read, edit

  var id: String { rawValue }

  /// A level a newer server knows reads as the weaker one.
  init(wire: String) { self = ShareLevel(rawValue: wire) ?? .read }

  var text: LocalizedStringKey { self == .edit ? "calendar_people_level_edit" : "calendar_people_level_read" }
}

/// "Share…" on one of the user's personal calendars: who has access and at which level, whether
/// everyone in the team may add the calendar, and "Add people" with the one people picker.
struct CalendarShareView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let store: CalendarStore
  let calendar: CalendarInfo

  @State private var names: [String: String] = [:]
  @State private var isAdding = false

  /// Nil once the calendar is gone (deleted on another device).
  private var maybeCalendar: CalendarInfo? { store.calendars.first { $0.id == calendar.id && $0.canManage } }

  var body: some View {
    NavigationStack {
      List {
        if let shown = maybeCalendar, shown.isEncrypted {
          sections(shown.maybeOwnSharing)
        } else {
          // Shared with people or used in other apps, not both.
          Text(maybeCalendar == nil ? "calendar_people_gone" : "calendar_people_in_apps")
        }
      }
      .navigationTitle(Text("calendar_people_title \(calendarName(maybeCalendar ?? calendar))"))
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } } }
      .navigationDestination(isPresented: $isAdding) {
        AddCalendarPeopleView(calendarId: calendar.id, haveAccess: named(maybeCalendar?.maybeOwnSharing)) {
          await refresh()
        }
      }
    }
    .task(id: model.changeCount) { await refresh() }
  }

  @ViewBuilder
  private func sections(_ maybeSharing: CalendarSharing?) -> some View {
    let people = maybeSharing?.people ?? []
    Section {
      Button("call_add_people", systemImage: "person.badge.plus") { isAdding = true }
      ForEach(people) { person in
        SharedPersonRow(calendarId: calendar.id, person: person, maybeName: names[person.userId], onChanged: refresh)
      }
      if people.contains(where: { $0.state != "withdrawing" }) { entriesRow(maybeSharing?.maybeEntries) }
    } header: {
      Text("calendar_people_access")
    } footer: {
      Text("calendar_people_hint")
    }
    TeamAccessSection(
      calendarId: calendar.id, maybeTeam: maybeSharing?.maybeTeam,
      joiners: people.filter { $0.isThroughTeam == true }.count, onChanged: refresh)
  }

  /// How far the entries from before the first share are.
  @ViewBuilder
  private func entriesRow(_ maybeEntries: String?) -> some View {
    if maybeEntries == "sealing" {
      HStack(spacing: 8) {
        ProgressView()
        Text("calendar_people_sealing").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
      }
    } else if maybeEntries == "waiting" {
      Text("calendar_people_entries_wait").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
    }
  }

  /// Who the owner gave access themselves; whoever came through the team can still be named.
  private func named(_ maybeSharing: CalendarSharing?) -> Set<String> {
    Set((maybeSharing?.people ?? []).filter { $0.isThroughTeam != true }.map(\.userId))
  }

  private func refresh() async {
    await store.refresh(model)
    names = await model.displayNames()
  }
}

/// The people picker, and the level everybody picked gets.
private struct AddCalendarPeopleView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let calendarId: String
  let haveAccess: Set<String>
  let onChanged: () async -> Void

  @State private var picked: [String] = []
  @State private var level = ShareLevel.read
  @State private var isRunning = false
  @State private var maybeFailure: AppFailure?

  var body: some View {
    PeoplePicker(
      picked: $picked, excluded: haveAccess.union([model.maybeUserId].compactMap { $0 }), isEnabled: !isRunning,
      maybeFailure: maybeFailure?.message, offers: { $0.isGuest != true && $0.isBot != true }
    )
    .safeAreaInset(edge: .bottom) {
      if !picked.isEmpty { shareBar }
    }
    .navigationTitle("call_add_people")
    .navigationBarTitleDisplayMode(.inline)
    .navigationBarBackButtonHidden(isRunning)
    .interactiveDismissDisabled(isRunning)
    // Who got access leaves the picked ones, also when somebody else failed.
    .onChange(of: haveAccess) { picked.removeAll(where: haveAccess.contains) }
  }

  private var shareBar: some View {
    VStack(spacing: 12) {
      LabeledContent("calendar_people_level") {
        Picker("calendar_people_level", selection: $level) {
          ForEach(ShareLevel.allCases) { level in Text(level.text).tag(level) }
        }
        .pickerStyle(.menu)
        .disabled(isRunning)
      }
      Button(action: share) {
        if isRunning {
          ProgressView().frame(maxWidth: .infinity)
        } else {
          Text("calendar_people_share").frame(maxWidth: .infinity)
        }
      }
      .buttonStyle(.borderedProminent)
      .disabled(isRunning)
    }
    .padding()
    .background(.bar)
  }

  private func share() {
    guard !isRunning else { return }
    isRunning = true
    maybeFailure = nil
    Task {
      let commands = picked.map { CalendarCommand.share(calendarId: calendarId, userId: $0, level: level.rawValue) }
      maybeFailure = await model.runCalendarCommands(commands)
      await onChanged()
      isRunning = false
      if maybeFailure == nil { dismiss() }
    }
  }
}

/// Somebody with access: their level to change or take away, and below what their access waits for.
private struct SharedPersonRow: View {
  @Environment(AppModel.self) private var model
  let calendarId: String
  let person: SharedPerson
  let maybeName: String?
  let onChanged: () async -> Void

  @State private var isRunning = false
  @State private var maybeFailure: AppFailure?

  var body: some View {
    let name = maybeName ?? String(localized: "calendar_notice_someone")
    CalendarSharingRow(title: Text(verbatim: name), maybeNote: isRunning ? nil : note, maybeFailure: maybeFailure) {
      SenderAvatar(name: name, userId: person.userId, size: 36)
    } trailing: {
      if isRunning {
        ProgressView()
      } else if person.isThroughTeam == true {
        // Their level is the offer's; it is changed there.
        Text(ShareLevel(wire: person.level).text).foregroundStyle(Theme.textMuted)
      } else {
        LevelMenu(maybeLevel: ShareLevel(wire: person.level), label: Text("calendar_people_level_of \(name)")) { level in
          run(.share(calendarId: calendarId, userId: person.userId, level: level.rawValue))
        } others: {
          Button("calendar_people_team_end", systemImage: "person.badge.minus", role: .destructive) {
            run(.withdrawShare(calendarId: calendarId, userId: person.userId))
          }
        }
        .disabled(person.state == "withdrawing")
      }
    }
  }

  private var note: LocalizedStringKey? {
    switch person.state {
    case "no_device": return "calendar_people_no_device"
    case "granting": return "calendar_people_granting"
    case "withdrawing": return "calendar_people_withdrawing"
    default: return person.isThroughTeam == true ? "calendar_people_through_team" : nil
    }
  }

  private func run(_ command: CalendarCommand) {
    guard !isRunning else { return }
    isRunning = true
    maybeFailure = nil
    Task {
      maybeFailure = await model.runCalendarCommands([command])
      // Read before the row stops waiting, so it doesn't go back to the old state in between.
      await onChanged()
      isRunning = false
    }
  }
}

/// Whether everyone in the team may add the calendar, and at which level; ending it asks first
/// when people would lose it.
private struct TeamAccessSection: View {
  @Environment(AppModel.self) private var model
  let calendarId: String
  let maybeTeam: TeamShare?
  /// How many people added the calendar through the offer.
  let joiners: Int
  let onChanged: () async -> Void

  @State private var isRunning = false
  @State private var isConfirming = false
  @State private var maybeFailure: AppFailure?

  var body: some View {
    Section {
      CalendarSharingRow(
        title: Text("calendar_people_team"),
        maybeNote: maybeTeam?.isPending == true && !isRunning ? "calendar_people_team_waiting" : "calendar_people_team_hint",
        maybeFailure: maybeFailure
      ) {
        Image(systemName: "person.3").foregroundStyle(Theme.textMuted).frame(width: 36).accessibilityHidden(true)
      } trailing: {
        if isRunning {
          ProgressView()
        } else {
          LevelMenu(maybeLevel: maybeLevel, label: Text("calendar_people_team")) { level in
            run(.offerToTeam(calendarId: calendarId, level: level.rawValue))
          } others: {
            Button {
              end()
            } label: {
              if maybeLevel == nil {
                Label("calendar_people_level_none", systemImage: "checkmark")
              } else {
                Text("calendar_people_level_none")
              }
            }
          }
        }
      }
    }
    .alert("calendar_people_team_end_title", isPresented: $isConfirming) {
      Button("calendar_people_team_end", role: .destructive) { run(.endTeamOffer(calendarId: calendarId)) }
      Button("cancel", role: .cancel) {}
    } message: {
      Text("calendar_people_team_end_question \(joiners)")
    }
  }

  private var maybeLevel: ShareLevel? { maybeTeam.map { ShareLevel(wire: $0.level) } }

  private func end() {
    guard maybeTeam != nil else { return }
    if joiners > 0 {
      isConfirming = true
    } else {
      run(.endTeamOffer(calendarId: calendarId))
    }
  }

  private func run(_ command: CalendarCommand) {
    guard !isRunning else { return }
    isRunning = true
    maybeFailure = nil
    Task {
      maybeFailure = await model.runCalendarCommands([command])
      await onChanged()
      isRunning = false
    }
  }
}

/// A person (or everyone) with their control at the end, a note and a failure below the name.
struct CalendarSharingRow<Leading: View, Trailing: View>: View {
  let title: Text
  let maybeNote: LocalizedStringKey?
  let maybeFailure: AppFailure?
  @ViewBuilder let leading: Leading
  @ViewBuilder let trailing: Trailing

  var body: some View {
    HStack(spacing: 12) {
      leading
      VStack(alignment: .leading, spacing: 2) {
        title.foregroundStyle(Theme.text).lineLimit(2)
        if let maybeNote { Text(maybeNote).font(.app(.footnote)).foregroundStyle(Theme.textMuted) }
        if let maybeFailure { Text(maybeFailure.message).font(.app(.footnote)).foregroundStyle(Theme.danger) }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      trailing
    }
  }
}

/// The level that stands (nil: no access), opening the choices.
private struct LevelMenu<Others: View>: View {
  let maybeLevel: ShareLevel?
  let label: Text
  let onChoose: (ShareLevel) -> Void
  @ViewBuilder let others: Others

  var body: some View {
    Menu {
      ForEach(ShareLevel.allCases) { level in
        Button {
          if level != maybeLevel { onChoose(level) }
        } label: {
          if level == maybeLevel { Label(level.text, systemImage: "checkmark") } else { Text(level.text) }
        }
      }
      Divider()
      others
    } label: {
      HStack(spacing: 4) {
        Text(shown)
        Image(systemName: "chevron.up.chevron.down").font(.app(.footnote))
      }
    }
    .accessibilityLabel(label)
    .accessibilityValue(Text(shown))
  }

  private var shown: LocalizedStringKey { maybeLevel?.text ?? "calendar_people_level_none" }
}
