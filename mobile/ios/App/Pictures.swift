import ImageIO
import UIKit

/// The decoded frames of an emote or badge.
final class Picture: @unchecked Sendable {
    let frames: [CGImage]
    /// When each frame ends, in seconds from the start.
    private let ends: [Double]

    var isAnimated: Bool { frames.count > 1 }
    var bytes: Int { frames.reduce(0) { $0 + $1.bytesPerRow * $1.height } }

    /// Which frame to show. All that show the same picture show the same one.
    func frame(at time: CFTimeInterval) -> Int {
        guard isAnimated, let length = ends.last, length > 0 else { return 0 }
        let time = time.truncatingRemainder(dividingBy: length)
        return ends.firstIndex { time < $0 } ?? 0
    }

    /// Slow: not for the main thread. `height` is in pixels.
    init?(file: String, height: CGFloat) {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(URL(filePath: file) as CFURL, options),
              let size = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let wide = size[kCGImagePropertyPixelWidth] as? CGFloat,
              let tall = size[kCGImagePropertyPixelHeight] as? CGFloat, wide > 0, tall > 0
        else { return nil }
        let count = CGImageSourceGetCount(source)
        let small = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: min(height, tall) * max(1, min(wide / tall, 6)),
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary
        // Of very long animations only some frames are kept.
        let step = max(1, (count + Self.maxFrames - 1) / Self.maxFrames)
        var frames: [CGImage] = [], ends: [Double] = [], time = 0.0
        for index in 0..<count {
            time += Self.duration(source, index)
            if index % step == 0 {
                guard let frame = CGImageSourceCreateThumbnailAtIndex(source, index, small) else { continue }
                frames.append(frame)
                ends.append(time)
            } else if !ends.isEmpty {
                ends[ends.count - 1] = time
            }
        }
        guard !frames.isEmpty else { return nil }
        (self.frames, self.ends) = (frames, ends)
    }

    /// With effects drawn into it. Slow, too.
    private init?(_ picture: Picture, effects: UInt32) {
        guard let first = picture.frames.first else { return nil }
        let (width, height) = (first.width, first.height)
        let format = CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
        let colors = CGColorSpace(name: CGColorSpace.sRGB)!
        var frames: [Frame] = [], before = 0.0
        for (image, end) in zip(picture.frames, picture.ends) {
            var pixels = Data(count: width * height * 4)
            let drawn = pixels.withUnsafeMutableBytes { bytes in
                guard let context = CGContext(
                    data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                    bytesPerRow: width * 4, space: colors, bitmapInfo: format)
                else { return false }
                context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
                return true
            }
            guard drawn else { return nil }
            frames.append(Frame(pixels: pixels, seconds: end - before))
            before = end
        }
        let result = drawEffects(
            image: Frames(width: UInt32(width), height: UInt32(height), frames: frames), effects: effects)
        let (wide, high) = (Int(result.width), Int(result.height))
        var images: [CGImage] = [], ends: [Double] = [], time = 0.0
        for frame in result.frames {
            guard let data = CGDataProvider(data: frame.pixels as CFData),
                  let image = CGImage(
                      width: wide, height: high, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: wide * 4,
                      space: colors, bitmapInfo: CGBitmapInfo(rawValue: format), provider: data, decode: nil,
                      shouldInterpolate: true, intent: .defaultIntent)
            else { return nil }
            time += frame.seconds
            images.append(image)
            ends.append(time)
        }
        guard !images.isEmpty else { return nil }
        (self.frames, self.ends) = (images, ends)
    }

    /// `effects` as the core gives them.
    static func load(file: String, height: CGFloat, effects: UInt32) -> Picture? {
        let picture = Picture(file: file, height: height)
        return effects == 0 ? picture : picture.flatMap { Picture($0, effects: effects) }
    }

    private static let maxFrames = 150

    static func duration(_ source: CGImageSource, _ index: Int) -> Double {
        let all = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any] ?? [:]
        let kinds = [
            (kCGImagePropertyGIFDictionary, kCGImagePropertyGIFUnclampedDelayTime),
            (kCGImagePropertyWebPDictionary, kCGImagePropertyWebPUnclampedDelayTime),
            (kCGImagePropertyPNGDictionary, kCGImagePropertyAPNGUnclampedDelayTime),
        ]
        let found = kinds.lazy.compactMap { (all[$0.0] as? [CFString: Any])?[$0.1] as? Double }.first
        // As browsers do.
        guard let found, found > 0.011 else { return 0.1 }
        return found
    }
}

/// The pictures in use, each decoded once for all places that show it.
@MainActor
final class Pictures {
    static let shared = Pictures()
    /// Posted when a picture arrived, or turned out to be missing.
    static let loaded = Notification.Name("purrly.picture")

    /// The time that decides which frame is shown. It stands still, at a frame
    /// with the emote in view, when nothing should move.
    static var now: CFTimeInterval {
        let still = !PreferencesModel.shared.values.animatesEmotes || ProcessInfo.processInfo.isLowPowerModeEnabled || UIAccessibility.isReduceMotionEnabled
        return still ? 0 : CACurrentMediaTime()
    }

