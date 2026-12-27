import SwiftUI

/// Pages either side of the shown one in a swiped view; far more than anybody swipes.
private let pageReach = 400
/// Days the agenda reads at a time; "Show later" adds as many.
private let agendaDays = 30

/// What "New" makes (§4.3, §6.1).
enum CalendarNewKind: String, Identifiable, CaseIterable {
  case meeting, event, task

  var id: String { rawValue }

  var titleKey: LocalizedStringKey {
    switch self {
    case .meeting: return "calendar_new_meeting"
    case .event: return "calendar_new_event"
    case .task: return "calendar_new_task"
    }
  }

  var symbol: String {
    switch self {
    case .meeting: return "video"
    case .event: return "calendar.badge.plus"
    case .task: return "checklist"
    }
  }
}

/// The calendar's data for its screens, read from the local store again when the calendar mark
/// moves (§11): the calendars, the user's settings, the merge notices, the spaces' names.
@MainActor
@Observable
final class CalendarStore {
  private(set) var calendars: [CalendarInfo] = []
  private(set) var maybeSettings: CalendarSettings?
  private(set) var conflicts: [ConflictNotice] = []
  private(set) var spaceNames: [String: String] = [:]
  /// What reminder rows may hold (§8): rows per entry, whether "E-mail" is offered.
  private(set) var reminderRules = ReminderRules()
  /// The calendar mark of the last read; the range reads wait on it.
  private(set) var mark: UInt64 = 0
  private(set) var hasRead = false

  var byId: [String: CalendarInfo] { Dictionary(calendars.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first }) }

  /// The user's first day of the week, as the views count days.
  var days: CalendarDays { CalendarDays(isoFirstWeekday: maybeSettings?.weekStart() ?? 1) }

  /// Reads again when the mark moved (and once at the start).
  func refresh(_ model: AppModel) async {
    guard let marks = await model.calendarMarks() else { return }
    guard !hasRead || marks.calendars != mark else { return }
    if let read = await model.calendars() { calendars = await model.withOwnerNames(read) }
    if let read = await model.calendarSettings() { maybeSettings = read }
    conflicts = await model.calendarConflicts()
    if let read = await model.calendarReminderRules() { reminderRules = read }
    if spaceNames.isEmpty, let snapshot = await model.browseSnapshot() {
      spaceNames = Dictionary(
        (snapshot.spaces ?? []).map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
    }
    mark = marks.calendars
    hasRead = true
  }

  /// A settings change shows at once; the core takes it as a queued command.
  func save(_ settings: CalendarSettings, _ model: AppModel) async {
    maybeSettings = settings
    await model.calendarCommand(.setSettings(settings))
  }
}

/// What the editor opens: a new entry (at a time from the grid), an entry, or a meeting.
enum EditorTarget: Identifiable, Equatable {
  case new(CalendarNewKind, at: Date?, isAllDay: Bool)
  case edit(EntryRef)
  /// The meetings list's form (`MeetingFormView`): a new meeting listed in a space, or one to change.
  case newMeeting(spaceId: String?)
  case editMeeting(Meeting)

  var id: String {
    switch self {
    case .new(let kind, let at, let isAllDay): return "new/\(kind.rawValue)/\(at?.timeIntervalSince1970 ?? 0)/\(isAllDay)"
    case .edit(let entry): return "edit/\(entry.key)"
    case .newMeeting(let spaceId): return "meeting/\(spaceId ?? "")"
    case .editMeeting(let meeting): return "meeting/\(meeting.id)"
    }
  }
}

/// The calendar area (docs/calendar.md §10.1), the Calendar tab: a header with the calendar list
/// (iPhone), the shown range (a date picker), Today and the view menu; the view (agenda, day, three
/// days or week, month, tasks), swiped page by page. "New" is the tab bar's button
/// (`newRequest`). Everything comes from the core's store, read again when the calendar mark moves.
struct CalendarScreen: View {
  @Environment(AppModel.self) private var model
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  let account: Account
  /// The iPad's wide layout: week views, chips in the month, the calendar list in the sidebar.
  let isWide: Bool
  @Binding var newRequest: CalendarNewKind?

