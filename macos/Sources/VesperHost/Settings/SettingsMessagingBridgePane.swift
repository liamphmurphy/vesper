import SwiftUI
import VesperCore

struct SettingsMessagingBridgePane: View {
    let aux: SettingsContext

    @State private var config = ApiMessagingBridgeConfig(
        workspaceId: nil,
        enabled: false,
        transport: "imessage",
        allowlistedSenders: [],
        defaultSpaceId: nil,
        quietHoursEnabled: true,
        quietHoursStart: "22:00",
        quietHoursEnd: "07:00",
        coalesceWindowSec: 45,
        highRiskConfirm: true,
        updatedAt: nil
    )
    @State private var transports: [ApiMessagingBridgeTransportHealth] = []
    @State private var pendingTriage: [ApiMessagingBridgeTriageItem] = []
    @State private var spaces: [API.ChatSpace] = []

    @State private var newSender = ""
    @State private var loading = false
    @State private var saving = false
    @State private var testing = false
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    var body: some View {
        SettingsScrollContainer {
            SettingsPaneHeader(
                "Messaging Bridge",
                subtitle: "Self-only out-of-band alerts, mobile Needs You triage via short Crockford codes, and #space / @persona chat fallback."
            ) {
                HStack(spacing: 8) {
                    Button(testing ? "Sending…" : "Send Test Alert") {
                        Task { await sendTestAlert() }
                    }
                    .disabled(testing || !config.enabled || config.allowlistedSenders.isEmpty)

                    Button(saving ? "Saving…" : "Save") {
                        Task { await saveConfig() }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(saving)
                }
            }

            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundStyle(.red)
            } else if let statusMessage {
                Label(statusMessage, systemImage: "checkmark.circle.fill")
                    .font(.callout)
                    .foregroundStyle(.green)
            }

            SettingsCard(
                "Transport & Status",
                subtitle: "Choose the active bridge adapter. iMessage runs natively via Messages.app while your Mac is awake; Signal uses signal-cli JSON-RPC."
            ) {
                Toggle("Enable Messaging Bridge", isOn: $config.enabled)

                Picker("Active transport", selection: $config.transport) {
                    Text("iMessage · Mac Host (Apple / Watch)").tag("imessage")
                    Text("Signal · signal-cli JSON-RPC (E2EE)").tag("signal")
                }
                .pickerStyle(.segmented)

                if !transports.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(transports, id: \.name) { tr in
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(tr.available ? Color.green : Color.secondary.opacity(0.5))
                                    .frame(width: 8, height: 8)
                                Text(tr.name == "imessage" ? "iMessage" : "Signal")
                                    .font(.callout.weight(.medium))
                                Text(tr.status)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Color.primary.opacity(0.06), in: Capsule())
                                if let detail = tr.detail, !detail.isEmpty {
                                    Text(detail)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(2)
                                }
                                Spacer()
                            }
                        }
                    }
                    .padding(.top, 4)
                }
            }

            SettingsCard(
                "Strict Sender Allowlist",
                subtitle: "Only exact E.164 phone numbers, Apple IDs, or Signal UUIDs listed here can reach Vesper. Everything else is dropped silently before persistence or LLM invocation."
            ) {
                if config.allowlistedSenders.isEmpty {
                    Text("No allowlisted senders yet. Add your own phone number or Apple ID to enable inbound triage and outbound alerts.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(config.allowlistedSenders, id: \.self) { sender in
                            HStack {
                                Image(systemName: "checkmark.shield.fill")
                                    .foregroundStyle(.green)
                                    .font(.caption)
                                Text(sender)
                                    .font(.callout.monospaced())
                                Spacer()
                                Button {
                                    config.allowlistedSenders.removeAll { $0 == sender }
                                } label: {
                                    Image(systemName: "trash")
                                        .foregroundStyle(.secondary)
                                }
                                .buttonStyle(.plain)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 6))
                        }
                    }
                }

                HStack(spacing: 8) {
                    TextField("+15551234567 or you@icloud.com", text: $newSender)
                        .textFieldStyle(.roundedBorder)
                        .onSubmit { addSender() }
                    Button("Add") { addSender() }
                        .disabled(newSender.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }

            SettingsCard(
                "Routing, Quiet Hours & Safety",
                subtitle: "Commands (pending, approve <code>, confirm <code>, reject <code>, snooze <code> 1h) run deterministically with 0 LLM tokens. Free-form text routes to the default Space or leading #space / @persona prefixes."
            ) {
                Picker(
                    "Default Space for free-form messages",
                    selection: Binding(
                        get: { config.defaultSpaceId ?? "" },
                        set: { config.defaultSpaceId = $0.isEmpty ? nil : $0 }
                    )
                ) {
                    Text("None (require #space prefix)").tag("")
                    ForEach(spaces, id: \.id) { space in
                        Text(space.name).tag(space.id)
                    }
                }

                Divider()

                Toggle("Respect Quiet Hours", isOn: $config.quietHoursEnabled)
                if config.quietHoursEnabled {
                    HStack(spacing: 12) {
                        HStack(spacing: 6) {
                            Text("Start (HH:MM)")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                            TextField("22:00", text: $config.quietHoursStart)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 80)
                        }
                        HStack(spacing: 6) {
                            Text("End (HH:MM)")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                            TextField("07:00", text: $config.quietHoursEnd)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 80)
                        }
                        Spacer()
                    }
                }

                Stepper(value: $config.coalesceWindowSec, in: 10...300, step: 5) {
                    HStack {
                        Text("Burst coalescing window")
                        Spacer()
                        Text("\(config.coalesceWindowSec)s")
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                }

                Toggle(isOn: $config.highRiskConfirm) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Require 2-step CONFIRM <code> for high-risk actions")
                        Text("Pushes (request_push) and destructive deletes prompt for a second confirm reply before executing.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }

            SettingsCard(
                "Active Triage Codes",
                subtitle: "Open Needs You items currently addressable from your phone."
            ) {
                if pendingTriage.isEmpty {
                    Text("No open triage codes right now.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(pendingTriage, id: \.id) { item in
                            HStack(spacing: 10) {
                                Text(item.code)
                                    .font(.caption.weight(.bold).monospaced())
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 3)
                                    .background(Color.accentColor.opacity(0.16), in: RoundedRectangle(cornerRadius: 5))
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.title)
                                        .font(.callout.weight(.medium))
                                        .lineLimit(1)
                                    Text(item.itemKind)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Spacer()
                                if item.highRisk {
                                    Text("2-step confirm")
                                        .font(.caption2.weight(.semibold))
                                        .foregroundStyle(.orange)
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(Color.orange.opacity(0.14), in: Capsule())
                                }
                            }
                        }
                    }
                }
            }
        }
        .task { await loadAll() }
    }

    private func addSender() {
        let trimmed = newSender.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        if !config.allowlistedSenders.contains(trimmed) {
            config.allowlistedSenders.append(trimmed)
        }
        newSender = ""
    }

    private func loadAll() async {
        guard !loading else { return }
        loading = true
        defer { loading = false }
        errorMessage = nil
        guard let client = aux.client() else { return }
        do {
            async let cfgResp = apiMessagingBridgeGetConfig(config: client.rustSessionConfig, transport: client.asRustTransport())
            async let triageResp = apiMessagingBridgeListTriage(config: client.rustSessionConfig, transport: client.asRustTransport())
            let (loadedCfg, loadedTriage) = try await (cfgResp, triageResp)
            config = loadedCfg.config
            transports = loadedCfg.transports
            pendingTriage = loadedTriage
            if let listSpaces = try? await client.send(API.listChatSpaces()) {
                spaces = listSpaces.spaces
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func saveConfig() async {
        guard let client = aux.client() else { return }
        saving = true
        defer { saving = false }
        errorMessage = nil
        statusMessage = nil
        do {
            let resp = try await apiMessagingBridgeUpdateConfig(config: client.rustSessionConfig, transport: client.asRustTransport(), body: config)
            config = resp.config
            transports = resp.transports
            statusMessage = "Messaging Bridge settings saved."
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func sendTestAlert() async {
        guard let client = aux.client() else { return }
        testing = true
        defer { testing = false }
        errorMessage = nil
        statusMessage = nil
        do {
            let resp = try await apiMessagingBridgeSendTestAlert(config: client.rustSessionConfig, transport: client.asRustTransport())
            statusMessage = resp.sent ? "Test alert dispatched (\(resp.externalId ?? "ok"))." : "Test alert did not send."
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
