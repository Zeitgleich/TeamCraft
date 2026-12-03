import SwiftUI

/// The personal calendar settings (docs/calendar.md §10.4), synced to the user's devices through
/// the key bag's account data: work days, working hours, first day of the week, default length and
/// reminder. Each change goes to the core at once (queued like the other calendar commands).
struct CalendarSettingsView: View {
  @Environment(AppModel.self) private var model
  @State private var store = CalendarStore()

  /// Lengths of new events the setting offers, minutes.
  private static let lengths = [15, 30, 45, 60, 90, 120]
  /// Default reminders the setting offers, minutes before; -1 stands for none.
  private static let reminders = [-1, 0, 5, 10, 15, 30, 60]

  var body: some View {
    Form {
      if let settings = store.maybeSettings {
        workSection(settings)
        viewsSection(settings)
        newSection(settings)
      }
      AppPasswordsSection()
    }
    .navigationTitle("calendar_settings_title")
    .navigationBarTitleDisplayMode(.inline)
    .overlay { if store.maybeSettings == nil { ProgressView() } }
    .task(id: model.changeCount) { await store.refresh(model) }
  }

  private func save(_ settings: CalendarSettings) {
    Task { await store.save(settings, model) }
  }

  private func workSection(_ settings: CalendarSettings) -> some View {
    Section {
      VStack(alignment: .leading, spacing: 8) {
        Text("calendar_settings_work_days")
        WireWeekdayToggles(
          days: Binding(get: { settings.workDays }, set: { save(settings.withWorkDays($0)) }),
          order: store.days.orderedWireWeekdays)
      }
      .padding(.vertical, 4)
      DatePicker(
        "calendar_settings_hours_start",
        selection: Binding(get: { date(settings.workStartMinute) }, set: { setHour($0, isStart: true, settings) }),
        displayedComponents: [.hourAndMinute])
      DatePicker(
        "calendar_settings_hours_end",
        selection: Binding(get: { date(settings.workEndMinute) }, set: { setHour($0, isStart: false, settings) }),
        displayedComponents: [.hourAndMinute])
    } header: {
      Text("calendar_settings_work")
    } footer: {
      Text("calendar_settings_work_footer")
    }
  }

  private func viewsSection(_ settings: CalendarSettings) -> some View {
    Section("calendar_settings_views") {
      Picker(
        "calendar_settings_first_day",
        selection: Binding(
          get: { settings.maybeFirstDay ?? "" }, set: { save(settings.withFirstDay($0.isEmpty ? nil : $0)) })
      ) {
        Text("calendar_settings_first_day_locale").tag("")
        ForEach(wireWeekdays, id: \.self) { day in
          Text(verbatim: weekdayName(day)).tag(day)
        }
      }
    }
  }

  private func newSection(_ settings: CalendarSettings) -> some View {
    Section("calendar_settings_new") {
      Picker(
        "calendar_settings_length",
        selection: Binding(
          get: { settings.defaultLengthMinutes },
          set: { save(settings.with("default_length_minutes", .int(Int64($0)))) })
      ) {
        ForEach(Array(Set(Self.lengths + [settings.defaultLengthMinutes])).sorted(), id: \.self) { minutes in
          Text(verbatim: lengthText(minutes: minutes)).tag(minutes)
        }
      }
      Picker(
        "calendar_settings_reminder",
        selection: Binding(
          get: { settings.maybeDefaultReminderMinutes ?? -1 },
          set: { save(settings.with("default_reminder_minutes", $0 < 0 ? .null : .int(Int64($0)))) })
      ) {
        ForEach(Self.reminders, id: \.self) { minutes in
          if minutes < 0 {
            Text("calendar_reminder_none").tag(minutes)
          } else {
            Text(verbatim: reminderLabel(minutes, isDayBased: false)).tag(minutes)
          }
        }
      }
    }
  }

  /// The hours stay in order: a start after the end moves the end along, and the other way.
  private func setHour(_ date: Date, isStart: Bool, _ settings: CalendarSettings) {
    let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
    let minute = (parts.hour ?? 0) * 60 + (parts.minute ?? 0)
    let (start, end) =
      isStart
      ? (minute, max(settings.workEndMinute, minute + 60))
      : (max(0, min(settings.workStartMinute, minute - 60)), minute)
    save(settings.withHours(startMinute: start, endMinute: min(end, 24 * 60)))
  }

  private func date(_ minuteOfDay: Int) -> Date {
    let day = Calendar.current.startOfDay(for: Date())
    return Calendar.current.date(byAdding: .minute, value: min(minuteOfDay, 24 * 60 - 1), to: day) ?? day
  }

  private func weekdayName(_ day: String) -> String {
    let symbols = Calendar.current.standaloneWeekdaySymbols
    guard let index = wireWeekdays.firstIndex(of: day), symbols.count == 7 else { return day }
    return symbols[(index + 1) % 7]
  }
}
