import SwiftUI

/// One hour of the time grid, and the gutter with the hours.
private let hourHeight: CGFloat = 56
private let timeGutter: CGFloat = 48

/// Day columns with a time grid (day, three days, work week, week): the days' headings, all-day
/// rows on top, timed occurrences placed side by side as the core laid them out, working hours
/// first in view, a line at now in today's column, and a tap on empty time creating an event there.
struct DayGrid: View {
  let shownDays: [Date]
  let maybeRange: CalendarRange?
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let workStartMinute: Int
  let workEndMinute: Int
  let actions: CalendarActions
  /// Colleagues' calendars (§6.3): columns of their own in the day view, under the events otherwise.
  var colleagues: ColleagueCalendars?
  var names: [String: String] = [:]
  var isDayView = false

  /// The people with a column of their own (day view only).
  private var people: [ShownColleague] { isDayView ? (colleagues?.shown ?? []) : [] }

  var body: some View {
    VStack(spacing: 0) {
      DayHeadings(shownDays: shownDays, days: days, openDay: actions.openDay, people: people, names: names)
      AllDayRow(
        shownDays: shownDays, maybeRange: maybeRange, calendars: calendars, actions: actions,
        extraColumns: people.count)
      Divider()
      ScrollViewReader { proxy in
        ScrollView(.vertical) {
          HStack(alignment: .top, spacing: 0) {
            HourGutter()
            ForEach(shownDays, id: \.self) { day in
              DayColumnView(
                day: day, maybeColumn: maybeRange?.column(WireDates.dayText(day, zone: days.calendar.timeZone)),
                maybeRange: maybeRange, calendars: calendars, days: days, workStartMinute: workStartMinute,
                workEndMinute: workEndMinute, actions: actions, overlay: isDayView ? nil : colleagues, names: names)
            }
            if let day = shownDays.first {
              ForEach(people) { entry in
                ColleagueDayColumn(
                  person: entry.person, day: WireDates.dayText(day, zone: days.calendar.timeZone),
                  name: names[entry.person.userId])
              }
            }
          }
        }
        .onAppear { proxy.scrollTo(firstHour, anchor: .top) }
      }
    }
  }

  /// Working hours first in view, or the hour before now when that is well past their start (§10.1).
  private var firstHour: Int {
    let now = Date()
    let nowMinute = days.calendar.component(.hour, from: now) * 60 + days.calendar.component(.minute, from: now)
    let showsToday = shownDays.contains { days.calendar.isDateInToday($0) }
    let minute = showsToday && nowMinute > workStartMinute + 180 ? nowMinute - 60 : workStartMinute
    return max(0, min(23, minute / 60))
  }
}

/// The weekday and the day of the month over each column; today on the accent. A tap opens the day.
private struct DayHeadings: View {
  let shownDays: [Date]
  let days: CalendarDays
  let openDay: (Date) -> Void
  /// The colleagues with a column of their own (day view).
  var people: [ShownColleague] = []
  var names: [String: String] = [:]

  var body: some View {
    HStack(spacing: 0) {
      Color.clear.frame(width: timeGutter, height: 1)
      ForEach(shownDays, id: \.self) { day in
        let isToday = days.calendar.isDateInToday(day)
        Button { openDay(day) } label: {
          VStack(spacing: 2) {
            Text(day.formatted(.dateTime.weekday(.abbreviated)))
              .font(.app(.caption2))
              .foregroundStyle(Theme.textMuted)
            Text(day.formatted(.dateTime.day()))
              .font(.app(.headline))
              .foregroundStyle(isToday ? Theme.onAccent : Theme.text)
              .frame(width: 32, height: 32)
              .background { if isToday { Circle().fill(Theme.accent) } }
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 4)
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(day.formatted(date: .complete, time: .omitted)))
        .accessibilityAddTraits(isToday ? .isSelected : [])
      }
      ForEach(people) { entry in
        ColleagueHead(person: entry.person, name: names[entry.person.userId])
      }
    }
  }
}

/// All-day entries and dated tasks of each day, above the time grid.
private struct AllDayRow: View {
  let shownDays: [Date]
  let maybeRange: CalendarRange?
  let calendars: [String: CalendarInfo]
  let actions: CalendarActions
  /// Empty columns after the days: the colleagues' columns of the day view.
  var extraColumns = 0

