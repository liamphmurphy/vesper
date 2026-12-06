import Foundation

/// Scenes for the person-facing features that arrived after the web port: mail, sheets,
/// calendar, meetings, the Co-Pilot browser, context recall, the war room, the eval lab,
/// Deep Reader and skills, and for a command running in another machine. Each plays the same
/// 4.8s story as the scenes before it, and rests on its finished picture under Reduce Motion.
extension ActivitySceneCatalog {
    static let featureDefinitions: [ActivitySceneKind: ActivitySceneDefinition] = [
        .mail: mailScene,
        .sheets: sheetsScene,
        .calendar: calendarScene,
        .meeting: meetingScene,
        .copilot: copilotScene,
        .recall: recallScene,
        .warRoom: warRoomScene,
        .eval: evalScene,
        .reader: readerScene,
        .skills: skillsScene,
        .machine: machineScene,
    ]

    /// A line that draws itself left to right from `start` (story fraction) over `span`.
    private static func drawnLine(_ d: String, _ name: String, start: Double, span: Double = 0.14, style: SceneStyle = .lineAccent) -> SceneNode {
        .path(
            d: d,
            style: style.withPathLengthOne().withAnimation(
                storyAnim(name, easing: .easeInOut, [
                    .at(0.0, opacity: 1, dashOffset: 1),
                    .at(start, opacity: 1, dashOffset: 1),
                    .at(start + span, opacity: 1, dashOffset: 0),
                    .at(0.88, opacity: 1, dashOffset: 0),
                    .at(1.0, opacity: 0, dashOffset: 0),
                ])
            )
        )
    }

    /// Children that pop in (overshooting) at `start`.
    private static func popIn(_ name: String, at start: Double, _ children: [SceneNode]) -> SceneNode {
        .group(
            style: SceneStyle.none.withOrigin(.center).withAnimation(
                storyAnim(name, [
                    .at(0.0, scale: 0),
                    .at(start, scale: 0),
                    .at(start + 0.05, scale: 1.25),
                    .at(start + 0.08, scale: 1),
                    .at(0.88, scale: 1),
                    .at(1.0, scale: 0),
                ])
            ),
            children: children
        )
    }

    /// Children that fade and slide in by (`dx`, `dy`) at `start`.
    private static func slideIn(_ name: String, at start: Double, dx: Double = 0, dy: Double = 0, span: Double = 0.1, _ children: [SceneNode]) -> SceneNode {
        .group(
            style: SceneStyle.none.withAnimation(
                storyAnim(name, [
                    .at(0.0, tx: dx, ty: dy, opacity: 0),
                    .at(start, tx: dx, ty: dy, opacity: 0),
                    .at(start + span, identityTransform: true, opacity: 1),
                    .at(0.88, identityTransform: true, opacity: 1),
                    .at(1.0, opacity: 0),
                ])
            ),
            children: children
        )
    }

    // MARK: - mail
    private static let mailRows: [(y: Double, dot: SceneColorToken, end: Double)] = [
        (10, .accent, 114), (22, .stateProgress, 108), (34, .stateDone, 112),
    ]

    private static let mailScene = ActivitySceneDefinition(
        kind: .mail,
        nodes: [
            // The letter is drawn first so the envelope's front hides it until it rises.
            .group(
                style: SceneStyle.none.withAnimation(
                    storyAnim("scene-ml-letter", [
                        .at(0.0, ty: 14),
                        .at(0.04, ty: 14),
                        .at(0.22, identityTransform: true),
                        .at(0.88, identityTransform: true),
                        .at(1.0, ty: 14),
                    ])
                ),
                children: [
                    .rect(x: 30, y: 6, width: 32, height: 26, rx: 2, style: .paper),
                    drawnLine("M35 12H55", "scene-ml-l0", start: 0.2, span: 0.1),
                    drawnLine("M35 18H52", "scene-ml-l1", start: 0.28, span: 0.1, style: SceneStyle.line.withStrokeWidth(1.5)),
                    drawnLine("M35 24H49", "scene-ml-l2", start: 0.36, span: 0.1, style: SceneStyle.line.withStrokeWidth(1.5)),
                ]
            ),
            .rect(x: 24, y: 26, width: 44, height: 24, rx: 2.5, style: .paper),
            .path(d: "M24 27L46 40L68 27", style: SceneStyle.line.withStrokeWidth(1.5).withLineJoin(.round)),
        ] + mailRows.enumerated().map { i, row -> SceneNode in
            slideIn("scene-ml-r\(i)", at: 0.46 + Double(i) * 0.08, dx: -10, [
                .rect(x: 78, y: row.y, width: 40, height: 9, rx: 2, style: .paper),
                .circle(cx: 83, cy: row.y + 4.5, r: 2, style: SceneStyle(fill: row.dot)),
                .path(d: "M88 \(fmt(row.y + 4.5))H\(fmt(row.end - 6))", style: SceneStyle.line.withStrokeWidth(1.5)),
            ])
        } + [
            popIn("scene-ml-ok", at: 0.72, doneBadge(x: 118, y: 46)),
        ]
    )

