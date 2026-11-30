import XCTest
@testable import VesperCore

final class DBStudioNavAndLogicTests: XCTestCase {
    // MARK: - AnyJSONValue Decoding & Formatting

    func testAnyJSONValueDecodingAndClassification() throws {
        let json = """
        [
          null,
          true,
          false,
          42,
          3.14,
          "hello",
          [1, "two"],
          {"a": 1, "b": true}
        ]
        """.data(using: .utf8)!

        let values = try JSONDecoder().decode([AnyJSONValue].self, from: json)
        XCTAssertEqual(values.count, 8)

        XCTAssertTrue(values[0].isNull)
        XCTAssertFalse(values[0].isNumeric)
        XCTAssertEqual(values[0].displayString, "NULL")
        XCTAssertEqual(values[0].csvString, "")

        XCTAssertEqual(values[1], .bool(true))
        XCTAssertEqual(values[1].displayString, "true")
        XCTAssertFalse(values[1].isNumeric)

        XCTAssertEqual(values[2], .bool(false))
        XCTAssertEqual(values[2].displayString, "false")

        XCTAssertEqual(values[3], .int(42))
        XCTAssertTrue(values[3].isNumeric)
        XCTAssertEqual(values[3].displayString, "42")

        XCTAssertEqual(values[4], .double(3.14))
        XCTAssertTrue(values[4].isNumeric)
        XCTAssertEqual(values[4].displayString, "3.14")

        XCTAssertEqual(values[5], .string("hello"))
        XCTAssertEqual(values[5].displayString, "hello")

        XCTAssertEqual(values[6].displayString, "[1,\"two\"]")
        XCTAssertEqual(values[7].displayString, "{\"a\":1,\"b\":true}")

        // Round-trip encode/decode
        let encoded = try JSONEncoder().encode(values)
        let roundTripped = try JSONDecoder().decode([AnyJSONValue].self, from: encoded)
        XCTAssertEqual(roundTripped, values)
    }

    // MARK: - CSV & JSON Export Formatting

    func testCSVAndJSONFormatting() throws {
        let columns = ["id", "name", "bio", "score"]
        let rows: [[AnyJSONValue]] = [
            [.int(1), .string("Alice, Jr."), .string("Says \"hi\"\nnow"), .double(98.5)],
            [.int(2), .string("Bob"), .null, .int(100)],
        ]

        let csv = DBStudioLogic.formatCSV(columns: columns, rows: rows)
        let expectedCSV = "id,name,bio,score\r\n1,\"Alice, Jr.\",\"Says \"\"hi\"\"\nnow\",98.5\r\n2,Bob,,100"
        XCTAssertEqual(csv, expectedCSV)

        let jsonStr = DBStudioLogic.formatJSON(columns: columns, rows: rows)
        let decoded = try JSONDecoder().decode([[String: AnyJSONValue]].self, from: Data(jsonStr.utf8))
        XCTAssertEqual(decoded.count, 2)
        XCTAssertEqual(decoded[0]["name"], .string("Alice, Jr."))
        XCTAssertEqual(decoded[1]["bio"], .null)
        XCTAssertEqual(decoded[1]["score"], .int(100))
    }

    // MARK: - ERD Layout Non-Overlap & Clustering

    func testERDLayoutDeterministicAndNonOverlappingFor100PlusTables() {
        var tables: [DBTableSchema] = []
        var edges: [DBForeignKeyEdge] = []

        for i in 0..<105 {
            let cols = (0..<(4 + (i % 10))).map { c in
                DBColumnSchema(
                    name: "col_\(c)",
                    dataType: c == 0 ? "uuid" : "text",
                    nullable: c > 0,
                    isPrimaryKey: c == 0,
                    isForeignKey: c == 1 && i > 0
                )
            }
            tables.append(DBTableSchema(
                schema: "public",
                name: String(format: "table_%03d", i),
                kind: "table",
                rowEstimate: Int64(i * 150),
                columns: cols
            ))
            if i > 0 && i % 5 != 0 {
                edges.append(DBForeignKeyEdge(
                    constraintName: "fk_\(i)",
                    fromSchema: "public",
                    fromTable: String(format: "table_%03d", i),
                    fromColumn: "col_1",
                    toSchema: "public",
                    toTable: String(format: "table_%03d", i - 1),
                    toColumn: "col_0"
                ))
            }
        }

        let layout1 = DBStudioLogic.layoutERD(tables: tables, foreignKeys: edges)
        let layout2 = DBStudioLogic.layoutERD(tables: tables.reversed(), foreignKeys: edges.reversed())

        XCTAssertEqual(layout1.frames.count, 105)
        XCTAssertEqual(layout1.frames, layout2.frames, "ERD layout must be deterministic regardless of input ordering")

        // Verify zero overlap between any pair of cards
        for i in 0..<layout1.frames.count {
            let a = layout1.frames[i]
            for j in (i + 1)..<layout1.frames.count {
                let b = layout1.frames[j]
                let overlapsX = a.minX < b.maxX && a.maxX > b.minX
                let overlapsY = a.minY < b.maxY && a.maxY > b.minY
                XCTAssertFalse(overlapsX && overlapsY, "Cards \(a.id) and \(b.id) overlap")
            }
        }

        // Verify FK-connected tables share the same clusterIndex
        let f0 = layout1.framesById["public.table_001"]
        let f1 = layout1.framesById["public.table_002"]
        XCTAssertNotNil(f0)
        XCTAssertNotNil(f1)
        XCTAssertEqual(f0?.clusterIndex, f1?.clusterIndex)
    }

