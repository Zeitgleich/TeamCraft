import SwiftUI

/// The one editor of events, meetings and tasks (docs/calendar.md §10.2): a full-screen sheet with
/// Save in the toolbar and the native date and time pickers. Events and tasks are saved into the
/// calendar through the core's outbox; a meeting (invitees or an online meeting) is the meeting
/// record of docs/meetings.md, saved as the meeting form saved it (its rows: people, e-mail
/// invitees, co-hosts, notetaker, repeat with holidays, lobby). Meetings in the calendar and
/// space-wide invitees come with #2552.
///
/// Errors show at their fields after a refused save, follow the input after that, and the first
/// takes the focus and is scrolled to the middle (forms.md). The sheet closes once the change is
/// queued (events, tasks) or the server took it (meetings); with unsaved changes Close asks first.
struct CalendarEditorView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  let account: Account
  let target: EditorTarget
  /// The calendar area's data; the meetings list's form reads its own.
  let store: CalendarStore?
  var onMeetingSaved: () async -> Void = {}
  var onMeetingCreated: (SavedMeeting) -> Void = { _ in }

  @State private var ownStore = CalendarStore()
  @State private var maybeForm: EditorForm?
  @State private var maybeInitial: EditorForm?
  @State private var maybeDetails: EntryDetails?
  @State private var maybeMeeting: MeetingForm?
  @State private var maybeInitialMeeting: MeetingForm?
  @State private var maybeSavedStartMs: Int64?
  @State private var isMeeting = false
  @State private var isSavedSeries = false
  @State private var maybeNotetaker: String?
  @State private var names: [String: String] = [:]
  @State private var isSaving = false
  @State private var wasRefused = false
  @State private var errors = FieldErrors<EditorField, EditorProblem>()
  @State private var reminderErrors = ReminderErrors()
  @State private var maybeFailure: AppFailure?
  @State private var isAskingClose = false
  @State private var maybeScopeQuestion: ScopeQuestion?
  @FocusState private var focused: EditorField?
  @FocusState private var meetingFocus: MeetingField?
  @AccessibilityFocusState private var accessibilityFocused: EditorField?
  @FocusState private var reminderFocused: Int?
  @AccessibilityFocusState private var reminderAccessibilityFocused: Int?

  var body: some View {
    NavigationStack {
      Group {
        if let form = Binding($maybeForm) {
          ScrollViewReader { proxy in
            EditorFields(
              account: account, form: form, meeting: $maybeMeeting, details: maybeDetails, isMeeting: isMeeting,
              calendars: pickableCalendars, spaceNames: data.spaceNames, maybeSettings: data.maybeSettings,
              errors: shownErrors, meetingProblems: meetingProblems, maybeFailure: maybeFailure,
              isSaving: isSaving, isSavedSeries: isSavedSeries, canChangeKind: canChangeKind,
              maybeNotetaker: maybeNotetaker, names: names, focused: $focused, meetingFocus: $meetingFocus,
              accessibilityFocused: $accessibilityFocused, reminderRules: data.reminderRules,
              reminderErrors: wasRefused ? reminderErrors : ReminderErrors(),
              reminderFocused: $reminderFocused, reminderAccessibilityFocused: $reminderAccessibilityFocused,
              onMakeMeeting: makeMeeting,
              onDelete: { maybeScopeQuestion = isOccurrence ? .delete : .deleteSingle }
            )
            .onChange(of: wasRefused ? maybeFirstProblemAnchor : nil) { _, anchor in
              if let anchor { scroll(to: anchor, proxy: proxy) }
            }
          }
        } else {
          ProgressView("loading")
        }
      }
      .navigationTitle(Text(verbatim: title))
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { toolbar }
    }
    .interactiveDismissDisabled(isChanged || isSaving)
    .task { await load() }
    .task(id: maybeForm) { await follow() }
    // The all-day switch or a task's due time changes the kind of reminder rows (§8).
    .onChange(of: maybeForm?.isDayBased) { maybeWasDayBased, maybeIsDayBased in
      guard let wasDayBased = maybeWasDayBased, let isDayBased = maybeIsDayBased, wasDayBased != isDayBased,
        let rows = maybeForm?.reminders
      else { return }
      maybeForm?.reminders = convertedReminders(rows, toDayBased: isDayBased)
    }
    .confirmationDialog("calendar_editor_discard_title", isPresented: $isAskingClose, titleVisibility: .visible) {
      Button("calendar_editor_discard", role: .destructive) { dismiss() }
      Button("calendar_editor_keep_editing", role: .cancel) {}
    } message: {
      Text("calendar_editor_discard_text")
    }
    .modifier(
      ScopeQuestions(
        question: $maybeScopeQuestion, isTask: maybeForm?.isTask == true, onSave: { saveEntry(scope: $0) }, onDelete: { delete(scope: $0) }))
  }

  @ToolbarContentBuilder
  private var toolbar: some ToolbarContent {
    ToolbarItem(placement: .cancellationAction) {
      Button("calendar_editor_close") { if isChanged && !isSaving { isAskingClose = true } else { dismiss() } }
    }
    if canEdit {
      ToolbarItem(placement: .confirmationAction) {
        if isSaving {
          ProgressView()
        } else {
          Button("calendar_editor_save", action: save).disabled(maybeForm == nil)
        }
      }
    }
  }

  private var data: CalendarStore { store ?? ownStore }

  private var canEdit: Bool { maybeDetails?.canEdit ?? true }

  private var isChanged: Bool { maybeForm != maybeInitial || maybeMeeting != maybeInitialMeeting }

  private var isOccurrence: Bool {
    if case .edit(let entry) = target { return entry.maybeRecurrenceKey != nil && maybeDetails?.isRecurring == true }
    return false
  }

  private var canChangeKind: Bool {
    if case .new(let kind, _, _) = target { return kind != .task }
    if case .newMeeting = target { return false }
    return false
  }

  /// New entries go into calendars that take them; an entry stays in its calendar.
  private var pickableCalendars: [CalendarInfo] {
    let writable = data.calendars.filter(\.takesEntries)
    guard maybeDetails != nil, let id = maybeForm?.maybeCalendarId else {
      // A calendar somebody else shares takes no meetings: it is theirs to invite for (§5.4).
      return writable.filter { !isMeeting || !$0.isSharedWithMe }
    }
    return data.calendars.filter { $0.id == id }
  }

  private var title: String {
    if case .editMeeting = target { return String(localized: "meeting_form_title_edit") }
    if case .edit = target {
      if let title = maybeForm?.title, !title.trimmingCharacters(in: .whitespaces).isEmpty { return title }
      return String(localized: maybeForm?.isTask == true ? "calendar_edit_task" : "calendar_edit_event")
    }
    if maybeForm?.isTask == true { return String(localized: "calendar_new_task") }
    return String(localized: isMeeting ? "calendar_new_meeting" : "calendar_new_event")
  }

  /// Errors only once a save was refused (forms.md).
  private var shownErrors: FieldErrors<EditorField, EditorProblem> {
    wasRefused ? errors : FieldErrors()
  }

  private var meetingProblems: [MeetingFormProblem] {
    guard wasRefused, isMeeting, let meeting = maybeMeeting else { return [] }
    return meetingFormProblems(
      form: meetingOf(meeting), nowMs: Int64(Date().timeIntervalSince1970 * 1000), maybeSavedStartMs: maybeSavedStartMs)
  }

  /// Where the first error is, for the scroll: an editor field, else a meeting field.
  private var maybeFirstProblemAnchor: String? {
    if let field = shownErrors.maybeFirst { return "editor-\(field)" }
    if let field = meetingProblems.map(\.field).min() { return "meeting-\(field.rawValue)" }
    if let index = reminderErrors.maybeFirstIndex { return reminderRowId(index) }
    if reminderErrors.maybeTooMany != nil { return reminderAddId }
    return nil
  }

  private func scroll(to anchor: String, proxy: ScrollViewProxy) {
    if anchor.hasPrefix("reminder-") {
      scrollToMiddle(anchor, in: proxy, reduceMotion: reduceMotion)
    } else if anchor.hasPrefix("editor-"), let field = EditorField.allCases.first(where: { "editor-\($0)" == anchor }) {
      scrollToMiddle(field, in: proxy, reduceMotion: reduceMotion)
    } else if let raw = Int(anchor.dropFirst("meeting-".count)), let field = MeetingField(rawValue: raw) {
      // The shared rows carry the editor's ids; the meeting's own rows their own.
      switch field {
      case .title: scrollToMiddle(EditorField.title, in: proxy, reduceMotion: reduceMotion)
      case .start: scrollToMiddle(EditorField.start, in: proxy, reduceMotion: reduceMotion)
      case .length: scrollToMiddle(EditorField.end, in: proxy, reduceMotion: reduceMotion)
      default: scrollToMiddle(field, in: proxy, reduceMotion: reduceMotion)
      }
    }
  }

  // MARK: Loading

  private func load() async {
    guard maybeForm == nil else { return }
    if store == nil { await ownStore.refresh(model) }
    let settings = data.maybeSettings
    switch target {
    case .new(let kind, let at, let isAllDay):
      let calendarId = data.calendars.first { $0.isDefault && $0.takesEntries }?.id
        ?? data.calendars.first(where: \.takesEntries)?.id
      let form = EditorForm.new(
        isTask: kind == .task, at: at, isAllDay: isAllDay, calendarId: calendarId, settings: settings)
      setForm(form)
      if kind == .meeting { await startMeeting(form) }
    case .newMeeting:
      let form = EditorForm.new(isTask: false, at: nil, isAllDay: false, calendarId: nil, settings: settings)
      setForm(form)
      await startMeeting(form)
    case .edit(let entry):
      switch await model.calendarEntry(entry) {
      case .found(let details):
        maybeDetails = details
        setForm(EditorForm.of(details.draft, calendarId: details.entry.calendarId, settings: settings))
      case .gone:
        model.maybeQueuedFailure = .calendarEntryGone
        dismiss()
      case nil:
        maybeFailure = .generic
      }
    case .editMeeting(let meeting):
      await loadMeeting(meeting, settings: settings)
    }
  }

  private func setForm(_ form: EditorForm) {
    maybeForm = form
    maybeInitial = form
  }

  /// A new meeting at the editor's start and length (its request key makes a retry schedule once).
  private func startMeeting(_ form: EditorForm) async {
    isMeeting = true
    await loadPeople()
    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    let meeting = newMeetingForm(nowMs: nowMs, utcOffsetMinutes: Int32(TimeZone.current.secondsFromGMT() / 60))
    maybeMeeting = meeting
    maybeMeeting = meetingOf(meeting)
    maybeInitialMeeting = maybeMeeting
  }

  /// "Invite people" or "Online meeting" turn a new event into a meeting, and back (§6.1).
  private func makeMeeting(_ isOn: Bool) {
    guard isOn else {
      isMeeting = false
      return
    }
    guard let form = maybeForm else { return }
    if maybeMeeting == nil {
      Task { await startMeeting(form) }
    } else {
      isMeeting = true
    }
  }

  private func loadMeeting(_ meeting: Meeting, settings: CalendarSettings?) async {
    isMeeting = true
    await loadPeople()
    do {
      let edit = try await model.meetingEditForm(meetingId: meeting.id)
      maybeSavedStartMs = edit.form.startsAtMs
      isSavedSeries = edit.isRepeating
      // The core doesn't know the time zone: the offset is set here, for the saved start.
      let form = edit.form.starting(at: edit.form.startDate)
      maybeMeeting = form
      maybeInitialMeeting = form
      var editor = EditorForm.new(isTask: false, at: form.startDate, isAllDay: false, calendarId: nil, settings: settings)
      editor.title = form.title
      editor.description = form.description
      editor.end = form.startDate.addingTimeInterval(TimeInterval(form.durationMinutes) * 60)
      editor.reminders = []
      setForm(editor)
    } catch {
      maybeFailure = AppFailure(CoreFailure(error))
      setForm(EditorForm.new(isTask: false, at: nil, isAllDay: false, calendarId: nil, settings: settings))
    }
  }

  private func loadPeople() async {
    maybeNotetaker = await model.meetingNotetaker()
    if let people = await model.searchPeople("") {
      names = Dictionary(people.map { ($0.id, $0.displayName) }, uniquingKeysWith: { first, _ in first })
    }
  }

  /// The meeting form with the editor's shared rows: title, description, start and length.
  private func meetingOf(_ meeting: MeetingForm) -> MeetingForm {
    guard let form = maybeForm else { return meeting }
    var changed = meeting.starting(at: form.start)
    changed.title = form.title.trimmingCharacters(in: .whitespacesAndNewlines)
    changed.description = form.description.trimmingCharacters(in: .whitespacesAndNewlines)
    changed.durationMinutes = UInt32(max(0, form.lengthMinutes ?? 30))
    return changed
  }

  // MARK: Saving

  /// After a refused save, the errors follow the input (forms.md).
  private func follow() async {
    guard wasRefused, !isMeeting, let form = maybeForm else { return }
    let found = await check(form)
    errors = found.errors
    reminderErrors = found.reminders
  }

  private func save() {
    guard !isSaving, maybeForm != nil else { return }
    if isMeeting {
      saveMeeting()
    } else if isOccurrence {
      maybeScopeQuestion = .save
    } else {
      saveEntry(scope: .series)
    }
  }

  /// The core's checks and the repeat form's; the draft when it can be saved.
  private func check(_ form: EditorForm) async -> (
    errors: FieldErrors<EditorField, EditorProblem>, reminders: ReminderErrors, maybeDraft: EntryDraft?
  ) {
    switch form.draft(settings: data.maybeSettings) {
    case .failure(let problem):
      let problems =
        await model.checkCalendarDraft(
          form.draft(settings: nil).draftOrBase(form), savedReminders: form.maybeSavedReminders) ?? []
      return (editorErrors(problems, repeatProblem: problem), ReminderErrors.of(problems), nil)
    case .success(let draft):
      let problems = await model.checkCalendarDraft(draft, savedReminders: form.maybeSavedReminders) ?? []
      let found = editorErrors(problems, repeatProblem: nil)
      let reminders = ReminderErrors.of(problems)
      return (found, reminders, found.isValid && reminders.isValid ? draft : nil)
    }
  }

  /// Saves the entry; `maybeMeetingId` links it to the meeting just made (§6.1).
  private func saveEntry(scope: EditScope, maybeMeetingId: String? = nil, onSaved: @escaping () -> Void = {}) {
    guard let form = maybeForm, let calendarId = form.maybeCalendarId else {
      maybeFailure = .noCalendarToWrite
      return
    }
    isSaving = true
    maybeFailure = nil
    Task {
      defer { isSaving = false }
      let (found, reminders, maybeDraft) = await check(form)
      guard var draft = maybeDraft else {
        refuse(found, reminders: reminders)
        return
      }
      let hasOwnReminders = data.byId[calendarId]?.hasOwnReminders == true
      // In a calendar others share the reminders are the user's own choice, not a change of the shared entry (§8).
      if hasOwnReminders, let details = maybeDetails { draft.reminders = details.draft.reminders }
      draft.maybeMeeting = maybeMeetingId ?? maybeDetails?.draft.maybeMeeting
      let entry =
        maybeDetails?.entry
        ?? EntryRef(calendarId: calendarId, eventId: UUID().uuidString.lowercased(), maybeRecurrenceKey: nil)
      guard await model.calendarCommand(.save(entry, scope: isOccurrence ? scope : .series, draft: draft)) else {
        maybeFailure = .generic
        return
      }
      let initialReminders = maybeInitial?.reminders ?? []
      if hasOwnReminders && form.reminders != initialReminders {
        let target = maybeDetails?.entry ?? entry
        await model.calendarCommand(.setEntryReminders(target, reminders: form.reminders))
      }
      dismiss()
      onSaved()
    }
  }

  private func refuse(_ found: FieldErrors<EditorField, EditorProblem>, reminders: ReminderErrors) {
    wasRefused = true
    errors = found
    reminderErrors = reminders
    if let field = found.maybeFirst {
      focused = field
      accessibilityFocused = field
    } else if let index = reminders.maybeFirstIndex {
      // The reminder rows sit below every other field (in "More options").
      reminderFocused = index
      reminderAccessibilityFocused = index
    }
  }

  private func saveMeeting() {
    guard let meeting = maybeMeeting else { return }
    let full = meetingOf(meeting)
    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    let problems = meetingFormProblems(form: full, nowMs: nowMs, maybeSavedStartMs: maybeSavedStartMs)
    let titleProblem = full.title.isEmpty ? EditorProblem(key: "calendar_error_title") : nil
    if titleProblem != nil || !problems.isEmpty {
      wasRefused = true
      errors = FieldErrors([.title: titleProblem])
      if titleProblem != nil {
        focused = .title
        accessibilityFocused = .title
      } else if let first = problems.map(\.field).min() {
        meetingFocus = first == .externals ? .externals : nil
      }
      return
    }
    isSaving = true
    maybeFailure = nil
    Task {
      defer { isSaving = false }
      do {
        let outcome: MeetingSave
        switch target {
        case .editMeeting(let saved): outcome = try await model.saveMeetingEdit(meetingId: saved.id, form: full)
        case .newMeeting(let spaceId): outcome = try await model.scheduleMeeting(full, spaceId: spaceId)
        default: outcome = try await model.scheduleMeeting(full)
        }
        switch outcome {
        case .saved(let saved):
          await onMeetingSaved()
          if case .editMeeting = target {
            dismiss()
            return
          }
          // The meeting record first, then its entry, linked (§6.1): a refused meeting saves nothing.
          saveEntry(scope: .series, maybeMeetingId: saved.meetingId) { onMeetingCreated(saved) }
        case .refused:
          wasRefused = true
        }
      } catch {
        // The form stays as it is, with its request key: a retry schedules the meeting once.
        maybeFailure = AppFailure(CoreFailure(error))
      }
    }
  }

  private func delete(scope: EditScope) {
    guard let entry = maybeDetails?.entry else { return }
    Task {
      if await model.calendarCommand(.delete(entry, scope: isOccurrence ? scope : .series)) { dismiss() }
    }
  }
}