    private let cache = NSCache<NSString, Picture>()
    private var loading: Set<String> = []
    /// Not asked for again: there is none, or it can't be read.
    private var missing: Set<String> = []
    /// What is still to be decoded, two at a time. The latest comes first: it is
    /// in view, while others may have been scrolled past.
    private var waiting: [() async -> Void] = []
    private var decoding = 0

    private init() {
        // What is on screen is kept by the cells in any case.
        cache.totalCostLimit = 48 * 1024 * 1024
    }

    /// The picture at `url` if it is there. Otherwise it is loaded, if `loads`.
    func picture(_ url: String, effects: UInt32 = 0, loads: Bool = true) -> Picture? {
        let key = Self.key(url, effects)
        if let picture = cache.object(forKey: key as NSString) { return picture }
        if loads, !missing.contains(key), loading.insert(key).inserted {
            Task { await load(url, effects) }
        }
        return nil
    }

    func isMissing(_ url: String, effects: UInt32 = 0) -> Bool { missing.contains(Self.key(url, effects)) }

    /// What could not be loaded may be there now.
    func tryMissingAgain() {
        missing.removeAll()
        NotificationCenter.default.post(name: Self.loaded, object: nil)
    }

    private static func key(_ url: String, _ effects: UInt32) -> String {
        effects == 0 ? url : "\(effects) \(url)"
    }

    private func decodeNext() {
        guard decoding < 2, let next = waiting.popLast() else { return }
        decoding += 1
        Task {
            await next()
            decoding -= 1
            decodeNext()
        }
    }

    private func load(_ url: String, _ effects: UInt32) async {
        let key = Self.key(url, effects)
        let height = 32 * UITraitCollection.current.displayScale
        var picture: Picture?
        if let file = await client.image(url: url) {
            Stills.shared.arrived(url, file)
            picture = await withCheckedContinuation { done in
                waiting.append {
                    done.resume(returning: await Task.detached(priority: .userInitiated) {
                        Picture.load(file: file, height: height, effects: effects)
                    }.value)
                }
                decodeNext()
            }
        }
        loading.remove(key)
        if let picture {
            cache.setObject(picture, forKey: key as NSString, cost: picture.bytes)
        } else {
            missing.insert(key)
        }
        NotificationCenter.default.post(name: Self.loaded, object: nil)
    }
}

/// The first frames of the emotes that the panel lists, a bit smaller. They are
/// shown until the rest is decoded, so that nothing is blank while scrolling.
@MainActor
final class Stills {
    static let shared = Stills()
    private let cache = NSCache<NSString, CGImage>()
    private var loading: Task<Void, Never>?
    /// What the open panel lists, and what to call when some of it is there.
    private var listed: Set<String> = []
    private var ready: @MainActor () -> Void = {}

    // About 1,500 emotes.
    private init() { cache.totalCostLimit = 32 * 1024 * 1024 }

    func still(_ url: String) -> CGImage? { cache.object(forKey: url as NSString) }

    /// Decodes those of `urls` that are downloaded, and stops with others that it
    /// was asked for before. Calls `ready` each time some are there.
    func load(_ urls: [String], ready: @escaping @MainActor () -> Void) {
        loading?.cancel()
        (listed, self.ready) = (Set(urls), ready)
        let missing = urls.prefix(1500).filter { still($0) == nil }
        guard !missing.isEmpty else { return }
        loading = Task {
            let files = await Task.detached { client.savedImages(urls: missing) }.value
            let found = zip(missing, files).compactMap { url, file in file.map { (url, $0) } }
            await withTaskGroup(of: [(String, CGImage)].self) { group in
                var rest = found[...]
                func next() {
                    let batch = Array(rest.prefix(24))
                    rest = rest.dropFirst(24)
                    guard !batch.isEmpty, !Task.isCancelled else { return }
                    group.addTask(priority: .userInitiated) {
                        batch.compactMap { url, file in Self.decode(file).map { (url, $0) } }
                    }
                }
                for _ in 0..<3 { next() }
                for await images in group {
                    for (url, image) in images {
                        cache.setObject(image, forKey: url as NSString, cost: image.bytesPerRow * image.height)
                    }
                    if !Task.isCancelled { ready() }
                    next()
                }
            }
        }
    }

    /// For an emote that was not downloaded before: its first frame need not wait
    /// for the rest either.
    func arrived(_ url: String, _ file: String) {
        guard listed.contains(url), still(url) == nil else { return }
        Task {
            let image = await Task.detached(priority: .userInitiated) { Self.decode(file) }.value
            guard let image else { return }
            cache.setObject(image, forKey: url as NSString, cost: image.bytesPerRow * image.height)
            ready()
        }
    }

    /// When the panel closes. What is decoded is kept for the next time.
    func stop() {
        loading?.cancel()
        (listed, ready) = ([], {})
    }

    private nonisolated static func decode(_ file: String) -> CGImage? {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        let small = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: 72,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(URL(filePath: file) as CFURL, options) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, small)
    }
}
