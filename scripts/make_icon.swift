// Draws the Ringmaster app icon: a gold band ring in a flat logo style
// (its shape comes from a real band-shaped torus, ray marched in 3D, painted in four
// flat golds), turned a little to the right about its vertical axis and
// leaned slightly back so its inside shows, centered on a dark square.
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

// MARK: - The ring in 3D

struct V {
    var x, y, z: Double
    init(_ x: Double, _ y: Double, _ z: Double) { self.x = x; self.y = y; self.z = z }
    static func + (a: V, b: V) -> V { V(a.x + b.x, a.y + b.y, a.z + b.z) }
    static func - (a: V, b: V) -> V { V(a.x - b.x, a.y - b.y, a.z - b.z) }
    static func * (a: V, k: Double) -> V { V(a.x * k, a.y * k, a.z * k) }
    func dot(_ b: V) -> Double { x * b.x + y * b.y + z * b.z }
    var len: Double { dot(self).squareRoot() }
    var unit: V { self * (1 / len) }
}

// Torus around the z axis: ring radius R, tube radius r (a chunky ring).
let R = 1.0
// The band's section: a rounded rectangle (like a wedding ring), not a
// circle (a doughnut): thin from inside to outside, wide along the axis,
// its inner and outer faces nearly flat.
let halfRadial = 0.17
let halfAxial = 0.27
let corner = 0.09
let r = (halfRadial * halfRadial + halfAxial * halfAxial).squareRoot()  // bounding
// Turned right about the vertical axis, leaned back (top away from us).
let yaw = 0.46
let pitch = -0.16
func rotX(_ p: V, _ a: Double) -> V {
    V(p.x, cos(a) * p.y - sin(a) * p.z, sin(a) * p.y + cos(a) * p.z)
}
func rotY(_ p: V, _ a: Double) -> V {
    V(cos(a) * p.x + sin(a) * p.z, p.y, -sin(a) * p.x + cos(a) * p.z)
}
// Object to world: turn about the vertical axis, then lean back.
func toWorld(_ p: V) -> V { rotX(rotY(p, yaw), pitch) }
func toObject(_ p: V) -> V { rotY(rotX(p, -pitch), -yaw) }
func sdf(_ p: V) -> Double {
    // Distance in the section plane (radial, axial) to a rounded rectangle.
    let qx = abs((p.x * p.x + p.y * p.y).squareRoot() - R) - (halfRadial - corner)
    let qy = abs(p.z) - (halfAxial - corner)
    let outside = (max(qx, 0) * max(qx, 0) + max(qy, 0) * max(qy, 0)).squareRoot()
    return outside + min(max(qx, qy), 0) - corner
}
func normal(_ p: V) -> V {
    let e = 1e-4
    return V(
        sdf(p + V(e, 0, 0)) - sdf(p - V(e, 0, 0)),
        sdf(p + V(0, e, 0)) - sdf(p - V(0, e, 0)),
        sdf(p + V(0, 0, e)) - sdf(p - V(0, 0, e))
    ).unit
}

let camera = V(0, 0, 6)
let tanHalf = 0.38
let key = V(-0.55, 0.75, 0.55).unit  // upper left, in front