  @State private var store = CalendarStore()
  /// The view of this device (§10.1), remembered per device.
  @AppStorage("calendar_view") private var viewRaw = ""
  @State private var anchor = Calendar.current.startOfDay(for: Date())
  @State private var maybeEditor: EditorTarget?
  /// A meeting the user is invited to without an entry of theirs: answered, not edited (§6.1).
  @State private var maybeInvitation: Occurrence?
  @State private var isShowingList = false
  @State private var isPickingDate = false
  @State private var agendaLength = agendaDays

  var body: some View {
    VStack(spacing: 0) {
      CalendarHeader(
        view: view, anchor: anchor, days: store.days, isWide: isWide, showsListButton: !isWide,
        onList: { isShowingList = true }, onPickDate: { isPickingDate = true }, onToday: goToToday,
        onView: choose)
      if let conflict = store.conflicts.first {
        ConflictCard(notice: conflict) { Task { await model.calendarCommand(.dismissConflict(id: conflict.id)) } }
      }
      content
    }
    .background(Color(.systemBackground))
    .modifier(
      CalendarScreenSheets(
        store: store, account: account, maybeEditor: $maybeEditor, isShowingList: $isShowingList,
        isPickingDate: $isPickingDate, anchor: $anchor, newRequest: $newRequest))
    .sheet(item: $maybeInvitation) { occurrence in
      CalendarInvitationView(account: account, occurrence: occurrence)
        .presentationDetents([.medium, .large])
    }
    .task(id: model.changeCount) { await store.refresh(model) }
    .onChange(of: model.calendarToOpen, initial: true) { _, request in open(request) }
  }

  private var view: CalendarViewKind { CalendarViewKind.stored(viewRaw, isWide: isWide) }

  @ViewBuilder
  private var content: some View {
    switch view {
    case .agenda:
      AgendaPage(store: store, anchor: anchor, length: agendaLength, actions: actions) { agendaLength += agendaDays }
    case .tasks:
      TasksPage(store: store, actions: actions)
    default:
      CalendarPager(view: view, anchor: anchor, days: store.days, onAnchor: { anchor = $0 }) { pageAnchor in
        GridPage(store: store, view: view, anchor: pageAnchor, isWide: isWide, actions: actions)
      }
      .id(view)
    }
  }

  private var actions: CalendarActions {
    CalendarActions(
      open: { occurrence in
        if occurrence.maybeInvitation != nil {
          maybeInvitation = occurrence
        } else {
          maybeEditor = .edit(occurrence.entry)
        }
      },
      join: { meetingId in Task { await model.joinMeeting(id: meetingId, userId: account.userId) } },
      toggleDone: { occurrence in
        Task { await model.calendarCommand(.setTaskDone(occurrence.entry, isDone: !occurrence.isDone)) }
      },
      createAt: { at, isAllDay in maybeEditor = .new(.event, at: at, isAllDay: isAllDay) },
      openDay: { day in
        anchor = store.days.startOfDay(day)
        choose(.day)
      },
      retry: { occurrence in
        Task { await model.calendarCommand(.retryWrites(maybeCalendarId: occurrence.entry.calendarId)) }
      },
      discard: { occurrence in Task { await model.calendarCommand(.discardWrite(occurrence.entry)) } })
  }

  private func choose(_ choice: CalendarViewKind) {
    withAnimation(reduceMotion ? nil : .snappy) { viewRaw = choice.rawValue }
  }

  private func goToToday() {
    anchor = Calendar.current.startOfDay(for: Date())
  }

