import Foundation
import XCTest
@testable import VesperCore

final class CompanionPushLogicTests: XCTestCase {
    func testHexTokenEncoding() {
        let bytes = Data([0x00, 0x0a, 0xbc, 0xff])
        XCTAssertEqual(CompanionPushLogic.hexToken(from: bytes), "000abcff")
    }

    func testParsesVesperPayloadFromUserInfo() {
        let userInfo: [AnyHashable: Any] = [
            "aps": ["alert": ["title": "Approval needed"]],
            "vesper": [
                "item_id": "approval:11111111-1111-1111-1111-111111111111",
                "kind": "approval",
                "href": "/chat/22222222-2222-2222-2222-222222222222",
                "run_id": "33333333-3333-3333-3333-333333333333",
            ],
        ]
        let payload = CompanionPushPayload(userInfo: userInfo)
        XCTAssertEqual(payload?.itemID, "approval:11111111-1111-1111-1111-111111111111")
        XCTAssertEqual(payload?.kind, "approval")
        XCTAssertEqual(payload?.href, "/chat/22222222-2222-2222-2222-222222222222")
        XCTAssertEqual(payload?.runID, "33333333-3333-3333-3333-333333333333")
    }

    func testApprovalActionRoutesToApproveAndDeny() {
        let id = "11111111-1111-1111-1111-111111111111"
        let payload = CompanionPushPayload(itemID: "approval:\(id)", kind: "approval", href: "/inbox")

        let approve = CompanionPushLogic.actionRequest(for: payload, actionIdentifier: CompanionPushAction.approve)
        XCTAssertEqual(approve, APICall(method: "POST", path: "/api/v1/approvals/\(id)/approve", body: [:]))

        let decline = CompanionPushLogic.actionRequest(for: payload, actionIdentifier: CompanionPushAction.decline)
        XCTAssertEqual(decline, APICall(method: "POST", path: "/api/v1/approvals/\(id)/deny", body: [:]))
    }

    func testPushRequestActionRoutesToDecisionEndpoint() {
        let prID = "44444444-4444-4444-4444-444444444444"
        let payload = CompanionPushPayload(
            itemID: "push_request:\(prID)",
            kind: "push_request",
            href: "/chat/22222222-2222-2222-2222-222222222222",
            pushRequestID: prID
        )

        let approve = CompanionPushLogic.actionRequest(for: payload, actionIdentifier: CompanionPushAction.approve)
        XCTAssertEqual(
            approve,
            APICall(method: "POST", path: "/api/v1/push-requests/\(prID)/decision", body: ["decision": .string("approve")])
        )

        let decline = CompanionPushLogic.actionRequest(for: payload, actionIdentifier: CompanionPushAction.decline)
        XCTAssertEqual(
            decline,
            APICall(method: "POST", path: "/api/v1/push-requests/\(prID)/decision", body: ["decision": .string("decline")])
        )
    }

    func testQuestionInlineReplyPrependsMention() {
        let payload = CompanionPushPayload(
            itemID: "question:11111111-1111-1111-1111-111111111111",
            kind: "question",
            href: "/tickets/PAY-42",
            ticketKey: "PAY-42",
            agentHandle: "judy"
        )
        let call = CompanionPushLogic.actionRequest(
            for: payload,
            actionIdentifier: CompanionPushAction.reply,
            replyText: "Ship it!"
        )
        XCTAssertEqual(
            call,
            APICall(method: "POST", path: "/api/v1/tickets/PAY-42/comments", body: ["body_md": .string("@judy Ship it!")])
        )
        XCTAssertNil(CompanionPushLogic.actionRequest(for: payload, actionIdentifier: CompanionPushAction.reply, replyText: "   "))
    }

    func testDeepLinkMapping() {
        let chatID = "22222222-2222-2222-2222-222222222222"
        XCTAssertEqual(
            CompanionPushLogic.deepLinkURL(for: CompanionPushPayload(href: "/chat/\(chatID)?message=abc")),
            URL(string: "vesper://chat/\(chatID)")
        )
        XCTAssertEqual(
            CompanionPushLogic.deepLinkURL(for: CompanionPushPayload(href: "/runs/\(chatID)")),
            URL(string: "vesper://run/\(chatID)")
        )
        XCTAssertEqual(
            CompanionPushLogic.deepLinkURL(for: CompanionPushPayload(href: "/unknown")),
            URL(string: "vesper://inbox")
        )
    }
}
