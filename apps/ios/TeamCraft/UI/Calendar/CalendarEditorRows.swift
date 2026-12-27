import SwiftUI

/// The editor's rows in the order of §10.2's table: time zone, title, calendar, invitees, time,
/// repeat, online meeting, location, description, then "More options". The meeting rows are the
/// meeting form's (`MeetingRows`, `MeetingRepeatSection`).
struct EditorFields: View {
  let account: Account
  @Binding var form: EditorForm
  @Binding var meeting: MeetingForm?
  let details: EntryDetails?
  let isMeeting: Bool
  let calendars: [CalendarInfo]
  let spaceNames: [String: String]
  let maybeSettings: CalendarSettings?
  let errors: FieldErrors<EditorField, EditorProblem>
  let meetingProblems: [MeetingFormProblem]
  let maybeFailure: AppFailure?
  let isSaving: Bool
  let isSavedSeries: Bool
  let canChangeKind: Bool
  let maybeNotetaker: String?
  let names: [String: String]
  var focused: FocusState<EditorField?>.Binding
  var meetingFocus: FocusState<MeetingField?>.Binding
  var accessibilityFocused: AccessibilityFocusState<EditorField?>.Binding
  let reminderRules: ReminderRules
  let reminderErrors: ReminderErrors
  var reminderFocused: FocusState<Int?>.Binding
  var reminderAccessibilityFocused: AccessibilityFocusState<Int?>.Binding
  let onMakeMeeting: (Bool) -> Void
  let onDelete: () -> Void

  var body: some View {
    Form {
      if let failure = maybeFailure {
        Section {
          Label { Text(failure.message) } icon: { Image(systemName: "exclamationmark.triangle.fill") }
            .foregroundStyle(Theme.danger)
        }
      }
      if let details { EntryStatus(details: details) }
      if isSavedSeries && isMeeting {
        Section { Text("meeting_form_series_hint").foregroundStyle(Theme.textMuted) }
      }
      TitleSection(
        form: Binding(
          get: { form },
          set: { changed in
            // A new meeting in a team calendar invites everyone in its space (§6.2, D9).
            if isMeeting && changed.maybeCalendarId != form.maybeCalendarId {
              let picked = calendars.first { $0.id == changed.maybeCalendarId }
              meeting?.maybeInvitedSpaceId = picked?.isTeam == true ? picked?.scope.spaceId : nil
            }
            form = changed
          }),
        calendars: calendars, spaceNames: spaceNames, showsCalendar: !isMeeting || canChangeKind,
        isMeeting: isMeeting, errors: errors, focused: focused, accessibilityFocused: accessibilityFocused)
      people
      if isMeeting {
        Section {
          if meeting != nil && !spaceNames.isEmpty {
            Picker(
              "calendar_everyone_title",
              selection: Binding(
                get: { meeting?.maybeInvitedSpaceId ?? "" },
                set: { meeting?.maybeInvitedSpaceId = $0.isEmpty ? nil : $0 })
            ) {
              Text("calendar_everyone_nobody").tag("")
              ForEach(spaceNames.sorted { $0.value < $1.value }, id: \.key) { space in
                Text("calendar_everyone_in \(space.value)").tag(space.key)
              }
            }
            .disabled(!canChangeKind)
          }
        } footer: {
          Text("calendar_meeting_not_e2ee")
        }
      }
      TimeSection(
        form: $form, isMeeting: isMeeting, errors: errors, meetingProblems: meetingProblems,
        accessibilityFocused: accessibilityFocused)
      // "Find a time" (§6.3): with people invited, for a timed meeting.
      if isMeeting, let invitees = meeting?.inviteeUserIds, !invitees.isEmpty, !form.isAllDay, !form.isTask {
        FindTimeSection(form: $form, inviteeIds: invitees, maybeSettings: maybeSettings)
      }
      repeatRows
      if !form.isTask && (canChangeKind || isMeeting) {
        Section {
          Toggle("calendar_editor_online", isOn: Binding(get: { isMeeting }, set: onMakeMeeting))
            .disabled(!canChangeKind || isSomebodyElses)
        }
      }
      DetailsSection(form: $form, isMeeting: isMeeting)
      MoreOptions(
        form: $form, meeting: $meeting, calendars: calendars, isMeeting: isMeeting, reminderRules: reminderRules,
        reminderErrors: reminderErrors, reminderFocused: reminderFocused,
        reminderAccessibilityFocused: reminderAccessibilityFocused)
      if details != nil && details?.canEdit == true {
        Section {
          Button(role: .destructive, action: onDelete) {
            Label("calendar_editor_delete", systemImage: "trash").frame(maxWidth: .infinity)
          }
        }
      }
    }
    .disabled(isSaving || details?.canEdit == false)
  }

