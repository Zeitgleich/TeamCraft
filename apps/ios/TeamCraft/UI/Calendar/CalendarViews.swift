import SwiftUI

/// What the views do with a tap: open an entry, check a task off, create at a time, open a day,
/// retry or discard a failed write.
struct CalendarActions {
  let open: (Occurrence) -> Void
  /// Joins the meeting an occurrence is linked to (§6.1).
  let join: (String) -> Void
  let toggleDone: (Occurrence) -> Void
  let createAt: (Date, Bool) -> Void
  let openDay: (Date) -> Void
  let retry: (Occurrence) -> Void
  let discard: (Occurrence) -> Void
}

/// The agenda (§10.1): the range's occurrences by day, soonest first, with a heading per day, and
/// "Show later" at the end.
struct AgendaList: View {
  let maybeRange: CalendarRange?
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let actions: CalendarActions
  let onLater: () -> Void

  var body: some View {
    let byDay = grouped
    List {
      if maybeRange != nil && byDay.isEmpty {
        Text("calendar_agenda_empty").foregroundStyle(Theme.textMuted).listRowSeparator(.hidden)
      }
      ForEach(byDay) { group in
        Section {
          ForEach(group.occurrences) { occurrence in
            OccurrenceRow(occurrence: occurrence, calendars: calendars, actions: actions)
          }
        } header: {
          DayHeading(day: group.day, days: days)
        }
      }
      if maybeRange != nil {
        Button("calendar_agenda_later", action: onLater).frame(maxWidth: .infinity)
      }
    }
    .listStyle(.plain)
    .overlay { if maybeRange == nil { ProgressView() } }
  }

  private var grouped: [DayGroup] {
    let shown = (maybeRange?.occurrences ?? []).filter { !$0.isCancelled }
    let byDay = Dictionary(grouping: shown) { $0.firstShownDay(days) }
    return byDay.keys.sorted().map { day in DayGroup(day: day, occurrences: byDay[day] ?? []) }
  }
}

/// The agenda's entries of one day.
private struct DayGroup: Identifiable {
  let day: Date
  let occurrences: [Occurrence]

  var id: Date { day }
}

/// The Tasks list's tasks of one group.
private struct TaskSection: Identifiable {
  let group: TaskGroup
  let tasks: [Occurrence]

  var id: TaskGroup { group }
}

/// "Today, Mon 30 Nov" or the day's date, as a section heading.
private struct DayHeading: View {
  let day: Date
  let days: CalendarDays

  var body: some View {
    let text = day.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))
    let isToday = days.calendar.isDateInToday(day)
    Text(isToday ? String(localized: "calendar_today_heading \(text)") : text)
      .font(.app(.subheadline).weight(.semibold))
      .foregroundStyle(isToday ? Theme.accent : Theme.textMuted)
      .accessibilityAddTraits(.isHeader)
  }
}

/// The Tasks list (§4.3): overdue, today, upcoming, no date, done.
struct TasksList: View {
  let maybeTasks: [Occurrence]?
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let actions: CalendarActions

  var body: some View {
    let groups = (maybeTasks.map { TaskGroup.grouped($0, today: Date(), days: days) } ?? []).map {
      TaskSection(group: $0.0, tasks: $0.1)
    }
    List {
      if maybeTasks != nil && groups.allSatisfy({ $0.tasks.isEmpty }) {
        ContentUnavailableView {
          Label("calendar_view_tasks", systemImage: "checklist")
        } description: {
          Text("calendar_tasks_empty")
        }
      }
      ForEach(groups.filter { !$0.tasks.isEmpty }) { section in
        Section {
          ForEach(section.tasks) { task in
            OccurrenceRow(occurrence: task, calendars: calendars, actions: actions)
          }
        } header: {
          Text(section.group.titleKey).accessibilityAddTraits(.isHeader)
        }
      }
    }
    .listStyle(.insetGrouped)
    .overlay { if maybeTasks == nil { ProgressView() } }
  }
}