  /// A reminder's tap: the calendar at the occurrence's day, the entry in the editor.
  private func open(_ maybeRequest: CalendarOpenRequest?) {
    guard let request = maybeRequest else { return }
    model.calendarToOpen = nil
    if request.occurrenceStartsAtMs > 0 {
      let start = Date(timeIntervalSince1970: TimeInterval(request.occurrenceStartsAtMs) / 1000)
      anchor = Calendar.current.startOfDay(for: start)
    }
    if let entry = request.maybeEntry { maybeEditor = .edit(entry) }
  }
}

/// The area's sheets: the editor, the calendar list, the date picker; and "New" from the tab bar.
private struct CalendarScreenSheets: ViewModifier {
  let store: CalendarStore
  let account: Account
  @Binding var maybeEditor: EditorTarget?
  @Binding var isShowingList: Bool
  @Binding var isPickingDate: Bool
  @Binding var anchor: Date
  @Binding var newRequest: CalendarNewKind?

  func body(content: Content) -> some View {
    content
      .sheet(item: $maybeEditor) { target in
        CalendarEditorView(account: account, target: target, store: store)
      }
      .sheet(isPresented: $isShowingList) {
        NavigationStack { CalendarListView(store: store) }
          .presentationDetents([.medium, .large])
      }
      .sheet(isPresented: $isPickingDate) {
        RangeDatePicker(anchor: $anchor, days: store.days)
          .presentationDetents([.medium])
      }
      .onChange(of: newRequest, initial: true) { _, kind in
        guard let kind else { return }
        newRequest = nil
        maybeEditor = .new(kind, at: nil, isAllDay: false)
      }
  }
}

/// The header (§10.1): the calendar list, the shown range as a date picker, Today and the view
/// menu naming the current view with its icon, a check mark at the current one.
private struct CalendarHeader: View {
  let view: CalendarViewKind
  let anchor: Date
  let days: CalendarDays
  let isWide: Bool
  let showsListButton: Bool
  let onList: () -> Void
  let onPickDate: () -> Void
  let onToday: () -> Void
  let onView: (CalendarViewKind) -> Void

  var body: some View {
    HStack(spacing: 4) {
      if showsListButton {
        Button(action: onList) {
          Image(systemName: "sidebar.left").frame(minWidth: 44, minHeight: 44)
        }
        .accessibilityLabel(Text("calendar_list_open"))
      }
      Button(action: onPickDate) {
        HStack(spacing: 4) {
          Text(verbatim: rangeTitle).font(.app(.headline)).lineLimit(1).minimumScaleFactor(0.8)
          Image(systemName: "chevron.down").font(.app(.caption).weight(.semibold)).accessibilityHidden(true)
        }
        .foregroundStyle(Theme.text)
        .frame(minHeight: 44)
      }
      .accessibilityHint(Text("calendar_pick_date"))
      Spacer(minLength: 4)
      Button("calendar_today", action: onToday).font(.app(.subheadline))
      Menu {
        ForEach(CalendarViewKind.offered(isWide: isWide)) { choice in
          Button { onView(choice) } label: {
            if choice == view {
              Label { Text(choice.titleKey) } icon: { Image(systemName: "checkmark") }
            } else {
              Label { Text(choice.titleKey) } icon: { Image(systemName: choice.symbol) }
            }
          }
        }
      } label: {
        Label { Text(view.titleKey) } icon: { Image(systemName: view.symbol) }
          .labelStyle(.titleAndIcon)
          .font(.app(.subheadline))
          .frame(minHeight: 44)
      }
      .accessibilityLabel(Text("calendar_view_menu"))
      .accessibilityValue(Text(view.titleKey))
    }
    .padding(.horizontal, 12)
  }

  /// "30 Nov – 6 Dec 2026", "December 2026" or "Mon, 30 Nov".
  private var rangeTitle: String {
    let shown = days.shownDays(view, anchor: anchor)
    switch view {
    case .month: return anchor.formatted(.dateTime.month(.wide).year())
    case .day, .agenda, .tasks: return anchor.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))
    default:
      guard let first = shown.first, let last = shown.last else { return "" }
      return (first..<max(first, last)).formatted(.interval.day().month(.abbreviated).year())
    }
  }
}

