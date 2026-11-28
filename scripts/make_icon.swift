// Draws the Silk app icon: a red silk web on a dark rounded square, with
// one dew drop. Usage: swift scripts/make_icon.swift <out.png> [size]
import AppKit
import CoreGraphics
import Foundation

let args = CommandLine.arguments
let outPath = args.count > 1 ? args[1] : "assets/icon.png"
let size = args.count > 2 ? CGFloat(Double(args[2]) ?? 1024) : 1024

func rgb(_ hex: UInt32, _ a: CGFloat = 1) -> CGColor {
    CGColor(
        red: CGFloat((hex >> 16) & 0xff) / 255,
        green: CGFloat((hex >> 8) & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255,
        alpha: a)
}

let space = CGColorSpaceCreateDeviceRGB()
guard
    let ctx = CGContext(
        data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8, bytesPerRow: 0,
        space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
else { fatalError("no context") }

let s = size / 1024  // all coordinates below are on a 1024 grid
ctx.scaleBy(x: s, y: s)

// macOS icon grid: 824x824 body centered, corner radius ~185.
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let shape = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)

// Soft drop shadow under the body.
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 30, color: rgb(0x000000, 0.45))
ctx.addPath(shape)
ctx.setFillColor(rgb(0x120d0f))
ctx.fillPath()
ctx.restoreGState()

// Background gradient, clipped to the body.
ctx.saveGState()
ctx.addPath(shape)
ctx.clip()
let bg = CGGradient(
    colorsSpace: space, colors: [rgb(0x24161a), rgb(0x0c0809)] as CFArray, locations: [0, 1])!
ctx.drawLinearGradient(
    bg, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])

// Faint red glow behind the web.
let glow = CGGradient(
    colorsSpace: space, colors: [rgb(0xe5383b, 0.28), rgb(0xe5383b, 0)] as CFArray,
    locations: [0, 1])!
let center = CGPoint(x: 512, y: 530)
ctx.drawRadialGradient(
    glow, startCenter: center, startRadius: 0, endCenter: center, endRadius: 420, options: [])

// The web: radial threads + rings that sag toward the center between
// threads, like real silk.
let spokes = 9
let rings: [CGFloat] = [70, 135, 205, 280, 360]
let outer: CGFloat = 400
func point(_ angle: CGFloat, _ r: CGFloat) -> CGPoint {
    CGPoint(x: center.x + cos(angle) * r, y: center.y + sin(angle) * r)
}
let angles = (0..<spokes).map { i -> CGFloat in
    // Slightly irregular angles look hand-spun rather than mechanical.
    let jitter: [CGFloat] = [0, 0.05, -0.04, 0.03, -0.02, 0.04, -0.05, 0.02, -0.03]
    return CGFloat(i) / CGFloat(spokes) * 2 * .pi + .pi / 2 + jitter[i]
}

ctx.setLineCap(.round)
ctx.setLineJoin(.round)
ctx.setShadow(offset: .zero, blur: 14, color: rgb(0xff4d50, 0.55))

ctx.setStrokeColor(rgb(0xe5383b, 0.95))
ctx.setLineWidth(9)
for a in angles {
    ctx.move(to: center)
    ctx.addLine(to: point(a, outer))
}
ctx.strokePath()

for (n, r) in rings.enumerated() {
    ctx.setLineWidth(max(5, 11 - CGFloat(n) * 1.2))
    ctx.setStrokeColor(rgb(n == rings.count - 1 ? 0xff5c5f : 0xe5383b, 0.95))
    for i in 0..<spokes {
        let a0 = angles[i]
        let a1 = angles[(i + 1) % spokes]
        let p0 = point(a0, r)
        let p1 = point(a1, r)
        var mid = a0 + (a1 - a0) / 2
        if a1 < a0 { mid += .pi }
        let control = point(mid, r * 0.86)
        if i == 0 { ctx.move(to: p0) }
        ctx.addQuadCurve(to: p1, control: control)
    }
    ctx.closePath()
    ctx.strokePath()
}

// Hub.
ctx.setFillColor(rgb(0xff5c5f))
ctx.fillEllipse(in: CGRect(x: center.x - 20, y: center.y - 20, width: 40, height: 40))

// One dew drop on a thread, catching the light.
ctx.setShadow(offset: .zero, blur: 22, color: rgb(0xffffff, 0.7))
let drop = point(angles[7], 305)
ctx.setFillColor(rgb(0xfff1f1))
ctx.fillEllipse(in: CGRect(x: drop.x - 24, y: drop.y - 24, width: 48, height: 48))
ctx.setShadow(offset: .zero, blur: 0, color: nil)
ctx.setFillColor(rgb(0xffffff))
ctx.fillEllipse(in: CGRect(x: drop.x - 12, y: drop.y + 2, width: 14, height: 14))
ctx.restoreGState()

// Thin highlight on the body edge.
ctx.addPath(shape)
ctx.setStrokeColor(rgb(0xffffff, 0.08))
ctx.setLineWidth(3)
ctx.strokePath()

guard let image = ctx.makeImage() else { fatalError("no image") }
let rep = NSBitmapImageRep(cgImage: image)
guard let png = rep.representation(using: .png, properties: [:]) else { fatalError("no png") }
try! png.write(to: URL(fileURLWithPath: outPath))
print("wrote \(outPath)")
