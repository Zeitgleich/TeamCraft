import SwiftUI

/// The lengths the form offers, as on desktop; a saved meeting's own length is offered too.
let meetingLengths: [UInt32] = [15, 30, 45, 60, 90, 120]

/// The fields of the form an error can belong to, in their order on the form.
enum MeetingField: Int, Comparable, Hashable {
  case title, start, length, externals, interval, weekdays, count, until

  static func < (lhs: MeetingField, rhs: MeetingField) -> Bool { lhs.rawValue < rhs.rawValue }
}

extension MeetingFormProblem {
  var field: MeetingField {
    switch self {
    case .missingTitle: return .title
    case .startInThePast: return .start
    case .invalidDuration: return .length
    case .invalidEmail, .externalsBesideSpace: return .externals
    case .invalidInterval: return .interval
    case .noWeekday, .startOffWeekdays: return .weekdays
    case .invalidCount: return .count
    case .invalidUntil, .untilBeforeStart: return .until
    }
  }

  var text: LocalizedStringKey {
    switch self {
    case .missingTitle: return "meeting_error_title"
    case .startInThePast: return "meeting_error_past"
    case .invalidDuration: return "meeting_error_duration"
    case .invalidEmail(let email): return "meeting_error_email \(email)"
    case .externalsBesideSpace: return "meeting_error_externals_space"
    case .invalidInterval: return "meeting_error_interval"
    case .noWeekday: return "meeting_error_no_weekday"
    case .startOffWeekdays: return "meeting_error_start_weekday"
    case .invalidCount: return "meeting_error_count"
    case .invalidUntil: return "meeting_error_until"
    case .untilBeforeStart: return "meeting_error_until_before"
    }
  }
}

extension MeetingForm {
  /// The form starting at `date`, with the user's offset from UTC at that start: a series' days of
  /// the week are local days.
  func starting(at date: Date, in zone: TimeZone = .current) -> MeetingForm {
    var form = self
    form.startsAtMs = Int64(date.timeIntervalSince1970 * 1000)
    form.utcOffsetMinutes = Int32(zone.secondsFromGMT(for: date) / 60)
    return form
  }

  var startDate: Date { Date(timeIntervalSince1970: TimeInterval(startsAtMs) / 1000) }
}

/// The last second of the local day of `date`: a series that ends on it still meets that day.
func endOfDayMs(_ date: Date, calendar: Calendar = .current) -> Int64 {
  let start = calendar.startOfDay(for: date)
  let next = calendar.date(byAdding: .day, value: 1, to: start) ?? start.addingTimeInterval(86_400)
  return Int64(next.timeIntervalSince1970 * 1000) - 1000
}

/// Schedules a meeting (`maybeMeeting` nil) or changes the user's own. The one editor of events,
/// tasks and meetings (docs/calendar.md §10.2) opens in its meeting form: title, description,
/// start and end, invited people and e-mail addresses, co-hosts, the notetaker, the repeat rule
/// and the lobby, saved as the meeting record of docs/meetings.md. The checks are the core's
/// (`meetingFormProblems`).
struct MeetingFormView: View {
  let account: Account
  let maybeMeeting: Meeting?
  /// A new meeting is listed in this space (its meetings tab).
  var maybeSpaceId: String?
  let onSaved: () async -> Void
  /// A new meeting was scheduled: the caller hands out its link once this sheet is gone.
  var onCreated: (SavedMeeting) -> Void = { _ in }

  var body: some View {
    CalendarEditorView(
      account: account, target: maybeMeeting.map(EditorTarget.editMeeting) ?? .newMeeting(spaceId: maybeSpaceId),
      store: nil, onMeetingSaved: onSaved, onMeetingCreated: onCreated)
  }
}

/// The meeting form's own rows inside the editor: the people (notetaker, members through the one
/// people picker, co-hosts, e-mail invitees) and the repeat rule with holidays. Errors sit at
/// their fields once a save was refused (forms.md).
struct MeetingRows: View {
  let account: Account
  @Binding var form: MeetingForm
  let problems: [MeetingFormProblem]
  let isSaving: Bool
  let maybeNotetaker: String?
  /// Names of the people invited, for the co-hosts.
  let names: [String: String]
  var focused: FocusState<MeetingField?>.Binding

  @State private var externalEmail = ""
  @State private var externalName = ""

  var body: some View {
    let binding = $form
    peopleSection(binding)
    if !form.inviteeUserIds.isEmpty {
      coHostsSection(binding)
    }
    externalsSection(binding, problems: problems)
  }

