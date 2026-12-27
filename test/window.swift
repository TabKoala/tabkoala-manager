// Prints the number of the Manager's window, for screencapture. Fails while there is none.
import CoreGraphics
import Foundation

let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for window in windows where window[kCGWindowOwnerName as String] as? String == "TabKoala Manager" {
  // The title is only there if the system lets this program see the screen.
  let title = window[kCGWindowName as String] as? String ?? "TabKoala Manager"
  if window[kCGWindowLayer as String] as? Int == 0, title == "TabKoala Manager" {
    print(window[kCGWindowNumber as String] as? Int ?? 0)
    exit(0)
  }
}
exit(1)
