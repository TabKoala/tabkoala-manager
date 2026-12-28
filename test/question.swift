// Prints "front" if the question window is on the screen and no window of an app covers it.
import Cocoa

let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
func owner(_ window: [String: Any]) -> String { window[kCGWindowOwnerName as String] as? String ?? "" }
func bounds(_ window: [String: Any]) -> CGRect {
  CGRect(dictionaryRepresentation: window[kCGWindowBounds as String] as! CFDictionary)!
}
// The question is the only window of the Manager that is this narrow.
guard let at = windows.firstIndex(where: { owner($0).lowercased().contains("tabkoala") && bounds($0).width == 360 })
else {
  print("there is no question window")
  exit(0)
}
// The list runs from front to back. Layers from 20 on belong to the system, such as the menu bar.
let above = windows[..<at].filter {
  ($0[kCGWindowLayer as String] as! Int) < 20 && bounds($0).intersects(bounds(windows[at]))
}
print(above.isEmpty ? "front" : "covered by \(above.map(owner))")
