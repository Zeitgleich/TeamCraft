import SwiftUI

private let whenFormat = Date.FormatStyle.dateTime.weekday().day().month().hour().minute()

/// The user's open reminders (docs/reminders.md), soonest first: a tap opens the message; change and
/// delete by swipe, menu or accessibility action, like the scheduled messages.
struct RemindersView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  /// Closes the sheet the list is in, before the message opens.
  var onOpened: (() -> Void)?
  @State private var maybeEditing: Reminder?

  init(onOpened: (() -> Void)? = nil) { self.onOpened = onOpened }

  var body: some View {
    List {
      if let reminders = model.maybeReminders?.reminders {
        if reminders.isEmpty { Text("reminders_empty").foregroundStyle(Theme.textMuted) }
        ForEach(reminders) { reminder in row(reminder) }
      } else {
        ProgressView("loading")
      }
    }
    .navigationTitle("reminders_title")
    .task { await model.ownReminders.refill(model) }
    .sheet(item: $maybeEditing) { reminder in
      ReminderEditor(reminder: reminder, serverOffsetMs: model.maybeReminders?.serverOffsetMs ?? 0)
    }
  }

  private func row(_ reminder: Reminder) -> some View {
    let subject = reminder.subject
    let isDue = reminder.isDue()
    let endLabel: LocalizedStringKey = isDue ? "reminder_done" : "reminder_delete"
    return Button { open(reminder) } label: {
      VStack(alignment: .leading, spacing: 4) {
        if let place = subject.conversationLabel {
          Text(verbatim: place).font(.app(.caption).weight(.semibold)).foregroundStyle(Theme.accent)
        }
        HStack(spacing: 8) {
          Text(ScheduleTimes.date(ms: reminder.dueAt), format: whenFormat)
          if isDue { Text("reminder_due").foregroundStyle(Theme.danger) }
        }
        .font(.app(.subheadline).weight(.semibold))
        if let author = subject.authorName, !author.isEmpty {
          Text(verbatim: author).font(.app(.caption)).foregroundStyle(Theme.textMuted)
        }
        Text(verbatim: subject.summary)
          .lineLimit(4)
          .foregroundStyle(subject.isNote || subject.isAvailable ? Theme.text : Theme.textMuted)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
      Button(endLabel, role: .destructive) { end(reminder) }
      Button("reminder_change") { maybeEditing = reminder }
    }
    .contextMenu {
      Button("reminder_change", systemImage: "pencil") { maybeEditing = reminder }
      Button(endLabel, systemImage: isDue ? "checkmark" : "trash", role: .destructive) { end(reminder) }
    }
    .accessibilityActions {
      Button("reminder_change") { maybeEditing = reminder }
      Button(endLabel) { end(reminder) }
    }
  }

  /// A note has nothing to open: a tap changes it.
  private func open(_ reminder: Reminder) {
    guard reminder.subject.canOpen else {
      maybeEditing = reminder
      return
    }
    if let onOpened { onOpened() } else { dismiss() }
    model.openReminded(reminder.subject)
  }

  private func end(_ reminder: Reminder) {
    Task {
      await model.perform(.dismissReminder(id: reminder.id))
      await model.ownReminders.refill(model)
    }
  }
}