    // MARK: - sheets
    private static let sheetColumns: [Double] = [22, 44, 66, 88]
    private static let sheetRowsY: [Double] = [25, 34, 43]

    private static let sheetsScene = ActivitySceneDefinition(
        kind: .sheets,
        nodes: [
            .rect(x: 22, y: 4, width: 88, height: 8, rx: 2, style: .paper),
            .text(x: 28, y: 10.2, string: "fx", fontSize: 5.5, fontWeight: 700, anchor: .middle, fill: .accent),
            .path(d: "M33 5.5V10.5", style: SceneStyle.line.withStrokeWidth(1).withOpacity(0.5)),
            drawnLine("M37 8H78", "scene-sh-fx", start: 0.5, span: 0.1),
            .rect(x: 22, y: 16, width: 88, height: 36, rx: 2, style: .paper),
            .rect(x: 22.5, y: 16.5, width: 87, height: 8.5, rx: 1.5, style: SceneStyle.accent.withFillOpacity(0.18)),
            .path(
                d: "M44 16V52 M66 16V52 M88 16V52 M22 25H110 M22 34H110 M22 43H110",
                style: SceneStyle.line.withStrokeWidth(1).withOpacity(0.35)
            ),
            .path(d: "M27 20.5H38 M49 20.5H60 M71 20.5H80 M93 20.5H104", style: SceneStyle.lineAccent.withStrokeWidth(1.5).withOpacity(0.7)),
        ] + sheetRowsY.enumerated().map { i, y -> SceneNode in
            let cells = i == sheetRowsY.count - 1 ? Array(sheetColumns.dropLast()) : sheetColumns
            let d = cells.enumerated().map { c, x -> String in
                "M\(fmt(x + 5)) \(fmt(y + 4.5))H\(fmt(x + 5 + [12, 9, 11, 8][(c + i) % 4]))"
            }.joined(separator: " ")
            return slideIn("scene-sh-r\(i)", at: 0.04 + Double(i) * 0.08, span: 0.08, [
                .path(d: d, style: SceneStyle.line.withStrokeWidth(1.5)),
            ])
        } + [
            popIn("scene-sh-sum", at: 0.58, [
                .rect(x: 89, y: 44, width: 20, height: 7, rx: 1.5, style: .done),
                .path(d: "M94 47.5H104", style: SceneStyle(stroke: .surface, strokeWidth: 1.5, lineCap: .round)),
            ]),
            .rect(
                x: 22, y: 43, width: 22, height: 9, rx: 1.5,
                style: SceneStyle(stroke: .accent, strokeWidth: 1.5).withAnimation(
                    storyAnim("scene-sh-sel", easing: .easeInOut, [
                        .at(0.0, tx: 0, opacity: 0),
                        .at(0.24, tx: 0, opacity: 0),
                        .at(0.28, tx: 0, opacity: 1),
                        .at(0.36, tx: 22, opacity: 1),
                        .at(0.44, tx: 44, opacity: 1),
                        .at(0.52, tx: 66, opacity: 1),
                        .at(0.88, tx: 66, opacity: 1),
                        .at(1.0, tx: 66, opacity: 0),
                    ])
                ).withBaseTransform(MotionTransform(tx: 66))
            ),
        ]
    )

