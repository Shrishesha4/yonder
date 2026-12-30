// Draws assets/icon.svg as assets/icon.png and assets/Yonder.icns. Needed only after changing the drawing:
// swiftc packaging/icon.swift -o build/icon && build/icon
import AppKit

func draw(_ pixels: Int) -> Data {
    let svg = NSImage(contentsOfFile: "assets/icon.svg")!
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels, bitsPerSample: 8, samplesPerPixel: 4,
                               hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    NSGraphicsContext.current!.imageInterpolation = .high
    svg.draw(in: NSRect(x: 0, y: 0, width: pixels, height: pixels))
    return rep.representation(using: .png, properties: [:])!
}

let set = URL(fileURLWithPath: "build/Yonder.iconset")
try? FileManager.default.createDirectory(at: set, withIntermediateDirectories: true)
for points in [16, 32, 128, 256, 512] {
    try! draw(points).write(to: set.appendingPathComponent("icon_\(points)x\(points).png"))
    try! draw(points * 2).write(to: set.appendingPathComponent("icon_\(points)x\(points)@2x.png"))
}
try! draw(512).write(to: URL(fileURLWithPath: "assets/icon.png"))
let tool = Process()
tool.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
tool.arguments = ["-c", "icns", set.path, "-o", "assets/Yonder.icns"]
try! tool.run()
tool.waitUntilExit()
exit(tool.terminationStatus)