    // MARK: - EXPLAIN Tree Flattening & Severity

    func testExplainTreeFlatteningAndSeverity() {
        let leafScan = DBExplainNode(
            nodeType: "Seq Scan",
            relationName: "events",
            totalCost: 420.5,
            planRows: 100,
            actualRows: 15000,
            actualTotalTimeMs: 88.2,
            sharePct: 72.0,
            warnings: ["Sequential scan on large table"]
        )
        let indexScan = DBExplainNode(
            nodeType: "Index Scan",
            relationName: "users",
            indexName: "users_pkey",
            totalCost: 8.2,
            planRows: 1,
            actualRows: 1,
            actualTotalTimeMs: 0.4,
            sharePct: 2.0
        )
        let root = DBExplainNode(
            nodeType: "Hash Join",
            totalCost: 510.0,
            planRows: 100,
            actualRows: 120,
            actualTotalTimeMs: 122.5,
            sharePct: 26.0,
            children: [leafScan, indexScan]
        )

        let flat = DBStudioLogic.flattenExplainTree(root: root)
        XCTAssertEqual(flat.count, 3)
        XCTAssertEqual(flat[0].depth, 0)
        XCTAssertEqual(flat[0].node.nodeType, "Hash Join")
        XCTAssertEqual(flat[0].severity, .normal)

        XCTAssertEqual(flat[1].depth, 1)
        XCTAssertEqual(flat[1].node.nodeType, "Seq Scan")
        XCTAssertEqual(flat[1].severity, .critical)
        XCTAssertNotNil(flat[1].rowSkewRatio)
        XCTAssertEqual(flat[1].rowSkewRatio ?? 0, 150.0, accuracy: 0.01)
        XCTAssertFalse(flat[1].isLastChild)

        XCTAssertEqual(flat[2].depth, 1)
        XCTAssertEqual(flat[2].node.nodeType, "Index Scan")
        XCTAssertEqual(flat[2].severity, .normal)
        XCTAssertTrue(flat[2].isLastChild)
    }

    // MARK: - Persona Schema Prompt Builder

    func testPersonaSchemaPromptBuilder() {
        let conn = DBConnection(
            id: "vesper:local",
            source: "builtin",
            name: "Vesper Local Postgres",
            driver: "postgres",
            hostLabel: "localhost:5432",
            databaseName: "vesper",
            readOnlyDefault: true,
            readOnlyForced: true
        )
        let table = DBTableSchema(
            schema: "public",
            name: "tickets",
            rowEstimate: 2400,
            columns: [
                DBColumnSchema(name: "id", dataType: "uuid", nullable: false, isPrimaryKey: true),
                DBColumnSchema(name: "title", dataType: "text", nullable: false),
            ],
            ddl: "CREATE TABLE public.tickets (id uuid PRIMARY KEY, title text NOT NULL);"
        )
        let plan = DBExplainPlan(
            driver: "postgres",
            analyze: true,
            totalTimeMs: 45.2,
            totalCost: 210.5,
            root: DBExplainNode(nodeType: "Seq Scan", relationName: "tickets", totalCost: 210.5, planRows: 2400, actualRows: 2400, sharePct: 100),
            hints: ["Consider adding an index on tickets(status)"]
        )

        let prompt = DBStudioLogic.buildPersonaSchemaPrompt(
            connection: conn,
            schema: nil,
            selectedTables: [table],
            sql: "SELECT * FROM tickets WHERE status = 'open';",
            lastError: "column \"status\" does not exist",
            explainPlan: plan
        )

        XCTAssertTrue(prompt.contains("Vesper Local Postgres"))
        XCTAssertTrue(prompt.contains("CREATE TABLE public.tickets"))
        XCTAssertTrue(prompt.contains("SELECT * FROM tickets WHERE status = 'open';"))
        XCTAssertTrue(prompt.contains("column \"status\" does not exist"))
        XCTAssertTrue(prompt.contains("Consider adding an index on tickets(status)"))
        XCTAssertTrue(prompt.contains("Seq Scan on tickets"))
    }

    // MARK: - DBStudioNav Sections & Command Parsing

