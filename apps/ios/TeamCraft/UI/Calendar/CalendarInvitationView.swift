import SwiftUI

/// A meeting starts showing Join this long before its start (the core's `can_join`).
private let joinEarly: TimeInterval = 10 * 60

/// Whether a meeting shows Join now: from ten minutes before its start until its end.
func canJoin(_ occurrence: Occurrence, now: Date) -> Bool {
  let start = Date(timeIntervalSince1970: TimeInterval(occurrence.startsAtMs) / 1000)
  let end = Date(timeIntervalSince1970: TimeInterval(max(occurrence.endsAtMs, occurrence.startsAtMs + 1)) / 1000)
  return now >= start.addingTimeInterval(-joinEarly) && now < end
}

/// A meeting the user is invited to that has no entry of theirs (§6.1, §6.2): when, who organizes
/// it, that it isn't end-to-end encrypted, and Accept / Maybe / Decline (accepting keeps it in the
/// default calendar), Join while it runs.
struct CalendarInvitationView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let account: Account
  let occurrence: Occurrence
  @State private var answer = ""
  @State private var organizer = ""
  @State private var isAnswering = false

  var body: some View {
    NavigationStack {
      Form {
        Section {
          Label { Text(verbatim: timeText) } icon: { Image(systemName: "clock") }
          if !organizer.isEmpty {
            Label { Text("calendar_invitation_organizer \(organizer)") } icon: { Image(systemName: "person") }
          }
        } footer: {
          Text("calendar_meeting_not_e2ee")
        }
        if let invitation = occurrence.maybeInvitation, invitation.isOrganizer != true {
          Section("calendar_invitation_answer") {
            Picker("calendar_invitation_answer", selection: answerBinding(invitation)) {
              Text("calendar_answer_accept").tag("accepted")
              Text("calendar_answer_maybe").tag("tentative")
              Text("calendar_answer_decline").tag("declined")
            }
            .pickerStyle(.segmented)
            .disabled(isAnswering)
          }
        }
        if let meetingId = occurrence.maybeMeetingId, canJoin(occurrence, now: Date()) {
          Section {
            Button("calendar_join") {
              dismiss()
              Task { await model.joinMeeting(id: meetingId, userId: account.userId) }
            }
          }
        }
      }
      .navigationTitle(Text(verbatim: displayTitle(occurrence)))
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button("calendar_invitation_close") { dismiss() } }
      }
      .task {
        answer = occurrence.maybeInvitation?.answer ?? ""
        if let organizerId = occurrence.maybeInvitation?.organizer {
          organizer = await model.displayNames()[organizerId] ?? ""
        }
      }
    }
  }

  private var timeText: String {
    let start = Date(timeIntervalSince1970: TimeInterval(occurrence.startsAtMs) / 1000)
    let end = Date(timeIntervalSince1970: TimeInterval(occurrence.endsAtMs) / 1000)
    return "\(start.formatted(date: .abbreviated, time: .shortened)) – \(end.formatted(date: .omitted, time: .shortened))"
  }

  private func answerBinding(_ invitation: Invitation) -> Binding<String> {
    Binding(
      get: { answer },
      set: { choice in
        guard choice != answer else { return }
        isAnswering = true
        Task {
          if await model.calendarCommand(.answerMeeting(meetingId: invitation.meetingId, answer: choice)) {
            answer = choice
          }
          isAnswering = false
        }
      })
  }
}
