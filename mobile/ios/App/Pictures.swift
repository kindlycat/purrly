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

    private static let maxFrames = 150

    private static func duration(_ source: CGImageSource, _ index: Int) -> Double {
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

    private let cache = NSCache<NSString, Picture>()
    private var loading: Set<String> = []
    /// Not asked for again: there is none, or it can't be read.
    private var missing: Set<String> = []
    private let decoding: OperationQueue = {
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 2
        queue.qualityOfService = .userInitiated
        return queue
    }()

    private init() {
        // What is on screen is kept by the cells in any case.
        cache.totalCostLimit = 48 * 1024 * 1024
    }

    /// The picture at `url` if it is there. Otherwise it is loaded.
    func picture(_ url: String) -> Picture? {
        if let picture = cache.object(forKey: url as NSString) { return picture }
        if !missing.contains(url), loading.insert(url).inserted {
            Task { await load(url) }
        }
        return nil
    }

    func isMissing(_ url: String) -> Bool { missing.contains(url) }

    private func load(_ url: String) async {
        let height = 32 * UITraitCollection.current.displayScale
        var picture: Picture?
        if let file = await client.image(url: url) {
            picture = await withCheckedContinuation { done in
                decoding.addOperation { done.resume(returning: Picture(file: file, height: height)) }
            }
        }
        loading.remove(url)
        guard let picture else {
            missing.insert(url)
            NotificationCenter.default.post(name: Self.loaded, object: nil)
            return
        }
        cache.setObject(picture, forKey: url as NSString, cost: picture.bytes)
        NotificationCenter.default.post(name: Self.loaded, object: nil)
    }
}
