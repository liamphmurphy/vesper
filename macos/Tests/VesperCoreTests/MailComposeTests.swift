import XCTest
@testable import VesperCore

final class MailComposeTests: XCTestCase {
    // MARK: - MailComposeLogic

    func testAddressListParsingAndFormatting() {
        let parsed = MailComposeLogic.parseAddressList(" Alice@Example.com, bob@example.com ; alice@example.com \n carol@example.com,  ")
        XCTAssertEqual(parsed, ["Alice@Example.com", "bob@example.com", "carol@example.com"])

        XCTAssertEqual(MailComposeLogic.parseAddressList("   , ; \n "), [])
        XCTAssertEqual(
            MailComposeLogic.formatAddressList([" alice@example.com ", "", "bob@example.com"]),
            "alice@example.com, bob@example.com"
        )
    }

    func testReplySubjectHandling() {
        XCTAssertEqual(MailComposeLogic.replySubject(for: "Quarterly Review"), "Re: Quarterly Review")
        XCTAssertEqual(MailComposeLogic.replySubject(for: "Re: Quarterly Review"), "Re: Quarterly Review")
        XCTAssertEqual(MailComposeLogic.replySubject(for: "re:   Quarterly Review "), "Re: Quarterly Review")
        XCTAssertEqual(MailComposeLogic.replySubject(for: "RE:Quarterly Review"), "Re: Quarterly Review")
        XCTAssertEqual(MailComposeLogic.replySubject(for: "   "), "Re: ")
        XCTAssertEqual(MailComposeLogic.replySubject(for: "Re:"), "Re: ")
    }

