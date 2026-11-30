import XCTest
@testable import VesperCore

final class MailClientLogicTests: XCTestCase {
    // MARK: - JSON Decoding & Round-Trips

    func testProviderPresetDecoding() throws {
        let json = """
        {
          "providers": [
            {
              "id": "icloud",
              "label": "iCloud Mail",
              "imap_host": "imap.mail.me.com",
              "imap_port": 993,
              "smtp_host": "smtp.mail.me.com",
              "smtp_port": 587,
              "carddav_url": "https://contacts.icloud.com/",
              "auth_mode": "password",
              "notes": "Use an Apple App-Specific Password."
            },
            {
              "id": "gmail_oauth",
              "label": "Gmail (OAuth2 / XOAUTH2)",
              "imap_host": "imap.gmail.com",
              "imap_port": 993,
              "smtp_host": "smtp.gmail.com",
              "smtp_port": 587,
              "carddav_url": "",
              "auth_mode": "oauth2"
            }
          ]
        }
        """.data(using: .utf8)!

        let resp = try JSONDecoder().decode(MailProvidersResponse.self, from: json)
        XCTAssertEqual(resp.providers.count, 2)
        XCTAssertEqual(resp.providers[0].id, "icloud")
        XCTAssertEqual(resp.providers[0].imapPort, 993)
        XCTAssertEqual(resp.providers[0].notes, "Use an Apple App-Specific Password.")
        XCTAssertEqual(resp.providers[1].authMode, "oauth2")
        XCTAssertEqual(resp.providers[1].notes, "")

        let rt = try JSONDecoder().decode(MailProvidersResponse.self, from: try JSONEncoder().encode(resp))
        XCTAssertEqual(rt, resp)
    }

    func testMessageItemWithActiveFollowupDecoding() throws {
        let json = """
        {
          "messages": [
            {
              "id": "msg-1",
              "account_id": "acct-1",
              "account_email": "me@icloud.com",
              "folder": "INBOX",
              "uid_validity": 100,
              "imap_uid": 42,
              "message_id": "<42@example.com>",
              "in_reply_to": "",
              "thread_key": "subj:quarterly budget",
              "from_email": "alice@example.com",
              "from_name": "Alice Smith",
              "to_addrs": ["me@icloud.com"],
              "cc_addrs": [],
              "subject": "Quarterly Budget",
              "snippet": "Can you approve by Friday?",
              "date_utc": "2026-11-30T05:00:00Z",
              "seen": false,
              "flagged": true,
              "has_attachments": true,
              "is_newsletter": false,
              "list_unsubscribe_url": "https://lists.example.com/unsub/1",
              "list_unsubscribe_post": "List-Unsubscribe=One-Click",
              "archived": false,
              "snoozed_until": null,
              "raw_size": 12040,
              "synced_at": "2026-11-30T05:05:00Z",
              "sender_decision": "allow",
              "active_followup": {
                "id": "fu-1",
                "workspace_id": "ws-1",
                "user_id": "u-1",
                "account_id": "acct-1",
                "kind": "waiting_for",
                "folder": "INBOX",
                "imap_uid": 42,
                "message_id": "<42@example.com>",
                "thread_key": "subj:quarterly budget",
                "subject": "Quarterly Budget",
                "counterparty_email": "alice@example.com",
                "counterparty_name": "Alice Smith",
                "note": "Check before Monday standup",
                "due_at": "2026-11-29T09:00:00Z",
                "status": "due",
                "created_at": "2026-11-28T09:00:00Z",
                "updated_at": "2026-11-29T09:05:00Z"
              }
            }
          ]
        }
        """.data(using: .utf8)!

        let resp = try JSONDecoder().decode(MailMessagesResponse.self, from: json)
        XCTAssertEqual(resp.messages.count, 1)
        let msg = resp.messages[0]
        XCTAssertEqual(msg.id, "msg-1")
        XCTAssertEqual(msg.senderDisplayName, "Alice Smith")
        XCTAssertFalse(msg.seen)
        XCTAssertTrue(msg.flagged)
        XCTAssertTrue(msg.hasAttachments)
        XCTAssertTrue(msg.hasOneClickUnsubscribe)
        XCTAssertEqual(msg.senderDecision, "allow")

        let followup = try XCTUnwrap(msg.activeFollowup)
        XCTAssertEqual(followup.id, "fu-1")
        XCTAssertTrue(followup.isWaitingFor)
        XCTAssertEqual(followup.kindLabel, "Waiting For")
        XCTAssertEqual(followup.statusTone, "blocked")
        XCTAssertTrue(followup.isOverdue())
        XCTAssertEqual(followup.displayCounterparty, "Alice Smith")

        let rt = try JSONDecoder().decode(MailMessageItem.self, from: try JSONEncoder().encode(msg))
        XCTAssertEqual(rt, msg)
    }

