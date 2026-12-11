// Cross-process AXUIElement walk of a running app: axwalk <pid>
import ApplicationServices
let pid = pid_t(CommandLine.arguments[1])!
let app = AXUIElementCreateApplication(pid)
func attr(_ e: AXUIElement, _ name: String) -> (AXError, CFTypeRef?) {
    var value: CFTypeRef?
    let err = AXUIElementCopyAttributeValue(e, name as CFString, &value)
    return (err, value)
}
func walk(_ e: AXUIElement, _ depth: Int) {
    let role = attr(e, kAXRoleAttribute).1 as? String ?? ""
    let title = attr(e, kAXTitleAttribute).1 as? String ?? ""
    let value = attr(e, kAXValueAttribute).1 as? String ?? ""
    print(String(repeating: "  ", count: depth) + "\(role) title=\(title.debugDescription) value=\(value.debugDescription)")
    if depth > 30 { return }
    for child in (attr(e, kAXChildrenAttribute).1 as? [AXUIElement]) ?? [] { walk(child, depth + 1) }
}
let (err, windows) = attr(app, kAXWindowsAttribute)
print("AXIsProcessTrusted=\(AXIsProcessTrusted()) windows error=\(err.rawValue) count=\((windows as? [AXUIElement])?.count ?? -1)")
for w in (windows as? [AXUIElement]) ?? [] { walk(w, 0) }
