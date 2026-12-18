import AppKit
import SwiftUI
import VesperCore

extension VirtualMachineLibrary {
    /// Only send list metadata over the local host pipe. Paths, device settings,
    /// port forwards and shared folders belong to the native console.
    func desktopInventory() -> [String: Any] {
        let machines: [[String: Any]] = entries.map { entry in
            let config = entry.config
            let phase = existingSession(for: entry.id)?.phase ?? .stopped
            let suspended = phase == .stopped && FileManager.default.fileExists(
                atPath: VirtualMachineSession.suspendedPath(in: entry.paths)
            )
            let os = switch config.guestOs {
            case .linux: "Linux"
            case .windows: "Windows"
            case .other: "Other"
            }
            // Use only recognized distribution names, never the fallback filename.
            let distribution = config.installerPath.flatMap { path -> String? in
                guard config.guestOs == .linux else { return nil }
                let info = ivInspectInstaller(path: path)
                guard info.guestOs == .linux else { return nil }
                return info.suggestedName.split(separator: " ").first.map(String.init)
            }
            return [
                "distribution": distribution ?? "",
                "id": entry.id, "name": config.name, "os": os, "cpus": config.cpuCount,
                "memory_mb": config.memoryMib, "state": suspended ? "Suspended" : phase.label,
            ]
        }
        return [
            "action": "vm-inventory", "available": Self.isSupported,
            "machines": machines, "unreadable": loadErrors.count,
        ]
    }
}

extension Services {
    func handleMachine(_ command: String) {
        let library = VirtualMachineLibrary.shared
        if !library.loaded { library.reload() }
        if command == "vm-list" {
            if observingMachines {
                DesktopHost.emit(library.desktopInventory())
            } else {
                observingMachines = true
                track({ library.desktopInventory() }, apply: DesktopHost.emit)
            }
            return
        }
        guard VirtualMachineLibrary.isSupported else {
            DesktopHost.emit(library.desktopInventory())
            return
        }
        NSApp.activate()
        if command == "vm-install" {
            if let installerWindow, installerWindow.isVisible {
                installerWindow.makeKeyAndOrderFront(nil)
                return
            }
            let window = NSWindow(
                contentRect: .zero, styleMask: [.titled, .closable], backing: .buffered, defer: false
            )
            window.title = "Install from ISO"
            window.isReleasedWhenClosed = false
            let form = VirtualMachineSettingsSheet(mode: .create, installOnly: true, close: { [weak window] in
                window?.close()
                window?.contentViewController = nil
            }, onSave: library.createAndStart)
            let controller = NSHostingController(rootView: form)
            window.contentViewController = controller
            window.setContentSize(controller.view.fittingSize)
            window.center()
            installerWindow = window
            window.makeKeyAndOrderFront(nil)
        } else if let id = command.split(separator: " ", maxSplits: 1).last,
                  let entry = library.entry(String(id)) {
            library.open(entry, start: command.hasPrefix("vm-start "))
        } else {
            // A concurrent deletion may have removed the selected row.
            DesktopHost.emit(library.desktopInventory())
        }
    }
}
