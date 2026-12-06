import Foundation
import Observation
import UIKit
import UserNotifications
import VesperCore

/// Bridges UIApplication APNs callbacks into `PushNotificationManager`.
final class CompanionAppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        CompanionDiagnostics.collector.start()
        Task { @MainActor in
            PushNotificationManager.shared.installNotificationCenterDelegate()
        }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        let hex = CompanionPushLogic.hexToken(from: deviceToken)
        Task { @MainActor in
            PushNotificationManager.shared.didReceiveDeviceToken(hex)
        }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        let msg = error.localizedDescription
        Task { @MainActor in
            PushNotificationManager.shared.lastRegistrationError = msg
        }
    }
}

/// Manages APNs authorization, device-token syncing with the paired Mac, and
/// actionable Needs You notifications (Approve / Decline / inline Reply, mirrored
/// automatically to Apple Watch).
@MainActor
@Observable
final class PushNotificationManager: NSObject {
    static let shared = PushNotificationManager()

    private(set) var deviceTokenHex: String?
    private(set) var lastSyncedToken: String?
    var lastRegistrationError: String?

    private var delegateInstalled = false

    #if DEBUG
    private static let apnsEnvironment = "sandbox"
    #else
    private static let apnsEnvironment = "production"
    #endif

    func installNotificationCenterDelegate() {
        guard !delegateInstalled else { return }
        delegateInstalled = true
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        center.setNotificationCategories(Self.buildCategories())
    }

    /// Requests notification permission (once paired) and registers for APNs remote notifications.
    func requestAuthorizationAndRegister() async {
        installNotificationCenterDelegate()
        let center = UNUserNotificationCenter.current()
        do {
            let granted = try await center.requestAuthorization(options: [.alert, .badge, .sound])
            if granted {
                UIApplication.shared.registerForRemoteNotifications()
            }
        } catch {
            lastRegistrationError = error.localizedDescription
        }
    }

    func didReceiveDeviceToken(_ hex: String) {
        deviceTokenHex = hex
        lastRegistrationError = nil
        Task { await syncTokenIfReady(with: CompanionServices.connection) }
    }

    /// Clears the synced-token marker so re-pairing in the same app session
    /// immediately re-uploads the cached APNs device token.
    func resetSyncedTokens() {
        lastSyncedToken = nil
    }

    /// Uploads the current APNs device token to the paired Mac whenever connected.
    func syncTokenIfReady(with connection: CompanionConnectionManager) async {
        guard let token = deviceTokenHex, !token.isEmpty else { return }
        guard lastSyncedToken != token else { return }
        guard let client = connection.apiClient else { return }
        do {
            let call = CompanionPushLogic.registerTokenRequest(token: token, environment: Self.apnsEnvironment)
            try await client.send(call)
            lastSyncedToken = token
            lastRegistrationError = nil
        } catch {
            lastRegistrationError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private static func buildCategories() -> Set<UNNotificationCategory> {
        let approve = UNNotificationAction(
            identifier: CompanionPushAction.approve,
            title: "Approve",
            options: [.authenticationRequired]
        )
        let approvePush = UNNotificationAction(
            identifier: CompanionPushAction.approve,
            title: "Approve & Push",
            options: [.authenticationRequired]
        )
        let decline = UNNotificationAction(
            identifier: CompanionPushAction.decline,
            title: "Decline",
            options: [.destructive, .authenticationRequired]
        )
        let reply = UNTextInputNotificationAction(
            identifier: CompanionPushAction.reply,
            title: "Reply",
            options: [.authenticationRequired],
            textInputButtonTitle: "Send",
            textInputPlaceholder: "Reply to persona…"
        )

        let approvalCategory = UNNotificationCategory(
            identifier: CompanionPushCategory.approval,
            actions: [approve, decline],
            intentIdentifiers: [],
            options: []
        )
        let pushRequestCategory = UNNotificationCategory(
            identifier: CompanionPushCategory.pushRequest,
            actions: [approvePush, decline],
            intentIdentifiers: [],
            options: []
        )
        let questionCategory = UNNotificationCategory(
            identifier: CompanionPushCategory.question,
            actions: [reply],
            intentIdentifiers: [],
            options: []
        )
        let infoCategory = UNNotificationCategory(
            identifier: CompanionPushCategory.info,
            actions: [],
            intentIdentifiers: [],
            options: []
        )
        return [approvalCategory, pushRequestCategory, questionCategory, infoCategory]
    }
}

extension PushNotificationManager: UNUserNotificationCenterDelegate {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound, .badge]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        guard let payload = CompanionPushPayload(userInfo: response.notification.request.content.userInfo) else {
            return
        }
        let actionID = response.actionIdentifier
        let replyText = (response as? UNTextInputNotificationResponse)?.userText
        await handleAction(payload: payload, actionID: actionID, replyText: replyText)
    }

    private func handleAction(
        payload: CompanionPushPayload,
        actionID: String,
        replyText: String?
    ) async {
        if actionID == UNNotificationDefaultActionIdentifier {
            if let url = CompanionPushLogic.deepLinkURL(for: payload) {
                AppRouter.shared.open(url: url)
            }
            return
        }

        guard let call = CompanionPushLogic.actionRequest(
            for: payload,
            actionIdentifier: actionID,
            replyText: replyText
        ) else {
            return
        }

        let connection = CompanionServices.connection
        if connection.apiClient == nil {
            await connection.start()
        }
        guard let client = connection.apiClient else { return }
        _ = try? await client.send(call)
    }
}