extension Result where Success == EntryDraft, Failure == EditorProblem {
  /// The draft, or the stored one when the repeat rule couldn't be made (the other fields are
  /// still checked).
  fileprivate func draftOrBase(_ form: EditorForm) -> EntryDraft {
    if case .success(let draft) = self { return draft }
    var base = form.base
    base.title = form.title
    base.reminders = form.reminders
    return base
  }
}

/// Which question the scope dialog asks: save or delete an occurrence of a series, or delete one entry.
enum ScopeQuestion: Identifiable {
  case save, delete, deleteSingle

  var id: Self { self }
}

/// "This event / This and following / All events" for an occurrence of a series, and the
/// confirmation of a delete that says what happens (forms.md).
private struct ScopeQuestions: ViewModifier {
  @Binding var question: ScopeQuestion?
  let isTask: Bool
  let onSave: (EditScope) -> Void
  let onDelete: (EditScope) -> Void

  func body(content: Content) -> some View {
    content.confirmationDialog(
      titleKey, isPresented: Binding(get: { question != nil }, set: { if !$0 { question = nil } }),
      titleVisibility: .visible, presenting: question
    ) { question in
      switch question {
      case .deleteSingle:
        Button("calendar_editor_delete", role: .destructive) { onDelete(.series) }
      case .delete:
        Button(thisKey, role: .destructive) { onDelete(.thisOccurrence) }
        Button(followingKey, role: .destructive) { onDelete(.thisAndFollowing) }
        Button(allKey, role: .destructive) { onDelete(.series) }
      case .save:
        Button(thisKey) { onSave(.thisOccurrence) }
        Button(followingKey) { onSave(.thisAndFollowing) }
        Button(allKey) { onSave(.series) }
      }
      Button("cancel", role: .cancel) {}
    } message: { question in
      if question != .save { Text("calendar_delete_text") }
    }
  }

  private var thisKey: LocalizedStringKey { isTask ? "calendar_scope_this_task" : "calendar_scope_this_event" }
  private var allKey: LocalizedStringKey { isTask ? "calendar_scope_all_tasks" : "calendar_scope_all_events" }
  private var followingKey: LocalizedStringKey {
    isTask ? "calendar_scope_following_tasks" : "calendar_scope_following_events"
  }

  private var titleKey: LocalizedStringKey {
    switch question {
    case .deleteSingle: return isTask ? "calendar_delete_task_title" : "calendar_delete_event_title"
    case .delete: return "calendar_scope_delete_title"
    default: return "calendar_scope_save_title"
    }
  }
}