    // MARK: - calendar
    private static let calendarScene = ActivitySceneDefinition(
        kind: .calendar,
        nodes: [
            .rect(x: 16, y: 6, width: 100, height: 44, rx: 3, style: .paper),
            .path(
                d: (0..<5).map { "M\(fmt(22 + Double($0) * 20)) 11.5H\(fmt(30 + Double($0) * 20))" }.joined(separator: " "),
                style: SceneStyle.line.withStrokeWidth(1.5)
            ),
            .path(d: "M16 17H116 M36 17V50 M56 17V50 M76 17V50 M96 17V50", style: SceneStyle.line.withStrokeWidth(1).withOpacity(0.35)),
            .rect(x: 18.5, y: 20, width: 15, height: 10, rx: 2, style: SceneStyle.accent.withFillOpacity(0.5)),
            .rect(x: 38.5, y: 31, width: 15, height: 13, rx: 2, style: SceneStyle.accent.withFillOpacity(0.5)),
            .rect(x: 58.5, y: 21, width: 15, height: 8, rx: 2, style: SceneStyle.accent.withFillOpacity(0.5)),
            .rect(x: 98.5, y: 24, width: 15, height: 15, rx: 2, style: SceneStyle.accent.withFillOpacity(0.5)),
            .rect(
                x: 78.5, y: 29, width: 15, height: 15, rx: 2,
                // The free slot pulses until the new event fills it, so it has no resting frame.
                style: SceneStyle(stroke: .stateProgress, strokeWidth: 1.3, dashArray: [2, 2]).withOpacity(0).withAnimation(
                    storyAnim("scene-cal-slot", [
                        .at(0.0, opacity: 0),
                        .at(0.04, opacity: 0),
                        .at(0.1, opacity: 1),
                        .at(0.18, opacity: 0.35),
                        .at(0.26, opacity: 1),
                        .at(0.32, opacity: 0),
                        .at(1.0, opacity: 0),
                    ])
                )
            ),
            popIn("scene-cal-ev", at: 0.3, [
                .rect(x: 78.5, y: 29, width: 15, height: 15, rx: 2, style: .warm),
            ]),
            .group(
                style: SceneStyle.none.withAnimation(
                    storyAnim("scene-cal-pin", [
                        .at(0.0, ty: -12, opacity: 0),
                        .at(0.44, ty: -12, opacity: 0),
                        .at(0.54, identityTransform: true, opacity: 1),
                        .at(0.58, ty: -2, opacity: 1),
                        .at(0.62, identityTransform: true, opacity: 1),
                        .at(0.88, identityTransform: true, opacity: 1),
                        .at(1.0, opacity: 0),
                    ])
                ),
                children: [
                    .path(d: "M86 37c-4-5-6-7-6-10a6 6 0 0 1 12 0c0 3-2 5-6 10z", style: .accent),
                    .circle(cx: 86, cy: 27, r: 2, style: SceneStyle(fill: .surface)),
                ]
            ),
        ]
    )

    // MARK: - meeting
    private static func meetingSpeaker(cy: Double, tone: SceneColorToken, ring: String, from: Double, to: Double) -> [SceneNode] {
        [
            .circle(
                cx: 20, cy: cy, r: 10.5,
                style: SceneStyle(stroke: tone, strokeWidth: 1.5).withAnimation(
                    storyAnim(ring, [
                        .at(0.0, opacity: 0),
                        .at(from, opacity: 0),
                        .at(from + 0.04, opacity: 1),
                        .at(to, opacity: 1),
                        .at(to + 0.04, opacity: 0),
                        .at(1.0, opacity: 0),
                    ])
                )
            ),
            .circle(cx: 20, cy: cy, r: 8, style: SceneStyle.paper.withStroke(tone, width: 1.3)),
            .circle(cx: 20, cy: cy - 2, r: 2.4, style: SceneStyle(fill: tone)),
            .path(d: "M15.5 \(fmt(cy + 5))a4.5 3.8 0 0 1 9 0", style: SceneStyle(stroke: tone, strokeWidth: 1.4, lineCap: .round)),
        ]
    }

    private static func meetingWave(_ name: String, xs: [Double], direction: MotionDirection) -> SceneNode {
        .group(
            style: SceneStyle.none.withOrigin(.point(x: 0, y: 28)).withAnimation(
                MotionAnimation(name: name, duration: 0.9, easing: .easeInOut, direction: direction, keyframes: [
                    .at(0.0, sy: 0.35),
                    .at(1.0, sy: 1),
                ])
            ),
            children: xs.map { x -> SceneNode in .rect(x: x, y: 20, width: 3, height: 16, rx: 1.5, style: .accent) }
        )
    }

