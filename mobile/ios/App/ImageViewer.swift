import ImageIO
import UIKit
import UniformTypeIdentifiers

/// Shows an image on the whole screen. A pinch or a double tap zooms, and
/// dragging it down closes it.
final class ImageViewer: UIViewController, UIScrollViewDelegate, UIGestureRecognizerDelegate {
    private let url: URL
    /// `nil` until it is downloaded.
    private var file: String?
    private let scroller = UIScrollView()
    private let picture = UIImageView()
    private let spinner = UIActivityIndicatorView(style: .large)
    private let message = UILabel()
    private let buttons = UIStackView()
    private var shareButton = UIButton()
    private var laidOutFor = CGSize.zero
    private var loading: Task<Void, Never>?

    /// The image that `url` leads to, which is in `file` if it was loaded before.
    init(_ url: URL, file: String? = nil) {
        (self.url, self.file) = (url, file)
        super.init(nibName: nil, bundle: nil)
        // What is below stays, so that a stream goes on.
        modalPresentationStyle = .overFullScreen
        modalTransitionStyle = .crossDissolve
    }

    required init?(coder: NSCoder) { nil }

    deinit { loading?.cancel() }

    override func viewDidLoad() {
        super.viewDidLoad()
        overrideUserInterfaceStyle = .dark
        view.backgroundColor = .black
        scroller.delegate = self
        scroller.contentInsetAdjustmentBehavior = .never
        scroller.showsVerticalScrollIndicator = false
        scroller.showsHorizontalScrollIndicator = false
        picture.contentMode = .scaleAspectFit
        picture.isAccessibilityElement = true
        picture.accessibilityLabel = String(localized: "Image")
        scroller.addSubview(picture)
        message.textColor = .secondaryLabel
        message.numberOfLines = 0
        message.textAlignment = .center
        [scroller, spinner, message, buttons].forEach(view.addSubview)

        let twice = UITapGestureRecognizer(target: self, action: #selector(tappedTwice))
        twice.numberOfTapsRequired = 2
        scroller.addGestureRecognizer(twice)
        let drag = UIPanGestureRecognizer(target: self, action: #selector(dragged))
        drag.delegate = self
        drag.maximumNumberOfTouches = 1
        view.addGestureRecognizer(drag)
        scroller.panGestureRecognizer.require(toFail: drag)

        shareButton = button("square.and.arrow.up", "Share") { [weak self] in self?.share() }
        shareButton.isEnabled = false
        buttons.addArrangedSubview(button("safari", "Open in the browser") { [url] in UIApplication.shared.open(url) })
        buttons.addArrangedSubview(shareButton)
        buttons.addArrangedSubview(button("xmark", "Close") { [weak self] in self?.dismiss(animated: true) })
        buttons.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            buttons.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 4),
            buttons.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -8),
        ])
        loading = Task { [weak self] in await self?.load() }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        // Not when only the share sheet covers it.
        if isBeingDismissed { loading?.cancel() }
    }

    private func button(_ image: String, _ name: LocalizedStringResource, run: @escaping () -> Void) -> UIButton {
        var look = UIButton.Configuration.plain()
        look.image = UIImage(systemName: image)
        look.baseForegroundColor = .white
        let button = UIButton(configuration: look, primaryAction: UIAction { _ in run() })
        button.accessibilityLabel = String(localized: name)
        button.widthAnchor.constraint(equalToConstant: 48).isActive = true
        button.heightAnchor.constraint(equalToConstant: 48).isActive = true
        // To be seen on a white image.
        button.layer.shadowOpacity = 0.8
        button.layer.shadowRadius = 3
        button.layer.shadowOffset = .zero
        return button
    }

    // MARK: Loading

    private func load() async {
        spinner.startAnimating()
        if file == nil {
            do {
                // Asked for by hand, so the limit for previews does not count.
                switch try await client.preview(url: url.absoluteString, maxMegabytes: 100) {
                case .image(let file, _, _): self.file = file
                case .tooLarge: return fail(String(localized: "The image is too large"))
                default: return fail(String(localized: "There is no image that can be shown"))
                }
            } catch { return fail(String(localized: "The image could not be loaded")) }
        }
        guard let file, let frames = ImageFrames(file), let first = await frames.image(0, side: 4096) else {
            return fail(String(localized: "The image could not be read"))
        }
        guard !Task.isCancelled else { return }
        spinner.stopAnimating()
        shareButton.isEnabled = true
        picture.image = UIImage(cgImage: first)
        laidOutFor = .zero
        view.setNeedsLayout()
        await play(frames)
    }

    /// Only one frame at a time is in memory: an image may have hundreds.
    private func play(_ frames: ImageFrames) async {
        guard frames.count > 1, !UIAccessibility.isReduceMotionEnabled else { return }
        var index = 0
        var next = ContinuousClock.now + .seconds(frames.duration(0))
        while !Task.isCancelled {
            index = (index + 1) % frames.count
            let image = await frames.image(index, side: 1280)
            try? await Task.sleep(until: next, clock: .continuous)
            guard !Task.isCancelled else { return }
            if let image { picture.image = UIImage(cgImage: image) }
            // Slower rather than skipping when it can't keep up.
            next = max(next, .now) + .seconds(frames.duration(index))
        }
    }

    private func fail(_ text: String) {
        spinner.stopAnimating()
        message.text = text
        view.setNeedsLayout()
    }

    // MARK: Layout and gestures

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let size = view.bounds.size
        spinner.center = CGPoint(x: size.width / 2, y: size.height / 2)
        message.frame = view.bounds.insetBy(dx: 32, dy: 80)
        guard size != laidOutFor, let image = picture.image, image.size.width > 0, image.size.height > 0 else { return }
        laidOutFor = size
        scroller.transform = .identity
        scroller.zoomScale = 1
        scroller.frame = view.bounds
        let scale = min(size.width / image.size.width, size.height / image.size.height)
        picture.frame = CGRect(x: 0, y: 0, width: image.size.width * scale, height: image.size.height * scale)
        scroller.contentSize = picture.frame.size
        // At least until its pixels can be seen.
        scroller.maximumZoomScale = max(4, 2 / (scale * view.traitCollection.displayScale))
        center()
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }
    func scrollViewDidZoom(_ scrollView: UIScrollView) { center() }

    private func center() {
        let x = max(0, (scroller.bounds.width - picture.frame.width) / 2)
        let y = max(0, (scroller.bounds.height - picture.frame.height) / 2)
        scroller.contentInset = UIEdgeInsets(top: y, left: x, bottom: y, right: x)
    }

    @objc private func tappedTwice(_ tap: UITapGestureRecognizer) {
        guard scroller.zoomScale <= 1.01 else { return scroller.setZoomScale(1, animated: true) }
        let point = tap.location(in: picture)
        let size = CGSize(width: scroller.bounds.width / 2.5, height: scroller.bounds.height / 2.5)
        scroller.zoom(
            to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height),
            animated: true)
    }

    func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
        guard let drag = gesture as? UIPanGestureRecognizer else { return true }
        let speed = drag.velocity(in: view)
        return scroller.zoomScale <= 1.01 && speed.y > abs(speed.x)
    }

    @objc private func dragged(_ drag: UIPanGestureRecognizer) {
        let way = max(0, drag.translation(in: view).y)
        switch drag.state {
        case .changed:
            scroller.transform = CGAffineTransform(translationX: 0, y: way)
            view.backgroundColor = .black.withAlphaComponent(max(0.2, 1 - way / 400))
        case .ended where way > 120 || drag.velocity(in: view).y > 900:
            dismiss(animated: true)
        case .ended, .cancelled, .failed:
            UIView.animate(withDuration: 0.2) {
                self.scroller.transform = .identity
                self.view.backgroundColor = .black
            }
        default: break
        }
    }

    override func accessibilityPerformEscape() -> Bool {
        dismiss(animated: true)
        return true
    }

    private func share() {
        guard let file, let type = ImageFrames(file)?.type else { return }
        // Other apps go by the name of a file.
        let copy = FileManager.default.temporaryDirectory
            .appending(path: "image").appendingPathExtension(type.preferredFilenameExtension ?? "png")
        try? FileManager.default.removeItem(at: copy)
        do { try FileManager.default.copyItem(at: URL(filePath: file), to: copy) } catch { return }
        present(UIActivityViewController(activityItems: [copy], applicationActivities: nil), animated: true)
    }
}

/// The frames of an image file, decoded when they are asked for.
private final class ImageFrames: @unchecked Sendable {
    let count: Int
    private let source: CGImageSource

    init?(_ file: String) {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(URL(filePath: file) as CFURL, options) else { return nil }
        self.source = source
        count = CGImageSourceGetCount(source)
        guard count > 0 else { return nil }
    }

    var type: UTType? { CGImageSourceGetType(source).flatMap { UTType($0 as String) } }

    func duration(_ index: Int) -> Double { Picture.duration(source, index) }

    /// No larger than `side` pixels.
    func image(_ index: Int, side: Int) async -> CGImage? {
        await Task.detached(priority: .userInitiated) { [source] in
            let options = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: side,
                kCGImageSourceShouldCacheImmediately: true,
            ] as CFDictionary
            return CGImageSourceCreateThumbnailAtIndex(source, index, options)
        }.value
    }
}
