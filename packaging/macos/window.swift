// Starts a program in a home folder of its own and waits for its window.
//   swift window.swift <program> <home folder>
import CoreGraphics
import Foundation

let home = CommandLine.arguments[2]
try FileManager.default.createDirectory(atPath: home, withIntermediateDirectories: true)
let child = Process()
child.executableURL = URL(fileURLWithPath: CommandLine.arguments[1])
var environment = ProcessInfo.processInfo.environment
environment["HOME"] = home
environment["CFFIXED_USER_HOME"] = home
child.environment = environment
try child.run()

func stop(_ message: String, _ status: Int32) -> Never {
    print(message)
    child.terminate()
    child.waitUntilExit()
    exit(status)
}

let deadline = ProcessInfo.processInfo.systemUptime + 45
while ProcessInfo.processInfo.systemUptime < deadline {
    guard child.isRunning else { stop("The program ended before it showed a window.", 1) }
    let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
    for window in windows as? [[String: Any]] ?? [] {
        guard window[kCGWindowOwnerPID as String] as? Int32 == child.processIdentifier,
              window[kCGWindowLayer as String] as? Int == 0,
              let bounds = window[kCGWindowBounds as String] as? [String: NSNumber],
              let width = bounds["Width"], let height = bounds["Height"],
              width.doubleValue > 200, height.doubleValue > 120 else { continue }
        stop("The program showed a \(width) by \(height) window.", 0)
    }
    Thread.sleep(forTimeInterval: 0.25)
}
stop("The program did not show a window.", 1)
