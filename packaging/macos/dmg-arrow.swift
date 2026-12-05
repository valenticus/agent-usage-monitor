import AppKit

// Usage: dmg-arrow.swift OUT.png WIDTH HEIGHT CENTER_X CENTER_Y ARROW_WIDTH SCALE
// Sizes are in points with a top-left origin (Finder content coordinates).
// Renders an opaque white canvas with a gray arrow whose visible extent
// (including round caps) is ARROW_WIDTH points, centered at (CENTER_X, CENTER_Y).
// SCALE 1 gives a 72 dpi image and SCALE 2 a 144 dpi image of the same point size.
let args = CommandLine.arguments
guard args.count == 8,
      let width = Double(args[2]), let height = Double(args[3]),
      let centerX = Double(args[4]), let centerYTop = Double(args[5]),
      let arrowWidth = Double(args[6]), let scale = Double(args[7]), scale == 1 || scale == 2 else {
    fatalError("usage: dmg-arrow.swift OUT.png WIDTH HEIGHT CENTER_X CENTER_Y ARROW_WIDTH SCALE")
}
guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: Int(width * scale), pixelsHigh: Int(height * scale),
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else {
    fatalError("Could not allocate DMG background")
}
rep.size = NSSize(width: width, height: height)
guard let context = NSGraphicsContext(bitmapImageRep: rep) else { fatalError("No graphics context") }
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = context
NSColor.white.setFill()
NSRect(x: 0, y: 0, width: width, height: height).fill()

let centerY = height - centerYTop
let lineWidth = 7.0
let half = (arrowWidth - lineWidth) / 2  // centerline half-extent; caps add lineWidth / 2
let head = arrowWidth * 0.3
let path = NSBezierPath()
path.lineWidth = lineWidth
path.lineCapStyle = .round
path.lineJoinStyle = .round
path.move(to: NSPoint(x: centerX - half, y: centerY))
path.line(to: NSPoint(x: centerX + half, y: centerY))
path.move(to: NSPoint(x: centerX + half - head, y: centerY + head))
path.line(to: NSPoint(x: centerX + half, y: centerY))
path.line(to: NSPoint(x: centerX + half - head, y: centerY - head))
NSColor(calibratedWhite: 0.58, alpha: 1).setStroke()
path.stroke()
NSGraphicsContext.restoreGraphicsState()

guard let png = rep.representation(using: .png, properties: [:]) else {
    fatalError("Could not render DMG layout arrow")
}
try png.write(to: URL(fileURLWithPath: args[1]), options: .atomic)
