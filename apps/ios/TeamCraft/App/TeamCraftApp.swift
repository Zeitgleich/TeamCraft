import SwiftUI

/// The app's entry: the real app, or an empty one while it hosts the unit tests (#2699).
@main
enum AppEntry {
  @MainActor static func main() {
    if TestHost.isUnitTestHost {
      TestHostApp.main()
    } else {
      TeamCraftApp.main()
    }
  }
}

struct TeamCraftApp: App {
  @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
  @State private var model = AppModel.shared
  @State private var lock = AppLock()
  @State private var shield = ShieldWindow()
  @Environment(\.scenePhase) private var scenePhase

  var body: some Scene {
    WindowGroup {
      RootView()
        .environment(model)
        .environment(lock)
        .tint(Theme.accent)
        .task {
          updateShield(phase: scenePhase)
          // Voice takes left by a crash or a killed app are never sent; decoded copies go too (#204).
          VoiceFolders.clearAll()
          // A cold launch may never report a change of `scenePhase` to active (`onChange` below).
          model.loadWaitingShare()
          await model.bootstrap()
        }
        // Universal Links and `teamcraft://` alike; waits behind the app lock's shield and the sign-in.
        .onOpenURL { url in model.receiveAppLink(url) }
        .onChange(of: lock.isLocked) { _, isLocked in
          updateShield(phase: scenePhase)
          if isLocked {
            VoiceRecorder.shared.interrupt(.background)
            VoicePlayer.shared.yieldSound()
          }
        }
        // A call goes first: a recording stops (its take stays), a voice message pauses (#204).
        .onChange(of: model.calls.activeCall?.id) { _, maybeCall in
          if maybeCall != nil {
            VoiceRecorder.shared.interrupt(.call)
            VoicePlayer.shared.yieldSound()
          } else {
            // A call in the background kept the store open; now it can close (#2179).
            model.callEnded()
          }
        }
        .onChange(of: scenePhase) { _, phase in
          switch phase {
          case .active:
            lock.didBecomeActive()
            VoicePlayer.shared.appCameBack()
            // The share extension may have left something, while the app slept or wasn't running.
            model.loadWaitingShare()
            model.reportActivity(.foreground)
            // Back from the background: the network may be another one than when the app left
            // (Android reports this the same way); the gateway checks at once, and what was
            // measured of the old link is dropped (#1969).
            model.networkChanged()
          case .background:
            // First, before anything else runs: the background time for pending sends (#158),
            // ending with the store closed for the suspension (#2179).
            model.sceneWillEnterBackground()
            // A voice message plays on, unless app lock is on (#204).
            VoiceRecorder.shared.interrupt(.background)
            VoicePlayer.shared.appLeft(isAppLockOn: lock.isEnabled)
            lock.didEnterBackground()
            model.reportActivity(.background)
          default: break
          }
          updateShield(phase: phase)
          if phase == .active {
            Task { await model.sceneBecameActive() }
          }
        }
    }
  }

  /// The lock screen while locked; otherwise the cover while not active, when wanted.
  private func updateShield(phase: ScenePhase) {
    if lock.isLocked {
      shield.show(.lock, lock: lock)
    } else if lock.isCoverWanted && phase != .active {
      shield.show(.cover, lock: lock)
    } else {
      shield.show(nil, lock: lock)
    }
  }
}