/// A row of the agenda and the Tasks list: the calendar's colour (a check box for tasks), the time,
/// the title (struck through when done or cancelled), location and calendar, and the marks:
/// pending, failed with Retry and Discard, and the author marks (§10.1, never hidden for a mark).
struct OccurrenceRow: View {
  let occurrence: Occurrence
  let calendars: [String: CalendarInfo]
  let actions: CalendarActions

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(alignment: .center, spacing: 12) {
        leading
        Button { actions.open(occurrence) } label: { texts }
          .buttonStyle(.plain)
          .accessibilityElement(children: .combine)
          .accessibilityHint(Text("calendar_open_hint"))
        trailingMarks
      }
      if occurrence.writeState.isFailed {
        HStack(spacing: 16) {
          Button("calendar_write_retry") { actions.retry(occurrence) }
          Button("calendar_write_discard", role: .destructive) { actions.discard(occurrence) }
        }
        .buttonStyle(.borderless)
        .font(.app(.subheadline))
        .padding(.leading, 28)
      }
    }
    .padding(.vertical, 2)
  }

  @ViewBuilder
  private var leading: some View {
    if occurrence.isTask {
      Button { actions.toggleDone(occurrence) } label: {
        Image(systemName: occurrence.isDone ? "checkmark.circle.fill" : "circle")
          .font(.system(size: 22))
          .foregroundStyle(occurrence.isDone ? occurrenceColor(occurrence, calendars) : Theme.textMuted)
          .frame(width: 44, height: 44)
          .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel(checkLabel)
      .sensoryFeedback(.success, trigger: occurrence.isDone) { _, isDone in isDone }
    } else {
      RoundedRectangle(cornerRadius: 2)
        .fill(occurrenceColor(occurrence, calendars))
        .frame(width: 4, height: 40)
        .accessibilityHidden(true)
    }
  }

  private var checkLabel: Text {
    let title = displayTitle(occurrence)
    if occurrence.isDone { return Text("calendar_task_undo \(title)") }
    return Text("calendar_task_done \(title)")
  }

  private var texts: some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(verbatim: displayTitle(occurrence))
        .font(.app(.body))
        .strikethrough(occurrence.isDone || occurrence.isCancelled)
        .lineLimit(2)
        .foregroundStyle(Theme.text)
      Text(verbatim: detailLine)
        .font(.app(.footnote))
        .foregroundStyle(Theme.textMuted)
        .lineLimit(1)
      ForEach(occurrence.marks, id: \.self) { mark in MarkLine(mark: mark) }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .contentShape(Rectangle())
  }

  @ViewBuilder
  private var trailingMarks: some View {
    if occurrence.isRecurring {
      Image(systemName: "repeat")
        .font(.app(.caption))
        .foregroundStyle(Theme.textMuted)
        .accessibilityLabel(Text("calendar_mark_repeats"))
    }
    if let meetingId = occurrence.maybeMeetingId, canJoin(occurrence, now: Date()) {
      Button("calendar_join") { actions.join(meetingId) }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
    } else if occurrence.hasMeeting {
      Image(systemName: "video")
        .font(.app(.caption))
        .foregroundStyle(Theme.textMuted)
        .accessibilityLabel(Text("calendar_mark_not_e2ee"))
    }
  }

  private var detailLine: String {
    var parts: [String] = []
    if let time = occurrenceTimeText(occurrence) { parts.append(time) }
    if let location = occurrence.maybeLocation, !location.isEmpty { parts.append(location) }
    parts.append(calendarLabel(calendars[occurrence.entry.calendarId]))
    return parts.joined(separator: " · ")
  }
}

/// A mark under an entry: a clock for waiting, a warning for failed or suspicious.
struct MarkLine: View {
  let mark: EntryMark

  var body: some View {
    Label {
      Text(mark.key)
    } icon: {
      Image(systemName: mark.isWarning ? "exclamationmark.triangle.fill" : "clock").accessibilityHidden(true)
    }
    .font(.app(.caption))
    .foregroundStyle(mark.isWarning ? Theme.danger : Theme.textMuted)
  }
}

/// The title, or "(No title)".
func displayTitle(_ occurrence: Occurrence) -> String {
  occurrence.title.trimmingCharacters(in: .whitespaces).isEmpty ? String(localized: "calendar_untitled") : occurrence.title
}

/// "All day", "09:00 – 10:30", a task's "Due 17:00", or nothing for a task without a date.
func occurrenceTimeText(_ occurrence: Occurrence) -> String? {
  if occurrence.isTask && !occurrence.hasDueDate { return nil }
  if occurrence.isAllDay { return String(localized: "calendar_all_day") }
  let start = occurrence.startDate.formatted(date: .omitted, time: .shortened)
  if occurrence.isTask { return String(localized: "calendar_due_at \(start)") }
  let end = occurrence.endDate.formatted(date: .omitted, time: .shortened)
  return String(localized: "calendar_time_range \(start) \(end)")
}

/// What VoiceOver reads for an entry of the grid: "Meeting A, 10:00 – 11:00, Team calendar B" with
/// its marks (§10.1, docs/accessibility.md).
func spokenOccurrence(_ occurrence: Occurrence, _ calendars: [String: CalendarInfo]) -> String {
  var parts = [displayTitle(occurrence)]
  if let time = occurrenceTimeText(occurrence) { parts.append(time) }
  parts.append(calendarLabel(calendars[occurrence.entry.calendarId]))
  parts += occurrence.marks.map { String(localized: String.LocalizationValue($0.text)) }
  return parts.joined(separator: ", ")
}