  /// Nobody invites people in the name of the owner of a calendar shared with them (§5.4).
  private var isSomebodyElses: Bool { calendars.first { $0.id == form.maybeCalendarId }?.isSharedWithMe == true }

  @ViewBuilder
  private var people: some View {
    if isMeeting, let binding = Binding($meeting) {
      MeetingRows(
        account: account, form: binding, problems: meetingProblems, isSaving: isSaving, maybeNotetaker: maybeNotetaker,
        names: names, focused: meetingFocus)
    } else if canChangeKind && !form.isTask && !isSomebodyElses {
      Section {
        Button("calendar_editor_invite", systemImage: "person.badge.plus") { onMakeMeeting(true) }
      }
    }
  }

  @ViewBuilder
  private var repeatRows: some View {
    if isMeeting, let binding = Binding($meeting) {
      MeetingRepeatSection(form: binding, problems: meetingProblems, isSavedSeries: isSavedSeries)
    } else {
      RepeatSection(
        form: $form, maybeSettings: maybeSettings, maybeError: errors[.repeatRule],
        accessibilityFocused: accessibilityFocused)
    }
  }
}

/// An entry that waits, failed, or was written by someone the device can't vouch for (§10.1).
private struct EntryStatus: View {
  let details: EntryDetails

  var body: some View {
    let marks = statusMarks
    if !marks.isEmpty {
      Section {
        ForEach(marks, id: \.self) { mark in MarkLine(mark: mark) }
      }
    }
  }

  private var statusMarks: [EntryMark] {
    var marks: [EntryMark] = []
    if details.writeState.isFailed {
      marks.append(EntryMark(text: "calendar_mark_failed", isWarning: true))
    } else if details.writeState.isPending {
      marks.append(EntryMark(text: "calendar_mark_pending", isWarning: false))
    }
    if let author = EntryMark.author(details.author) { marks.append(author) }
    if !details.canEdit { marks.append(EntryMark(text: "calendar_mark_read_only", isWarning: false)) }
    return marks
  }
}

/// The quiet time zone line, the title (focused on open) and the calendar picker.
private struct TitleSection: View {
  @Binding var form: EditorForm
  let calendars: [CalendarInfo]
  let spaceNames: [String: String]
  /// A new meeting goes into a calendar too (§6.1); a saved one stays where it is.
  let showsCalendar: Bool
  let isMeeting: Bool
  let errors: FieldErrors<EditorField, EditorProblem>
  var focused: FocusState<EditorField?>.Binding
  var accessibilityFocused: AccessibilityFocusState<EditorField?>.Binding

  @State private var isPickingZone = false

  var body: some View {
    Section {
      TextField("calendar_editor_title", text: $form.title)
        .font(.app(.title3))
        .focused(focused, equals: .title)
        .accessibilityFocused(accessibilityFocused, equals: .title)
        .fieldError(errors[.title]?.message)
        .submitLabel(.next)
        .id(EditorField.title)
      FieldMessage(maybeError: errors[.title]?.message)
      if showsCalendar { calendarPicker }
    } header: {
      if !isMeeting && !form.isTask && !form.isAllDay { zoneLine }
    }
    .onAppear { if form.title.isEmpty { focused.wrappedValue = .title } }
    .sheet(isPresented: $isPickingZone) {
      ZonePicker(selected: form.zone) { zone in form = form.inZone(zone) }
    }
  }

  /// "Time zone: Europe/Berlin (UTC+01:00)", a menu to change it for this event (§10.2).
  private var zoneLine: some View {
    VStack(alignment: .leading, spacing: 2) {
      Button { isPickingZone = true } label: {
        Text("calendar_editor_zone \(form.zone.replacingOccurrences(of: "_", with: " ")) \(offsetText)")
          .font(.app(.footnote))
          .textCase(nil)
          .foregroundStyle(Theme.textMuted)
      }
      // The error, when there is one, is the hint VoiceOver reads (forms.md).
      .accessibilityHint(errors[.zone].map { Text($0.message) } ?? Text("calendar_editor_zone_change"))
      .accessibilityFocused(accessibilityFocused, equals: .zone)
      .id(EditorField.zone)
      FieldMessage(maybeError: errors[.zone]?.message).textCase(nil)
    }
  }

