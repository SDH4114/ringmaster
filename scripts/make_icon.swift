// Draws the Ringmaster app icon: a round gold ring (a tube, not a flat
// band), facing us with a slight lean to the right, glowing on a dark
// rounded square.
// Usage: swift scripts/make_icon.swift <out.png> [size]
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

let s = size / 1024  // all coordinates below are on a 1024 grid (y up)
ctx.scaleBy(x: s, y: s)

func gradient(_ stops: [(UInt32, CGFloat)], _ locations: [CGFloat]) -> CGGradient {
    CGGradient(
        colorsSpace: space, colors: stops.map { rgb($0.0, $0.1) } as CFArray,
        locations: locations)!
}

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

ctx.saveGState()
ctx.addPath(shape)
ctx.clip()

// Background: warm black, a little lighter at the top.
ctx.drawLinearGradient(
    gradient([(0x24201a, 1), (0x0a0907, 1)], [0, 1]),
    start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])

let center = CGPoint(x: 512, y: 520)

// A soft spotlight from the top.
ctx.drawRadialGradient(
    gradient([(0xfff1c9, 0.16), (0xfff1c9, 0)], [0, 1]),
    startCenter: CGPoint(x: 512, y: 700), startRadius: 0,
    endCenter: CGPoint(x: 512, y: 600), endRadius: 460, options: [])

// Warm glow under the ring.
ctx.drawRadialGradient(
    gradient([(0xf5c451, 0.40), (0xf5c451, 0.10), (0xf5c451, 0)], [0, 0.5, 1]),
    startCenter: center, startRadius: 0, endCenter: center, endRadius: 400, options: [])

// The ring stands, leaned a little back (squashed vertically) and turned
// a little to the right (narrower, its top tipped right); its thickness
// shows at the lower left.
let sx: CGFloat = 0.95
let sy: CGFloat = 0.985
let turn: CGFloat = -0.20
let back = CGPoint(x: -0.78, y: -0.62)

/// A ring-shaped ellipse of radius `r`; `dy` < 0 is that far into the
/// ring's thickness (toward its back face).
func ellipse(_ r: CGFloat, dy: CGFloat = 0) -> CGPath {
    let k = -dy
    var t = CGAffineTransform(translationX: center.x + back.x * k, y: center.y + back.y * k)
        .rotated(by: turn)
        .scaledBy(x: sx, y: sy)
    return CGPath(ellipseIn: CGRect(x: -r, y: -r, width: 2 * r, height: 2 * r), transform: &t)
}
func point(_ r: CGFloat, _ angle: CGFloat) -> CGPoint {
    let p = CGPoint(x: r * cos(angle) * sx, y: r * sin(angle) * sy)
    return CGPoint(
        x: center.x + p.x * cos(turn) - p.y * sin(turn),
        y: center.y + p.x * sin(turn) + p.y * cos(turn))
}
func fill(_ paths: [CGPath], _ g: CGGradient, from: CGPoint, to: CGPoint) {
    ctx.saveGState()
    let path = CGMutablePath()
    for p in paths { path.addPath(p) }
    ctx.addPath(path)
    ctx.clip(using: .evenOdd)
    ctx.drawLinearGradient(g, start: from, end: to, options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
    ctx.restoreGState()
}

// The ring: a tube of gold (round in section, like a real ring), not a
// flat band. Drawn as thin strokes from its inner to its outer edge, dark
// at both edges and bright along the crest; then light from the upper
// left, shade at the lower right, a shine and a glint.
let outerR: CGFloat = 270
let innerR: CGFloat = 196
let tube = outerR - innerR
let midR = (outerR + innerR) / 2

func bandPath(_ inner: CGFloat, _ outer: CGFloat, dy: CGFloat = 0) -> CGPath {
    let p = CGMutablePath()
    p.addPath(ellipse(outer, dy: dy))
    p.addPath(ellipse(inner, dy: dy))
    return p
}

// A soft shadow and glow under the ring.
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: -8, height: -16), blur: 50, color: rgb(0x000000, 0.7))
ctx.addPath(bandPath(innerR, outerR, dy: -6))
ctx.setFillColor(rgb(0x3a2604))
ctx.fillPath(using: .evenOdd)
ctx.restoreGState()
ctx.saveGState()
ctx.setShadow(offset: .zero, blur: 60, color: rgb(0xf2a81f, 0.45))
ctx.addPath(bandPath(innerR, outerR))
ctx.setFillColor(rgb(0x6b4608))
ctx.fillPath(using: .evenOdd)
ctx.restoreGState()