    func testNewsletterDigestAndUnsubscribeDecoding() throws {
        let digestJSON = """
        {
          "total_messages": 5,
          "total_senders": 1,
          "groups": [
            {
              "sender_email": "news@substack.com",
              "sender_name": "Weekly Digest",
              "message_count": 5,
              "unread_count": 2,
              "latest_date": "2026-11-30T04:00:00Z",
              "latest_subject": "Issue #99",
              "list_unsubscribe_url": "https://substack.com/unsubscribe/abc",
              "list_unsubscribe_post": "List-Unsubscribe=One-Click",
              "one_click_supported": true,
              "decision": "newsletter",
              "messages": [
                {
                  "id": "m-99",
                  "subject": "Issue #99",
                  "from_email": "news@substack.com"
                }
              ]
            }
          ]
        }
        """.data(using: .utf8)!

        let digest = try JSONDecoder().decode(MailNewsletterDigest.self, from: digestJSON)
        XCTAssertEqual(digest.totalMessages, 5)
        XCTAssertEqual(digest.totalSenders, 1)
        XCTAssertEqual(digest.groups.count, 1)
        XCTAssertEqual(digest.groups[0].displayName, "Weekly Digest")
        XCTAssertTrue(digest.groups[0].oneClickSupported)
        XCTAssertEqual(digest.groups[0].messages.count, 1)

        let unsubJSON = """
        {
          "sender_email": "news@substack.com",
          "method": "one_click_post",
          "url": "https://substack.com/unsubscribe/abc",
          "one_click": true,
          "executed": true,
          "status_code": 200,
          "decision": "unsubscribed",
          "note": "RFC 8058 POST accepted"
        }
        """.data(using: .utf8)!

        let unsub = try JSONDecoder().decode(MailUnsubscribeResult.self, from: unsubJSON)
        XCTAssertTrue(unsub.executed)
        XCTAssertTrue(unsub.oneClick)
        XCTAssertEqual(unsub.statusCode, 200)
        XCTAssertEqual(unsub.decision, "unsubscribed")
    }

    // MARK: - API Request Builders

    func testMailClientAPIRequestBuilders() throws {
        XCTAssertEqual(MailClientAPI.providers().path, "/api/v1/mail/providers")
        XCTAssertEqual(MailClientAPI.listAccounts().path, "/api/v1/mail/accounts")

        let syncReq = MailClientAPI.syncAccount(id: "acct-1")
        XCTAssertEqual(syncReq.method, "POST")
        XCTAssertEqual(syncReq.path, "/api/v1/mail/accounts/acct-1/sync")

        let primaryReq = MailClientAPI.setPrimaryAccount(id: "acct-1")
        XCTAssertEqual(primaryReq.method, "POST")
        XCTAssertEqual(primaryReq.path, "/api/v1/mail/accounts/acct-1/primary")

        let delReq = MailClientAPI.deleteAccount(id: "acct-1")
        XCTAssertEqual(delReq.method, "DELETE")
        XCTAssertEqual(try delReq.decoding.decode(Data()), APIEmpty())

        let listMsgs = MailClientAPI.listMessages(
            accountId: "acct-1",
            folder: "INBOX",
            query: "invoice",
            unread: true,
            flagged: false,
            screener: true,
            limit: 25
        )
        XCTAssertEqual(listMsgs.method, "GET")
        XCTAssertEqual(listMsgs.path, "/api/v1/mail/messages")
        XCTAssertTrue(listMsgs.query.contains(URLQueryItem(name: "account_id", value: "acct-1")))
        XCTAssertTrue(listMsgs.query.contains(URLQueryItem(name: "folder", value: "INBOX")))
        XCTAssertTrue(listMsgs.query.contains(URLQueryItem(name: "q", value: "invoice")))
        XCTAssertTrue(listMsgs.query.contains(URLQueryItem(name: "unread", value: "true")))
        XCTAssertTrue(listMsgs.query.contains(URLQueryItem(name: "screener", value: "true")))

        let patchReq = MailClientAPI.updateMessageState(id: "msg-1", MailMessageStatePatch(seen: true, archived: true))
        XCTAssertEqual(patchReq.method, "PATCH")
        XCTAssertEqual(patchReq.path, "/api/v1/mail/messages/msg-1")
        let (patchData, _) = try XCTUnwrap(try patchReq.body?.encode())
        let patchObj = try XCTUnwrap(JSONSerialization.jsonObject(with: patchData) as? [String: Any])
        XCTAssertEqual(patchObj["seen"] as? Bool, true)
        XCTAssertEqual(patchObj["archived"] as? Bool, true)

        let unsubReq = MailClientAPI.unsubscribe(
            senderEmail: "news@example.com",
            unsubscribeUrl: "https://example.com/unsub",
            unsubscribePost: "List-Unsubscribe=One-Click",
            dryRun: false
        )
        XCTAssertEqual(unsubReq.method, "POST")
        XCTAssertEqual(unsubReq.path, "/api/v1/mail/unsubscribe")
        let (unsubData, _) = try XCTUnwrap(try unsubReq.body?.encode())
        let unsubObj = try XCTUnwrap(JSONSerialization.jsonObject(with: unsubData) as? [String: Any])
        XCTAssertEqual(unsubObj["sender_email"] as? String, "news@example.com")
        XCTAssertEqual(unsubObj["dry_run"] as? Bool, false)

        let senderReq = MailClientAPI.setSenderDecision(email: "bob+tag@example.com", decision: "allow", note: "Colleague")
        XCTAssertEqual(senderReq.method, "PUT")
        XCTAssertEqual(senderReq.path, "/api/v1/mail/senders/bob%2Btag%40example.com")
    }