  private var offsetText: String {
    let seconds = form.timeZone.secondsFromGMT(for: form.start)
    let sign = seconds < 0 ? "-" : "+"
    let minutes = abs(seconds) / 60
    return String(format: "%@%02d:%02d", sign, minutes / 60, minutes % 60)
  }

  @ViewBuilder
  private var calendarPicker: some View {
    if calendars.isEmpty {
      Text("calendar_editor_no_calendar").foregroundStyle(Theme.textMuted)
    } else {
      Picker(
        "calendar_editor_calendar",
        selection: Binding(
          get: { form.maybeCalendarId ?? "" },
          set: { id in
            // Assignees belong to a team calendar's space; another calendar starts without them.
            if id != form.maybeCalendarId { form.assignees = [] }
            form.maybeCalendarId = id
          })
      ) {
        ForEach(calendars) { calendar in
          Label {
            Text(verbatim: label(calendar))
          } icon: {
            Image(systemName: calendar.isEncrypted ? "circle.fill" : "lock.open.fill")
              .foregroundStyle(calendarColor(calendar.maybeColor) ?? Theme.accent)
          }
          .tag(calendar.id)
        }
      }
      .pickerStyle(.navigationLink)
      .disabled(calendars.count < 2)
    }
  }

  private func label(_ calendar: CalendarInfo) -> String {
    let name = calendarLabel(calendar)
    guard let spaceId = calendar.scope.spaceId, let space = spaceNames[spaceId] else { return name }
    return "\(name) · \(space)"
  }
}

/// Start and end with the native pickers in the entry's zone, the length as text, the all-day
/// switch (§10.2); a task's due date and time instead.
private struct TimeSection: View {
  @Binding var form: EditorForm
  let isMeeting: Bool
  let errors: FieldErrors<EditorField, EditorProblem>
  let meetingProblems: [MeetingFormProblem]
  var accessibilityFocused: AccessibilityFocusState<EditorField?>.Binding

  var body: some View {
    Section {
      if form.isTask { taskRows } else { eventRows }
    }
  }

  @ViewBuilder
  private var eventRows: some View {
    if !isMeeting {
      Toggle("calendar_editor_all_day", isOn: Binding(get: { form.isAllDay }, set: setAllDay))
    }
    let startError = errors[.start]?.message ?? meetingError(.start)
    let endError = errors[.end]?.message ?? meetingError(.length)
    DatePicker(
      "calendar_editor_start", selection: Binding(get: { form.start }, set: { form = form.starting(at: $0) }),
      displayedComponents: form.isAllDay ? [.date] : [.date, .hourAndMinute]
    )
    .environment(\.timeZone, form.isAllDay ? .current : form.timeZone)
    .accessibilityFocused(accessibilityFocused, equals: .start)
    .fieldError(startError)
    .id(EditorField.start)
    FieldMessage(maybeError: startError)
    DatePicker(
      "calendar_editor_end", selection: $form.end, displayedComponents: form.isAllDay ? [.date] : [.date, .hourAndMinute]
    )
    .environment(\.timeZone, form.isAllDay ? .current : form.timeZone)
    .accessibilityFocused(accessibilityFocused, equals: .end)
    .fieldError(endError)
    .id(EditorField.end)
    FieldMessage(maybeError: endError)
    if let minutes = form.lengthMinutes, minutes > 0 {
      Text(verbatim: lengthText(minutes: minutes)).font(.app(.footnote)).foregroundStyle(Theme.textMuted)
    }
  }

  @ViewBuilder
  private var taskRows: some View {
    Toggle("calendar_editor_due", isOn: $form.hasDue)
    if form.hasDue {
      Toggle("calendar_editor_due_time", isOn: $form.hasDueTime)
      DatePicker(
        "calendar_editor_due_at", selection: $form.due,
        displayedComponents: form.hasDueTime ? [.date, .hourAndMinute] : [.date]
      )
      .environment(\.timeZone, form.hasDueTime ? form.timeZone : .current)
      .accessibilityFocused(accessibilityFocused, equals: .due)
      .fieldError(errors[.due]?.message)
      .id(EditorField.due)
      FieldMessage(maybeError: errors[.due]?.message)
    }
  }