    func testDBStudioNavSectionsFilteringAndCommands() {
        let builtin = DBConnection(id: "vesper:local", source: "builtin", name: "Vesper Postgres", driver: "postgres", readOnlyForced: true)
        let customApp = DBConnection(id: "custom-app:crm", source: "custom_app", name: "CRM SQLite", driver: "sqlite")
        let saved = DBConnection(id: "1111-2222", source: "saved", name: "Analytics PG", driver: "postgres", readOnlyDefault: true)

        let tables = [
            DBTableSchema(
                schema: "public",
                name: "users",
                rowEstimate: 1200,
                columns: [
                    DBColumnSchema(name: "id", dataType: "uuid", isPrimaryKey: true),
                    DBColumnSchema(name: "org_id", dataType: "uuid", isForeignKey: true),
                ]
            ),
            DBTableSchema(
                schema: "public",
                name: "audit_logs",
                rowEstimate: 45000,
                columns: [
                    DBColumnSchema(name: "id", dataType: "bigint", isPrimaryKey: true),
                ]
            ),
        ]

        let queries = [
            DBSavedQuery(id: "q-1", connectionKey: "vesper:local", title: "Active Users", sqlText: "SELECT * FROM users;", lastRunMs: 14),
            DBSavedQuery(id: "q-2", connectionKey: "vesper:local", title: "Audit Summary", sqlText: "SELECT count(*) FROM audit_logs;", lastRunMs: 1200),
        ]

        let nav = DBStudioNav.navModel(
            connections: [saved, customApp, builtin],
            selectedConnectionId: "vesper:local",
            tables: tables,
            selectedTableId: "public.users",
            savedQueries: queries,
            selectedQueryId: nil,
            activeTab: .sql,
            search: "user"
        )

        XCTAssertEqual(nav.id, "db-studio")
        XCTAssertEqual(nav.title, "Database Studio")
        XCTAssertEqual(nav.actions?.map(\.id), [DBStudioNav.refreshActionId, DBStudioNav.addConnectionActionId])
        XCTAssertEqual(nav.picker?.id, DBStudioNav.tabPickerId)
        XCTAssertEqual(nav.picker?.options.map(\.value), ["sql", "erd", "explain", "browse"])
        XCTAssertEqual(nav.sections.map(\.id), ["connections", "tables", "saved-queries"])

        // Connections ordering: builtin -> custom_app -> saved
        let connItems = nav.sections[0].items
        XCTAssertEqual(connItems.map(\.id), ["conn:vesper:local", "conn:custom-app:crm", "conn:1111-2222"])
        XCTAssertEqual(connItems[0].badge?.text, "RO")
        XCTAssertEqual(connItems[0].status, .accent)
        XCTAssertEqual(connItems[1].badge?.text, "SQLite")
        XCTAssertEqual(connItems[2].badge?.text, "PG")
        // Only saved connections have Delete Connection menu item
        XCTAssertEqual(connItems[0].contextMenu?.count, 1)
        XCTAssertEqual(connItems[2].contextMenu?.count, 2)

        // Tables filtered by "user"
        let tableItems = nav.sections[1].items
        XCTAssertEqual(tableItems.count, 1)
        XCTAssertEqual(tableItems[0].id, "table:public.users")
        XCTAssertEqual(tableItems[0].trailing, "1.2k")
        XCTAssertEqual(tableItems[0].subtitle, "2 cols · 1 FK")
        XCTAssertEqual(tableItems[0].contextMenu?.map(\.id), [
            DBStudioNav.browseTableMenuId,
            DBStudioNav.generateSelectMenuId,
            DBStudioNav.copyDDLMenuId,
        ])

        // Saved queries filtered by "user"
        let queryItems = nav.sections[2].items
        XCTAssertEqual(queryItems.count, 1)
        XCTAssertEqual(queryItems[0].id, "query:q-1")
        XCTAssertEqual(queryItems[0].trailing, "14ms")

        // Command parsing
        XCTAssertEqual(
            DBStudioNav.action(for: .navAction(navigatorId: "db-studio", actionId: DBStudioNav.addConnectionActionId, itemId: nil, menuItemId: nil)),
            .addConnection
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navPicker(navigatorId: "db-studio", pickerId: DBStudioNav.tabPickerId, value: "erd")),
            .selectTab(.erd)
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navSearch(navigatorId: "db-studio", searchId: DBStudioNav.searchId, value: "tickets")),
            .search("tickets")
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navActivate(navigatorId: "db-studio", itemId: "conn:vesper:local", newTab: false)),
            .selectConnection(id: "vesper:local")
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navActivate(navigatorId: "db-studio", itemId: "table:public.users", newTab: false)),
            .selectTable(qualifiedName: "public.users")
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navActivate(navigatorId: "db-studio", itemId: "query:q-1", newTab: false)),
            .selectSavedQuery(id: "q-1")
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navAction(navigatorId: "db-studio", actionId: DBStudioNav.copyDDLMenuId, itemId: "table:public.users", menuItemId: nil)),
            .copyDDL(qualifiedName: "public.users")
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navAction(navigatorId: "db-studio", actionId: DBStudioNav.deleteConnectionMenuId, itemId: "conn:1111-2222", menuItemId: nil)),
            .deleteConnection(id: "1111-2222")
        )
        XCTAssertEqual(
            DBStudioNav.action(for: .navAction(navigatorId: "db-studio", actionId: DBStudioNav.deleteQueryMenuId, itemId: "query:q-1", menuItemId: nil)),
            .deleteSavedQuery(id: "q-1")
        )
    }
}