  @ViewBuilder
  private func peopleSection(_ form: Binding<MeetingForm>) -> some View {
    Section {
      if let bot = maybeNotetaker {
        Toggle(
          isOn: Binding(
            get: { form.wrappedValue.maybeNotetakerUserId != nil },
            set: { form.wrappedValue.maybeNotetakerUserId = $0 ? bot : nil })
        ) {
          VStack(alignment: .leading) {
            Text("meeting_form_notetaker")
            Text("meeting_form_notetaker_hint").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
          }
        }
      }
      NavigationLink {
        PeoplePicker(
          picked: Binding(
            get: { form.wrappedValue.inviteeUserIds },
            set: { invitees in
              form.wrappedValue.inviteeUserIds = invitees
              form.wrappedValue.coHostUserIds.removeAll { !invitees.contains($0) }
            }),
          excluded: Set([account.userId] + (maybeNotetaker.map { [$0] } ?? [])),
          isEnabled: !isSaving
        )
        .navigationTitle("meeting_form_invite")
        .navigationBarTitleDisplayMode(.inline)
      } label: {
        LabeledContent("meeting_form_invite") { Text("\(form.wrappedValue.inviteeUserIds.count)") }
      }
    }
  }

  /// Who hosts with the organizer, among the invited members (#1720); this device signs them.
  private func coHostsSection(_ form: Binding<MeetingForm>) -> some View {
    Section {
      ForEach(form.wrappedValue.inviteeUserIds, id: \.self) { id in
        Toggle(
          isOn: Binding(
            get: { form.wrappedValue.coHostUserIds.contains(id) },
            set: { isOn in
              form.wrappedValue.coHostUserIds.removeAll { $0 == id }
              if isOn { form.wrappedValue.coHostUserIds.append(id) }
            })
        ) {
          if let name = names[id] {
            Text(verbatim: name)
          } else {
            Text("meeting_form_unknown_person")
          }
        }
      }
    } header: {
      Text("meeting_form_co_hosts")
    } footer: {
      Text("meeting_form_co_hosts_hint")
    }
  }

  /// People without an account, invited by e-mail address; each address that can't be one is named.
  private func externalsSection(_ form: Binding<MeetingForm>, problems: [MeetingFormProblem]) -> some View {
    let badEmails: [String] = problems.compactMap {
      if case .invalidEmail(let email) = $0 { return email }
      return nil
    }
    return Section {
      ForEach(Array(form.wrappedValue.externalInvitees.enumerated()), id: \.offset) { index, external in
        HStack {
          Text(verbatim: external.name.isEmpty ? external.email : "\(external.name) <\(external.email)>")
            .foregroundStyle(badEmails.contains(external.email.trimmingCharacters(in: .whitespaces)) ? Theme.danger : Theme.text)
          Spacer()
          Button {
            form.wrappedValue.externalInvitees.remove(at: index)
          } label: {
            Image(systemName: "xmark.circle.fill").foregroundStyle(Theme.textMuted)
          }
          .buttonStyle(.borderless)
          .accessibilityLabel(Text("meeting_form_external_remove \(external.email)"))
        }
      }
      TextField("meeting_form_external_email", text: $externalEmail)
        .keyboardType(.emailAddress)
        .textContentType(.emailAddress)
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .focused(focused, equals: .externals)
        .accessibilityHint(errorHint(problems, .externals))
        .id(MeetingField.externals)
      HStack {
        TextField("meeting_form_external_name", text: $externalName)
        Button("meeting_form_add") {
          let email = externalEmail.trimmingCharacters(in: .whitespacesAndNewlines)
          guard !email.isEmpty else { return }
          form.wrappedValue.externalInvitees.append(
            MeetingExternalInvitee(email: email, name: externalName.trimmingCharacters(in: .whitespacesAndNewlines)))
          externalEmail = ""
          externalName = ""
        }
        .buttonStyle(.borderless)
        .disabled(externalEmail.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
      fieldError(problems, .externals)
      // docs/meetings.md, "Invitations from your own mail".
      Toggle("meeting_send_myself", isOn: form.sendsInvitationsMyself)
    } header: {
      Text("meeting_form_external")
    } footer: {
      Text("meeting_send_myself_hint")
    }
  }

  @ViewBuilder
  private func fieldError(_ problems: [MeetingFormProblem], _ field: MeetingField) -> some View {
    if let problem = problems.first(where: { $0.field == field }) {
      Text(problem.text).font(.app(.footnote)).foregroundStyle(Theme.danger)
    }
  }

  /// VoiceOver reads a field's error with the field.
  private func errorHint(_ problems: [MeetingFormProblem], _ field: MeetingField) -> Text {
    problems.first(where: { $0.field == field }).map { Text($0.text) } ?? Text(verbatim: "")
  }
}

/// How a meeting repeats: every N days, weeks or months, on which days, holidays, and until when.
struct MeetingRepeatSection: View {
  @Binding var form: MeetingForm
  let problems: [MeetingFormProblem]
  let isSavedSeries: Bool

  var body: some View {
    repeatSection($form, problems: problems)
  }

  @ViewBuilder
  private func repeatSection(_ form: Binding<MeetingForm>, problems: [MeetingFormProblem]) -> some View {
    let repeatForm = form.wrappedValue.repeatRule
    Section {
      Picker(
        "meeting_form_repeat",
        selection: Binding(
          get: { repeatForm.frequency },
          set: { choice in
            if let changed = try? meetingFormWithRepeat(form: form.wrappedValue, frequency: choice) {
              form.wrappedValue = changed
            }
          })
      ) {
        Text("meeting_repeat_never").tag(MeetingRepeat.never)
          // A series stays a series when edited (its end is cancelling the following meetings).
          .selectionDisabled(isSavedSeries)
        Text("meeting_repeat_daily").tag(MeetingRepeat.daily)
        Text("meeting_repeat_weekly").tag(MeetingRepeat.weekly)
        Text("meeting_repeat_monthly").tag(MeetingRepeat.monthly)
      }
      if repeatForm.frequency != .never {
        Stepper(value: form.repeatRule.interval, in: 1...100) {
          Text(everyText(repeatForm))
        }
        .accessibilityHint(errorHint(problems, .interval))
        .id(MeetingField.interval)
        fieldError(problems, .interval)
        if repeatForm.frequency == .daily || repeatForm.frequency == .weekly {
          WeekdayToggles(weekdays: form.repeatRule.weekdays)
            .accessibilityHint(errorHint(problems, .weekdays))
            .id(MeetingField.weekdays)
          fieldError(problems, .weekdays)
        }
        Toggle(isOn: form.repeatRule.skipsHolidays) {
          VStack(alignment: .leading) {
            Text("meeting_form_skip_holidays")
            Text("meeting_form_skip_holidays_hint").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
          }
        }
        Picker("meeting_form_ends", selection: form.repeatRule.ends) {
          Text("meeting_form_ends_never").tag(MeetingSeriesEnd.never)
          Text("meeting_form_ends_after").tag(MeetingSeriesEnd.afterCount)
          Text("meeting_form_ends_on").tag(MeetingSeriesEnd.onDate)
        }
        switch repeatForm.ends {
        case .never:
          EmptyView()
        case .afterCount:
          Stepper(value: form.repeatRule.count, in: 1...1000) {
            Text("meeting_ends_after_count \(Int(repeatForm.count))")
          }
          .accessibilityHint(errorHint(problems, .count))
          .id(MeetingField.count)
          fieldError(problems, .count)
        case .onDate:
          DatePicker(
            "meeting_form_ends_on",
            selection: Binding(
              get: {
                repeatForm.maybeUntilMs.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) } ?? form.wrappedValue.startDate
              },
              set: { form.wrappedValue.repeatRule.maybeUntilMs = endOfDayMs($0) }),
            displayedComponents: [.date]
          )
          .accessibilityHint(errorHint(problems, .until))
          .id(MeetingField.until)
          .onAppear {
            // The picker shows a date: the series ends on it unless another is picked.
            if form.wrappedValue.repeatRule.maybeUntilMs == nil {
              form.wrappedValue.repeatRule.maybeUntilMs = endOfDayMs(form.wrappedValue.startDate)
            }
          }
          fieldError(problems, .until)
        }
      }
    }
  }