/// "Remind me" on a message: the quick times, one of the user's own, and the reminder it has now.
struct RemindMeSheet: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let conversationId: String
  let messageId: String
  @State private var maybeOverview: ReminderOverview?
  @State private var openedAt = Date()
  @State private var customAt = Date(timeIntervalSinceNow: 3600)
  @State private var maybeProblem: ReminderProblem?

  var body: some View {
    NavigationStack {
      Form {
        if let overview = maybeOverview { choices(overview) } else { ProgressView("loading") }
      }
      .navigationTitle("remind_me")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } }
      }
      .task { maybeOverview = await model.reminderOverview() }
    }
    .presentationDetents([.medium, .large])
  }

  @ViewBuilder
  private func choices(_ overview: ReminderOverview) -> some View {
    let maybeCurrent = overview.reminders.first {
      $0.subject.conversation == conversationId && $0.subject.message == messageId
    }
    if let current = maybeCurrent {
      Section {
        Text("reminder_set \(ScheduleTimes.date(ms: current.dueAt).formatted(whenFormat))")
        Button("reminder_delete", role: .destructive) { act(.dismissReminder(id: current.id)) }
      }
    }
    if maybeCurrent == nil && overview.reminders.count >= ReminderTimes.maxOpen {
      Text("reminder_error_many").foregroundStyle(Theme.danger)
    } else {
      Section {
        ForEach(
          ReminderTimes.presets(
            nowMs: ScheduleTimes.ms(openedAt), serverOffsetMs: overview.serverOffsetMs, calendar: .current),
          id: \.0
        ) { label, dueAtMs in
          Button { set(dueAtMs) } label: {
            VStack(alignment: .leading, spacing: 2) {
              Text(LocalizedStringKey(label))
              Text(ScheduleTimes.date(ms: dueAtMs), format: whenFormat)
                .font(.app(.caption))
                .foregroundStyle(Theme.textMuted)
            }
          }
        }
      }
      Section {
        DatePicker("reminder_custom", selection: $customAt)
          .fieldError(maybeProblem?.message)
          .onChange(of: customAt) { _, _ in
            if maybeProblem != nil { maybeProblem = problem(overview) }
          }
        FieldMessage(maybeError: maybeProblem?.message)
        Button("reminder_set_button") {
          maybeProblem = problem(overview)
          if maybeProblem == nil { set(ScheduleTimes.ms(customAt)) }
        }
      }
    }
  }

  private func problem(_ overview: ReminderOverview) -> ReminderProblem? {
    ReminderTimes.timeProblem(
      dueAtMs: ScheduleTimes.ms(customAt), serverNowMs: ScheduleTimes.ms(Date()) + overview.serverOffsetMs)
  }

  private func set(_ dueAtMs: Int64) {
    act(.remindOfMessage(conversationId: conversationId, messageId: messageId, dueAtMs: dueAtMs))
  }

  private func act(_ action: ChatAction) {
    Task {
      await model.perform(action)
      await model.ownReminders.refill(model)
      dismiss()
    }
  }
}

/// Changes a reminder's time and a note's text.
private struct ReminderEditor: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let reminder: Reminder
  let serverOffsetMs: Int64
  @State private var text: String
  @State private var dueAt: Date
  @State private var errors = FieldErrors<ReminderField, ReminderProblem>()
  @State private var wasRefused = false
  @FocusState private var isTextFocused: Bool
  @AccessibilityFocusState private var focusedField: ReminderField?

  init(reminder: Reminder, serverOffsetMs: Int64) {
    self.reminder = reminder
    self.serverOffsetMs = serverOffsetMs
    _text = State(initialValue: reminder.subject.text ?? "")
    // A time that has passed is no start for a new one.
    // Its own time, so a change of the text alone doesn't move it; one that has passed needs a new one.
    let maybeOwnTime = reminder.isDue() ? nil : ScheduleTimes.date(ms: reminder.dueAt)
    _dueAt = State(initialValue: maybeOwnTime ?? Date(timeIntervalSinceNow: 3600))
  }

  var body: some View {
    NavigationStack {
      Form {
        if reminder.subject.isNote {
          Section {
            TextField("reminder_text", text: $text, axis: .vertical)
              .lineLimit(1...6)
              .focused($isTextFocused)
              .accessibilityFocused($focusedField, equals: .text)
              .fieldError(errors[.text]?.message)
            FieldMessage(maybeError: errors[.text]?.message)
          }
        }
        Section {
          DatePicker("reminder_custom", selection: $dueAt)
            .accessibilityFocused($focusedField, equals: .time)
            .fieldError(errors[.time]?.message)
          FieldMessage(maybeError: errors[.time]?.message)
        }
      }
      .navigationTitle("reminder_title")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("cancel") { dismiss() } }
        ToolbarItem(placement: .confirmationAction) { Button("reminder_save") { save() } }
      }
      .onChange(of: text) { _, _ in follow() }
      .onChange(of: dueAt) { _, _ in follow() }
    }
  }

  private var maybeText: String? { reminder.subject.isNote ? text : nil }

  private func check() -> FieldErrors<ReminderField, ReminderProblem> {
    ReminderTimes.errors(
      maybeText: maybeText, dueAtMs: ScheduleTimes.ms(dueAt), serverNowMs: ScheduleTimes.ms(Date()) + serverOffsetMs)
  }

  private func follow() {
    if wasRefused { errors = check() }
  }

  private func save() {
    let found = check()
    guard found.isValid else {
      errors = found
      wasRefused = true
      isTextFocused = found.maybeFirst == .text
      focusedField = found.maybeFirst
      return
    }
    Task {
      await model.perform(.changeReminder(id: reminder.id, dueAtMs: ScheduleTimes.ms(dueAt), maybeText: maybeText))
      await model.ownReminders.refill(model)
      dismiss()
    }
  }
}
