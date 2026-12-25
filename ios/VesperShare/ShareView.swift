import SwiftUI
import VesperCore

struct ShareView: View {
    @Bindable var model: ShareModel
    let onFinish: () -> Void
    let onCancel: () -> Void

    var body: some View {
        NavigationStack {
            Form {
                connectionSection
                previewSection

                Section("Action") {
                    ForEach(model.actions) { action in
                        Button {
                            model.action = action
                        } label: {
                            HStack(spacing: 12) {
                                Image(systemName: action.systemImage)
                                    .frame(width: 24)
                                    .foregroundStyle(.tint)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(action.title)
                                        .foregroundStyle(.primary)
                                    Text(action.detail)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Spacer()
                                if model.action == action {
                                    Image(systemName: "checkmark")
                                        .foregroundStyle(.tint)
                                }
                            }
                        }
                        .accessibilityAddTraits(model.action == action ? .isSelected : [])
                    }
                }

                actionFields

                if let error = model.errorMessage {
                    Section {
                        Text(error).foregroundStyle(.red)
                    }
                }
                if let success = model.successMessage {
                    Section {
                        Label(success, systemImage: "checkmark.circle.fill")
                            .foregroundStyle(.green)
                    }
                }
            }
            .navigationTitle("Vesper")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        model.disconnect()
                        onCancel()
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if model.working {
                        ProgressView()
                    } else {
                        Button(model.action.confirmLabel) {
                            Task {
                                if await model.submit() {
                                    // Long enough to read the confirmation before the sheet closes.
                                    try? await Task.sleep(for: .milliseconds(900))
                                    model.disconnect()
                                    onFinish()
                                }
                            }
                        }
                        .disabled(!model.canSubmit)
                    }
                }
            }
            .task { await model.connect() }
            .onDisappear { model.disconnect() }
        }
    }

    @ViewBuilder
    private var connectionSection: some View {
        switch model.connection {
        case .connecting:
            Section {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Connecting to your Vesper server…")
                        .foregroundStyle(.secondary)
                }
            }
        case .connected:
            EmptyView()
        case .failed(let message):
            Section {
                Label(message, systemImage: "moon.zzz.fill")
                Button("Try Again") {
                    Task { await model.connect() }
                }
            }
        }
    }

    @ViewBuilder
    private var previewSection: some View {
        if !model.images.isEmpty || model.skippedImages > 0 {
            Section {
                if !model.images.isEmpty {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            ForEach(model.images) { image in
                                if let thumb = image.thumbnail {
                                    Image(uiImage: thumb)
                                        .resizable()
                                        .scaledToFill()
                                        .frame(width: 84, height: 84)
                                        .clipShape(RoundedRectangle(cornerRadius: 8))
                                } else {
                                    RoundedRectangle(cornerRadius: 8)
                                        .fill(.secondary.opacity(0.15))
                                        .frame(width: 84, height: 84)
                                        .overlay(Image(systemName: "photo").foregroundStyle(.secondary))
                                }
                            }
                        }
                    }
                }
                if model.skippedImages > 0 {
                    Text(model.skippedImages == 1
                        ? "1 image couldn't be read and will be left out."
                        : "\(model.skippedImages) images couldn't be read and will be left out.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        if let url = model.content.urls.first, model.action != .saveLink {
            Section {
                Label(url.absoluteString, systemImage: "link")
                    .font(.callout)
                    .lineLimit(2)
                    .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder
    private var actionFields: some View {
        switch model.action {
        case .saveLink:
            Section("Link") {
                TextField("Title", text: $model.linkTitle)
                if let url = model.content.urls.first {
                    Text(url.absoluteString)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
                TextField("Why it's worth keeping (optional)", text: $model.linkComment, axis: .vertical)
                    .lineLimit(2...5)
            }
        case .captureNote:
            Section {
                TextEditor(text: $model.noteText)
                    .frame(minHeight: 140)
            } header: {
                Text("Note")
            } footer: {
                Text("The first line becomes the note's title.")
            }
        case .uploadImages:
            Section {
                Text(model.images.count == 1 ? "1 image, resized to at most 2048 px." : "\(model.images.count) images, each resized to at most 2048 px.")
                    .foregroundStyle(.secondary)
            }
        case .sendToChat:
            Section("Chat") {
                Picker("Send to", selection: $model.chatTarget) {
                    Section("New Chat") {
                        Text("Default persona").tag(ShareChatTarget.newChat(personaId: ""))
                        ForEach(model.personas, id: \.id) { persona in
                            Text(persona.name).tag(ShareChatTarget.newChat(personaId: persona.id))
                        }
                    }
                    if !model.recentChats.isEmpty {
                        Section("Recent Chats") {
                            ForEach(model.recentChats, id: \.id) { chat in
                                Text(chat.title.isEmpty ? "Untitled chat" : chat.title)
                                    .tag(ShareChatTarget.existing(chatId: chat.id))
                            }
                        }
                    }
                }
                .pickerStyle(.navigationLink)
            }
            Section {
                TextEditor(text: $model.chatMessage)
                    .frame(minHeight: 120)
            } header: {
                Text("Message")
            } footer: {
                if !model.images.isEmpty {
                    Text(model.images.count == 1 ? "The image is attached to the message." : "The \(model.images.count) images are attached to the message.")
                }
            }
        }
    }
}
