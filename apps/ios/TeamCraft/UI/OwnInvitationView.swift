import MessageUI
import SwiftUI
import UIKit

/// "Send by e-mail" on a meeting the user organizes (docs/meetings.md, "Invitations from your own
/// mail"): to whom (everyone invited by e-mail in one mail, or one of them), then Mail with
/// `invite.ics` attached where Mail is set up, else the share sheet with the file and the text;
/// "Copy text" and "Share .ics" too. Mail and copy mark the recipients first, so the server never
/// mails them; the file alone marks nobody. The core writes the invitation with the one builder
/// the server's mail uses.
struct OwnInvitationView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.dismiss) private var dismiss
  let meeting: Meeting
  let onSent: () async -> Void

  /// Empty: everyone invited by e-mail.
  @State private var chosen = ""
  @State private var isBusy = false
  @State private var maybeFailure: AppFailure?
  @State private var maybeMail: InvitationMail?
  @State private var maybeShare: InvitationShare?
  @State private var isCopied = false

  private var isCancelled: Bool { meeting.status == "cancelled" }

  var body: some View {
    NavigationStack {
      Form {
        Section {
          Picker("meeting_own_mail_to", selection: $chosen) {
            Text("meeting_own_mail_all").tag("")
            ForEach(meeting.emailInvitees, id: \.self) { address in
              Text(verbatim: address).tag(address)
            }
          }
          .pickerStyle(.inline)
        } footer: {
          Text("meeting_own_mail_hint")
        }
        Section {
          Button(isCancelled ? "meeting_send_cancellation" : "meeting_send_by_email", systemImage: "envelope") {
            run(.mail)
          }
          Button(isCopied ? "meeting_invitation_copied" : "meeting_copy_invitation", systemImage: "doc.on.doc") {
            run(.copyText)
          }
          Button("meeting_share_ics", systemImage: "square.and.arrow.up") { run(.shareFile) }
        }
        .disabled(isBusy)
      }
      .navigationTitle(Text(isCancelled ? "meeting_send_cancellation" : "meeting_send_by_email"))
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("done") { dismiss() }
        }
      }
    }
    .sheet(item: $maybeMail, onDismiss: { dismiss() }) { mail in
      MailComposer(mail: mail).ignoresSafeArea()
    }
    .sheet(item: $maybeShare, onDismiss: { dismiss() }) { share in
      InvitationActivityView(items: share.items)
        .presentationDetents([.medium, .large])
    }
    .alert(
      maybeFailure?.message ?? "error_generic",
      isPresented: Binding(get: { maybeFailure != nil }, set: { if !$0 { maybeFailure = nil } })
    ) {
      Button("done", role: .cancel) {}
    }
  }

  private enum Handoff { case mail, copyText, shareFile }

  private func run(_ handoff: Handoff) {
    guard !isBusy else { return }
    isBusy = true
    Task {
      defer { isBusy = false }
      do {
        let recipients = chosen.isEmpty ? [] : [chosen]
        let invitation = try await model.ownMeetingInvitation(
          meetingId: meeting.id, recipients: recipients, texts: Self.texts)
        if handoff != .shareFile {
          try await model.markMeetingInvitationsSent(meetingId: meeting.id, emails: invitation.recipients)
          await onSent()
        }
        try handOff(invitation, handoff)
      } catch {
        maybeFailure = AppFailure(CoreFailure(error))
      }
    }
  }

  private func handOff(_ invitation: OwnMeetingInvitation, _ handoff: Handoff) throws {
    let subject: String
    if invitation.isCancellation {
      subject = String(localized: "meeting_mail_subject_cancelled \(meeting.title)")
    } else if invitation.isUpdate {
      subject = String(localized: "meeting_mail_subject_updated \(meeting.title)")
    } else {
      subject = String(localized: "meeting_mail_subject \(meeting.title)")
    }
    switch handoff {
    case .copyText:
      UIPasteboard.general.string = "\(subject)\n\n\(invitation.text)"
      isCopied = true
    case .shareFile:
      maybeShare = InvitationShare(items: [try Self.write(invitation)])
    case .mail:
      if MFMailComposeViewController.canSendMail() {
        maybeMail = InvitationMail(subject: subject, invitation: invitation)
      } else {
        maybeShare = InvitationShare(items: [invitation.text, try Self.write(invitation)])
      }
    }
  }

  /// The invitation's wording in the app's language; the core puts the brand into `{brand}`.
  private static var texts: OwnInvitationTexts {
    OwnInvitationTexts(
      language: Locale.current.language.languageCode?.identifier ?? "en",
      meetingHeading: String(localized: "meeting_invitation_heading \("{brand}")"),
      joinLabel: String(localized: "meeting_invitation_join"),
      helpLabel: String(localized: "meeting_invitation_help"),
      optionsLabel: String(localized: "meeting_invitation_options"))
  }

  /// Writes `invite.ics` to the temporary directory (one file, replaced each time).
  private static func write(_ invitation: OwnMeetingInvitation) throws -> URL {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent(invitation.fileName)
    try invitation.ics.write(to: url, atomically: true, encoding: .utf8)
    return url
  }
}

/// What Mail gets: recipients, subject, the HTML body and the attached invitation.
struct InvitationMail: Identifiable {
  let id = UUID()
  let subject: String
  let invitation: OwnMeetingInvitation
}

private struct InvitationShare: Identifiable {
  let id = UUID()
  let items: [Any]
}

/// Mail's compose sheet with the invitation attached as `text/calendar`.
private struct MailComposer: UIViewControllerRepresentable {
  let mail: InvitationMail

  func makeCoordinator() -> Coordinator { Coordinator() }

  func makeUIViewController(context: Context) -> MFMailComposeViewController {
    let composer = MFMailComposeViewController()
    composer.mailComposeDelegate = context.coordinator
    composer.setToRecipients(mail.invitation.recipients)
    composer.setSubject(mail.subject)
    composer.setMessageBody(mail.invitation.html, isHTML: true)
    composer.addAttachmentData(
      Data(mail.invitation.ics.utf8), mimeType: mail.invitation.mediaType, fileName: mail.invitation.fileName)
    return composer
  }

  func updateUIViewController(_ controller: MFMailComposeViewController, context: Context) {}

  /// Closes the composer once the user sent, saved or dropped the mail. The delegate is called
  /// from UIKit outside the main actor's isolation as Swift sees it, so it hops there.
  final class Coordinator: NSObject, MFMailComposeViewControllerDelegate {
    nonisolated func mailComposeController(
      _ controller: MFMailComposeViewController, didFinishWith result: MFMailComposeResult, error: (any Error)?
    ) {
      // UIKit calls its delegates on the main thread.
      MainActor.assumeIsolated { controller.dismiss(animated: true) }
    }
  }
}

/// The share sheet with the invitation's file (and text).
private struct InvitationActivityView: UIViewControllerRepresentable {
  let items: [Any]

  func makeUIViewController(context: Context) -> UIActivityViewController {
    UIActivityViewController(activityItems: items, applicationActivities: nil)
  }

  func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
