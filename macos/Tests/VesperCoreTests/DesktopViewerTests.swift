import XCTest
@testable import VesperCore

final class DesktopViewerTests: XCTestCase {
    func testDesktopRoutesResolveWithHomeAreaAndSharedHostGroup() {
        let registry = NativeRouteRegistry.standard(debug: false)

        let fleet = registry.resolve("/desktops")
        XCTAssertEqual(fleet?.screen, .desktops)
        XCTAssertEqual(fleet?.screen.area, .home)
        XCTAssertEqual(fleet?.screen.hostGroup, .desktops)

        let detail = registry.resolve("/desktops/vm-42")
        XCTAssertEqual(detail?.screen, .desktopDetail)
        XCTAssertEqual(detail?.params["id"], "vm-42")
        XCTAssertEqual(detail?.screen.area, .home)
        XCTAssertEqual(detail?.screen.hostGroup, .desktops)
    }

    func testUniFFIDecoderAndKeymapAcrossFFIBoundary() throws {
        let decoder = DtDesktopDecoder()

        // 6-byte header + ServerHello (4x4 @ 2x)
        var hello = Data([0x01, 0x00, 0x00, 0x00, 0x00, 0x12])
        hello.append(contentsOf: [0x00, 0x01]) // proto v1
        hello.append(contentsOf: [0x00, 0x00, 0x00, 0x04]) // width 4
        hello.append(contentsOf: [0x00, 0x00, 0x00, 0x04]) // height 4
        hello.append(contentsOf: [0x00, 0xC8]) // scale 200
        hello.append(contentsOf: [0x00, 0x00]) // BGRA + reserved
        hello.append(contentsOf: [0x00, 0x00, 0x00, 0x01]) // CAP_RAW_BGRA

        let event = try decoder.applyServerFrame(raw: hello)
        guard case .serverHello(let ver, let w, let h, let scale, _) = event else {
            return XCTFail("expected serverHello, got \(event)")
        }
        XCTAssertEqual(ver, 1)
        XCTAssertEqual(w, 4)
        XCTAssertEqual(h, 4)
        XCTAssertEqual(scale, 200)
        XCTAssertEqual(decoder.framebufferWidth(), 4)
        XCTAssertEqual(decoder.framebufferHeight(), 4)

        // FrameTiles: 2x2 raw BGRA tile at (1, 1)
        var ft = Data([0x02, 0x00, 0x00, 0x00, 0x00, 0x48]) // 72 bytes payload (28 header + 28 tile hdr + 16 px)
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07]) // seq 7
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xE7]) // ts 999
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x04]) // fb width 4
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x04]) // fb height 4
        ft.append(contentsOf: [0x00, 0xC8]) // scale 200
        ft.append(contentsOf: [0x00, 0x01]) // 1 tile
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x01]) // x=1
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x01]) // y=1
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x02]) // tw=2
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x02]) // th=2
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x08]) // stride=8
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x00]) // RawBgra + reserved
        ft.append(contentsOf: [0x00, 0x00, 0x00, 0x10]) // 16 pixel bytes
        let expectedTile = Data([
            0x10, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0xFF,
            0x70, 0x80, 0x90, 0xFF, 0xA0, 0xB0, 0xC0, 0xFF,
        ])
        ft.append(expectedTile)

        let tileEvent = try decoder.applyServerFrame(raw: ft)
        guard case .frameUpdated(let seq, _, let fw, let fh, _, let rects, let resized) = tileEvent else {
            return XCTFail("expected frameUpdated, got \(tileEvent)")
        }
        XCTAssertEqual(seq, 7)
        XCTAssertEqual(fw, 4)
        XCTAssertEqual(fh, 4)
        XCTAssertFalse(resized)
        XCTAssertEqual(rects, [DtTileRect(x: 1, y: 1, width: 2, height: 2)])
        XCTAssertEqual(decoder.copyRegionBgra(x: 1, y: 1, width: 2, height: 2), expectedTile)

        XCTAssertEqual(dtMacosKeycodeToEvdev(macosKeycode: 0x00), 30)
        XCTAssertEqual(dtMacosKeycodeToEvdev(macosKeycode: 0x24), 28)
        XCTAssertEqual(
            dtMacosModifiersToXkb(shift: true, capsLock: false, control: true, option: false, command: true),
            (1 << 0) | (1 << 2) | (1 << 6)
        )
        let helloOut = dtEncodeClientHello(width: 1280, height: 800, scaleX100: 200)
        XCTAssertEqual(helloOut.first, 0x81)
        XCTAssertEqual(helloOut.count, 6 + 18)
        XCTAssertEqual(
            dtStreamWsUrl(baseUrl: "http://127.0.0.1:8000", desktopId: "dt-1"),
            "ws://127.0.0.1:8000/api/v1/desktops/dt-1/stream"
        )
        XCTAssertEqual(
            dtPtyWsUrl(baseUrl: "http://127.0.0.1:8000", desktopId: "dt-1", cols: 120, rows: 36),
            "ws://127.0.0.1:8000/api/v1/desktops/dt-1/pty?cols=120&rows=36"
        )
        XCTAssertEqual(
            dtStepIntoRunDisplayWsUrl(terminalUrl: "ws://127.0.0.1:49100/ws?cols=120&rows=36"),
            "ws://127.0.0.1:49100/display"
        )
        let wanHello = dtEncodeClientHelloWithOptions(
            width: 1280,
            height: 800,
            scaleX100: 200,
            preferredEncoding: 2,
            enableAudio: true
        )
        XCTAssertEqual(wanHello.first, 0x81)
        XCTAssertEqual(wanHello[6 + 12], 2)

        let png = try decoder.framebufferPng()
        XCTAssertTrue(png.starts(with: Data([0x89, 0x50, 0x4E, 0x47])))

        // AudioPacket (48kHz stereo PCM S16LE)
        var audio = Data([0x05, 0x00, 0x00, 0x00, 0x00, 0x18]) // 24 bytes payload (20 hdr + 4 pcm)
        audio.append(contentsOf: [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x2B]) // ts 555
        audio.append(contentsOf: [0x00, 0x00, 0xBB, 0x80]) // 48000 Hz
        audio.append(contentsOf: [0x02, 0x01, 0x00, 0x00]) // 2ch, PCM S16LE, reserved
        audio.append(contentsOf: [0x00, 0x00, 0x00, 0x04]) // 4 bytes
        audio.append(contentsOf: [0x01, 0x02, 0x03, 0x04])
        let audioEvent = try decoder.applyServerFrame(raw: audio)
        guard case .audioPacket(let ts, let rate, let ch, let codec, let pcm) = audioEvent else {
            return XCTFail("expected audioPacket, got \(audioEvent)")
        }
        XCTAssertEqual(ts, 555)
        XCTAssertEqual(rate, 48_000)
        XCTAssertEqual(ch, 2)
        XCTAssertEqual(codec, 1)
        XCTAssertEqual(pcm, Data([0x01, 0x02, 0x03, 0x04]))
    }

    func testDesktopListDTODecodesServerJSON() throws {
        let json = """
        {
          "capabilities": {
            "available": true,
            "has_desktop_image": true,
            "supported_os": ["linux"],
            "planned_os": ["macos", "windows"]
          },
          "desktops": [
            {
              "id": "dt-1",
              "name": "ubuntu-dev-gui",
              "os": "linux",
              "transport": "vsock",
              "state": "running",
              "control_mode": "you",
              "default_mode": "terminal",
              "desktop_active": false,
              "width": 1280,
              "height": 800,
              "scale_x100": 200,
              "cpus": 4,
              "memory_mb": 4096,
              "nix_packages": ["ripgrep", "neovim"],
              "host_shares": ["/tmp/project"],
              "created_at": "2026-12-10T20:00:00Z",
              "snapshots": [
                {
                  "id": "snap-1",
                  "name": "clean-boot",
                  "created_at": "2026-12-10T20:01:00Z",
                  "size_bytes": 1024
                }
              ]
            }
          ]
        }
        """
        let decoded = try JSONDecoder().decode(DesktopListDTO.self, from: Data(json.utf8))
        XCTAssertTrue(decoded.capabilities.available)
        XCTAssertEqual(decoded.capabilities.plannedOs, ["macos", "windows"])
        XCTAssertEqual(decoded.desktops.count, 1)
        XCTAssertEqual(decoded.desktops[0].controlMode, "you")
        XCTAssertEqual(decoded.desktops[0].defaultMode, "terminal")
        XCTAssertFalse(decoded.desktops[0].desktopActive)
        XCTAssertEqual(decoded.desktops[0].nixPackages, ["ripgrep", "neovim"])
        XCTAssertEqual(decoded.desktops[0].hostShares, ["/tmp/project"])
        XCTAssertEqual(decoded.desktops[0].snapshots.first?.name, "clean-boot")
    }

    func testAPIErrorLocalizedDescriptionSurfacesServerMessage() {
        let httpErr: Error = APIError.http(
            status: 500,
            message: "start guest Wayland compositor: labwc exited (exit status: 1)"
        )
        XCTAssertEqual(
            httpErr.localizedDescription,
            "start guest Wayland compositor: labwc exited (exit status: 1)"
        )
        let timeoutErr: Error = APIError.timeout
        XCTAssertEqual(timeoutErr.localizedDescription, "Vesper didn't answer in time.")
    }

    func testStepIntoRunSyncCommandFormatting() {
        let base = URL(string: "https://vesper.tailnet.ts.net:8443")!
        XCTAssertEqual(
            DevTerminalLogic.syncCommand(base: base, port: 4102, chatId: "chat-abc"),
            "vesper sync --url https://vesper.tailnet.ts.net:4102 --dir ."
        )
        XCTAssertEqual(
            DevTerminalLogic.syncCommand(base: base, port: nil, chatId: "chat-abc"),
            "vesper sync --api-url https://vesper.tailnet.ts.net:8443 --chat chat-abc --attach --dir ."
        )
    }
}
