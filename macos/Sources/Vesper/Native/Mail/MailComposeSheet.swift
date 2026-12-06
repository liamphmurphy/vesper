import SwiftUI
import VesperCore

// MARK: - Compose / Reply Modal Sheet

struct MailReplySeed: Sendable, Equatable {
    var to: String
    var subject: String
    var inReplyTo: String
    var referencesHdr: String
    var threadFolder: String
    var threadUid: Int
}

struct MailComposeSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let seed: MailReplySeed?
    let onCreated: (MailDraft) -> Void

    @State private var toText = ""
    @State private var ccText = ""
    @State private var bccText = ""
    @State private var subject = ""
    @State private var bodyText = ""
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let isReply = seed != nil

        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(isReply ? "Reply Draft" : "Compose Email Draft")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            if let seed {
                HStack(spacing: 6) {
                    Image(systemName: "arrowshape.turn.up.left")
                        .foregroundStyle(p.accent)
                    Text("Replying in \(seed.threadFolder) #\(seed.threadUid)")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    if !seed.inReplyTo.isEmpty {
                        Text(seed.inReplyTo)
                            .vesperText(.mono, theme)
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 8) {
                sheetField("To", text: $toText, placeholder: "recipient@example.com")
                sheetField("Cc", text: $ccText, placeholder: "Optional Cc")
                sheetField("Bcc", text: $bccText, placeholder: "Optional Bcc")
                sheetField("Subject", text: $subject, placeholder: "Subject line")
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Message")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextEditor(text: $bodyText)
                    .font(.system(size: theme.pointSize(.body)))
                    .frame(minHeight: 180)
                    .scrollContentBackground(.hidden)
                    .padding(8)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            HStack {
                Text("Drafts are saved as Pending Approval so you can review before saving to IMAP or sending via SMTP.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button(saving ? "Creating\u{2026}" : "Create Draft") {
                    createDraft()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || MailComposeLogic.parseAddressList(toText).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 560)
        .background(p.background)
        .onAppear {
            if let seed {
                toText = seed.to
                subject = seed.subject
            }
        }
    }

    private func sheetField(_ label: String, text: Binding<String>, placeholder: String) -> some View {
        HStack(spacing: 10) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 52, alignment: .trailing)
            TextField(placeholder, text: text)
                .textFieldStyle(.roundedBorder)
        }
    }

    private func createDraft() {
        guard let client = context.store.client, !saving else { return }
        let toAddrs = MailComposeLogic.parseAddressList(toText)
        guard !toAddrs.isEmpty else {
            errorMessage = "At least one recipient is required."
            return
        }
        saving = true
        errorMessage = nil

        let input = MailDraftInput(
            to: toAddrs,
            cc: MailComposeLogic.parseAddressList(ccText),
            bcc: MailComposeLogic.parseAddressList(bccText),
            subject: subject.trimmingCharacters(in: .whitespacesAndNewlines),
            bodyText: bodyText,
            inReplyTo: seed?.inReplyTo ?? "",
            referencesHdr: seed?.referencesHdr ?? "",
            threadFolder: seed?.threadFolder ?? "",
            threadUid: seed?.threadUid ?? 0
        )

        Task {
            defer { saving = false }
            do {
                let created = try await client.send(MailComposeAPI.createDraft(input))
                context.showToast(
                    ToastItemModel(id: "mail.compose.created.\(created.id)", title: "Draft created", tone: .success)
                )
                onCreated(created)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
