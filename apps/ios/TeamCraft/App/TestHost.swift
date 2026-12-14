import SwiftUI

/// Whether this process only hosts the unit tests (`TeamCraftTests`), #2699.
///
/// XCTest launches the full app to load the test bundle into it, and connects to it only once the
/// app has finished launching. The real launch (crash reports, MetricKit, PushKit and CallKit,
/// background tasks, the core and its store, the network monitor) is slow on a busy simulator and
/// talks to services a CI simulator may not have up yet; the runner then gives up before any test
/// runs. The unit tests build their own objects and need none of it, so the test host skips it.
///
/// UI tests (`TeamCraftUITests`) launch the app as a separate process without this variable, so
/// they still get the real app.
enum TestHost {
  /// XCTest sets this variable in the host app's environment when it injects a test bundle.
  static let isUnitTestHost = ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil
}

/// The app while it hosts the unit tests: one empty window (some tests need a window scene), no
/// app delegate, no model, no store, no network.
struct TestHostApp: App {
  var body: some Scene {
    WindowGroup {
      Color.clear
    }
  }
}
