// Draws the app's icon and writes it as an .icns file:
//   swift icon.swift AppIcon.icns
// A flame (FHIR) comes out of a pipe, on the rounded square of macOS icons.
import AppKit

func color(_ hex: UInt32) -> CGColor {
    CGColor(
        srgbRed: CGFloat(hex >> 16 & 0xff) / 255, green: CGFloat(hex >> 8 & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255, alpha: 1)
}

func gradient(_ c: CGContext, _ path: CGPath, _ from: UInt32, _ to: UInt32, _ a: CGPoint, _ b: CGPoint) {
    c.saveGState()
    c.addPath(path)
    c.clip()
    let g = CGGradient(
        colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: [color(from), color(to)] as CFArray,
        locations: nil)!
    c.drawLinearGradient(g, start: a, end: b, options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
    c.restoreGState()
}

func rounded(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat) -> CGPath {
    CGPath(roundedRect: CGRect(x: x, y: y, width: w, height: h), cornerWidth: r, cornerHeight: r, transform: nil)
}

/// The icon on a 1024-point square, with y going up.
func draw(_ c: CGContext) {
    // Apple's icon grid: an 824-point square in the middle of 1024.
    let square = rounded(100, 100, 824, 824, 185)
    c.saveGState()
    c.setShadow(offset: CGSize(width: 0, height: -10), blur: 24, color: CGColor(gray: 0, alpha: 0.35))
    c.addPath(square)
    c.setFillColor(color(0x4f3f83))
    c.fillPath()
    c.restoreGState()
    gradient(c, square, 0x7262b7, 0x3a2d68, CGPoint(x: 512, y: 924), CGPoint(x: 512, y: 100))

    // The pipe: in from the left edge, round a bend, and up.
    c.saveGState()
    c.addPath(square)
    c.clip()
    let line = CGMutablePath()
    line.move(to: CGPoint(x: 60, y: 300))
    line.addLine(to: CGPoint(x: 392, y: 300))
    line.addArc(tangent1End: CGPoint(x: 512, y: 300), tangent2End: CGPoint(x: 512, y: 430), radius: 120)
    line.addLine(to: CGPoint(x: 512, y: 470))
    let pipe = line.copy(strokingWithWidth: 150, lineCap: .butt, lineJoin: .round, miterLimit: 10)
    gradient(c, pipe, 0xf7f6fb, 0xbfb8da, CGPoint(x: 400, y: 420), CGPoint(x: 560, y: 220))
    // The flanges: one at the mouth, one on the straight part.
    gradient(c, rounded(402, 446, 220, 64, 20), 0xffffff, 0xcdc7e3, CGPoint(x: 402, y: 510), CGPoint(x: 622, y: 446))
    gradient(c, rounded(236, 190, 64, 220, 20), 0xffffff, 0xcdc7e3, CGPoint(x: 236, y: 410), CGPoint(x: 300, y: 190))
    c.restoreGState()

    // The flame, and a smaller, lighter one inside it.
    let flame = CGMutablePath()
    flame.move(to: CGPoint(x: 536, y: 846))
    flame.addCurve(to: CGPoint(x: 672, y: 626), control1: CGPoint(x: 552, y: 766), control2: CGPoint(x: 672, y: 726))
    flame.addCurve(to: CGPoint(x: 512, y: 528), control1: CGPoint(x: 672, y: 562), control2: CGPoint(x: 604, y: 528))
    flame.addCurve(to: CGPoint(x: 352, y: 634), control1: CGPoint(x: 420, y: 528), control2: CGPoint(x: 352, y: 564))
    flame.addCurve(to: CGPoint(x: 424, y: 756), control1: CGPoint(x: 352, y: 690), control2: CGPoint(x: 396, y: 712))
    flame.addCurve(to: CGPoint(x: 462, y: 694), control1: CGPoint(x: 432, y: 722), control2: CGPoint(x: 442, y: 704))
    flame.addCurve(to: CGPoint(x: 536, y: 846), control1: CGPoint(x: 476, y: 764), control2: CGPoint(x: 520, y: 790))
    flame.closeSubpath()
    gradient(c, flame, 0xffb02e, 0xf0442a, CGPoint(x: 512, y: 540), CGPoint(x: 512, y: 846))
    let core = CGMutablePath()
    core.move(to: CGPoint(x: 526, y: 686))
    core.addCurve(to: CGPoint(x: 592, y: 588), control1: CGPoint(x: 534, y: 648), control2: CGPoint(x: 592, y: 632))
    core.addCurve(to: CGPoint(x: 512, y: 528), control1: CGPoint(x: 592, y: 550), control2: CGPoint(x: 556, y: 528))
    core.addCurve(to: CGPoint(x: 432, y: 588), control1: CGPoint(x: 468, y: 528), control2: CGPoint(x: 432, y: 550))
    core.addCurve(to: CGPoint(x: 526, y: 686), control1: CGPoint(x: 432, y: 636), control2: CGPoint(x: 508, y: 640))
    core.closeSubpath()
    gradient(c, core, 0xfff3c4, 0xffd45e, CGPoint(x: 512, y: 528), CGPoint(x: 512, y: 686))
}

func png(_ pixels: Int) -> Data {
    let c = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    c.interpolationQuality = .high
    c.scaleBy(x: CGFloat(pixels) / 1024, y: CGFloat(pixels) / 1024)
    draw(c)
    return NSBitmapImageRep(cgImage: c.makeImage()!).representation(using: .png, properties: [:])!
}

guard CommandLine.arguments.count == 2 else {
    FileHandle.standardError.write(Data("usage: swift icon.swift AppIcon.icns\n".utf8))
    exit(2)
}
let files = FileManager.default
let set = files.temporaryDirectory.appendingPathComponent("AppIcon-\(getpid()).iconset")
try files.createDirectory(at: set, withIntermediateDirectories: true)
defer { try? files.removeItem(at: set) }
for points in [16, 32, 128, 256, 512] {
    try png(points).write(to: set.appendingPathComponent("icon_\(points)x\(points).png"))
    try png(points * 2).write(to: set.appendingPathComponent("icon_\(points)x\(points)@2x.png"))
}
let iconutil = Process()
iconutil.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
iconutil.arguments = ["-c", "icns", set.path, "-o", CommandLine.arguments[1]]
try iconutil.run()
iconutil.waitUntilExit()
exit(iconutil.terminationStatus)
