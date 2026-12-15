// Private helper bundled with Vesper GPUI. No approval data or credentials
// cross the process boundary. The parent revalidates the request afterwards.
import Foundation
import LocalAuthentication

@main
struct ConfirmDesktopTool {
    static func main() async {
        let context = LAContext()
        do {
            let confirmed = try await context.evaluatePolicy(
                .deviceOwnerAuthentication,
                localizedReason: "Approve the desktop connector tool you reviewed in Vesper GPUI"
            )
            exit(confirmed ? 0 : 1)
        } catch {
            exit(1)
        }
    }
}
