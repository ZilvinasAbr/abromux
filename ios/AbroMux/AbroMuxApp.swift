import SwiftUI
import UIKit
import UserNotifications

@main
struct AbroMuxApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) var delegate
    @StateObject private var app = AppModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(app)
                .onAppear {
                    delegate.app = app
                    app.startAll()
                    Push.ask()
                }
                .onChange(of: phase) { _, p in app.setActive(p == .active) }
        }
    }
}

/// Notifications: the device token for the servers (`push.register`), and
/// a tapped notification opening its tab.
final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    weak var app: AppModel?
    private var pendingTap: [AnyHashable: Any]?

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        let hex = token.map { String(format: "%02x", $0) }.joined()
        Task { @MainActor in self.app?.pushToken = hex }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        print("abromux: push registration failed: \(error.localizedDescription)")
    }

    /// While the app is open: shown as a banner, unless it's the tab on screen.
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification) async
        -> UNNotificationPresentationOptions
    {
        let info = notification.request.content.userInfo
        let surface = info["surface"] as? String
        let shown = await MainActor.run { () -> Bool in
            guard let app = self.app, let p = app.place, let s = surface else { return false }
            return app.tabs[p.workspace] == s
        }
        return shown ? [] : [.banner, .sound, .list]
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let info = response.notification.request.content.userInfo
        await MainActor.run {
            if let app = self.app { app.openNotification(info) } else { self.pendingTap = info }
        }
    }
}

enum Push {
    /// Ask once for alerts; register for a device token when allowed.
    static func ask() {
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { ok, _ in
            guard ok else { return }
            DispatchQueue.main.async { UIApplication.shared.registerForRemoteNotifications() }
        }
    }
}
