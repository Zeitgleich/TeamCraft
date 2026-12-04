import SwiftUI

/// The reminder rows of the editor and the settings (docs/calendar.md §8, §10.4): "[App
/// notification] [10] [minutes] before" for timed entries, "[E-mail] [1 day before] [at 17:00]" for
/// all-day entries and tasks due on a day, each with its remove button and its message below it
/// (forms.md); "Add reminder" below, off at the most rows allowed, saying so. Same rows as
/// Android's `ReminderRowsEditor`.
struct ReminderRowsView: View {
  @Binding var rows: [ReminderDraft]
  let isDayBased: Bool
  let rules: ReminderRules
  let errors: ReminderErrors
  /// The rows as they were saved: an e-mail row among them stays while e-mail is off.
  let maybeSavedRows: [ReminderDraft]?
  var focused: FocusState<Int?>.Binding
  var accessibilityFocused: AccessibilityFocusState<Int?>.Binding

  var body: some View {
    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
      ReminderRow(
        number: index + 1,
        row: Binding(
          get: { rows.indices.contains(index) ? rows[index] : row },
          set: { changed in if rows.indices.contains(index) { rows[index] = changed } }),
        rules: rules,
        maybeIssue: errors.byIndex[index],
        isSavedRow: maybeSavedRows?.contains(row) == true,
        index: index,
        focused: focused,
        accessibilityFocused: accessibilityFocused,
        onRemove: { if rows.indices.contains(index) { rows.remove(at: index) } }
      )
      .id(reminderRowId(index))
    }
    VStack(alignment: .leading, spacing: 4) {
      Button {
        rows.append(newReminderRow(rows, isDayBased: isDayBased))
      } label: {
        Label("calendar_reminder_add", systemImage: "plus.circle.fill")
      }
      .disabled(rows.count >= rules.maxPerEntry)
      if let max = errors.maybeTooMany {
        FieldMessage(maybeError: "calendar_reminder_too_many \(max)")
      } else if rows.count >= rules.maxPerEntry {
        FieldMessage(maybeError: nil, maybeHint: "calendar_reminder_max \(rules.maxPerEntry)")
      }
    }
    .id(reminderAddId)
  }
}

/// The scroll id of a reminder row, for the scroll to the first error.
func reminderRowId(_ index: Int) -> String { "reminder-\(index)" }

/// The scroll id of "Add reminder" (where "too many" shows).
let reminderAddId = "reminder-add"

/// A new row: 10 minutes before, or the day before at 17:00; another common one when that is there.
func newReminderRow(_ rows: [ReminderDraft], isDayBased: Bool) -> ReminderDraft {
  let choices: [ReminderDraft] =
    isDayBased
    ? [.newDay, .dayAt(daysBefore: 0, minuteOfDay: 9 * 60), .dayAt(daysBefore: 2, minuteOfDay: 17 * 60)]
    : [.newTimed, .before(1, .hours), .before(1, .days), .before(0, .minutes)]
  return choices.first { !rows.contains($0) } ?? choices[0]
}

