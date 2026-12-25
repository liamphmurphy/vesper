@preconcurrency import AVFoundation
import AuthenticationServices
import SwiftUI
import UIKit
import VesperCore

/// Connects this iPhone to a Vesper server on its own: type the server's
/// address and approve the device in the browser. Pairing by QR code is kept
/// under "Other ways to connect" for the Mac app's built-in server, which shows
/// one in its settings.
struct PairingView: View {
    let connection: CompanionConnectionManager

    @AppStorage("companion.lastServerAddress") private var serverAddress = ""
    @State private var showScanner = false
    @State private var manualURI = ""
    @State private var pairing = false
    @State private var pairingWithCode = false
    @State private var showOtherWays = false
    @State private var awaitingApproval = false
    @State private var errorMessage: String?
    @State private var signInTask: Task<Void, Never>?
    @State private var approvalBrowser = ApprovalBrowser()

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 24) {
                    VStack(spacing: 10) {
                        Image(systemName: "server.rack")
                            .font(.system(size: 52))
                            .foregroundStyle(.tint)
                        Text("Connect to Vesper")
                            .font(.title2.bold())
                            .multilineTextAlignment(.center)
                        Text("Enter your Vesper server's address. You'll approve this iPhone in the browser with your passkey.")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                    }
                    .padding(.top, 24)

                    VStack(alignment: .leading, spacing: 10) {
                        Text("Server address")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(.secondary)
                        TextField("vesper.example.ts.net", text: $serverAddress)
                            .keyboardType(.URL)
                            .textContentType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .submitLabel(.go)
                            .onSubmit(startSignIn)
                            .padding(10)
                            .background(.secondary.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))
                            .disabled(pairing)
                        Button(action: startSignIn) {
                            Group {
                                if pairing && !awaitingApproval && !pairingWithCode {
                                    ProgressView()
                                } else {
                                    Text("Sign In")
                                }
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 6)
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                        .disabled(pairing || serverAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }

                    if awaitingApproval {
                        VStack(spacing: 8) {
                            ProgressView()
                            Text("Waiting for you to approve this iPhone in the browser…")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .multilineTextAlignment(.center)
                            Button("Cancel", role: .cancel) { signInTask?.cancel() }
                        }
                    }

                    if let errorMessage = errorMessage ?? connection.lastError {
                        Text(errorMessage)
                            .font(.callout)
                            .foregroundStyle(.red)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal)
                    }

                    DisclosureGroup("Other ways to connect", isExpanded: $showOtherWays) {
                        VStack(alignment: .leading, spacing: 12) {
                            Text("Using the Vesper Mac app on the same Wi-Fi? On the Mac, open Settings → iPhone Companion → Pair iPhone, then scan the code it shows.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            Button {
                                showScanner = true
                            } label: {
                                Group {
                                    if pairingWithCode {
                                        ProgressView()
                                    } else {
                                        Label("Scan Pairing QR Code", systemImage: "qrcode.viewfinder")
                                    }
                                }
                                .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.bordered)
                            .disabled(pairing)

                            Text("Or paste the pairing link from that window:")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                            TextField("vesper-pair://v1?data=…", text: $manualURI, axis: .vertical)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .font(.system(.caption, design: .monospaced))
                                .padding(10)
                                .background(.secondary.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))
                            Button {
                                Task { await performPair(uri: manualURI) }
                            } label: {
                                Text("Connect").frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.bordered)
                            .disabled(pairing || manualURI.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        }
                        .padding(.top, 8)
                    }
                    .font(.subheadline)
                    .padding(.top, 8)
                }
                .padding()
            }
            .duskScreen()
            .navigationTitle("Vesper")
            .onChange(of: AppRouter.shared.pendingPairingURI, initial: true) { _, uri in
                guard let uri, !pairing else { return }
                AppRouter.shared.pendingPairingURI = nil
                manualURI = uri
                showOtherWays = true
                Task { await performPair(uri: uri) }
            }
            .sheet(isPresented: $showScanner) {
                QRScannerSheet { scanned in
                    showScanner = false
                    manualURI = scanned
                    Task { await performPair(uri: scanned) }
                }
            }
            .onDisappear {
                signInTask?.cancel()
                approvalBrowser.close()
            }
        }
    }

    private func startSignIn() {
        guard !pairing else { return }
        let address = serverAddress
        errorMessage = nil
        pairing = true
        approvalBrowser.onClosed = {
            // Closing the sheet right after approving shouldn't lose the
            // token: give the next poll a moment before giving up.
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(3))
                signInTask?.cancel()
            }
        }
        signInTask = Task {
            defer {
                pairing = false
                awaitingApproval = false
                signInTask = nil
                approvalBrowser.close()
            }
            do {
                try await connection.signIn(serverAddress: address, deviceName: UIDevice.current.name) { verifyURL in
                    awaitingApproval = true
                    approvalBrowser.open(verifyURL)
                }
            } catch is CancellationError {
                // Cancelled from the sheet or the Cancel button: nothing to report.
            } catch let err as CompanionPairingError {
                errorMessage = err.userMessage
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    private func performPair(uri: String) async {
        pairing = true
        pairingWithCode = true
        errorMessage = nil
        defer {
            pairing = false
            pairingWithCode = false
        }
        let deviceName = UIDevice.current.name
        do {
            try await connection.pair(uri: uri, deviceName: deviceName)
        } catch let err as CompanionPairingError {
            errorMessage = err.userMessage
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

/// Shows the server's approval page in an in-app Safari sheet that shares
/// Safari's sign-in, so an existing passkey session carries over. The page
/// navigates to `vesper://` once approved, which closes the sheet.
@MainActor
private final class ApprovalBrowser: NSObject, ASWebAuthenticationPresentationContextProviding {
    /// Called when the person closes the sheet without the page handing back.
    var onClosed: (() -> Void)?
    private var session: ASWebAuthenticationSession?
    private var anchor: ASPresentationAnchor?

    func open(_ url: URL) {
        close()
        // Resolved now, while the sign-in screen is on screen; without a
        // window there is nothing to present over, so the sign-in is abandoned.
        guard let anchor = Self.currentWindow() else {
            onClosed?()
            return
        }
        self.anchor = anchor
        let session = ASWebAuthenticationSession(
            url: url,
            callback: .customScheme(CompanionConnectionManager.signInCallbackScheme)
        ) { [weak self] _, error in
            Task { @MainActor in
                guard let self else { return }
                self.session = nil
                if let error = error as? ASWebAuthenticationSessionError, error.code == .canceledLogin {
                    self.onClosed?()
                }
            }
        }
        session.presentationContextProvider = self
        session.prefersEphemeralWebBrowserSession = false
        self.session = session
        session.start()
    }

    func close() {
        session?.cancel()
        session = nil
    }

    private static func currentWindow() -> UIWindow? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let windows = scenes.flatMap(\.windows)
        return windows.first(where: \.isKeyWindow) ?? windows.first
    }

    nonisolated func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            // Every session is started by `open`, after it has kept a window.
            anchor ?? Self.currentWindow()!
        }
    }
}

private struct QRScannerSheet: View {
    let onCode: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ZStack {
                QRScannerRepresentable(onCode: onCode)
                    .ignoresSafeArea()
                RoundedRectangle(cornerRadius: 20)
                    .strokeBorder(.white.opacity(0.85), lineWidth: 3)
                    .frame(width: 240, height: 240)
            }
            .duskScreen()
            .navigationTitle("Scan Pairing QR")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
    }
}

