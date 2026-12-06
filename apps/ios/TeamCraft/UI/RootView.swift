import SwiftUI

/// The top level: server entry, sign-in, enrollment or the chats, by the account's state.
struct RootView: View {
  @Environment(AppModel.self) private var model
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  /// The interface font the views were built with (#1494). A font chosen in Settings applies when
  /// Settings closes: the screens are built again, which a change underneath the open sheet would
  /// close.
  @State private var appliedFont = AppFont.current
  @State private var storeMoves = StoreMoves.shared

  var body: some View {
    ZStack {
      Theme.background.ignoresSafeArea()
      #if DEBUG
        if ChatListDemo.isOn {
          // Screenshots of the chat list with sample chats (#1786), whatever the account's state.
          ConversationListView(account: ChatListDemo.account)
        } else {
          phaseView
        }
      #else
        phaseView
      #endif
      // The animated mark while the core starts, handing over to whatever screen comes next (#463).
      LoadingMarkOverlay(isLoading: isStarting && !isDemo)
    }
    .font(.app(.body))
    .onReceive(NotificationCenter.default.publisher(for: AppFont.mayHaveChanged)) { _ in
      if AppFont.current != appliedFont { appliedFont = AppFont.current }
    }
    .overlay { if model.isBusy { BusyOverlay() } }
    .overlay(alignment: .top) {
      if let share = model.waitingShare, !isReady, !isStarting { ShareWaitingNotice(share: share) }
    }
    // The move of the local data to its new format, once after the update (store plan S4).
    .overlay(alignment: .bottom) {
      if let state = storeMoves.shown {
        StoreMoveNotice(state: state)
          .padding(.bottom, 72)
          .transition(.opacity)
      }
    }
    .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: storeMoves.shown != nil)
    .sheet(item: shareToPick) { share in SharePickerView(share: share) }
    // A share picked for a conversation in the extension opens that composer (#1037).
    .task(id: shareRoutingMoment) { await model.routeWaitingShare() }
    // "Hand over" on the lobby reminder after leaving a meeting's call from CallKit (#1859).
    .sheet(item: lobbyHandover) { request in LobbyHandoverSheet(request: request) }
    .alert(
      "share_other_account",
      isPresented: Binding(get: { model.isShareGoneForAccount }, set: { model.isShareGoneForAccount = $0 })
    ) {
      Button("done", role: .cancel) {}
    }
    // A queued action the server refused (delete a channel or space, …) is never silent (#2242).
    .alert(
      "entry_action_failed",
      isPresented: Binding(get: { model.maybeQueuedFailure != nil }, set: { _ in model.maybeQueuedFailure = nil })
    ) {
      Button("done", role: .cancel) {}
    } message: {
      if let failure = model.maybeQueuedFailure { Text(failure.message) }
    }
    .appLinkQuestions(model)
    .task(id: appLinkMoment) { await model.actOnAppLink() }
    // Every touch counts for presence; the core reports it at most every 30 s (issue #472).
    .background { InteractionObserver { model.reportActivity(.interaction) } }
    .fullScreenCover(item: callBinding) { call in
      CallScreen(call: call)
    }
  }

  /// Changes when a waiting link may get further: the start is over, or the account changed.
  private var appLinkMoment: String {
    switch model.phase {
    case .starting: "starting"
    case .ready: "ready \(model.currentServerOrigin ?? "")"
    default: "other \(model.currentServerOrigin ?? "")"
    }
  }

  /// The screen of the account's state.
  @ViewBuilder
  private var phaseView: some View {
    switch model.phase {
    case .starting:
      // The loading mark below stands in for this screen.
      EmptyView()
    case .needsServer(let address, let failure):
      ServerEntryView(address: address, failure: failure)
    case .confirmServer(let checked):
      ServerConfirmView(checked: checked)
    case .signedOut(let failure):
      SignInView(failure: failure)
    case .needsEnrollment(let hasExistingIdentity, let failure):
      EnrollmentView(hasExistingIdentity: hasExistingIdentity, failure: failure)
    case .linking(let progress):
      // A fresh attempt forgets an earlier "asked".
      LinkThisDeviceView(progress: progress).id(progress.attempt)
    case .recovering(let progress, let failure):
      OrgRecoveryView(progress: progress, failure: failure)
    case .ready(let account):
      ConversationListView(account: account)
        .id(appliedFont)
        // The call screen was put away: a bar at the top leads back to it (#2066).
        .safeAreaInset(edge: .top, spacing: 0) {
          if let call = model.calls.activeCall, model.calls.isMinimised {
            CallReturnBar(call: call).transition(Motion.slide(from: .top, reduceMotion))
          }
        }
        .animation(callBarAnimation, value: model.calls.isMinimised && model.calls.activeCall != nil)
        // A new device asks to be linked: a card on every signed-in device (docs/e2ee.md §5).
        .overlay(alignment: .top) { LinkPromptOverlay() }
        // The connection state, over every signed-in screen: one strip along the top edge.
        .overlay(alignment: .top) { ConnectionStripBar() }
    case .failed(let failure):
      FailureView(failure: failure)
    case .storeUnreadable(let problem, let failure):
      StoreRecoveryView(problem: problem, failure: failure)
    }
  }

  /// The chat list with sample chats, for screenshots (Debug builds only, `ChatListDemo`).
  private var isDemo: Bool {
    #if DEBUG
      ChatListDemo.isOn
    #else
      false
    #endif
  }

  private var isReady: Bool {
    if case .ready = model.phase { return true }
    return false
  }

  /// A waiting share opens its picker in the signed-in app; the lock's shield covers it until then.
  private var shareToPick: Binding<StagedShare?> {
    Binding(
      get: { isReady && model.waitingShare?.maybeConversationId == nil ? model.waitingShare : nil },
      set: { _ in })
  }

  /// When a share with a conversation picked in the extension is looked at again: once ready, and on
  /// every change (the conversations arrive with the first catch-up).
  private var shareRoutingMoment: String? {
    guard isReady, let share = model.waitingShare, let destination = share.maybeConversationId else { return nil }
    return "\(share.id)/\(destination)/\(model.changeCount)"
  }

  /// The handover choice, once the account is ready (the app lock is in front until then).
  private var lobbyHandover: Binding<LobbyHandoverRequest?> {
    Binding(
      get: { isReady ? model.maybeLobbyHandover : nil },
      set: { model.maybeLobbyHandover = $0 })
  }

  private var isStarting: Bool {
    if case .starting = model.phase { return true }
    return false
  }

  /// The call screen, unless it was put away (#2066); a dismissal by the system puts it away too,
  /// the call goes on.
  private var callBinding: Binding<ActiveCall?> {
    Binding(
      get: { model.calls.isMinimised ? nil : model.calls.activeCall },
      set: { if $0 == nil { model.calls.minimise() } })
  }

  private var callBarAnimation: Animation {
    Motion.spring(reduceMotion)
  }
}

struct FailureView: View {
  @Environment(AppModel.self) private var model
  let failure: AppFailure

  var body: some View {
    VStack(spacing: Theme.spacing) {
      Text(failure.message).multilineTextAlignment(.center)
      Button("retry") { Task { await model.retry() } }.buttonStyle(PrimaryButtonStyle())
    }
    .padding()
  }
}

struct BusyOverlay: View {
  var body: some View {
    ProgressView().padding(24).background(.regularMaterial).clipShape(RoundedRectangle(cornerRadius: Theme.radius))
  }
}