  private func meetingError(_ field: MeetingField) -> LocalizedStringKey? {
    meetingProblems.first { $0.field == field }?.text
  }

  private func setAllDay(_ isAllDay: Bool) {
    let calendar = Calendar.current
    form.isAllDay = isAllDay
    if isAllDay {
      form.start = calendar.startOfDay(for: form.start)
      form.end = calendar.startOfDay(for: form.end)
    } else {
      let day = calendar.startOfDay(for: form.start)
      form.start = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: day) ?? day
      form.end = form.start.addingTimeInterval(30 * 60)
    }
  }
}

/// The repeat menu (§10.2): does not repeat, every working day (the user's work days, §10.4),
/// daily, weekly, monthly, yearly, custom… A rule the form can't show stays "Custom" and is kept.
private struct RepeatSection: View {
  @Binding var form: EditorForm
  let maybeSettings: CalendarSettings?
  let maybeError: EditorProblem?
  var accessibilityFocused: AccessibilityFocusState<EditorField?>.Binding

  var body: some View {
    Section {
      Picker("calendar_editor_repeat", selection: Binding(get: { form.repeatPreset }, set: choose)) {
        ForEach(RepeatPreset.all, id: \.self) { preset in
          Text(repeatLabel(preset)).tag(preset)
        }
      }
      .disabled(maybeSettings == nil)
      .accessibilityFocused(accessibilityFocused, equals: .repeatRule)
      .fieldError(maybeError?.message)
      .id(EditorField.repeatRule)
      if form.repeatPreset == RepeatPreset.custom {
        if let custom = Binding($form.maybeCustom) {
          CustomRepeatRows(custom: custom, start: form.start)
        } else {
          Text("calendar_repeat_kept").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        }
      }
      FieldMessage(maybeError: maybeError?.message)
    }
  }

  private func choose(_ preset: String) {
    // Custom again on a kept rule keeps it; otherwise the form starts on the start's day.
    let isKeptRule = preset == RepeatPreset.custom && form.repeatPreset == RepeatPreset.custom && form.maybeCustom == nil
    if preset == RepeatPreset.custom && !isKeptRule && form.maybeCustom == nil {
      form.maybeCustom = RepeatCustom(weekdays: [CalendarDays(isoFirstWeekday: 1).wireWeekday(form.start)])
    }
    form.repeatPreset = preset
  }
}

/// The label of a repeat preset.
func repeatLabel(_ preset: String) -> LocalizedStringKey {
  switch preset {
  case RepeatPreset.workingDays: return "calendar_repeat_working_days"
  case "daily": return "calendar_repeat_daily"
  case "weekly": return "calendar_repeat_weekly"
  case "monthly": return "calendar_repeat_monthly"
  case "yearly": return "calendar_repeat_yearly"
  case RepeatPreset.custom: return "calendar_repeat_custom"
  default: return "calendar_repeat_never"
  }
}

/// "Every [2] weeks on Mon, Fri, ends after [10] times": the custom rule's form.
private struct CustomRepeatRows: View {
  @Binding var custom: RepeatCustom
  let start: Date

  var body: some View {
    Picker("calendar_repeat_unit", selection: $custom.frequency) {
      Text("calendar_repeat_unit_day").tag("daily")
      Text("calendar_repeat_unit_week").tag("weekly")
      Text("calendar_repeat_unit_month").tag("monthly")
      Text("calendar_repeat_unit_year").tag("yearly")
    }
    .pickerStyle(.segmented)
    Stepper(value: $custom.interval, in: 1...999) { Text(everyText) }
    if custom.frequency == "weekly" {
      VStack(alignment: .leading, spacing: 6) {
        Text("calendar_repeat_on_days").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
        WireWeekdayToggles(days: $custom.weekdays, order: CalendarDays(isoFirstWeekday: 1).orderedWireWeekdays)
      }
    }
    Picker("calendar_repeat_ends", selection: endKind) {
      Text("calendar_repeat_ends_never").tag("never")
      Text("calendar_repeat_ends_after").tag("after_count")
      Text("calendar_repeat_ends_on").tag("on_day")
    }
    switch custom.end.kind {
    case "after_count":
      Stepper(value: Binding(get: { custom.end.count ?? 10 }, set: { custom.end.count = $0 }), in: 1...1000) {
        Text("calendar_repeat_ends_after_count \(custom.end.count ?? 10)")
      }
    case "on_day":
      DatePicker(
        "calendar_repeat_ends_on",
        selection: Binding(
          get: { custom.end.day.flatMap { WireDates.day($0) } ?? start },
          set: { custom.end.day = WireDates.dayText($0) }),
        displayedComponents: [.date])
    default:
      EmptyView()
    }
  }