    private static let meetingScene = ActivitySceneDefinition(
        kind: .meeting,
        nodes: meetingSpeaker(cy: 16, tone: .accent, ring: "scene-mt-s0", from: 0.02, to: 0.4)
            + meetingSpeaker(cy: 40, tone: .stateDone, ring: "scene-mt-s1", from: 0.42, to: 0.8)
            + [
                meetingWave("scene-mt-wa", xs: [40, 52, 64], direction: .alternate),
                meetingWave("scene-mt-wb", xs: [46, 58, 70], direction: .alternateReverse),
                .rect(x: 80, y: 6, width: 42, height: 44, rx: 3, style: .paper),
                .circle(cx: 86, cy: 14, r: 2, style: .accent),
                drawnLine("M91 14H116", "scene-mt-t0", start: 0.06, span: 0.3, style: SceneStyle.line.withStrokeWidth(1.5)),
                .circle(cx: 86, cy: 24, r: 2, style: .done),
                drawnLine("M91 24H112", "scene-mt-t1", start: 0.46, span: 0.3, style: SceneStyle.line.withStrokeWidth(1.5)),
                slideIn("scene-mt-ai", at: 0.68, dx: -6, [
                    .rect(x: 84, y: 37, width: 6, height: 6, rx: 1.5, style: SceneStyle(stroke: .stateProgress, strokeWidth: 1.3)),
                    .path(d: "M94 40H114", style: SceneStyle.line.withStrokeWidth(1.5)),
                ]),
                popIn("scene-mt-ok", at: 0.78, [
                    .rect(x: 84, y: 37, width: 6, height: 6, rx: 1.5, style: .done),
                    .path(d: "M85.4 40.1l1.3 1.3 2.4-2.6", style: SceneStyle(stroke: .surface, strokeWidth: 1.2, lineCap: .round, lineJoin: .round)),
                ]),
            ]
    )

    // MARK: - copilot (Co-Pilot browser)
    private static let copilotMarks: [(x: Double, y: Double, w: Double, h: Double, label: String)] = [
        (22, 17, 44, 10, "1"), (22, 31, 30, 13, "2"), (72, 17, 38, 29, "3"),
    ]

    private static let copilotScene = ActivitySceneDefinition(
        kind: .copilot,
        nodes: [
            .rect(x: 16, y: 4, width: 100, height: 48, rx: 3, style: .paper),
            .path(d: "M16 12H116", style: SceneStyle.line.withStrokeWidth(1).withOpacity(0.5)),
            .circle(cx: 21, cy: 8, r: 1.3, style: .muted),
            .circle(cx: 25, cy: 8, r: 1.3, style: .muted),
            .circle(cx: 29, cy: 8, r: 1.3, style: .muted),
            .rect(x: 38, y: 6, width: 58, height: 4, rx: 2, style: SceneStyle(fill: .surfaceSunken)),
            .path(d: "M26 22H58", style: SceneStyle.line.withStrokeWidth(1.5)),
            .rect(x: 24, y: 33, width: 26, height: 9, rx: 2, style: SceneStyle.accent.withFillOpacity(0.35)),
            .rect(x: 74, y: 19, width: 34, height: 25, rx: 2, style: SceneStyle(fill: .surfaceSunken)),
            .path(d: "M78 37l7-7 5 5 4-4 10 10", style: SceneStyle.line.withStrokeWidth(1.5).withLineJoin(.round)),
            .group(
                style: SceneStyle.none.withAnimation(
                    storyAnim("scene-cp-mk", [
                        .at(0.0, opacity: 0),
                        .at(0.02, opacity: 0),
                        .at(0.1, opacity: 1),
                        .at(0.88, opacity: 1),
                        .at(1.0, opacity: 0),
                    ])
                ),
                children: copilotMarks.flatMap { m -> [SceneNode] in
                    [
                        .rect(x: m.x, y: m.y, width: m.w, height: m.h, rx: 2, style: SceneStyle(stroke: .accent, strokeWidth: 1, dashArray: [2, 1.5])),
                        .rect(x: m.x - 1, y: m.y - 3, width: 7, height: 6, rx: 1.5, style: .accent),
                        .text(x: m.x + 2.5, y: m.y + 1.4, string: m.label, fontSize: 4.6, fontWeight: 700, anchor: .middle, fill: .surface),
                    ]
                }
            ),
            .rect(
                x: 24, y: 33, width: 26, height: 9, rx: 2,
                style: SceneStyle.accent.withAnimation(
                    storyAnim("scene-cp-hit", [
                        .at(0.0, opacity: 0),
                        .at(0.52, opacity: 0),
                        .at(0.56, opacity: 1),
                        .at(0.88, opacity: 1),
                        .at(1.0, opacity: 0),
                    ])
                )
            ),
            .circle(
                cx: 37, cy: 37.5, r: 7,
                style: SceneStyle(stroke: .accent, strokeWidth: 1.5).withOpacity(0).withOrigin(.center).withAnimation(
                    storyAnim("scene-cp-rip", [
                        .at(0.0, scale: 0.3, opacity: 0),
                        .at(0.52, scale: 0.3, opacity: 0),
                        .at(0.54, scale: 0.4, opacity: 1),
                        .at(0.66, scale: 1.6, opacity: 0),
                        .at(1.0, scale: 1.6, opacity: 0),
                    ])
                )
            ),
            popIn("scene-cp-ok", at: 0.62, doneBadge(x: 58, y: 37.5)),
            // Cursor tip rests on the button it clicked; the story walks it there from the corner via target 1.
            .group(
                style: SceneStyle.none.withAnimation(
                    storyAnim("scene-cp-cur", easing: .easeInOut, [
                        .at(0.0, tx: 64, ty: 10),
                        .at(0.12, tx: 64, ty: 10),
                        .at(0.3, tx: 8, ty: -15),
                        .at(0.38, tx: 8, ty: -15),
                        .at(0.5, identityTransform: true),
                        .at(0.88, identityTransform: true),
                        .at(1.0, tx: 64, ty: 10),
                    ])
                ),
                children: [
                    .path(d: "M37 37v9l2.6-2.4 3.6-.2z", style: SceneStyle(fill: .text).withStroke(.surface, width: 0.6)),
                ]
            ),
        ]
    )

