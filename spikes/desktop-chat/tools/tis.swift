// Lists, enables, selects and disables keyboard input sources.
// Usage: tis current | tis enabled <id> | tis enable <id> | tis select <id> | tis disable <id>
import Carbon

func source(_ id: String) -> TISInputSource? {
    let filter = [kTISPropertyInputSourceID as String: id] as CFDictionary
    let list = TISCreateInputSourceList(filter, true)?.takeRetainedValue() as? [TISInputSource]
    return list?.first
}

func property(_ s: TISInputSource, _ key: CFString) -> Any? {
    guard let ptr = TISGetInputSourceProperty(s, key) else { return nil }
    return Unmanaged<AnyObject>.fromOpaque(ptr).takeUnretainedValue()
}

let args = CommandLine.arguments
switch args[1] {
case "current":
    let s = TISCopyCurrentKeyboardInputSource().takeRetainedValue()
    print(property(s, kTISPropertyInputSourceID) ?? "?")
case "enabled":
    guard let s = source(args[2]) else { print("missing"); exit(1) }
    print((property(s, kTISPropertyInputSourceIsEnabled) as? Bool) ?? false)
case "enable":
    guard let s = source(args[2]) else { print("missing"); exit(1) }
    print("enable=\(TISEnableInputSource(s))")
case "select":
    guard let s = source(args[2]) else { print("missing"); exit(1) }
    let select = TISSelectInputSource(s)
    let now = TISCopyCurrentKeyboardInputSource().takeRetainedValue()
    print("select=\(select) current=\(property(now, kTISPropertyInputSourceID) ?? "?")")
case "disable":
    guard let s = source(args[2]) else { print("missing"); exit(1) }
    print("disable=\(TISDisableInputSource(s))")
default:
    exit(2)
}
