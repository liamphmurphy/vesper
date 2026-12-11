import XCTest
@testable import VesperCore

final class WorkflowRunPresentationTests: XCTestCase {
    private func sampleGraph() -> API.WorkflowGraph {
        let nodes: [API.WorkflowNode] = [
            API.WorkflowNode(config: .init(), id: "lib", title: "Save to Library", type: .library, x: 400, y: 0),
            API.WorkflowNode(
                config: .init(maxAttempts: 3, prompt: "Review the map", requiresCheck: "chk", retryFrom: "render", show: ["prompt", "render"]),
                id: "gate",
                title: "Approval Gate",
                type: .gate,
                x: 300,
                y: 0
            ),
            API.WorkflowNode(config: .init(check: true), id: "chk", title: "Orthographic Grid Check", type: .agent, x: 250, y: 80),
            API.WorkflowNode(config: .init(images: true), id: "render", title: "Render Map", type: .agent, x: 200, y: 0),
            API.WorkflowNode(config: .init(), id: "prompt", title: "Draft Prompt", type: .agent, x: 100, y: 0),
            API.WorkflowNode(config: .init(), id: "in", title: "Input", type: .trigger, x: 0, y: 0),
        ]
        let edges: [API.WorkflowEdge] = [
            API.WorkflowEdge(condition: nil, from: "in", label: nil, to: "prompt"),
            API.WorkflowEdge(condition: nil, from: "prompt", label: nil, to: "render"),
            API.WorkflowEdge(condition: nil, from: "render", label: nil, to: "chk"),
            API.WorkflowEdge(condition: nil, from: "render", label: nil, to: "gate"),
            API.WorkflowEdge(condition: nil, from: "chk", label: nil, to: "gate"),
            API.WorkflowEdge(condition: nil, from: "gate", label: nil, to: "lib"),
        ]
        return API.WorkflowGraph(edges: edges, nodes: nodes)
    }

    private func sampleImage(id: String = "img-1", nodeId: String = "render", attempt: Int = 1) -> API.WorkflowImage {
        API.WorkflowImage(
            attempt: attempt,
            contentType: "image/png",
            createdAt: "2026-12-11T17:10:00Z",
            filename: "tavern-cellar-v\(attempt).png",
            id: id,
            nodeId: nodeId,
            sizeBytes: 2_400_000
        )
    }

    private func makeRun(
        id: String = "run-1",
        state: API.WorkflowRun.State = .waiting,
        messageId: String? = "msg-1",
        steps: [API.WorkflowStep],
        images: [API.WorkflowImage] = []
    ) -> API.WorkflowRun {
        API.WorkflowRun(
            chatId: "chat-1",
            checkAttempts: [],
            createdAt: "2026-12-11T17:09:00Z",
            error: "",
            finishedAt: state == .done ? "2026-12-11T17:10:42Z" : nil,
            graph: sampleGraph(),
            id: id,
            images: images,
            input: "Tavern cellar battlemap",
            messageId: messageId,
            name: "2D Top-Down Battlemap Generator (16x24)",
            state: state,
            steps: steps,
            version: 3,
            workflowId: "wf-1"
        )
    }

    func testOrderedNodesFollowsTopologicalExecutionOrder() {
        let ordered = WorkflowsLogic.orderedNodes(in: sampleGraph())
        let ids = ordered.map(\.id)
        XCTAssertEqual(ids.first, "in")
        XCTAssertEqual(ids.last, "lib")
        XCTAssertLessThan(ids.firstIndex(of: "prompt")!, ids.firstIndex(of: "render")!)
        XCTAssertLessThan(ids.firstIndex(of: "render")!, ids.firstIndex(of: "gate")!)
        XCTAssertLessThan(ids.firstIndex(of: "chk")!, ids.firstIndex(of: "gate")!)
        XCTAssertLessThan(ids.firstIndex(of: "gate")!, ids.firstIndex(of: "lib")!)
    }