private struct QRScannerRepresentable: UIViewControllerRepresentable {
    let onCode: (String) -> Void

    func makeUIViewController(context: Context) -> QRScannerViewController {
        let vc = QRScannerViewController()
        vc.onCode = onCode
        return vc
    }

    func updateUIViewController(_ uiViewController: QRScannerViewController, context: Context) {}
}

private final class QRScannerViewController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: ((String) -> Void)?
    private let session = AVCaptureSession()
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var didEmit = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        guard let device = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: device),
              session.canAddInput(input)
        else {
            showUnavailableLabel()
            return
        }
        session.addInput(input)

        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else {
            showUnavailableLabel()
            return
        }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        output.metadataObjectTypes = [.qr]

        let preview = AVCaptureVideoPreviewLayer(session: session)
        preview.videoGravity = .resizeAspectFill
        preview.frame = view.layer.bounds
        view.layer.addSublayer(preview)
        self.previewLayer = preview

        let captureSession = session
        DispatchQueue.global(qos: .userInitiated).async {
            captureSession.startRunning()
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = view.layer.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        let captureSession = session
        DispatchQueue.global(qos: .userInitiated).async {
            if captureSession.isRunning { captureSession.stopRunning() }
        }
    }

    nonisolated func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard let obj = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              let value = obj.stringValue,
              value.lowercased().hasPrefix("vesper-pair://")
        else { return }
        Task { @MainActor [weak self] in
            guard let self, !self.didEmit else { return }
            self.didEmit = true
            self.session.stopRunning()
            self.onCode?(value)
        }
    }

    private func showUnavailableLabel() {
        let label = UILabel()
        label.text = "Camera unavailable.\nSign in with the server address or paste the pairing link instead."
        label.textColor = .white
        label.numberOfLines = 0
        label.textAlignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 24),
            label.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -24),
        ])
    }
}