  private var endKind: Binding<String> {
    Binding(
      get: { custom.end.kind },
      set: { kind in
        switch kind {
        case "after_count": custom.end = RepeatEnd(kind: kind, count: custom.end.count ?? 10)
        case "on_day": custom.end = RepeatEnd(kind: kind, day: custom.end.day ?? WireDates.dayText(start))
        default: custom.end = RepeatEnd()
        }
      })
  }

  private var everyText: LocalizedStringKey {
    switch custom.frequency {
    case "daily": return "calendar_repeat_every_days \(custom.interval)"
    case "monthly": return "calendar_repeat_every_months \(custom.interval)"
    case "yearly": return "calendar_repeat_every_years \(custom.interval)"
    default: return "calendar_repeat_every_weeks \(custom.interval)"
    }
  }
}

/// Days of the week as toggle buttons in `order`; `days` are wire days (`mon`), kept Monday first.
struct WireWeekdayToggles: View {
  @Binding var days: [String]
  let order: [String]

  var body: some View {
    HStack(spacing: 6) {
      ForEach(order, id: \.self) { day in
        let isOn = days.contains(day)
        Button {
          days = isOn ? days.filter { $0 != day } : wireWeekdays.filter { days.contains($0) || $0 == day }
        } label: {
          Text(verbatim: Self.symbol(day, style: \.veryShortStandaloneWeekdaySymbols))
            .frame(maxWidth: .infinity, minHeight: 32)
            .background(isOn ? Theme.accent : Color.clear, in: Capsule())
            .overlay(Capsule().stroke(isOn ? Color.clear : Theme.controlBorder))
            .foregroundStyle(isOn ? Theme.onAccent : Theme.text)
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(Text(verbatim: Self.symbol(day, style: \.standaloneWeekdaySymbols)))
        .accessibilityAddTraits(isOn ? .isSelected : [])
      }
    }
  }

  /// The calendar's weekday symbols start on Sunday; the wire's on Monday.
  private static func symbol(_ day: String, style: KeyPath<Calendar, [String]>) -> String {
    let symbols = Calendar.current[keyPath: style]
    guard let index = wireWeekdays.firstIndex(of: day), symbols.count == 7 else { return day }
    return symbols[(index + 1) % 7]
  }
}

/// Location and description (Markdown like messages).
private struct DetailsSection: View {
  @Binding var form: EditorForm
  let isMeeting: Bool

  var body: some View {
    Section {
      if !isMeeting {
        TextField("calendar_editor_location", text: $form.location)
          .textContentType(.location)
      }
      TextField("calendar_editor_description", text: $form.description, axis: .vertical)
        .lineLimit(3...10)
      if form.isTask {
        Toggle("calendar_task_is_done", isOn: $form.isDone)
      }
    } footer: {
      Text("calendar_editor_description_hint")
    }
  }
}

/// "More options" (§10.2): colour, show as, reminders, a task's priority and assignees; the lobby
/// of a meeting.
private struct MoreOptions: View {
  @Binding var form: EditorForm
  @Binding var meeting: MeetingForm?
  let calendars: [CalendarInfo]
  let isMeeting: Bool
  let reminderRules: ReminderRules
  let reminderErrors: ReminderErrors
  var reminderFocused: FocusState<Int?>.Binding
  var reminderAccessibilityFocused: AccessibilityFocusState<Int?>.Binding

  @State private var isOpen = false

