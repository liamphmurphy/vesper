import SwiftUI
import VesperCore

/// Hermes-style Runtime Health drawer (`vesper doctor` + Heartbeat Digest)
/// embedded inside the rail popover for one-click diagnostics and safe repairs.
struct RuntimeHealthContent: View {
    let services: SystemServices

    @State private var report: DoctorReport?
    @State private var lastDigest: HeartbeatDigest?
    @State private var loading = true
    @State private var repairingAction: String?
    @State private var statusBanner: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if loading && report == nil {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Running vesper doctor…")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 32)
            } else if let report {
                HStack(spacing: 8) {
                    statusDot(report.overall)
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Runtime Health: \(report.overall.uppercased())")
                            .font(.caption.weight(.semibold))
                        Text("\(report.hostOS) · \(report.goVersion)")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button {
                        Task { await refresh() }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                            .font(.caption)
                    }
                    .buttonStyle(.plain)
                    .help("Re-run vesper doctor checks")
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)

                if let statusBanner {
                    Text(statusBanner)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 12)
                        .padding(.bottom, 6)
                }

                Divider()

                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 6) {
                        ForEach(report.checks) { check in
                            checkRow(check)
                        }

                        if let digest = lastDigest {
                            VStack(alignment: .leading, spacing: 4) {
                                HStack {
                                    Label("Heartbeat Digest", systemImage: "waveform.path.ecg")
                                        .font(.caption.weight(.semibold))
                                    Spacer()
                                    Text("\(digest.urgencyScore)/\(digest.threshold)")
                                        .font(.caption2.monospacedDigit())
                                        .foregroundStyle(digest.interrupted ? Color.orange : .secondary)
                                }
                                Text(digest.summary)
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                            .padding(8)
                            .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 8))
                        }
                    }
                    .padding(10)
                }
                .frame(maxHeight: 360)
            } else {
                VStack(spacing: 8) {
                    Image(systemName: "stethoscope")
                        .font(.system(size: 24))
                        .foregroundStyle(.secondary)
                    Text("Could not reach local Vesper server")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Button("Retry") { Task { await refresh() } }
                        .controlSize(.small)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 32)
            }
        }
        .task {
            await refresh()
        }
    }

    private func checkRow(_ check: DoctorCheck) -> some View {
        HStack(alignment: .top, spacing: 8) {
            statusDot(check.status)
                .padding(.top, 4)
            VStack(alignment: .leading, spacing: 2) {
                Text(check.name)
                    .font(.caption.weight(.medium))
                Text(check.summary)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                if !check.detail.isEmpty {
                    Text(check.detail)
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                        .lineLimit(2)
                }
            }
            Spacer(minLength: 6)
            if let action = check.repairAction, !action.isEmpty {
                Button {
                    Task { await runRepair(action) }
                } label: {
                    if repairingAction == action {
                        ProgressView().controlSize(.mini)
                    } else {
                        Text(check.repairLabel ?? "Repair")
                            .font(.caption2.weight(.medium))
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
                .disabled(repairingAction != nil)
            }
        }
        .padding(8)
        .background(Color.primary.opacity(0.03), in: RoundedRectangle(cornerRadius: 8))
    }

    private func statusDot(_ status: String) -> some View {
        Circle()
            .fill(colorForStatus(status))
            .frame(width: 8, height: 8)
    }

    private func colorForStatus(_ status: String) -> Color {
        switch status.lowercased() {
        case "ok": return .green
        case "warn": return .orange
        default: return .red
        }
    }

    private func refresh() async {
        loading = true
        defer { loading = false }
        report = await services.fetchDoctorReport()
    }

    private func runRepair(_ action: String) async {
        repairingAction = action
        defer { repairingAction = nil }
        if action == "run_heartbeat" {
            lastDigest = await services.runHeartbeatCheck()
        }
        if let res = await services.runDoctorRepair(action: action) {
            report = res.report
            statusBanner = res.message
        }
    }
}
