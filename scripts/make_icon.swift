// Draws the Ringmaster app icon: a gold ring standing up, leaned a little
// back and to the right, glowing on a dark rounded square.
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
let sx: CGFloat = 0.84
let sy: CGFloat = 0.93
let turn: CGFloat = -0.12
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

// The ring: an outer and inner ellipse, the band between them, with a
// thickness seen below it (the side) and through the hole (the far wall).
let outerR: CGFloat = 262
let innerR: CGFloat = 190
let depth: CGFloat = 40
let lo = point(outerR, 3.8)
let hi = point(outerR, 0.66)

// Glow under the band (the band only: the hole stays open).
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 60, color: rgb(0xf2b631, 0.75))
let glowBand = CGMutablePath()
glowBand.addPath(ellipse(outerR, dy: -depth / 2))
glowBand.addPath(ellipse(innerR, dy: -depth / 2))
ctx.addPath(glowBand)
ctx.setFillColor(rgb(0x6b4608))
ctx.fillPath(using: .evenOdd)
ctx.restoreGState()

// The side: the band in thin layers from its depth up to the top face,
// darker the deeper, so the edge reads as one smooth piece of metal.
let layers = 24
for k in 0..<layers {
    let f = CGFloat(k) / CGFloat(layers - 1)
    let dy = -depth * (1 - f)
    let dark: (UInt32, UInt32) = f < 0.5 ? (0xb07a18, 0x5a3a06) : (0xcf9524, 0x7a520c)
    fill([ellipse(outerR, dy: dy), ellipse(innerR, dy: dy)],
         gradient([(dark.0, 1), (dark.1, 1)], [0, 1]), from: hi, to: lo)
}

// The top face: bright gold, lit from the upper left.
fill([ellipse(outerR), ellipse(innerR)],
     gradient([(0xfff4c2, 1), (0xf7cf5c, 1), (0xe0a630, 1), (0xa86f14, 1)], [0, 0.3, 0.65, 1]),
     from: point(outerR, 2.2), to: point(outerR, -0.9))

// The far wall inside the hole: the inner ellipse minus its copy one depth
// lower, in shadowed gold.
ctx.saveGState()
ctx.addPath(ellipse(innerR))
ctx.clip()
let wall = CGMutablePath()
wall.addPath(ellipse(innerR))
wall.addPath(ellipse(innerR, dy: -depth))
ctx.addPath(wall)
ctx.clip(using: .evenOdd)
ctx.drawLinearGradient(
    gradient([(0x5c3c07, 1), (0xb47c1a, 1)], [0, 1]),
    start: point(innerR, 0.66), end: point(innerR, 3.8), options: [])
ctx.restoreGState()

// Shine: a bright arc along the top face and a glint.
ctx.saveGState()
ctx.setLineCap(.round)
let shine = CGMutablePath()
let midR = (outerR + innerR) / 2
for i in 0...40 {
    let a = 1.7 + CGFloat(i) / 40 * 1.0
    let p = point(midR + 10, a)
    if i == 0 { shine.move(to: p) } else { shine.addLine(to: p) }
}
ctx.addPath(shine)
ctx.setLineWidth(9)
ctx.setStrokeColor(rgb(0xffffff, 0.7))
ctx.strokePath()
let glint = point(midR + 6, 2.05)
ctx.drawRadialGradient(
    gradient([(0xffffff, 0.95), (0xffffff, 0)], [0, 1]),
    startCenter: glint, startRadius: 0, endCenter: glint, endRadius: 42, options: [])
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
