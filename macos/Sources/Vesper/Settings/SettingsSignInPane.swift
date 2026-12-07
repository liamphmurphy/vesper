import SwiftUI
import VesperCore

struct SettingsSignInPane: View {
    let aux: AuxWindows

    @State private var status: OwnerAuthStatus?
    @State private var loading = false
    @State private var loadError: String?
    @State private var loginText = ""
    @State private var passwordText = ""
    @State private var confirmText = ""
    @State private var fieldError: (field: OwnerAuthField?, message: String)?
    @State private var submitting = false
    @State private var savedNotice: String?

    var body: some View {
        SettingsScrollContainer {
            SettingsPaneHeader(
                "Sign-in",
                subtitle: "Owner username and password for signing in to Vesper from another browser or device."
            )

            if loading && status == nil {
                SettingsCard {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Checking sign-in status…").foregroundStyle(.secondary)
                    }
                }
            } else if let loadError, status == nil {
                SettingsBanner(tone: .blocked, title: "Couldn't load sign-in status", message: loadError) {
                    Button("Retry") { Task { await refresh() } }
                }
            } else if let status {
                SettingsCard("Status") {
                    HStack(spacing: 8) {
                        SettingsBadge(
                            label: status.passwordSet ? "Password is set" : "No password set",
                            tone: status.passwordSet ? .done : .neutral
                        )
                        SettingsBadge(
                            label: status.claimed ? "Claimed" : "Unclaimed",
                            tone: status.claimed ? .done : .human
                        )
                        Spacer()
                        Button("Refresh") { Task { await refresh() } }
                    }
                    if let login = status.login {
                        LabeledContent("Username") {
                            Text(login).font(.callout.monospaced()).textSelection(.enabled)
                        }
                    }
                    Text(status.passwordSet
                         ? "Other browsers sign in at /sign-in with your owner username and password."
                         : "Set an owner username and password below so another browser can sign in.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                SettingsCard(status.passwordSet ? "Change username & password" : "Set owner password") {
                    if let savedNotice {
                        SettingsBanner(tone: .done, title: savedNotice)
                    }
                    VStack(alignment: .leading, spacing: 10) {
                        TextField("Username (letters, digits, . _ @ -)", text: $loginText)
                            .textFieldStyle(.roundedBorder)
                        if let err = fieldError, err.field == .login {
                            Text(err.message).font(.caption).foregroundStyle(.red)
                        }
                        SecureField(status.passwordSet ? "New password (8 to 256 characters)" : "Password (8 to 256 characters)", text: $passwordText)
                            .textFieldStyle(.roundedBorder)
                        if let err = fieldError, err.field == .password {
                            Text(err.message).font(.caption).foregroundStyle(.red)
                        }
                        if status.passwordSet {
                            SecureField("Confirm new password", text: $confirmText)
                                .textFieldStyle(.roundedBorder)
                            if !confirmText.isEmpty, confirmText != passwordText, fieldError?.message == nil {
                                Text("Passwords don't match.").font(.caption).foregroundStyle(.red)
                            }
                        }
                        if let err = fieldError, err.field == nil {
                            Text(err.message).font(.caption).foregroundStyle(.red)
                        }
                        if status.passwordSet {
                            Text("Other signed-in browsers will be signed out.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                        HStack {
                            Spacer()
                            Button(submitting ? "Saving…" : (status.passwordSet ? "Change Password" : "Set Username & Password")) {
                                submit(change: status.passwordSet)
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(
                                submitting
                                    || loginText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                    || passwordText.isEmpty
                                    || (status.passwordSet && confirmText.isEmpty)
                            )
                        }
                    }
                }
            } else {
                SettingsCard {
                    Text("Start Vesper to configure owner sign-in.")
                        .foregroundStyle(.secondary)
                }
            }
        }
        .task { await refresh() }
    }

    private func refresh() async {
        guard let client = aux.client() else { return }
        loading = true
        loadError = nil
        defer { loading = false }
        do {
            let fetched = try await OwnerAuthAPI.status(using: client)
            status = fetched
            if loginText.isEmpty, let login = fetched.login { loginText = login }
        } catch {
            loadError = settingsErrorText(error)
        }
    }

    private func submit(change: Bool) {
        guard let client = aux.client() else { return }
        fieldError = nil
        savedNotice = nil
        if change, confirmText != passwordText {
            fieldError = (nil, "Passwords don't match.")
            return
        }
        submitting = true
        let login = loginText
        let pw = passwordText
        Task {
            defer { submitting = false }
            let result = change
                ? await OwnerAuthAPI.changePassword(login: login, password: pw, using: client)
                : await OwnerAuthAPI.setup(login: login, password: pw, using: client)
            switch result {
            case .success(let updated):
                status = updated
                passwordText = ""
                confirmText = ""
                if let login = updated.login { loginText = login }
                savedNotice = change
                    ? "Username and password updated. Other browsers were signed out."
                    : "Owner password saved."
            case .failure(let message, let field):
                fieldError = (field, message)
            }
        }
    }
}
