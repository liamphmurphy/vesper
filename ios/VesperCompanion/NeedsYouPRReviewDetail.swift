import SwiftUI
import VesperCore

/// A persona-proposed pull request review: its verdict, body and the inline comments it would
/// post, with Approve & Submit (to GitHub) and Reject, as the PR Workbench's approval strip has.
struct NeedsYouPRReviewDetail: View {
    let store: NeedsYouStore
    let review: PRReviewRecord

    @State private var comments: [PRReviewCommentRecord] = []
    @State private var loadingComments = false
    @State private var commentsError: String?
    @State private var confirmSubmit = false
    @State private var submitHapticTick = 0
    @State private var rejectHapticTick = 0
    @Environment(\.openURL) private var openURL
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let busy = store.busy.contains(review.id)
        List {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    NeedsYouPill(text: enPrWbReviewEventLabel(event: review.draftEvent), tint: .orange)
                    Text(review.title.isEmpty ? "Pull request #\(review.prNumber)" : review.title)
                        .font(.headline)
                    Text("\(review.repoOwner)/\(review.repoName)#\(review.prNumber)")
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                }
                if let url = URL(string: review.prUrl), !review.prUrl.isEmpty {
                    Button {
                        openURL(url)
                    } label: {
                        Label("Open on GitHub", systemImage: "arrow.up.forward.square")
                    }
                }
            }
            if !review.draftBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Section("Review") {
                    Text(review.draftBody).textSelection(.enabled)
                }
            }
            Section {
                if loadingComments && comments.isEmpty {
                    ProgressView()
                } else if let commentsError {
                    Text(commentsError)
                        .font(.footnote)
                        .foregroundStyle(.red)
                } else if comments.isEmpty {
                    Text("No inline comments.")
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(comments) { comment in
                        VStack(alignment: .leading, spacing: 4) {
                            Text("\(comment.path):\(comment.line)")
                                .font(.caption.monospaced().weight(.semibold))
                                .foregroundStyle(.tint)
                            Text(comment.body)
                                .font(.callout)
                                .textSelection(.enabled)
                        }
                        .padding(.vertical, 2)
                    }
                }
            } header: {
                Text(comments.isEmpty ? "Inline Comments" : "Inline Comments (\(comments.count))")
            }
            Section {
                Button {
                    confirmSubmit = true
                } label: {
                    Label("Approve & Submit to GitHub", systemImage: "paperplane.fill").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(busy)
                .listRowBackground(Color.clear)
                Button(role: .destructive) {
                    Task {
                        if await store.rejectReview(review) {
                            rejectHapticTick += 1
                            dismiss()
                        }
                    }
                } label: {
                    Text("Reject").frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
                .disabled(busy)
                .listRowBackground(Color.clear)
            }
        }
        .duskScreen()
        .navigationTitle("PR Review")
        .navigationBarTitleDisplayMode(.inline)
        .confirmationDialog("Submit this review to GitHub?", isPresented: $confirmSubmit, titleVisibility: .visible) {
            Button("Submit Review") {
                Task {
                    if await store.submitReview(review) {
                        submitHapticTick += 1
                        dismiss()
                    }
                }
            }
        } message: {
            Text("It posts as you: \(enPrWbReviewEventLabel(event: review.draftEvent).lowercased()) with \(comments.count) inline comment\(comments.count == 1 ? "" : "s").")
        }
        .sensoryFeedback(.success, trigger: submitHapticTick)
        .sensoryFeedback(.warning, trigger: rejectHapticTick)
        .task(id: review.id) { await loadComments() }
    }

    /// The staged comments come with the PR's detail (`active_review.comments`), which reads
    /// GitHub, so they load after the review itself is on screen.
    private func loadComments() async {
        guard let client = store.client else { return }
        loadingComments = true
        defer { loadingComments = false }
        do {
            let detail = try await client.send(PRWorkbenchAPI.getPRDetail(owner: review.repoOwner, repo: review.repoName, number: review.prNumber))
            comments = CompanionNeedsYouLogic.stagedComments(detail.activeReview.comments, reviewId: review.id)
            commentsError = nil
        } catch {
            commentsError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