    // MARK: - recall (context fabric)
    private static let recallSources: [(y: Double, tone: SceneColorToken)] = [
        (4, .accent), (17, .stateDone), (30, .stateProgress), (43, .textTertiary),
    ]

    private static let recallScene = ActivitySceneDefinition(
        kind: .recall,
        nodes: recallSources.map { src -> SceneNode in
            .path(
                d: "M30 \(fmt(src.y + 4.5))C54 \(fmt(src.y + 4.5)) 56 28 80 28",
                style: SceneStyle.line.withStrokeWidth(1.2).withDash([2, 2.5]).withOpacity(0.4)
            )
        } + recallSources.enumerated().map { i, src -> SceneNode in
            drawnLine(
                "M30 \(fmt(src.y + 4.5))C54 \(fmt(src.y + 4.5)) 56 28 80 28",
                "scene-rc-l\(i)",
                start: 0.04 + Double(i) * 0.08,
                span: 0.16,
                style: SceneStyle(stroke: src.tone, strokeWidth: 1.6, lineCap: .round)
            )
        } + recallSources.flatMap { src -> [SceneNode] in
            [
                .rect(x: 12, y: src.y, width: 18, height: 9, rx: 2, style: .paper),
                .circle(cx: 16.5, cy: src.y + 4.5, r: 2, style: SceneStyle(fill: src.tone)),
                .path(d: "M20.5 \(fmt(src.y + 4.5))H26", style: SceneStyle.line.withStrokeWidth(1.4)),
            ]
        } + [
            .rect(x: 80, y: 10, width: 38, height: 36, rx: 3, style: SceneStyle.paper.withStroke(.accent, width: 1.5)),
        ] + [(19.0, 112.0), (27.0, 106.0), (35.0, 110.0)].enumerated().flatMap { i, row -> [SceneNode] in
            [
                .path(d: "M86 \(fmt(row.0))H\(fmt(row.1))", style: SceneStyle.line.withStrokeWidth(1.5)),
                drawnLine("M86 \(fmt(row.0))H\(fmt(row.1))", "scene-rc-h\(i)", start: 0.24 + Double(i) * 0.1, span: 0.1),
            ]
        } + [
            popIn("scene-rc-ok", at: 0.6, doneBadge(x: 118, y: 11)),
        ]
    )

    // MARK: - war-room
    private static let warRoomSeats: [Double] = [30, 66, 102]

