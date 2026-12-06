import SwiftUI
import VesperCore

/// Creates a Custom App from a starter template. Opened from the "New app" action in Home's sidebar.
struct NewCustomAppSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let initialTemplate: API.NewCustomApp.Template
    let onCreated: (API.CustomAppDetail) -> Void

    @State private var template: API.NewCustomApp.Template
    @State private var name = ""
    @State private var slug = ""
    @State private var slugTouched = false
    @State private var description = ""
    @State private var icon: String
    @State private var creating = false
    @State private var errorMessage: String?

    init(initialTemplate: API.NewCustomApp.Template, onCreated: @escaping (API.CustomAppDetail) -> Void) {
        self.initialTemplate = initialTemplate
        self.onCreated = onCreated
        _template = State(initialValue: initialTemplate)
        let defaultIcon = AppsHomeLogic.starters.first(where: { $0.template == initialTemplate })?.defaultIcon ?? "dashboard"
        _icon = State(initialValue: defaultIcon)
    }

    var body: some View {
        let p = theme.palette
        let effectiveSlug = slug.trimmingCharacters(in: .whitespacesAndNewlines)
        let slugError = effectiveSlug.isEmpty ? nil : AppsHomeLogic.validateSlug(effectiveSlug)
        let canSubmit = !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !effectiveSlug.isEmpty
            && slugError == nil
            && !creating

        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("New custom app")
                    .font(.headline)
                Spacer()
                Button { dismiss() } label: {
                    Image(systemName: "xmark")
                        .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Starter template").font(.caption).foregroundStyle(p.secondaryText)
                Picker("Starter template", selection: $template) {
                    ForEach(AppsHomeLogic.starters) { s in
                        Text(s.label).tag(s.template)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .onChange(of: template) { _, next in
                    if let spec = AppsHomeLogic.starters.first(where: { $0.template == next }) {
                        icon = spec.defaultIcon
                    }
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Name").font(.caption).foregroundStyle(p.secondaryText)
                TextField(
                    template == .ledger ? "Finance" : template == .tracker ? "Reading Tracker" : "My App",
                    text: $name
                )
                .textFieldStyle(.roundedBorder)
                .onChange(of: name) { _, next in
                    if !slugTouched {
                        slug = AppsHomeLogic.slugify(next)
                    }
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Slug").font(.caption).foregroundStyle(p.secondaryText)
                HStack(spacing: 4) {
                    Text("/apps/")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                    TextField("finance", text: $slug)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 12, design: .monospaced))
                        .onChange(of: slug) { _, next in
                            let lowered = next.lowercased()
                            if lowered != next { slug = lowered }
                        }
                        .onSubmit {
                            slugTouched = true
                        }
                }
                if let slugError {
                    Text(slugError)
                        .font(.caption)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                } else {
                    Text("URL path under /apps/ and space identifier.")
                        .font(.caption)
                        .foregroundStyle(p.tertiaryText)
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Description").font(.caption).foregroundStyle(p.secondaryText)
                TextField("Optional one-line summary of what this app tracks or does", text: $description)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Icon").font(.caption).foregroundStyle(p.secondaryText)
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 6), count: 6), spacing: 6) {
                    ForEach(AppsHomeLogic.icons, id: \.self) { ic in
                        let selected = icon == ic
                        Button {
                            icon = ic
                        } label: {
                            Image(systemName: SidebarIcons.symbolName(ic))
                                .font(.system(size: 14))
                                .foregroundStyle(selected ? p.accent : p.secondaryText)
                                .frame(maxWidth: .infinity, minHeight: 32)
                                .background(selected ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 6))
                                .overlay(RoundedRectangle(cornerRadius: 6).stroke(selected ? p.accent : p.border))
                        }
                        .buttonStyle(.plain)
                        .help(ic)
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                    .disabled(creating)
                Button(creating ? "Creating\u{2026}" : "Create app") {
                    create(effectiveSlug: effectiveSlug)
                }
                .buttonStyle(.borderedProminent)
                .disabled(!canSubmit)
            }
        }
        .padding(20)
        .frame(width: 480)
    }

    private func create(effectiveSlug: String) {
        creating = true
        errorMessage = nil
        let desc = description.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            defer { creating = false }
            do {
                let created = try await context.store.mutate(
                    API.createCustomApp(body: API.NewCustomApp(
                        description: desc.isEmpty ? nil : desc,
                        icon: icon,
                        name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                        slug: effectiveSlug,
                        template: template
                    )),
                    invalidating: QueryInvalidation(resources: ["custom-apps", "home"])
                )
                onCreated(created)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
