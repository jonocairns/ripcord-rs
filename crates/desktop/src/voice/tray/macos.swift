// AppKit and GPUI share the main thread. Never enter menu tracking while
// the GPUI controller that supplied the rows is still borrowed.
import AppKit

@MainActor
private final class VoiceTray: NSObject, NSMenuDelegate {
    let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    var pending = NSMenu()
    var send: ((Int) -> Void)?

    @objc func open() { send?(-1) }
    @objc func choose(_ sender: NSMenuItem) { send?(sender.tag) }

    func show() {
        item.menu?.cancelTracking()
        let menu = pending
        pending = NSMenu()
        menu.delegate = self
        item.menu = menu
        // Use the run loop, not the main dispatch queue: GPUI needs that
        // queue to update or remove the item while AppKit tracks the menu.
        perform(#selector(present(_:)), with: menu, afterDelay: 0)
    }

    @objc private func present(_ menu: NSMenu) {
        guard item.menu === menu else { return }
        item.button?.performClick(nil)
    }

    func menuDidClose(_ menu: NSMenu) {
        // Ask Rust for fresh actions on the next click, including after Escape.
        if item.menu === menu {
            item.menu = nil
            send?(-2) // Release the display pause even on cancellation.
        }
    }
}

@MainActor @_cdecl("rc_tray_new")
public func rcTrayNew(
    _ ctx: UnsafeRawPointer, _ send: @convention(c) (UnsafeRawPointer, Int) -> Void
) -> UnsafeMutableRawPointer? {
    let tray = VoiceTray()
    guard let button = tray.item.button else {
        NSStatusBar.system.removeStatusItem(tray.item)
        return nil
    }
    tray.send = { send(ctx, $0) }
    button.image = NSImage(systemSymbolName: "waveform", accessibilityDescription: "Ripcord voice")
    button.imagePosition = .imageLeading
    button.target = tray
    button.action = #selector(VoiceTray.open)
    button.sendAction(on: [.leftMouseUp, .rightMouseUp])
    return Unmanaged.passRetained(tray).toOpaque()
}

@MainActor @_cdecl("rc_tray_update")
public func rcTrayUpdate(_ handle: UnsafeRawPointer, _ live: Bool, _ tip: UnsafePointer<UInt8>, _ len: Int) {
    let button = Unmanaged<VoiceTray>.fromOpaque(handle).takeUnretainedValue().item.button
    let text = String(decoding: UnsafeBufferPointer(start: tip, count: len), as: UTF8.self)
    button?.title = live ? "LIVE" : ""
    button?.toolTip = text
    button?.setAccessibilityLabel(text)
}

@MainActor @_cdecl("rc_tray_add")
public func rcTrayAdd(_ handle: UnsafeRawPointer, _ label: UnsafePointer<UInt8>, _ len: Int, _ enabled: Bool) {
    let tray = Unmanaged<VoiceTray>.fromOpaque(handle).takeUnretainedValue()
    let menu = tray.pending
    let title = String(decoding: UnsafeBufferPointer(start: label, count: len), as: UTF8.self)
    if title.isEmpty {
        menu.addItem(.separator())
    } else if !enabled {
        menu.addItem(.sectionHeader(title: title))
    } else {
        let row = NSMenuItem(title: title, action: #selector(VoiceTray.choose(_:)), keyEquivalent: "")
        row.tag = menu.numberOfItems
        row.target = tray
        menu.addItem(row)
    }
}

@MainActor @_cdecl("rc_tray_show")
public func rcTrayShow(_ handle: UnsafeRawPointer) {
    Unmanaged<VoiceTray>.fromOpaque(handle).takeUnretainedValue().show()
}

@MainActor @_cdecl("rc_tray_remove")
public func rcTrayRemove(_ handle: UnsafeRawPointer) {
    let tray = Unmanaged<VoiceTray>.fromOpaque(handle).takeRetainedValue()
    tray.send = nil
    tray.item.menu?.cancelTracking()
    tray.item.menu = nil
    NSStatusBar.system.removeStatusItem(tray.item)
}