  var body: some View {
    let columns = shownDays.map { day in
      (maybeRange?.column(WireDates.dayText(day))?.allDay ?? []).compactMap { maybeRange?.occurrence($0) }
    }
    if columns.contains(where: { !$0.isEmpty }) {
      HStack(alignment: .top, spacing: 0) {
        Color.clear.frame(width: timeGutter, height: 1)
        ForEach(Array(columns.enumerated()), id: \.offset) { _, occurrences in
          VStack(spacing: 2) {
            ForEach(occurrences) { occurrence in
              EventBlock(occurrence: occurrence, calendars: calendars, isCompact: true, actions: actions)
                .frame(height: 24)
            }
          }
          .frame(maxWidth: .infinity, alignment: .top)
          .padding(.horizontal, 1)
        }
        ForEach(0..<extraColumns, id: \.self) { _ in Color.clear.frame(maxWidth: .infinity, maxHeight: 1) }
      }
      .padding(.bottom, 4)
    }
  }
}

/// The hours down the left of the grid.
private struct HourGutter: View {
  var body: some View {
    VStack(spacing: 0) {
      ForEach(0..<24, id: \.self) { hour in
        ZStack(alignment: .topLeading) {
          if hour > 0 {
            Text(timeOfDayText(hour * 60))
              .font(.app(.caption2))
              .foregroundStyle(Theme.textMuted)
              .offset(y: -7)
              .padding(.leading, 4)
          }
        }
        .frame(width: timeGutter, height: hourHeight, alignment: .topLeading)
        .id(hour)
      }
    }
    .accessibilityHidden(true)
  }
}

/// One day of the grid: hour lines (each a button creating an event there), working hours shaded,
/// the core's placements, and the line at now.
private struct DayColumnView: View {
  let day: Date
  let maybeColumn: DayColumn?
  let maybeRange: CalendarRange?
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let workStartMinute: Int
  let workEndMinute: Int
  let actions: CalendarActions
  var overlay: ColleagueCalendars?
  var names: [String: String] = [:]

  var body: some View {
    GeometryReader { geometry in
      ZStack(alignment: .topLeading) {
        HourSlots(day: day, days: days, workStartMinute: workStartMinute, workEndMinute: workEndMinute, actions: actions)
        if let overlay {
          // Colleagues' busy times under the user's events; they take no taps (§6.3).
          ForEach(overlay.overlayBlocks(WireDates.dayText(day, zone: days.calendar.timeZone)), id: \.self) { block in
            if let person = overlay.people[safe: block.person] {
              BusyBlockView(block: block, person: person, name: names[person.userId], width: geometry.size.width, isStrong: false)
            }
          }
        }
        ForEach(placements, id: \.occurrence) { placement in
          if let occurrence = maybeRange?.occurrence(placement.occurrence) {
            let width = geometry.size.width / CGFloat(max(placement.columns, 1))
            let height = max(20, hourHeight * CGFloat(placement.endMinute - placement.startMinute) / 60)
            EventBlock(occurrence: occurrence, calendars: calendars, isCompact: height < 40, actions: actions)
              .frame(width: width * CGFloat(max(placement.span, 1)) - 2, height: height - 2)
              .offset(x: width * CGFloat(placement.column) + 1, y: hourHeight * CGFloat(placement.startMinute) / 60 + 1)
          }
        }
        if days.calendar.isDateInToday(day) { NowLine(days: days) }
      }
    }
    .frame(height: hourHeight * 24)
    .frame(maxWidth: .infinity)
    .background(days.calendar.isDateInToday(day) ? Theme.accentSoft.opacity(0.35) : Color.clear)
    .overlay(alignment: .leading) { Rectangle().fill(Theme.border).frame(width: 0.5) }
  }

  private var placements: [TimedPlacement] { maybeColumn?.timed ?? [] }
}

/// The hours of a day as buttons ("Create an event here"), lines between them, outside the working
/// hours a little darker (§10.4).
private struct HourSlots: View {
  let day: Date
  let days: CalendarDays
  let workStartMinute: Int
  let workEndMinute: Int
  let actions: CalendarActions

  var body: some View {
    VStack(spacing: 0) {
      ForEach(0..<24, id: \.self) { hour in
        let isWorking = hour * 60 >= workStartMinute && hour * 60 < workEndMinute
        Button {
          let at = days.calendar.date(bySettingHour: hour, minute: 0, second: 0, of: day) ?? day
          actions.createAt(at, false)
        } label: {
          Rectangle()
            .fill(isWorking ? Color.clear : Theme.border.opacity(0.25))
            .overlay(alignment: .top) { Rectangle().fill(Theme.border).frame(height: 0.5) }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .frame(height: hourHeight)
        .accessibilityLabel(Text("calendar_create_at \(timeOfDayText(hour * 60))"))
      }
    }
  }
}

/// The line at now, moved each minute while the grid shows.
private struct NowLine: View {
  let days: CalendarDays

