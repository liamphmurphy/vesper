# Activity scene fixtures

Shared parity fixtures for the Mac app's native activity scenes (`macos/Sources/VesperCore/Native/ActivityScene*.swift`),
extracted from the web's source of truth:

- `web/lib/chat-ui.ts` (`ChatStatusKind`, 59 total kinds)
- `web/app/(app)/chat/_components/activity-scene.tsx` (`SCENES`, `SCENE_OF`, `HOLD_MS`, `FADE_MS`, `WIND_DOWN_MS`)
- `web/app/globals.css` (all `.scene-*` animation rules and `@keyframes scene-*`)

Regenerate `fixtures.json` with:

```bash
node web/scripts/activity-scene-fixtures.mjs
```

`ActivitySceneTests` (`make -C macos test`) verifies 100% coverage of every `ChatStatusKind`,
split alias mapping, transition timings, and animation durations/easings/directions/fill modes/keyframe stops.

## Chat tools

`chat-tools.json` lists every MCP tool a chat or Space Coordinator can call. `TestChatToolsFixture`
(`server/internal/agentapi`) keeps it equal to the server's `chatTools` and `coordinatorTools`, and
`ChatToolSceneCoverageTests` fails for any tool in it that `ChatTurnActivity.statusOf` leaves on the
generic "working on it" scene. After adding a chat tool, regenerate the list and give the tool a scene:

```bash
cd server && go test ./internal/agentapi -run TestChatToolsFixture -update
```