    private static let warRoomScene = ActivitySceneDefinition(
        kind: .warRoom,
        nodes: warRoomSeats.flatMap { cx -> [SceneNode] in
            [
                .circle(cx: cx, cy: 10, r: 6, style: SceneStyle.paper.withStroke(.accent, width: 1.2)),
                .circle(cx: cx, cy: 8.5, r: 1.8, style: .accent),
                .path(d: "M\(fmt(cx - 3)) 14a3 2.6 0 0 1 6 0", style: SceneStyle.lineAccent.withStrokeWidth(1.2)),
            ]
        } + warRoomSeats.enumerated().map { i, cx -> SceneNode in
            slideIn("scene-wr-p\(i)", at: 0.04 + Double(i) * 0.07, dy: -6, span: 0.08, [
                .rect(x: cx - 7, y: 20, width: 14, height: 16, rx: 2, style: .paper),
                .path(d: "M\(fmt(cx - 4)) 25H\(fmt(cx + 4)) M\(fmt(cx - 4)) 29H\(fmt(cx + 2)) M\(fmt(cx - 4)) 33H\(fmt(cx + 3))", style: SceneStyle.line.withStrokeWidth(1.2)),
            ])
        } + [
            .path(
                d: "M38 27Q48 20 58 27 M74 27Q84 20 94 27",
                style: SceneStyle(stroke: .stateProgress, strokeWidth: 1.4, lineCap: .round, dashArray: [2, 2]).withAnimation(
                    storyAnim("scene-wr-x", [
                        .at(0.0, opacity: 0),
                        .at(0.26, opacity: 0),
                        .at(0.3, opacity: 1),
                        .at(0.42, opacity: 0.3),
                        .at(0.48, opacity: 1),
                        .at(0.88, opacity: 1),
                        .at(1.0, opacity: 0),
                    ])
                )
            ),
        ] + ["M30 37Q30 46 55 47", "M66 37V42", "M102 37Q102 46 77 47"].map { (d: String) -> SceneNode in
            drawnLine(d, "scene-wr-s", start: 0.52, span: 0.12, style: SceneStyle.lineDone.withStrokeWidth(1.4))
        } + [
            popIn("scene-wr-v", at: 0.64, [
                .rect(x: 55, y: 42, width: 22, height: 10, rx: 2, style: SceneStyle.paper.withStroke(.stateDone, width: 1.4)),
                .path(d: "M60 47H72", style: SceneStyle.lineDone.withStrokeWidth(1.5)),
            ] + doneBadge(x: 80, y: 42)),
        ]
    )

    // MARK: - eval
    private static func evalBar(_ name: String, y: Double, width: Double, fill: SceneColorToken, midway: Double, finish: Double) -> SceneNode {
        .rect(
            x: 30, y: y, width: width, height: 8, rx: 4,
            style: SceneStyle(fill: fill).withOrigin(.leftCenter).withAnimation(
                storyAnim(name, [
                    .at(0.0, sx: 0.08, sy: 1),
                    .at(0.04, sx: 0.08, sy: 1),
                    .at(0.24, sx: midway, sy: 1),
                    .at(finish, identityTransform: true),
                    .at(0.88, identityTransform: true),
                    .at(1.0, sx: 0.08, sy: 1),
                ])
            )
        )
    }

    private static let evalScene = ActivitySceneDefinition(
        kind: .eval,
        nodes: [
            .text(x: 22, y: 19.5, string: "A", fontSize: 7, fontWeight: 700, anchor: .middle, fill: .textTertiary),
            .text(x: 22, y: 33.5, string: "B", fontSize: 7, fontWeight: 700, anchor: .middle, fill: .textTertiary),
            .rect(x: 30, y: 13, width: 76, height: 8, rx: 4, style: SceneStyle(fill: .surfaceSunken)),
            .rect(x: 30, y: 27, width: 76, height: 8, rx: 4, style: SceneStyle(fill: .surfaceSunken)),
            evalBar("scene-ev-a", y: 13, width: 52, fill: .accent, midway: 0.85, finish: 0.5),
            evalBar("scene-ev-b", y: 27, width: 70, fill: .stateDone, midway: 0.45, finish: 0.58),
            popIn("scene-ev-w", at: 0.62, doneBadge(x: 110, y: 31)),
        ] + evalCaseSlots + evalCaseResults
    )

    private static func evalCaseX(_ i: Int) -> Double { 34 + Double(i) * 9 }

    private static let evalCaseSlots: [SceneNode] = (0..<8).map { i in
        .circle(cx: evalCaseX(i), cy: 46, r: 2.4, style: SceneStyle(stroke: .borderStrong, strokeWidth: 1.2))
    }

    /// Cases resolve in two batches; one regresses (warm) in the first.
    private static let evalCaseResults: [SceneNode] = {
        let batches: [[SceneColorToken]] = [
            [.stateDone, .stateDone, .stateProgress, .stateDone],
            [.stateDone, .stateDone, .stateDone, .stateDone],
        ]
        return batches.enumerated().map { batch, tones in
            let dots: [SceneNode] = tones.enumerated().map { j, tone in
                .circle(cx: evalCaseX(batch * 4 + j), cy: 46, r: 2.4, style: SceneStyle(fill: tone))
            }
            return slideIn("scene-ev-d\(batch)", at: 0.2 + Double(batch) * 0.2, span: 0.06, dots)
        }
    }()