  var body: some View {
    TimelineView(.everyMinute) { context in
      let minute =
        days.calendar.component(.hour, from: context.date) * 60 + days.calendar.component(.minute, from: context.date)
      let y = hourHeight * CGFloat(minute) / 60
      ZStack(alignment: .leading) {
        Rectangle().fill(Theme.danger).frame(height: 2)
        Circle().fill(Theme.danger).frame(width: 10, height: 10).offset(x: -5)
      }
      .offset(y: y - 1)
      .allowsHitTesting(false)
      .accessibilityHidden(true)
    }
  }
}

/// An occurrence in the grid: tinted with its calendar's colour, read out with its time and calendar.
struct EventBlock: View {
  let occurrence: Occurrence
  let calendars: [String: CalendarInfo]
  let isCompact: Bool
  let actions: CalendarActions

  var body: some View {
    let color = occurrenceColor(occurrence, calendars)
    Button { actions.open(occurrence) } label: {
      VStack(alignment: .leading, spacing: 1) {
        HStack(spacing: 2) {
          if occurrence.writeState.isFailed || occurrence.author == "suspicious" {
            Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 9)).foregroundStyle(Theme.danger)
          } else if occurrence.writeState.isPending {
            Image(systemName: "clock").font(.system(size: 9))
          }
          if occurrence.isTask {
            Image(systemName: occurrence.isDone ? "checkmark.circle.fill" : "circle").font(.system(size: 10))
          }
          Text(verbatim: displayTitle(occurrence))
            .font(.app(.caption).weight(.semibold))
            .strikethrough(occurrence.isDone || occurrence.isCancelled)
            .lineLimit(isCompact ? 1 : 2)
        }
        if !isCompact, let time = occurrenceTimeText(occurrence) {
          Text(verbatim: time).font(.app(.caption2)).lineLimit(1)
        }
      }
      .foregroundStyle(Theme.text)
      .padding(.horizontal, 4)
      .padding(.vertical, 2)
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
      .background(
        color.opacity(occurrence.isDone || occurrence.isCancelled ? 0.12 : 0.22), in: RoundedRectangle(cornerRadius: 6)
      )
      .overlay(alignment: .leading) { RoundedRectangle(cornerRadius: 1.5).fill(color).frame(width: 3) }
      .clipShape(RoundedRectangle(cornerRadius: 6))
    }
    .buttonStyle(.plain)
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(Text(verbatim: spokenOccurrence(occurrence, calendars)))
    .accessibilityAddTraits(.isButton)
  }
}

/// The month (§10.1): six weeks from the first day of the week. The iPhone shows dots per day (up
/// to three and a count), the iPad the core's chips in lanes with "+n". A tap on a day opens it.
struct MonthGrid: View {
  let shownDays: [Date]
  let month: Int
  let maybeRange: CalendarRange?
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let isWide: Bool
  let actions: CalendarActions
  var colleagues: ColleagueCalendars?
  var names: [String: String] = [:]

  var body: some View {
    let occurrences = (maybeRange?.occurrences ?? []).filter { !$0.isCancelled }
    VStack(spacing: 0) {
      HStack(spacing: 0) {
        ForEach(shownDays.prefix(7), id: \.self) { day in
          Text(day.formatted(.dateTime.weekday(.abbreviated)))
            .font(.app(.caption2))
            .foregroundStyle(Theme.textMuted)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 4)
            .accessibilityHidden(true)
        }
      }
      ForEach(0..<6, id: \.self) { week in
        Divider()
        MonthWeek(
          week: Array(shownDays.dropFirst(week * 7).prefix(7)), maybeRow: maybeRange?.weeks?[safe: week], month: month,
          maybeRange: maybeRange, occurrences: occurrences, calendars: calendars, days: days, isWide: isWide,
          actions: actions, colleagues: colleagues, names: names)
      }
    }
  }
}

/// A week of the month: the days with their dots, or the chips across them.
private struct MonthWeek: View {
  let week: [Date]
  let maybeRow: WeekRow?
  let month: Int
  let maybeRange: CalendarRange?
  let occurrences: [Occurrence]
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let isWide: Bool
  let actions: CalendarActions
  var colleagues: ColleagueCalendars?
  var names: [String: String] = [:]

  private static let chipHeight: CGFloat = 18

