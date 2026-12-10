# Activity scene fixtures

Shared parity fixtures for the Mac app's native activity scenes (`macos/Sources/VesperCore/Native/ActivityScene*.swift`).
The first 59 kinds and their animations were extracted from the web app's `chat-ui.ts`, `activity-scene.tsx` and
`globals.css` before it was removed; the web script that generated them went with it.

A scene added since (`script`, and the feature scenes in `rust/vesper-client/src/scenes/catalog/features.rs`) is added here by
hand: append its kind to `kinds` and `uniqueScenes`, and an entry under `animations` for each keyframe animation it
uses, with the duration, easing, direction, fill mode and keyframe stops (in percent) of its definition.

`ActivitySceneTests` (`make -C macos test`) verifies 100% coverage of every kind,
split alias mapping, transition timings, and animation durations/easings/directions/fill modes/keyframe stops.

## Chat tools

`chat-tools.json` lists every MCP tool a chat or Space Coordinator can call. The Rust server's
MCP tool registry (`rust/crates/vesper-mcp`) defines `chat` and `coordinator` tools, and
`ChatToolSceneCoverageTests` (plus `rust/vesper-client/src/store/turn_activity/tests.rs`) fails
for any tool in `chat-tools.json` that `ChatTurnActivity.statusOf` leaves on the generic
"working on it" scene. After adding a chat tool, update `chat-tools.json` and give the tool a
scene, then verify with:

```bash
make test-rust && make -C macos test
```
