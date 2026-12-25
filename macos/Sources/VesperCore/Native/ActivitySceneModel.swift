import Foundation

/// Every activity a chat turn can show, by the kind names the shared catalogs use
/// (`protocol/activity-scenes/fixtures.json`). The artwork for each kind lives in
/// `vesper-client-scenes` (`artwork.json`), which the desktop and the companion both paint.
public enum ActivitySceneKind: String, CaseIterable, Sendable, Hashable, Codable {
    case thinking
    case nextStep = "next-step"
    case writingReply = "writing-reply"
    case connector
    case secret
    case wiki
    case tickets
    case ticketLookup = "ticket-lookup"
    case readingCode = "reading-code"
    case searchingCode = "searching-code"
    case writingCode = "writing-code"
    case tests
    case build
    case install
    case terminal
    case github
    case commit
    case push
    case pullRequest = "pull-request"
    case repoHistory = "repo-history"
    case web
    case webPage = "web-page"
    case video
    case image
    case imageView = "image-view"
    case canvas
    case canvasComment = "canvas-comment"
    case design
    case designView = "design-view"
    case playground
    case runs
    case workflow
    case memory
    case memorySave = "memory-save"
    case chatHistory = "chat-history"
    case repoSearch = "repo-search"
    case repoAttach = "repo-attach"
    case videoRender = "video-render"
    case audioRender = "audio-render"
    case finance
    case financeSort = "finance-sort"
    case persona
    case schedule
    case learning
    case research
    case space
    case savedLinks = "saved-links"
    case projects
    case library
    case inbox
    case chart
    case diagram
    case app
    case customApp = "custom-app"
    case database
    case http
    case pdf
    case subagent
    case choices
    /// A Code Mode `run_script` call fanning out to tools in parallel.
    case script
    /// Person-facing features that arrived after the web port (`rust/vesper-client/src/scenes/catalog/features.rs`).
    case mail
    case sheets
    case calendar
    case meeting
    case copilot
    case recall
    case warRoom = "war-room"
    case eval
    case reader
    case skills
    /// A command running in another machine: a VM, a container or a remote host (`ShellCommandActivity`).
    case machine
}
