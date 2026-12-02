// Draws the Ringmaster app icon: a glowing red ring under a spotlight on a
// dark rounded square, agents orbiting it as dots, each held to the ring by
// a thin line; one burns brighter (the agent that needs you).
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

// Background: deep red-black, lighter at the top.
ctx.drawLinearGradient(
    gradient([(0x2a171b, 1), (0x0b0708, 1)], [0, 1]),
    start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])

let center = CGPoint(x: 512, y: 512)

// The spotlight: a cone of warm light from the top onto the ring.
ctx.saveGState()
let cone = CGMutablePath()
cone.move(to: CGPoint(x: 452, y: 924))
cone.addLine(to: CGPoint(x: 572, y: 924))
cone.addLine(to: CGPoint(x: 760, y: 430))
cone.addLine(to: CGPoint(x: 264, y: 430))
cone.closeSubpath()
ctx.addPath(cone)
ctx.clip()
ctx.drawLinearGradient(
    gradient([(0xffe9d6, 0.16), (0xffe9d6, 0.0)], [0, 1]),
    start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 430), options: [])
ctx.restoreGState()

// The lit floor inside the ring: a pool of warm light, brightest a
// little above the middle (the spotlight comes from the top).
let pool = CGPoint(x: 512, y: 540)
ctx.drawRadialGradient(
    gradient([(0xfff1e6, 0.95), (0xffb59e, 0.62), (0xe5383b, 0.30), (0x8e1218, 0.2)], [0, 0.3, 0.75, 1]),
    startCenter: pool, startRadius: 0, endCenter: center, endRadius: 176, options: [])

// Red glow around the ring.
ctx.drawRadialGradient(
    gradient([(0xe5383b, 0), (0xe5383b, 0.35), (0xe5383b, 0)], [0.45, 0.62, 1]),
    startCenter: center, startRadius: 0, endCenter: center, endRadius: 380, options: [])

// Agents on an orbit, each held to the ring by a thin line.
let orbit: CGFloat = 330
let ringRadius: CGFloat = 200
ctx.setLineWidth(3)
ctx.setStrokeColor(rgb(0xe5383b, 0.22))
ctx.addEllipse(in: CGRect(x: 512 - orbit, y: 512 - orbit, width: 2 * orbit, height: 2 * orbit))
ctx.strokePath()

let angles: [CGFloat] = [90, 162, 234, 306, 18]
for (i, deg) in angles.enumerated() {
    let a = deg * .pi / 180
    let dir = CGPoint(x: cos(a), y: sin(a))
    let dot = CGPoint(x: 512 + dir.x * orbit, y: 512 + dir.y * orbit)
    let edge = CGPoint(x: 512 + dir.x * (ringRadius + 44), y: 512 + dir.y * (ringRadius + 44))
    let hot = i == 0
    // The line.
    ctx.setLineWidth(hot ? 6 : 4)
    ctx.setLineCap(.round)
    ctx.setStrokeColor(rgb(hot ? 0xff5a5f : 0xe5383b, hot ? 0.75 : 0.35))
    ctx.move(to: edge)
    ctx.addLine(to: dot)
    ctx.strokePath()
    // The dot: a halo, then a lit sphere.
    let r: CGFloat = hot ? 38 : 26
    ctx.drawRadialGradient(
        gradient([(hot ? 0xff4d52 : 0xe5383b, hot ? 0.55 : 0.30), (0xe5383b, 0)], [0, 1]),
        startCenter: dot, startRadius: 0, endCenter: dot, endRadius: r * 2.6, options: [])
    ctx.saveGState()
    ctx.addEllipse(in: CGRect(x: dot.x - r, y: dot.y - r, width: 2 * r, height: 2 * r))
    ctx.clip()
    let light = CGPoint(x: dot.x - r * 0.35, y: dot.y + r * 0.4)
    ctx.drawRadialGradient(
        hot
            ? gradient([(0xffffff, 1), (0xff6b6b, 1), (0xb3171c, 1)], [0, 0.45, 1])
            : gradient([(0xffe3e3, 1), (0xe5383b, 1), (0x6e1013, 1)], [0, 0.5, 1]),
        startCenter: light, startRadius: 0, endCenter: dot, endRadius: r, options: [])
    ctx.restoreGState()
}

// The ring: a thick band shaded like metal lit from above, with a glow.
let band: CGFloat = 52
let ringPath = CGPath(
    ellipseIn: CGRect(
        x: 512 - ringRadius, y: 512 - ringRadius, width: 2 * ringRadius, height: 2 * ringRadius),
    transform: nil)
ctx.saveGState()
ctx.setShadow(offset: .zero, blur: 70, color: rgb(0xff3b3f, 0.9))
ctx.addPath(ringPath)
ctx.setLineWidth(band)
ctx.setStrokeColor(rgb(0xc81d25))
ctx.strokePath()
ctx.restoreGState()

ctx.saveGState()
ctx.addPath(ringPath)
ctx.setLineWidth(band)
ctx.replacePathWithStrokedPath()
ctx.clip()
// Top bright, bottom deep.
ctx.drawLinearGradient(
    gradient([(0xff8a80, 1), (0xe5383b, 1), (0x8e1218, 1), (0x5a0a0e, 1)], [0, 0.35, 0.75, 1]),
    start: CGPoint(x: 512, y: 512 + ringRadius + band / 2),
    end: CGPoint(x: 512, y: 512 - ringRadius - band / 2), options: [])
// Rounded look: darker at the band's inner and outer edges.
ctx.drawRadialGradient(
    gradient(
        [(0x000000, 0.45), (0x000000, 0), (0x000000, 0), (0x000000, 0.5)],
        [0, 0.3, 0.7, 1]),
    startCenter: center, startRadius: ringRadius - band / 2,
    endCenter: center, endRadius: ringRadius + band / 2, options: [])
ctx.restoreGState()

// A shine along the top of the band.
ctx.saveGState()
ctx.setLineCap(.round)
ctx.setLineWidth(10)
ctx.setStrokeColor(rgb(0xffffff, 0.55))
ctx.addArc(
    center: center, radius: ringRadius + 12, startAngle: .pi * 0.62, endAngle: .pi * 0.38,
    clockwise: true)
ctx.strokePath()
ctx.setLineWidth(6)
ctx.setStrokeColor(rgb(0xffffff, 0.25))
ctx.addArc(
    center: center, radius: ringRadius - 18, startAngle: .pi * 1.42, endAngle: .pi * 1.58,
    clockwise: false)
ctx.strokePath()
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