  private func everyText(_ repeatForm: MeetingRepeatForm) -> LocalizedStringKey {
    let count = Int(repeatForm.interval)
    switch repeatForm.frequency {
    case .daily: return "meeting_every_days \(count)"
    case .weekly: return "meeting_every_weeks \(count)"
    default: return "meeting_every_months \(count)"
    }
  }

  @ViewBuilder
  private func fieldError(_ problems: [MeetingFormProblem], _ field: MeetingField) -> some View {
    if let problem = problems.first(where: { $0.field == field }) {
      Text(problem.text).font(.app(.footnote)).foregroundStyle(Theme.danger)
    }
  }

  private func errorHint(_ problems: [MeetingFormProblem], _ field: MeetingField) -> Text {
    problems.first(where: { $0.field == field }).map { Text($0.text) } ?? Text(verbatim: "")
  }
}

/// The days of the week a daily or weekly series meets on, Monday first, as toggle buttons.
private struct WeekdayToggles: View {
  @Binding var weekdays: [Bool]

  var body: some View {
    VStack(alignment: .leading) {
      Text("meeting_form_on_days").font(.app(.footnote)).foregroundStyle(Theme.textMuted)
      HStack(spacing: 6) {
        ForEach(0..<7, id: \.self) { index in
          let isOn = weekdays.indices.contains(index) && weekdays[index]
          Button {
            if weekdays.indices.contains(index) { weekdays[index].toggle() }
          } label: {
            Text(verbatim: Self.symbols[index])
              .frame(maxWidth: .infinity, minHeight: 32)
              .background(isOn ? Theme.accent : Color.clear, in: Capsule())
              .overlay(Capsule().stroke(isOn ? Color.clear : Theme.controlBorder))
              .foregroundStyle(isOn ? Theme.onAccent : Theme.text)
          }
          .buttonStyle(.borderless)
          .accessibilityLabel(Text(verbatim: Self.names[index]))
          .accessibilityAddTraits(isOn ? .isSelected : [])
        }
      }
    }
  }

  /// The calendar's weekday symbols start on Sunday; the form's on Monday.
  private static let symbols: [String] = mondayFirst(Calendar.current.veryShortStandaloneWeekdaySymbols)
  private static let names: [String] = mondayFirst(Calendar.current.standaloneWeekdaySymbols)

  private static func mondayFirst(_ symbols: [String]) -> [String] {
    guard symbols.count == 7 else { return symbols }
    return Array(symbols[1...]) + [symbols[0]]
  }
}