  var body: some View {
    GeometryReader { geometry in
      let dayWidth = geometry.size.width / 7
      ZStack(alignment: .topLeading) {
        HStack(spacing: 0) {
          ForEach(week, id: \.self) { day in
            MonthDay(
              day: day, isInMonth: days.calendar.component(.month, from: day) == month,
              occurrences: occurrences.filter { $0.covers(day, days) }, calendars: calendars, days: days,
              showsDots: !isWide, openDay: actions.openDay, colleagues: colleagues, names: names)
          }
        }
        if isWide, let row = maybeRow {
          ForEach(Array(row.chips.enumerated()), id: \.offset) { _, chip in
            if let occurrence = maybeRange?.occurrence(chip.occurrence) {
              MonthChipView(occurrence: occurrence, calendars: calendars, actions: actions)
                .frame(width: dayWidth * CGFloat(chip.span) - 2, height: Self.chipHeight)
                .offset(x: dayWidth * CGFloat(chip.firstColumn) + 1, y: 30 + (Self.chipHeight + 2) * CGFloat(chip.lane))
            }
          }
          MoreCounts(week: week, more: row.more.compactMap { maybeRange?.occurrence($0) }, days: days, dayWidth: dayWidth)
        }
      }
    }
    .frame(maxHeight: .infinity)
  }
}

/// A day of the month: its number (today on the accent) and up to three dots and a count.
private struct MonthDay: View {
  let day: Date
  let isInMonth: Bool
  let occurrences: [Occurrence]
  let calendars: [String: CalendarInfo]
  let days: CalendarDays
  let showsDots: Bool
  let openDay: (Date) -> Void
  var colleagues: ColleagueCalendars?
  var names: [String: String] = [:]

  var body: some View {
    let isToday = days.calendar.isDateInToday(day)
    let busy = colleagues?.overlayBlocks(WireDates.dayText(day, zone: days.calendar.timeZone)) ?? []
    Button { openDay(day) } label: {
      VStack(spacing: 3) {
        Text(day.formatted(.dateTime.day()))
          .font(.app(.subheadline))
          .foregroundStyle(isToday ? Theme.onAccent : (isInMonth ? Theme.text : Theme.textMuted.opacity(0.6)))
          .frame(width: 26, height: 26)
          .background { if isToday { Circle().fill(Theme.accent) } }
        if let colleagues, !busy.isEmpty {
          ColleagueMonthMarks(colleagues: colleagues, blocks: busy)
        }
        if showsDots && !occurrences.isEmpty {
          HStack(spacing: 2) {
            ForEach(occurrences.prefix(3)) { occurrence in
              Circle().fill(occurrenceColor(occurrence, calendars)).frame(width: 6, height: 6)
            }
          }
          if occurrences.count > 3 {
            Text(verbatim: "+\(occurrences.count - 3)").font(.app(.caption2)).foregroundStyle(Theme.textMuted)
          }
        }
        Spacer(minLength: 0)
      }
      .padding(.top, 2)
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(
      Text(
        "calendar_month_day \(day.formatted(date: .complete, time: .omitted)) \(occurrences.count)")
        + Text(verbatim: busyText(busy)))
    .accessibilityAddTraits(.isButton)
  }
}

/// A chip of the iPad's month: the entry's title on its calendar's colour.
private struct MonthChipView: View {
  let occurrence: Occurrence
  let calendars: [String: CalendarInfo]
  let actions: CalendarActions

  var body: some View {
    Button { actions.open(occurrence) } label: {
      Text(verbatim: displayTitle(occurrence))
        .font(.app(.caption2))
        .lineLimit(1)
        .padding(.horizontal, 4)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(occurrenceColor(occurrence, calendars).opacity(0.25), in: RoundedRectangle(cornerRadius: 4))
    }
    .buttonStyle(.plain)
    .accessibilityLabel(Text(verbatim: spokenOccurrence(occurrence, calendars)))
  }
}

/// "+n" per day of what didn't fit in the lanes.
private struct MoreCounts: View {
  let week: [Date]
  let more: [Occurrence]
  let days: CalendarDays
  let dayWidth: CGFloat

  var body: some View {
    GeometryReader { geometry in
      ForEach(Array(week.enumerated()), id: \.offset) { column, day in
        let count = more.filter { $0.covers(day, days) }.count
        if count > 0 {
          Text(verbatim: "+\(count)")
            .font(.app(.caption2))
            .foregroundStyle(Theme.textMuted)
            .position(x: dayWidth * CGFloat(column) + 14, y: geometry.size.height - 8)
            .accessibilityHidden(true)
        }
      }
    }
  }
}

extension Array {
  subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}

// MARK: - Colleagues' calendars (docs/calendar.md §6.3)

/// The head of a person's column in the day view: their name next to a dot in their colour.
private struct ColleagueHead: View {
  let person: ColleagueCalendar
  let name: String?