// The tube: across its width, brightness follows a round profile.
func lerp(_ a: UInt32, _ b: UInt32, _ t: CGFloat) -> UInt32 {
    var out: UInt32 = 0
    for shift in [16, 8, 0] as [UInt32] {
        let x = CGFloat((a >> shift) & 0xff), y = CGFloat((b >> shift) & 0xff)
        out |= UInt32((x + (y - x) * t).rounded()) << shift
    }
    return out
}
let steps = 90
for i in 0..<steps {
    let t = (CGFloat(i) + 0.5) / CGFloat(steps)  // 0 inner edge .. 1 outer edge
    // The crest sits a little outward (light comes from the front).
    let n = max(0, cos(.pi * (t - 0.56) * 0.95))
    let color = n < 0.5
        ? lerp(0x3a2302, 0xc98a12, n / 0.5)
        : lerp(0xc98a12, 0xffd970, (n - 0.5) / 0.5)
    ctx.saveGState()
    ctx.addPath(ellipse(innerR + tube * t))
    ctx.setLineWidth(tube / CGFloat(steps) * 2.2)
    ctx.setStrokeColor(rgb(color))
    ctx.strokePath()
    ctx.restoreGState()
}

// Light from the upper left, shade at the lower right, over the tube only.
ctx.saveGState()
ctx.addPath(bandPath(innerR, outerR))
ctx.clip(using: .evenOdd)
ctx.drawLinearGradient(
    gradient([(0xfff3cc, 0.18), (0xfff3cc, 0), (0x140b00, 0), (0x140b00, 0.6)], [0, 0.4, 0.55, 1]),
    start: point(outerR, 2.3), end: point(outerR, -0.85), options: [])
ctx.restoreGState()

// The shine along the crest at the upper left, and a glint.
ctx.saveGState()
ctx.setLineCap(.round)
for (width, alpha, from, to) in [(14.0, 0.18, 1.45, 3.05), (6.0, 0.8, 1.8, 2.7)] as [(CGFloat, CGFloat, CGFloat, CGFloat)] {
    let arc = CGMutablePath()
    for k in 0...48 {
        let a = from + (to - from) * CGFloat(k) / 48
        let p = point(midR + tube * 0.12, a)
        if k == 0 { arc.move(to: p) } else { arc.addLine(to: p) }
    }
    ctx.addPath(arc)
    ctx.setLineWidth(width)
    ctx.setStrokeColor(rgb(0xffffff, alpha))
    ctx.strokePath()
}
// A softer reflection on the inner side at the lower right.
let low = CGMutablePath()
for k in 0...30 {
    let a = -1.35 + 1.0 * CGFloat(k) / 30
    let p = point(innerR + tube * 0.22, a)
    if k == 0 { low.move(to: p) } else { low.addLine(to: p) }
}
ctx.addPath(low)
ctx.setLineWidth(5)
ctx.setStrokeColor(rgb(0xffe9a8, 0.45))
ctx.strokePath()
let glint = point(midR + tube * 0.12, 2.2)
ctx.drawRadialGradient(
    gradient([(0xffffff, 1), (0xffffff, 0)], [0, 1]),
    startCenter: glint, startRadius: 0, endCenter: glint, endRadius: 46, options: [])
ctx.restoreGState()

ctx.restoreGState()  // body clip

// A thin light edge on the body, like Apple's icons.
ctx.addPath(shape)
ctx.setLineWidth(2)
ctx.setStrokeColor(rgb(0xffffff, 0.08))
ctx.strokePath()

guard let image = ctx.makeImage() else { fatalError("no image") }
let rep = NSBitmapImageRep(cgImage: image)
guard let png = rep.representation(using: .png, properties: [:]) else { fatalError("no png") }
try! png.write(to: URL(fileURLWithPath: outPath))
print("wrote \(outPath)")