    // MARK: - MailNav Radar, Newsletters, Screener & Multi-Account

    func testMailNavExtendedModelAndOverdueBadge() throws {
        let accounts = [
            MailAccountSummary(id: "a1", displayName: "Personal", provider: "icloud", isPrimary: true, email: "me@icloud.com"),
            MailAccountSummary(id: "a2", displayName: "Work", provider: "fastmail", isPrimary: false, email: "me@fastmail.com"),
        ]
        let folders = [
            MailFolderSummary(accountId: "a1", name: "INBOX", totalCount: 100, unseenCount: 4),
            MailFolderSummary(accountId: "a2", name: "INBOX", totalCount: 50, unseenCount: 3),
            MailFolderSummary(accountId: "a1", name: "Sent", totalCount: 20, unseenCount: 0),
        ]
        let drafts = [
            MailDraft(id: "d1", subject: "Follow-up", status: MailDraftStatus.pendingApproval.rawValue),
        ]

        let nav = MailNav.navModel(
            accounts: accounts,
            selectedAccountId: nil,
            folders: folders,
            drafts: drafts,
            overdueFollowupCount: 3,
            activeFollowupCount: 5,
            newsletterCount: 12,
            screenerCount: 2,
            selection: .radar,
            syncing: false
        )

        XCTAssertEqual(nav.id, MailNav.navId)
        XCTAssertEqual(nav.selectedId, MailNav.radarItemId)

        // Accounts section: All Accounts + 2 accounts
        let accountsSec = try XCTUnwrap(nav.sections.first { $0.id == "accounts" })
        XCTAssertEqual(accountsSec.items.count, 3)
        XCTAssertEqual(accountsSec.items[0].id, MailNav.allAccountsItemId)
        XCTAssertEqual(accountsSec.items[1].badge?.text, "Primary")

        // Mailboxes section: INBOX aggregates unseen count (4 + 3 = 7)
        let mailboxesSec = try XCTUnwrap(nav.sections.first { $0.id == "mailboxes" })
        let inboxItem = try XCTUnwrap(mailboxesSec.items.first { $0.id == "mailbox:INBOX" })
        XCTAssertEqual(inboxItem.badge?.text, "7")

        // Radar & Triage section: overdue badge has danger tone, screener has human tone
        let radarSec = try XCTUnwrap(nav.sections.first { $0.id == "radar" })
        let radarItem = try XCTUnwrap(radarSec.items.first { $0.id == MailNav.radarItemId })
        XCTAssertEqual(radarItem.badge?.text, "3")
        XCTAssertEqual(radarItem.badge?.tone, .danger)

        let newsItem = try XCTUnwrap(radarSec.items.first { $0.id == MailNav.newslettersItemId })
        XCTAssertEqual(newsItem.trailing, "12")

        let screenerItem = try XCTUnwrap(radarSec.items.first { $0.id == MailNav.screenerItemId })
        XCTAssertEqual(screenerItem.badge?.text, "2")
        XCTAssertEqual(screenerItem.badge?.tone, .human)

        // Drafts section preserves Pending Approval badge
        let draftsSec = try XCTUnwrap(nav.sections.first { $0.id == "drafts" })
        let pendingItem = try XCTUnwrap(draftsSec.items.first { $0.id == "drafts:pending_approval" })
        XCTAssertEqual(pendingItem.badge?.text, "1")
        XCTAssertEqual(pendingItem.badge?.tone, .human)
    }

    func testMailNavActionParsing() {
        XCTAssertEqual(
            MailNav.action(for: .navAction(navigatorId: MailNav.navId, actionId: MailNav.syncActionId, itemId: nil, menuItemId: nil)),
            .syncNow
        )
        XCTAssertEqual(
            MailNav.action(for: .navAction(navigatorId: MailNav.navId, actionId: MailNav.manageAccountsActionId, itemId: nil, menuItemId: nil)),
            .manageAccounts
        )
        XCTAssertEqual(
            MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: MailNav.allAccountsItemId, newTab: false)),
            .selectAccount(nil)
        )
        XCTAssertEqual(
            MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: "account:a2", newTab: false)),
            .selectAccount("a2")
        )
        XCTAssertEqual(
            MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: MailNav.radarItemId, newTab: false)),
            .select(.radar)
        )
        XCTAssertEqual(
            MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: MailNav.newslettersItemId, newTab: false)),
            .select(.newsletters)
        )
        XCTAssertEqual(
            MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: MailNav.screenerItemId, newTab: false)),
            .select(.screener)
        )
    }
}