  var body: some View {
    Section {
      // A reminder row's error keeps the options open, so the row can be seen (forms.md).
      DisclosureGroup(
        "calendar_editor_more_options",
        isExpanded: Binding(get: { isOpen || !reminderErrors.isValid }, set: { isOpen = $0 })
      ) {
        if isMeeting, let binding = Binding($meeting) {
          Toggle("meeting_form_lobby", isOn: binding.hasLobby)
        } else {
          ColorRow(maybeColor: $form.maybeColor)
          if !form.isTask {
            Picker("calendar_editor_show_as", selection: $form.showAs) {
              Text("calendar_show_as_busy").tag("busy")
              Text("calendar_show_as_tentative").tag("tentative")
              Text("calendar_show_as_free").tag("free")
              Text("calendar_show_as_away").tag("out_of_office")
            }
          }
          Text("calendar_editor_reminders")
          ReminderRowsView(
            rows: $form.reminders, isDayBased: form.isDayBased, rules: reminderRules, errors: reminderErrors,
            maybeSavedRows: form.maybeSavedReminders, focused: reminderFocused,
            accessibilityFocused: reminderAccessibilityFocused)
          if isEncrypted && form.reminders.contains(where: \.isEmail) {
            Text("calendar_reminder_email_not_e2ee")
              .font(.app(.footnote))
              .foregroundStyle(Theme.textMuted)
          }
          if form.isTask { taskOptions }
        }
      }
    }
  }

  /// The entry's calendar is end-to-end encrypted: e-mail reminders tell the server more (§8.2).
  private var isEncrypted: Bool {
    calendars.first { $0.id == form.maybeCalendarId }?.isEncrypted == true
  }

  @ViewBuilder
  private var taskOptions: some View {
    Picker("calendar_editor_priority", selection: $form.priority) {
      Text("calendar_priority_none").tag(0)
      Text("calendar_priority_high").tag(1)
      Text("calendar_priority_medium").tag(5)
      Text("calendar_priority_low").tag(9)
    }
    if calendars.first(where: { $0.id == form.maybeCalendarId })?.isShared == true {
      // The space's members only would need the space's roster here; the server refuses others (§4.3).
      NavigationLink {
        PeoplePicker(picked: $form.assignees)
          .navigationTitle("calendar_editor_assignees")
          .navigationBarTitleDisplayMode(.inline)
      } label: {
        LabeledContent("calendar_editor_assignees") { Text(verbatim: "\(form.assignees.count)") }
      }
    }
  }
}

/// The entry's own colour, or its calendar's.
private struct ColorRow: View {
  @Binding var maybeColor: String?

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Text("calendar_editor_color")
      ScrollView(.horizontal, showsIndicators: false) {
        HStack(spacing: 8) {
          Button("calendar_editor_color_calendar") { maybeColor = nil }
            .buttonStyle(.bordered)
            .tint(maybeColor == nil ? Theme.accent : Theme.textMuted)
            .accessibilityAddTraits(maybeColor == nil ? .isSelected : [])
          ForEach(Array(calendarColors.enumerated()), id: \.offset) { index, hex in
            let isSelected = hex.caseInsensitiveCompare(maybeColor ?? "") == .orderedSame
            Button { maybeColor = hex } label: {
              Circle()
                .fill(calendarColor(hex) ?? Theme.accent)
                .frame(width: 28, height: 28)
                .overlay { if isSelected { Image(systemName: "checkmark").font(.app(.caption)).foregroundStyle(.white) } }
                .frame(width: 44, height: 44)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(Text("calendar_color_number \(index + 1)"))
            .accessibilityAddTraits(isSelected ? .isSelected : [])
          }
        }
      }
    }
  }
}

/// The time zones to pick for an entry (a flight's), searchable.
private struct ZonePicker: View {
  @Environment(\.dismiss) private var dismiss
  let selected: String
  let onPick: (String) -> Void

  @State private var query = ""

  private static let zones = TimeZone.knownTimeZoneIdentifiers.filter { $0.contains("/") && !$0.hasPrefix("Etc/") }.sorted()

  var body: some View {
    NavigationStack {
      List(shown, id: \.self) { zone in
        Button {
          onPick(zone)
          dismiss()
        } label: {
          HStack {
            Text(verbatim: zone.replacingOccurrences(of: "_", with: " ")).foregroundStyle(Theme.text)
            Spacer()
            if zone == selected { Image(systemName: "checkmark").foregroundStyle(Theme.accent) }
          }
        }
        .accessibilityAddTraits(zone == selected ? .isSelected : [])
      }
      .searchable(
        text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: Text("calendar_editor_zone_search"))
      .navigationTitle("calendar_editor_zone_change")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } }
      }
    }
  }

  private var shown: [String] {
    let wanted = query.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: " ", with: "_")
    guard !wanted.isEmpty else { return Self.zones }
    return Self.zones.filter { $0.localizedCaseInsensitiveContains(wanted) }
  }
}