    // MARK: - reader (Deep Reader)
    private static func readerHighlight(_ name: String, y: Double, width: Double, fill: SceneColorToken, start: Double) -> SceneNode {
        .rect(
            x: 33, y: y - 2.5, width: width, height: 5, rx: 1,
            style: SceneStyle(fill: fill, fillOpacity: 0.45).withOrigin(.leftCenter).withAnimation(
                storyAnim(name, easing: .easeInOut, [
                    .at(0.0, sx: 0, sy: 1),
                    .at(start, sx: 0, sy: 1),
                    .at(start + 0.18, identityTransform: true),
                    .at(0.88, identityTransform: true),
                    .at(1.0, sx: 0, sy: 1),
                ])
            )
        )
    }

    private static let readerScene = ActivitySceneDefinition(
        kind: .reader,
        nodes: [
            .rect(x: 28, y: 4, width: 56, height: 48, rx: 2, style: .paper),
            readerHighlight("scene-rd-h0", y: 18, width: 42, fill: .stateProgress, start: 0.06),
            readerHighlight("scene-rd-h1", y: 30, width: 38, fill: .accent, start: 0.32),
            .path(
                d: "M34 12H78 M34 18H74 M34 24H78 M34 30H70 M34 36H78 M34 42H66",
                style: SceneStyle.line.withStrokeWidth(1.5).withOpacity(0.85)
            ),
            drawnLine("M72 30H90", "scene-rd-c", start: 0.52, span: 0.08, style: SceneStyle.lineAccent.withStrokeWidth(1.2)),
            slideIn("scene-rd-n", at: 0.58, dx: -6, [
                .rect(x: 90, y: 22, width: 32, height: 18, rx: 2, style: SceneStyle.paper.withStroke(.accent, width: 1.3)),
                .path(d: "M95 28.5H117 M95 33.5H110", style: SceneStyle.line.withStrokeWidth(1.4)),
            ]),
        ]
    )

    // MARK: - skills
    private static let skillChipsY: [Double] = [8, 23, 38]

    private static let skillsScene = ActivitySceneDefinition(
        kind: .skills,
        nodes: skillChipsY.map { y -> SceneNode in
            drawnLine("M42 \(fmt(y + 4.5))C52 \(fmt(y + 4.5)) 52 28 60 28", "scene-sk-l", start: 0.04, span: 0.16, style: SceneStyle.line.withStrokeWidth(1.3))
        } + skillChipsY.flatMap { y -> [SceneNode] in
            [
                .rect(x: 12, y: y, width: 30, height: 9, rx: 2, style: .paper),
                .path(d: "M17 \(fmt(y + 4.5))H32", style: SceneStyle.line.withStrokeWidth(1.4)),
            ]
        } + [
            .circle(cx: 37, cy: 27.5, r: 2.2, style: .warm),
            .rect(x: 60, y: 6, width: 48, height: 44, rx: 3, style: SceneStyle.paper.withStroke(.accent, width: 1.5)),
            .path(d: "M66 13H88", style: SceneStyle.lineAccent.withStrokeWidth(2)),
        ] + [(22.0, 100.0), (31.0, 96.0), (40.0, 98.0)].enumerated().map { i, row -> SceneNode in
            slideIn("scene-sk-r\(i)", at: 0.24 + Double(i) * 0.1, dx: -4, span: 0.08, [
                .circle(cx: 68, cy: row.0, r: 3, style: .accent),
                .text(x: 68, y: row.0 + 1.5, string: "\(i + 1)", fontSize: 4.2, fontWeight: 700, anchor: .middle, fill: .surface),
                .path(d: "M74 \(fmt(row.0))H\(fmt(row.1))", style: SceneStyle.line.withStrokeWidth(1.4)),
            ])
        } + [
            .path(
                d: sparklePath(x: 108, y: 8, s: 5.5),
                style: SceneStyle.warm.withOrigin(.center).withAnimation(
                    storyAnim("scene-sk-sp", [
                        .at(0.0, rot: 0, scale: 0),
                        .at(0.56, rot: 0, scale: 0),
                        .at(0.62, rot: 45, scale: 1.3),
                        .at(0.66, rot: 90, scale: 1),
                        .at(0.88, rot: 90, scale: 1),
                        .at(1.0, rot: 90, scale: 0),
                    ])
                ).withBaseTransform(MotionTransform(rot: 90))
            ),
        ]
    )

