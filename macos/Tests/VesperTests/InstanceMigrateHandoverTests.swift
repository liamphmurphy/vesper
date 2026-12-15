import Foundation
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("InstanceMigrateHandover")
struct InstanceMigrateHandoverTests {
    private func makeModel() -> InstanceMigrateWizardModel {
        let dataDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("handover-\(UUID().uuidString)", isDirectory: true)
        let app = AppModel(dataDirectory: dataDir, stack: StackController(dataDirectory: dataDir), devConnection: nil)
        app.openWindowsAutomatically = false
        return InstanceMigrateWizardModel(aux: app.aux)
    }

    @Test("Cutover needs a confirmed passphrase of the server's minimum length")
    func passphraseIsMandatoryAndConfirmed() {
        let model = makeModel()
        model.remoteURLText = "https://vesper.tailnet.ts.net"
        model.ownerLogin = "owner"
        model.ownerPassword = "pw"
        #expect(model.handoverPassphraseProblem != nil)
        #expect(!model.canStartCutover)

        model.handoverPassphrase = "short"
        model.handoverPassphraseConfirm = "short"
        #expect(model.handoverPassphraseProblem != nil)
        #expect(!model.canStartCutover)

        model.handoverPassphrase = "correct horse battery"
        model.handoverPassphraseConfirm = "correct horse batterx"
        #expect(model.handoverPassphraseProblem == "The passphrases don't match.")
        #expect(!model.canStartCutover)

        model.handoverPassphraseConfirm = "correct horse battery"
        #expect(model.handoverPassphraseProblem == nil)
        #expect(model.canStartCutover)
    }
}