/// The date picker of the header: the graphical month, starting on the user's first weekday.
private struct RangeDatePicker: View {
  @Environment(\.dismiss) private var dismiss
  @Binding var anchor: Date
  let days: CalendarDays

  var body: some View {
    NavigationStack {
      DatePicker("calendar_pick_date", selection: $anchor, displayedComponents: [.date])
        .datePickerStyle(.graphical)
        .environment(\.calendar, days.calendar)
        .padding(.horizontal)
        .navigationTitle("calendar_pick_date")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
          ToolbarItem(placement: .confirmationAction) { Button("done") { dismiss() } }
        }
        .onChange(of: anchor) { _, picked in
          let day = days.startOfDay(picked)
          if day != picked { anchor = day }
        }
    }
  }
}

/// "Someone else changed … while you edited it" (§11): once, until dismissed.
private struct ConflictCard: View {
  let notice: ConflictNotice
  let onDismiss: () -> Void

  var body: some View {
    HStack(spacing: 8) {
      Image(systemName: "arrow.triangle.2.circlepath").foregroundStyle(Theme.accent).accessibilityHidden(true)
      Text("calendar_conflict \(notice.title.isEmpty ? String(localized: "calendar_untitled") : notice.title)")
        .font(.app(.subheadline))
        .frame(maxWidth: .infinity, alignment: .leading)
      Button("calendar_conflict_dismiss", action: onDismiss).font(.app(.subheadline).weight(.semibold))
    }
    .padding(12)
    .background(Theme.accentSoft, in: RoundedRectangle(cornerRadius: Theme.radius))
    .padding(.horizontal, 12)
    .padding(.bottom, 6)
    .accessibilityElement(children: .combine)
  }
}

/// Swipe between days, weeks or months (§10.1): pages around `anchor`; a settled swipe moves the
/// anchor, and a new anchor from outside (Today, the date picker) starts over from it.
private struct CalendarPager<Page: View>: View {
  let view: CalendarViewKind
  let anchor: Date
  let days: CalendarDays
  let onAnchor: (Date) -> Void
  @ViewBuilder let page: (Date) -> Page

  @State private var base: Date?
  @State private var position: Int? = 0

  var body: some View {
    let start = base ?? anchor
    ScrollView(.horizontal) {
      LazyHStack(spacing: 0) {
        ForEach(-pageReach...pageReach, id: \.self) { index in
          page(days.moved(view, anchor: start, pages: index))
            .containerRelativeFrame(.horizontal)
        }
      }
      .scrollTargetLayout()
    }
    .scrollTargetBehavior(.paging)
    .scrollPosition(id: $position)
    .scrollIndicators(.hidden)
    .onChange(of: position) { _, index in
      let moved = days.moved(view, anchor: start, pages: index ?? 0)
      if moved != anchor { onAnchor(moved) }
    }
    .onChange(of: anchor, initial: true) { _, newAnchor in
      let current = days.moved(view, anchor: start, pages: position ?? 0)
      guard base == nil || current != newAnchor else { return }
      base = newAnchor
      position = 0
    }
  }
}

/// The agenda from the anchor day, `length` days long.
private struct AgendaPage: View {
  @Environment(AppModel.self) private var model
  let store: CalendarStore
  let anchor: Date
  let length: Int
  let actions: CalendarActions
  let onLater: () -> Void

  @State private var maybeRange: CalendarRange?

  var body: some View {
    let days = store.days
    let from = days.startOfDay(anchor)
    let to = days.adding(days: length, to: from)
    AgendaList(maybeRange: maybeRange, calendars: store.byId, days: days, actions: actions, onLater: onLater)
      .overlay(alignment: .top) { LoadingOlder(isLoading: maybeRange?.isLoadingOlder == true) }
      .task(id: RangeKey(fromMs: days.ms(from), toMs: days.ms(to), mark: store.mark, layout: "agenda")) {
        if let read = await model.calendarRange(
          fromMs: days.ms(from), toMs: days.ms(to), zone: TimeZone.current.identifier, layout: .agenda)
        {
          maybeRange = read
        }
      }
  }
}