    func testAttachmentSizeFormatting() {
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(-10), "0 B")
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(0), "0 B")
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(840), "840 B")
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(1024), "1.0 KB")
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(1536), "1.5 KB")
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(2 * 1024 * 1024), "2.0 MB")
        XCTAssertEqual(MailComposeLogic.formatAttachmentSize(2 * 1024 * 1024 * 1024), "2.00 GB")
    }

    func testDraftStatusLabelsAndTones() {
        XCTAssertEqual(MailComposeLogic.draftStatusLabel("pending_approval"), "Pending Approval")
        XCTAssertEqual(MailComposeLogic.draftStatusTone("pending_approval"), "human")

        XCTAssertEqual(MailComposeLogic.draftStatusLabel("saved_to_imap"), "Saved to IMAP")
        XCTAssertEqual(MailComposeLogic.draftStatusTone("saved_to_imap"), "review")

        XCTAssertEqual(MailComposeLogic.draftStatusLabel("sent"), "Sent")
        XCTAssertEqual(MailComposeLogic.draftStatusTone("sent"), "done")

        XCTAssertEqual(MailComposeLogic.draftStatusLabel("rejected"), "Rejected")
        XCTAssertEqual(MailComposeLogic.draftStatusTone("rejected"), "blocked")

        XCTAssertEqual(MailComposeLogic.draftStatusLabel("custom_state"), "Custom State")
        XCTAssertEqual(MailComposeLogic.draftStatusTone("custom_state"), "neutral")
        XCTAssertEqual(MailComposeLogic.draftStatusLabel("  "), "Unknown")

        XCTAssertEqual(MailDraftStatus.pendingApproval.label, "Pending Approval")
        XCTAssertEqual(MailDraftStatus.sent.tone, "done")
    }

    // MARK: - Codable Round-Trips

    func testThreadViewCodableRoundTrip() throws {
        let json = """
        {
          "folder": "INBOX",
          "target_uid": 42,
          "subject": "Design Review",
          "messages": [
            {
              "uid": 41,
              "folder": "INBOX",
              "from": "Alice <alice@example.com>",
              "to": ["me@example.com"],
              "cc": ["team@example.com"],
              "subject": "Design Review",
              "date": "2026-11-29T18:00:00Z",
              "message_id": "<msg-41@example.com>",
              "in_reply_to": "",
              "references": [],
              "text_body": "Here is the updated deck.",
              "html_body": "<p>Here is the updated deck.</p>",
              "attachments": [
                {
                  "part_id": "2",
                  "filename": "deck.pdf",
                  "content_type": "application/pdf",
                  "size": 245760
                }
              ]
            },
            {
              "uid": 42,
              "folder": "INBOX",
              "from": "Bob <bob@example.com>",
              "subject": "Re: Design Review",
              "date": "2026-11-29T18:30:00Z",
              "message_id": "<msg-42@example.com>",
              "in_reply_to": "<msg-41@example.com>",
              "references": ["<msg-41@example.com>"],
              "text_body": "Looks great!"
            }
          ]
        }
        """.data(using: .utf8)!

        let decoded = try JSONDecoder().decode(MailThreadView.self, from: json)
        XCTAssertEqual(decoded.folder, "INBOX")
        XCTAssertEqual(decoded.targetUid, 42)
        XCTAssertEqual(decoded.subject, "Design Review")
        XCTAssertEqual(decoded.messages.count, 2)
        XCTAssertEqual(decoded.messages[0].attachments.count, 1)
        XCTAssertEqual(decoded.messages[0].attachments[0].partId, "2")
        XCTAssertEqual(decoded.messages[0].attachments[0].filename, "deck.pdf")
        XCTAssertEqual(decoded.messages[0].attachments[0].size, 245760)
        // Defensive defaults on second message where optional slices were omitted
        XCTAssertEqual(decoded.messages[1].to, [])
        XCTAssertEqual(decoded.messages[1].attachments, [])

        let encoded = try JSONEncoder().encode(decoded)
        let roundTripped = try JSONDecoder().decode(MailThreadView.self, from: encoded)
        XCTAssertEqual(roundTripped, decoded)
    }

    func testDraftAndSMTPConfigCodableRoundTrip() throws {
        let draftsJSON = """
        {
          "drafts": [
            {
              "id": "d-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "session_id": "sess-1",
              "persona_id": "pers-1",
              "to": ["alice@example.com"],
              "cc": ["cc@example.com"],
              "bcc": [],
              "subject": "Re: Design Review",
              "body_text": "Thanks Alice!",
              "in_reply_to": "<msg-41@example.com>",
              "references_hdr": "<msg-41@example.com>",
              "thread_folder": "INBOX",
              "thread_uid": 41,
              "status": "pending_approval",
              "reason": "Persona proposed a polite reply",
              "imap_draft_uid": 109,
              "sent_at": null,
              "created_at": "2026-11-29T19:00:00Z",
              "updated_at": "2026-11-29T19:01:00Z"
            },
            {
              "id": "d-minimal"
            }
          ]
        }
        """.data(using: .utf8)!

        let list = try JSONDecoder().decode(MailDraftsResponse.self, from: draftsJSON)
        XCTAssertEqual(list.drafts.count, 2)
        let first = list.drafts[0]
        XCTAssertEqual(first.id, "d-1")
        XCTAssertEqual(first.personaId, "pers-1")
        XCTAssertEqual(first.draftStatus, .pendingApproval)
        XCTAssertEqual(first.threadUid, 41)
        XCTAssertEqual(first.imapDraftUid, 109)
        XCTAssertNil(first.sentAt)

        // Defensive defaults on minimal payload
        let minimal = list.drafts[1]
        XCTAssertEqual(minimal.id, "d-minimal")
        XCTAssertEqual(minimal.to, [])
        XCTAssertEqual(minimal.draftStatus, .pendingApproval)

        let encodedDraft = try JSONEncoder().encode(first)
        let roundTrippedDraft = try JSONDecoder().decode(MailDraft.self, from: encodedDraft)
        XCTAssertEqual(roundTrippedDraft, first)

        let smtpJSON = """
        {
          "smtp_host": "smtp.mail.me.com",
          "smtp_port": 587,
          "effective_host": "smtp.mail.me.com",
          "effective_port": 587
        }
        """.data(using: .utf8)!
        let smtp = try JSONDecoder().decode(MailSMTPConfig.self, from: smtpJSON)
        XCTAssertEqual(smtp.smtpHost, "smtp.mail.me.com")
        XCTAssertEqual(smtp.effectivePort, 587)
        let smtpRT = try JSONDecoder().decode(MailSMTPConfig.self, from: try JSONEncoder().encode(smtp))
        XCTAssertEqual(smtpRT, smtp)
    }

    // MARK: - API Request Builders

    func testAPIRequestBuilders() throws {
        let readReq = MailComposeAPI.readThread(folder: "Low Priority", uid: 99)
        XCTAssertEqual(readReq.method, "GET")
        XCTAssertEqual(readReq.template, "/mail/messages/{folder}/{uid}")
        XCTAssertEqual(readReq.path, "/api/v1/mail/messages/Low%20Priority/99")

        let saveAtt = MailComposeAPI.saveAttachmentToLibrary(
            folder: "INBOX",
            uid: 12,
            partId: "1.2",
            title: "Invoice",
            detail: "Q4 receipt"
        )
        XCTAssertEqual(saveAtt.method, "POST")
        XCTAssertEqual(saveAtt.path, "/api/v1/mail/messages/INBOX/12/attachments/1.2/save")
        let (saveData, saveCT) = try XCTUnwrap(try saveAtt.body?.encode())
        XCTAssertEqual(saveCT, "application/json")
        let saveObj = try XCTUnwrap(JSONSerialization.jsonObject(with: saveData) as? [String: String])
        XCTAssertEqual(saveObj["title"], "Invoice")
        XCTAssertEqual(saveObj["detail"], "Q4 receipt")

        let getSMTP = MailComposeAPI.getSMTPConfig()
        XCTAssertEqual(getSMTP.method, "GET")
        XCTAssertEqual(getSMTP.path, "/api/v1/mail/smtp")

        let putSMTP = MailComposeAPI.updateSMTPConfig(smtpHost: "smtp.fastmail.com", smtpPort: 465)
        XCTAssertEqual(putSMTP.method, "PUT")
        XCTAssertEqual(putSMTP.path, "/api/v1/mail/smtp")
        let (smtpData, _) = try XCTUnwrap(try putSMTP.body?.encode())
        let smtpObj = try XCTUnwrap(JSONSerialization.jsonObject(with: smtpData) as? [String: Any])
        XCTAssertEqual(smtpObj["smtp_host"] as? String, "smtp.fastmail.com")
        XCTAssertEqual(smtpObj["smtp_port"] as? Int, 465)

        let listReq = MailComposeAPI.listDrafts(status: "pending_approval", limit: 25)
        XCTAssertEqual(listReq.method, "GET")
        XCTAssertEqual(listReq.path, "/api/v1/mail/drafts")
        XCTAssertTrue(listReq.query.contains(URLQueryItem(name: "status", value: "pending_approval")))
        XCTAssertTrue(listReq.query.contains(URLQueryItem(name: "limit", value: "25")))

        let draftInput = MailDraftInput(
            to: ["alice@example.com"],
            cc: ["bob@example.com"],
            subject: "Hello",
            bodyText: "Body",
            inReplyTo: "<id@example.com>",
            referencesHdr: "<id@example.com>",
            threadFolder: "INBOX",
            threadUid: 7
        )
        let createReq = MailComposeAPI.createDraft(draftInput)
        XCTAssertEqual(createReq.method, "POST")
        XCTAssertEqual(createReq.path, "/api/v1/mail/drafts")
        let (createData, _) = try XCTUnwrap(try createReq.body?.encode())
        let createObj = try XCTUnwrap(JSONSerialization.jsonObject(with: createData) as? [String: Any])
        XCTAssertEqual(createObj["body_text"] as? String, "Body")
        XCTAssertEqual(createObj["in_reply_to"] as? String, "<id@example.com>")
        XCTAssertEqual(createObj["thread_uid"] as? Int, 7)

        let updateReq = MailComposeAPI.updateDraft(id: "draft-1", draftInput)
        XCTAssertEqual(updateReq.method, "PATCH")
        XCTAssertEqual(updateReq.path, "/api/v1/mail/drafts/draft-1")

        let delReq = MailComposeAPI.deleteDraft(id: "draft-1")
        XCTAssertEqual(delReq.method, "DELETE")
        XCTAssertEqual(delReq.path, "/api/v1/mail/drafts/draft-1")
        XCTAssertEqual(try delReq.decoding.decode(Data()), APIEmpty())

        let approveReq = MailComposeAPI.approveDraft(id: "draft-1", mode: "imap_draft")
        XCTAssertEqual(approveReq.method, "POST")
        XCTAssertEqual(approveReq.path, "/api/v1/mail/drafts/draft-1/approve")
        let (approveData, _) = try XCTUnwrap(try approveReq.body?.encode())
        let approveObj = try XCTUnwrap(JSONSerialization.jsonObject(with: approveData) as? [String: String])
        XCTAssertEqual(approveObj["mode"], "imap_draft")

        let rejectReq = MailComposeAPI.rejectDraft(id: "draft-1", reason: "Not needed")
        XCTAssertEqual(rejectReq.method, "POST")
        XCTAssertEqual(rejectReq.path, "/api/v1/mail/drafts/draft-1/reject")
        let (rejectData, _) = try XCTUnwrap(try rejectReq.body?.encode())
        let rejectObj = try XCTUnwrap(JSONSerialization.jsonObject(with: rejectData) as? [String: String])
        XCTAssertEqual(rejectObj["reason"], "Not needed")

        let baseURL = try XCTUnwrap(URL(string: "http://127.0.0.1:8080"))
        let dlURL = MailComposeAPI.attachmentDownloadURL(baseURL: baseURL, folder: "Low Priority", uid: 42, partId: "2.1")
        XCTAssertEqual(dlURL.absoluteString, "http://127.0.0.1:8080/api/v1/mail/messages/Low%20Priority/42/attachments/2.1")
    }
}