    // MARK: - machine (a VM, container or remote host)
    private static let machinePromptRows: [(y: Double, end: Double)] = [(15, 82), (22, 94), (29, 72)]

    /// The host links to a machine that powers on, boots, and runs the command at its prompt.
    private static let machineScene = ActivitySceneDefinition(
        kind: .machine,
        nodes: [
            .rect(x: 12, y: 19, width: 16, height: 12, rx: 2, style: .paper),
            .path(d: "M15.5 23.5H24.5 M15.5 27H21.5", style: SceneStyle.line.withStrokeWidth(1.2)),
            drawnLine("M28 25H36", "scene-mc-link", start: 0.02, span: 0.06, style: SceneStyle.lineAccent.withStrokeWidth(1.5)),
            .path(d: "M67 43h10l2 6H65z", style: .paper),
            .path(d: "M56 50.5H88", style: .line),
            .rect(x: 36, y: 3, width: 72, height: 40, rx: 4, style: .paper),
            .rect(x: 41, y: 8, width: 62, height: 28, rx: 2, style: SceneStyle(fill: .surfaceSunken)),
            .circle(cx: 101, cy: 39.5, r: 1.4, style: .muted),
            popIn("scene-mc-led", at: 0.04, [.circle(cx: 101, cy: 39.5, r: 1.4, style: .done)]),
            // Booting: a power glyph over a filling bar, gone once the prompt appears.
            .group(
                style: SceneStyle.none.withOpacity(0).withAnimation(
                    storyAnim("scene-mc-boot", [
                        .at(0.0, opacity: 0),
                        .at(0.06, opacity: 0),
                        .at(0.1, opacity: 1),
                        .at(0.4, opacity: 1),
                        .at(0.45, opacity: 0),
                        .at(1.0, opacity: 0),
                    ])
                ),
                children: [
                    .path(
                        d: "M69.4 14.6a4.2 4.2 0 1 0 5.2 0M72 12.6v4.4",
                        style: SceneStyle.lineAccent.withStrokeWidth(1.5)
                    ),
                    .rect(x: 56, y: 26, width: 32, height: 3, rx: 1.5, style: SceneStyle(fill: .borderSubtle)),
                    .rect(
                        x: 56, y: 26, width: 32, height: 3, rx: 1.5,
                        style: SceneStyle.accent.withOrigin(.leftCenter).withAnimation(
                            storyAnim("scene-mc-bar", easing: .linear, [
                                .at(0.0, sx: 0),
                                .at(0.1, sx: 0),
                                .at(0.4, sx: 1),
                                .at(1.0, sx: 1),
                            ])
                        )
                    ),
                ]
            ),
        ] + machinePromptRows.enumerated().flatMap { i, row -> [SceneNode] in
            let at = 0.46 + Double(i) * 0.1
            let last = i == machinePromptRows.count - 1
            return [
                slideIn("scene-mc-p\(i)", at: at, dx: -3, span: 0.06, [
                    .path(
                        d: "M46 \(fmt(row.y - 2.2))l2.4 2.2-2.4 2.2",
                        style: SceneStyle.lineAccent.withStrokeWidth(1.3).withLineJoin(.round)
                    ),
                ]),
                drawnLine(
                    "M52 \(fmt(row.y))H\(fmt(row.end))", "scene-mc-l\(i)", start: at + 0.02, span: 0.1,
                    style: (last ? SceneStyle.lineDone : SceneStyle.line).withStrokeWidth(1.6)
                ),
            ]
        } + [
            .rect(
                x: 74.5, y: 27, width: 3, height: 4, rx: 0.5,
                style: SceneStyle.accent.withAnimation(
                    storyAnim("scene-mc-cur", easing: .linear, [
                        .at(0.0, opacity: 0),
                        .at(0.78, opacity: 0),
                        .at(0.79, opacity: 1),
                        .at(0.83, opacity: 1),
                        .at(0.84, opacity: 0),
                        .at(0.87, opacity: 0),
                        .at(0.88, opacity: 1),
                        .at(1.0, opacity: 0),
                    ])
                )
            ),
            popIn("scene-mc-ok", at: 0.78, doneBadge(x: 106, y: 7)),
        ]
    )
}