/// One row: its kind and remove button, then when it fires, then its message.
private struct ReminderRow: View {
  let number: Int
  @Binding var row: ReminderDraft
  let rules: ReminderRules
  let maybeIssue: ReminderIssue?
  let isSavedRow: Bool
  let index: Int
  var focused: FocusState<Int?>.Binding
  var accessibilityFocused: AccessibilityFocusState<Int?>.Binding
  let onRemove: () -> Void

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        kindPicker
        Spacer()
        Button(role: .destructive, action: onRemove) {
          Image(systemName: "minus.circle.fill").foregroundStyle(Theme.danger)
        }
        .buttonStyle(.borderless)
        .frame(minWidth: 44, minHeight: 44)
        .accessibilityLabel(Text("calendar_reminder_remove \(number)"))
      }
      if !row.isKnown {
        FieldMessage(maybeError: nil, maybeHint: "calendar_reminder_unknown")
      } else if row.timing.isBefore {
        beforeLine
      } else {
        dayAtLines
      }
      FieldMessage(maybeError: maybeError, maybeHint: maybeEmailHint)
    }
    .padding(.vertical, 4)
  }

  /// "App notification" or "E-mail"; "E-mail" is offered only when the rules allow it, or the row is one.
  private var kindPicker: some View {
    Picker(selection: $row.channel) {
      Text("calendar_reminder_kind_app").tag(ReminderDraft.app)
      if rules.allowsEmail || row.isEmail {
        Text("calendar_reminder_kind_email").tag(ReminderDraft.email)
      }
      if row.channel != ReminderDraft.app && row.channel != ReminderDraft.email {
        Text("calendar_reminder_kind_other").tag(row.channel)
      }
    } label: {
      Text("calendar_reminder_a11y_kind \(number)")
    }
    .pickerStyle(.menu)
    .labelsHidden()
    .fixedSize()
    .disabled(!row.isKnown)
    .accessibilityLabel(Text("calendar_reminder_a11y_kind \(number)"))
    .accessibilityFocused(accessibilityFocused, equals: index)
    .fieldError(maybeError)
  }

  /// "[10] [minutes] before": the number (empty is "at the start"), the unit menu, the word.
  private var beforeLine: some View {
    let unit = row.timing.unit ?? .minutes
    let amount = row.timing.maybeAmount ?? 0
    return HStack(spacing: 8) {
      TextField(
        text: Binding(
          get: { amount == 0 ? "" : String(amount) },
          set: { typed in
            let digits = String(typed.filter { $0.isASCII && $0.isNumber }.prefix(5))
            row.timing.maybeAmount = Int(digits) ?? 0
          }),
        prompt: Text(verbatim: "0")
      ) {
        Text("calendar_reminder_a11y_number \(number)")
      }
      .keyboardType(.numberPad)
      .multilineTextAlignment(.trailing)
      .frame(width: 72)
      .padding(.horizontal, 8)
      .padding(.vertical, 6)
      .fieldEdge(isError: maybeIssue?.reason == ReminderIssue.amountOutOfRange, cornerRadius: 8)
      .focused(focused, equals: index)
      .fieldError(maybeError)
      Picker(
        selection: Binding(
          get: { unit },
          set: { picked in
            row.timing.maybeUnit = picked.rawValue
            row.timing.maybeAmount = min(amount, picked.maxAmount)
          })
      ) {
        ForEach(ReminderUnit.allCases, id: \.self) { choice in
          Text(unitKey(choice, amount: amount)).tag(choice)
        }
      } label: {
        Text("calendar_reminder_a11y_unit \(number)")
      }
      .pickerStyle(.menu)
      .labelsHidden()
      .fixedSize()
      .accessibilityLabel(Text("calendar_reminder_a11y_unit \(number)"))
      Text("calendar_reminder_before")
    }
  }

  /// "[On the day | N days before]" as a stepper, then the time of day.
  @ViewBuilder
  private var dayAtLines: some View {
    let daysBefore = row.timing.maybeDaysBefore ?? 0
    Stepper(
      value: Binding(get: { daysBefore }, set: { row.timing.maybeDaysBefore = $0 }), in: 0...ReminderWhen.maxDays
    ) {
      Text(dayKey(daysBefore))
    }
    .accessibilityLabel(Text("calendar_reminder_a11y_day \(number)"))
    .accessibilityValue(Text(dayKey(daysBefore)))
    DatePicker(
      selection: Binding(get: { timeOfDay }, set: { row.timing.maybeMinuteOfDay = minuteOfDay($0) }),
      displayedComponents: [.hourAndMinute]
    ) {
      Text("calendar_reminder_at")
    }
    .accessibilityLabel(Text("calendar_reminder_a11y_time \(number)"))
    .fieldEdge(isError: maybeIssue?.reason == ReminderIssue.invalidTime, cornerRadius: 8)
  }

  private func dayKey(_ daysBefore: Int) -> LocalizedStringKey {
    daysBefore == 0 ? "calendar_reminder_on_the_day" : "calendar_reminder_days_before \(daysBefore)"
  }

  private var timeOfDay: Date {
    let day = Calendar.current.startOfDay(for: Date())
    let minute = min(max(row.timing.maybeMinuteOfDay ?? 0, 0), 24 * 60 - 1)
    return Calendar.current.date(byAdding: .minute, value: minute, to: day) ?? day
  }

  private func minuteOfDay(_ date: Date) -> Int {
    let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
    return (parts.hour ?? 0) * 60 + (parts.minute ?? 0)
  }

  /// The row's problem in words that say what to do.
  private var maybeError: LocalizedStringKey? {
    guard let issue = maybeIssue else { return nil }
    switch issue.reason {
    case ReminderIssue.amountOutOfRange: return "calendar_reminder_error_range \(issue.min ?? 0) \(issue.max ?? 0)"
    case ReminderIssue.invalidTime: return "calendar_reminder_error_time"
    case ReminderIssue.duplicate: return "calendar_reminder_error_duplicate"
    case ReminderIssue.emailNotAllowed: return emailUnavailableKey(rules.maybeEmailUnavailable)
    default: return "calendar_reminder_error_unknown"
    }
  }

  /// An e-mail row the entry had keeps its kind while e-mail is off; it isn't sent (§8.2).
  private var maybeEmailHint: LocalizedStringKey? {
    guard maybeIssue == nil, row.isEmail, !rules.allowsEmail, isSavedRow else { return nil }
    return emailNotSentKey(rules.maybeEmailUnavailable)
  }

  /// The unit after the number: "minute" for one, "minutes" otherwise (en and de plural rules).
  private func unitKey(_ unit: ReminderUnit, amount: Int) -> LocalizedStringKey {
    let isOne = amount == 1
    switch unit {
    case .minutes: return isOne ? "calendar_reminder_unit_minutes_one" : "calendar_reminder_unit_minutes_other"
    case .hours: return isOne ? "calendar_reminder_unit_hours_one" : "calendar_reminder_unit_hours_other"
    case .days: return isOne ? "calendar_reminder_unit_days_one" : "calendar_reminder_unit_days_other"
    case .weeks: return isOne ? "calendar_reminder_unit_weeks_one" : "calendar_reminder_unit_weeks_other"
    }
  }
}

/// Why e-mail reminders aren't offered (`ReminderRules.email_unavailable`).
private func emailUnavailableKey(_ maybeReason: String?) -> LocalizedStringKey {
  switch maybeReason {
  case "policy_off": return "calendar_reminder_email_policy_off"
  case "no_mail_server": return "calendar_reminder_email_no_mail_server"
  case "no_address": return "calendar_reminder_email_no_address"
  default: return "calendar_reminder_email_unavailable"
  }
}

/// The same reason, and that this saved e-mail reminder isn't sent.
private func emailNotSentKey(_ maybeReason: String?) -> LocalizedStringKey {
  switch maybeReason {
  case "policy_off": return "calendar_reminder_email_not_sent_policy_off"
  case "no_mail_server": return "calendar_reminder_email_not_sent_no_mail_server"
  case "no_address": return "calendar_reminder_email_not_sent_no_address"
  default: return "calendar_reminder_email_not_sent"
  }
}