    func testRunProgressComputesWaitingGateCheckVerdictNextActionAndArtifacts() {
        let img = sampleImage()
        let steps: [API.WorkflowStep] = [
            API.WorkflowStep(agentRunId: nil, attempt: 1, checkResult: "", createdAt: "2026-12-11T17:09:00Z", decision: "", finishedAt: "2026-12-11T17:09:01Z", images: nil, nodeId: "in", note: "", output: "input", state: .done),
            API.WorkflowStep(agentRunId: nil, attempt: 1, checkResult: "", createdAt: "2026-12-11T17:09:01Z", decision: "", finishedAt: "2026-12-11T17:09:13Z", images: nil, nodeId: "prompt", note: "", output: "prompt text", state: .done),
            API.WorkflowStep(agentRunId: nil, attempt: 1, checkResult: "", createdAt: "2026-12-11T17:09:13Z", decision: "", finishedAt: "2026-12-11T17:09:54Z", images: [img], nodeId: "render", note: "", output: "rendered cellar", state: .done),
            API.WorkflowStep(agentRunId: nil, attempt: 1, checkResult: "passed", createdAt: "2026-12-11T17:09:54Z", decision: "", finishedAt: "2026-12-11T17:09:59Z", images: [img], nodeId: "chk", note: "", output: "grid ok", state: .done),
            API.WorkflowStep(agentRunId: nil, attempt: 1, checkResult: "", createdAt: "2026-12-11T17:09:59Z", decision: "", finishedAt: nil, images: [img], nodeId: "gate", note: "", output: "", state: .waiting),
        ]
        let run = makeRun(state: .waiting, steps: steps, images: [img])
        let progress = WorkflowsLogic.runProgress(for: run)

        XCTAssertEqual(progress.completedCount, 4)
        XCTAssertEqual(progress.totalCount, 6)
        XCTAssertEqual(progress.currentStepNumber, 5)
        XCTAssertEqual(progress.waitingGateNode?.id, "gate")
        XCTAssertEqual(progress.nextOnApproveTitle, "Save to Library")
        XCTAssertTrue(progress.nextOnApproveIsSave)
        XCTAssertEqual(progress.retryTargetTitle, "Render Map")
        XCTAssertEqual(progress.passedGateCheckTitle, "Orthographic Grid Check")
        XCTAssertNil(progress.failedGateCheck)

        let gateImgs = WorkflowsLogic.gateImages(run: run, gate: progress.waitingGateNode!, step: progress.waitingGateStep!)
        XCTAssertEqual(gateImgs.map(\.id), ["img-1"])
        XCTAssertEqual(WorkflowsLogic.imageCountByNodeId(for: run)["render"], 1)
        XCTAssertEqual(WorkflowsLogic.artifactLibraryStatus(run: run).label, "Saves on approval")
    }

    func testBannerRunPrefersWaitingOverRunningAndIgnoresSettled() {
        let running = makeRun(id: "r1", state: .running, steps: [])
        let waiting = makeRun(id: "r2", state: .waiting, steps: [])
        let done = makeRun(id: "r3", state: .done, steps: [])

        XCTAssertEqual(WorkflowsLogic.bannerRun(in: [running, waiting, done])?.id, "r2")
        XCTAssertEqual(WorkflowsLogic.bannerRun(in: [running, done])?.id, "r1")
        XCTAssertNil(WorkflowsLogic.bannerRun(in: [done]))
    }

    func testUnanchoredRunsSurfacesSlashWorkflowRunsWithoutMessageId() {
        let anchored = makeRun(id: "r1", state: .done, messageId: "m1", steps: [])
        let slashRun = makeRun(id: "r2", state: .waiting, messageId: nil, steps: [])

        let unanchored = WorkflowsLogic.unanchoredRuns(in: [anchored, slashRun], anchoredRunIds: ["r1"])
        XCTAssertEqual(unanchored.map(\.id), ["r2"])
    }

    func testWorkflowRunNavModelIncludesArtifactsSectionAndSelectAction() {
        let img = sampleImage()
        let run = makeRun(state: .waiting, steps: [], images: [img])
        let nav = WorkflowsLogic.buildWorkflowRunNavModel(run: run, selectedNodeId: nil, selectedArtifactId: img.id)

        let artifactsSection = nav.sections.first(where: { $0.id == "artifacts" })
        XCTAssertNotNil(artifactsSection)
        XCTAssertEqual(artifactsSection?.items.count, 1)
        XCTAssertEqual(nav.selectedId, "\(WorkflowsLogic.runArtifactPrefix)\(img.id)")

        let cmd = NativeCommand.navActivate(navId: WorkflowsLogic.workflowRunNavId, itemId: "\(WorkflowsLogic.runArtifactPrefix)\(img.id)", href: nil)
        XCTAssertEqual(WorkflowsLogic.workflowRunNavAction(for: cmd), .selectArtifact(img.id))
    }

    func testImageContentPathEscapesIdsAndFormatsElapsed() {
        XCTAssertEqual(
            WorkflowsLogic.imageContentPath(runId: "r-1", imageId: "i-2"),
            "/api/v1/workflow-runs/r-1/images/i-2/content"
        )
        XCTAssertEqual(WorkflowsLogic.formatElapsed(42), "0:42")
        XCTAssertEqual(WorkflowsLogic.formatElapsed(135), "2:15")
        XCTAssertEqual(WorkflowsLogic.formatElapsed(3840), "1h 04m")
    }
}