  var body: some View {
    HStack(spacing: 4) {
      Circle().fill(calendarColor(person.color) ?? Theme.accent).frame(width: 8, height: 8)
      Text(verbatim: name ?? String(localized: "calendar_notice_someone"))
        .font(.app(.caption2))
        .lineLimit(1)
    }
    .frame(maxWidth: .infinity)
    .padding(.vertical, 4)
  }
}

/// One person's own column of `day` (day view): their busy blocks, read out with the count.
private struct ColleagueDayColumn: View {
  let person: ColleagueCalendar
  let day: String
  let name: String?

  var body: some View {
    let blocks = person.blocks(day)
    GeometryReader { geometry in
      ZStack(alignment: .topLeading) {
        ForEach(blocks, id: \.self) { block in
          BusyBlockView(block: block, person: person, name: name, width: geometry.size.width, isStrong: true)
        }
      }
    }
    .frame(height: hourHeight * 24)
    .frame(maxWidth: .infinity)
    .overlay(alignment: .leading) { Rectangle().fill(Theme.border).frame(width: 0.5) }
    .accessibilityElement(children: .contain)
    .accessibilityLabel(Text("calendar_colleague_day \(name ?? String(localized: "calendar_notice_someone")) \(blocks.count)"))
  }
}

/// A busy block placed like an event, in the person's colour: lighter and outlined when tentative,
/// stronger when out of office. Takes no taps; read out as "Anna: busy, 10:00 to 11:00".
private struct BusyBlockView: View {
  let block: ColleagueBlock
  let person: ColleagueCalendar
  let name: String?
  let width: CGFloat
  let isStrong: Bool

  var body: some View {
    let color = calendarColor(person.color) ?? Theme.accent
    let columnWidth = width / CGFloat(max(block.columns, 1))
    let height = max(6, hourHeight * CGFloat(block.endMinute - block.startMinute) / 60)
    RoundedRectangle(cornerRadius: 4)
      .fill(color.opacity(opacity))
      .overlay {
        if block.kind == "tentative" { RoundedRectangle(cornerRadius: 4).strokeBorder(color.opacity(0.5), lineWidth: 1) }
      }
      .overlay(alignment: .leading) { Rectangle().fill(color).frame(width: 3) }
      .clipShape(RoundedRectangle(cornerRadius: 4))
      .frame(width: columnWidth * CGFloat(max(block.span, 1)) - 2, height: height - 2)
      .offset(x: columnWidth * CGFloat(block.column) + 1, y: hourHeight * CGFloat(block.startMinute) / 60 + 1)
      .allowsHitTesting(false)
      .accessibilityElement()
      .accessibilityLabel(Text(verbatim: colleagueBlockText(block, name: name)))
  }

  private var opacity: Double {
    switch block.kind {
    case "tentative": return isStrong ? 0.14 : 0.08
    case "out_of_office": return isStrong ? 0.36 : 0.24
    default: return isStrong ? 0.26 : 0.14
    }
  }
}

/// Small marks in the colours of the people busy that day (month view).
private struct ColleagueMonthMarks: View {
  let colleagues: ColleagueCalendars
  let blocks: [ColleagueBlock]

  var body: some View {
    let people = blocks.map(\.person).reduce(into: [Int]()) { seen, person in
      if !seen.contains(person) { seen.append(person) }
    }
    HStack(spacing: 2) {
      ForEach(people.prefix(4), id: \.self) { index in
        if let person = colleagues.people[safe: index] {
          RoundedRectangle(cornerRadius: 1).fill(calendarColor(person.color) ?? Theme.accent).frame(width: 5, height: 5)
        }
      }
    }
    .accessibilityHidden(true)
  }
}

/// "Anna: busy, 10:00 to 11:00".
private func colleagueBlockText(_ block: ColleagueBlock, name: String?) -> String {
  let kind: String
  switch block.kind {
  case "tentative": kind = String(localized: "calendar_colleague_tentative")
  case "out_of_office": kind = String(localized: "calendar_colleague_away")
  default: kind = String(localized: "calendar_colleague_busy")
  }
  let shownName = name ?? String(localized: "calendar_notice_someone")
  return String(
    localized:
      "calendar_colleague_block \(shownName) \(kind) \(timeOfDayText(block.startMinute)) \(timeOfDayText(block.endMinute))")
}

extension MonthDay {
  /// What a month cell adds for the people busy that day.
  fileprivate func busyText(_ blocks: [ColleagueBlock]) -> String {
    guard let colleagues, !blocks.isEmpty else { return "" }
    let parts = blocks.map { block in
      colleagueBlockText(block, name: colleagues.people[safe: block.person].flatMap { names[$0.userId] })
    }
    return ", " + parts.joined(separator: ", ")
  }
}