/// The ring's color where a ray through (u, v) hits it, or nil.
func shade(_ u: Double, _ v: Double) -> V? {
    let dirW = V(u * tanHalf, v * tanHalf, -1).unit
    let o = toObject(camera)
    let d = toObject(dirW)
    // Start at the bounding sphere.
    let b = o.dot(d)
    let c = o.dot(o) - (R + r + 0.02) * (R + r + 0.02)
    let disc = b * b - c
    if disc < 0 { return nil }
    var t = -b - disc.squareRoot()
    var hit = false
    for _ in 0..<160 {
        let dist = sdf(o + d * t)
        if dist < 1e-5 { hit = true; break }
        t += dist
        if t > 12 { break }
    }
    if !hit { return nil }
    let n = toWorld(normal(o + d * t))
    let view = dirW * -1
    // Drawn like a logo, not a 3D model: the light only picks one of four
    // flat golds (shadow, base, light, shine), edges stay crisp.
    let diff = max(0, n.dot(key))
    let h = (key + view).unit
    let shine = pow(max(0, n.dot(h)), 40)
    let tone: UInt32
    if shine > 0.55 {
        tone = 0xfff1bf
    } else if diff > 0.62 {
        tone = 0xf9cf5a
    } else if diff > 0.22 {
        tone = 0xe2a52a
    } else {
        tone = 0xa86c10
    }
    return V(
        Double((tone >> 16) & 0xff) / 255,
        Double((tone >> 8) & 0xff) / 255,
        Double(tone & 0xff) / 255)
}

/// The ring rendered into premultiplied RGBA pixels (top row first), with
/// 3x3 samples a pixel for smooth edges.
func renderRing(_ n: Int) -> [UInt8] {
    var px = [UInt8](repeating: 0, count: n * n * 4)
    let half = Double(n) / 2
    let k = 3
    for j in 0..<n {
        for i in 0..<n {
            var acc = V(0, 0, 0)
            var cover = 0.0
            for sj in 0..<k {
                for si in 0..<k {
                    let x = Double(i) + (Double(si) + 0.5) / Double(k)
                    let y = Double(j) + (Double(sj) + 0.5) / Double(k)
                    let u = (x - half) / half
                    let v = -(y - half) / half
                    if let c = shade(u, v) {
                        acc = acc + c
                        cover += 1
                    }
                }
            }
            if cover == 0 { continue }
            let a = cover / Double(k * k)
            // Average color, gently tone mapped, gamma for display.
            let avg = acc * (1 / cover)
            func ch(_ x: Double) -> UInt8 {
                UInt8(min(255, max(0, x * 255 * a)))
            }
            let o = (j * n + i) * 4
            px[o] = ch(avg.x)
            px[o + 1] = ch(avg.y)
            px[o + 2] = ch(avg.z)
            px[o + 3] = UInt8(a * 255)
        }
    }
    return px
}

// MARK: - The icon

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

let center = CGPoint(x: 512, y: 512)

// A soft spotlight from the top and a warm glow behind the ring.
ctx.drawRadialGradient(
    gradient([(0xfff1c9, 0.14), (0xfff1c9, 0)], [0, 1]),
    startCenter: CGPoint(x: 512, y: 720), startRadius: 0,
    endCenter: CGPoint(x: 512, y: 620), endRadius: 460, options: [])
ctx.drawRadialGradient(
    gradient([(0xf5c451, 0.32), (0xf5c451, 0.08), (0xf5c451, 0)], [0, 0.55, 1]),
    startCenter: center, startRadius: 0, endCenter: center, endRadius: 420, options: [])

// The ring, rendered at the icon's pixel size, with a soft shadow below.
let n = Int(size)
var pixels = renderRing(n)
let ring: CGImage = pixels.withUnsafeMutableBytes { raw in
    let c = CGContext(
        data: raw.baseAddress, width: n, height: n, bitsPerComponent: 8, bytesPerRow: n * 4,
        space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    return c.makeImage()!
}
// Centered by what was drawn: the bounding box of its pixels.
var (minX, minY, maxX, maxY) = (n, n, 0, 0)
for j in 0..<n {
    for i in 0..<n where pixels[(j * n + i) * 4 + 3] > 0 {
        minX = min(minX, i); maxX = max(maxX, i)
        minY = min(minY, j); maxY = max(maxY, j)
    }
}
let unit = 1024 / Double(n)
let dx = (Double(n) / 2 - Double(minX + maxX + 1) / 2) * unit
let dy = -(Double(n) / 2 - Double(minY + maxY + 1) / 2) * unit  // rows go down, y up
ctx.draw(ring, in: CGRect(x: dx, y: dy, width: 1024, height: 1024))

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