/// The Tasks list, read again with the mark.
private struct TasksPage: View {
  @Environment(AppModel.self) private var model
  let store: CalendarStore
  let actions: CalendarActions

  @State private var maybeTasks: [Occurrence]?

  var body: some View {
    TasksList(maybeTasks: maybeTasks, calendars: store.byId, days: store.days, actions: actions)
      .task(id: store.mark) {
        if let read = await model.calendarTasks() { maybeTasks = read }
      }
  }
}

/// A page of the day, three days, week or month: its range read, its grid drawn.
private struct GridPage: View {
  @Environment(AppModel.self) private var model
  let store: CalendarStore
  let view: CalendarViewKind
  let anchor: Date
  let isWide: Bool
  let actions: CalendarActions

  @State private var maybeRange: CalendarRange?
  @State private var maybeColleagues: ColleagueCalendars?
  @State private var names: [String: String] = [:]

  var body: some View {
    let days = store.days
    let all = days.shownDays(view, anchor: anchor)
    let from = all.first ?? anchor
    let to = days.adding(days: 1, to: all.last ?? anchor)
    let layout: RangeLayout = view == .month ? .month(maxLanes: isWide ? 3 : 0) : .days
    VStack(spacing: 0) {
      LoadingOlder(isLoading: maybeRange?.isLoadingOlder == true)
      ColleaguesNotice(maybeColleagues: maybeColleagues)
      if view == .month {
        MonthGrid(
          shownDays: all, month: days.calendar.component(.month, from: anchor), maybeRange: maybeRange,
          calendars: store.byId, days: days, isWide: isWide, actions: actions, colleagues: maybeColleagues,
          names: names)
      } else {
        DayGrid(
          shownDays: shownColumns(all), maybeRange: maybeRange, calendars: store.byId, days: days,
          workStartMinute: store.maybeSettings?.workStartMinute ?? 8 * 60,
          workEndMinute: store.maybeSettings?.workEndMinute ?? 18 * 60, actions: actions,
          colleagues: maybeColleagues, names: names, isDayView: view == .day)
      }
    }
    // Colleagues' calendars (§6.3): read again with the range and the mark, which the server's
    // answer moves. No polling.
    .task(id: RangeKey(fromMs: days.ms(from), toMs: days.ms(to), mark: store.mark, layout: "colleagues")) {
      if names.isEmpty { names = await model.displayNames() }
      if let read = await model.colleagueCalendars(
        fromMs: days.ms(from), toMs: days.ms(to), zone: TimeZone.current.identifier)
      {
        maybeColleagues = read
      }
    }
    .task(id: RangeKey(fromMs: days.ms(from), toMs: days.ms(to), mark: store.mark, layout: view.rawValue)) {
      if let read = await model.calendarRange(
        fromMs: days.ms(from), toMs: days.ms(to), zone: TimeZone.current.identifier, layout: layout)
      {
        maybeRange = read
      }
    }
  }

  /// The work week shows the user's work days of the week (§10.4).
  private func shownColumns(_ all: [Date]) -> [Date] {
    guard view == .workWeek else { return all }
    let work = Set(store.maybeSettings?.workDays ?? Array(wireWeekdays.prefix(5)))
    let shown = all.filter { work.contains(store.days.wireWeekday($0)) }
    return shown.isEmpty ? all : shown
  }
}

/// The key a range read waits on: its days and the calendar mark.
private struct RangeKey: Hashable {
  let fromMs: Int64
  let toMs: Int64
  let mark: UInt64
  let layout: String
}

/// Older entries are being read from the server (outside the kept 13 months).
private struct LoadingOlder: View {
  let isLoading: Bool

  var body: some View {
    if isLoading {
      ProgressView()
        .progressViewStyle(.linear)
        .accessibilityLabel(Text("calendar_loading_older"))
    }
  }
}
