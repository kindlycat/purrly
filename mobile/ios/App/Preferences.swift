import SwiftUI

/// The settings of the chat and the look of the app, as they are saved. Those
/// that Purrly for computers has too start out the same, but for the previews.
struct Preferences: Codable, Equatable {
    enum Scheme: String, Codable, CaseIterable { case auto, light, dark }
    enum NameStyle: String, Codable, CaseIterable { case both, displayName, login }

    /// In points, at the usual text size of the phone.
    var fontSize = 15.0
    var scheme = Scheme.auto
    var lightTheme = Theme.latte
    var darkTheme = Theme.frappe
    var highlightsMentions = true
    /// `nil` for the red of the theme.
    var mentionColor: RGB?
    var highlightsOwn = false
    /// `nil` for the green of the theme.
    var ownColor: RGB?

    var liveFirst = false

    var lines = false
    var alternates = false
    var compact = false
    var colorsMentions = true
    var adjustsNames = true
    var names = NameStyle.both
    var time = TimeStyle.off
    var maxRows = 1000

    var mentionSound = true
    var previewsImages = false
    /// In megabytes.
    var maxImageSize = 10
    var previewsClips = true
    var previewsOnTap = false
    var allowsDuplicates = true

    var animatesEmotes = true
    var usesProxy = false
    var proxy = "https://ext.rte.net.ru:8443"

    /// What of it the core needs.
    var options: Options {
        let names: Names = switch names {
        case .both: .both
        case .displayName: .displayName
        case .login: .login
        }
        return Options(
            names: names, maxRows: UInt32(maxRows), allowDuplicates: allowsDuplicates, proxy: usesProxy ? proxy : nil)
    }

    private static let key = "preferences"

    /// Settings that were not saved, such as new ones, have their default.
    static func saved() -> Preferences {
        guard let data = UserDefaults.standard.data(forKey: key),
              let saved = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let encoded = try? JSONEncoder().encode(Preferences()),
              let all = try? JSONSerialization.jsonObject(with: encoded) as? [String: Any],
              let merged = try? JSONSerialization.data(withJSONObject: all.merging(saved) { $1 }),
              let preferences = try? JSONDecoder().decode(Preferences.self, from: merged)
        else { return Preferences() }
        return preferences
    }

    func save() {
        if let data = try? JSONEncoder().encode(self) { UserDefaults.standard.set(data, forKey: Self.key) }
    }
}

@MainActor
final class PreferencesModel: ObservableObject {
    static let shared = PreferencesModel()

    @Published var values = Preferences.saved() {
        didSet {
            guard values != oldValue else { return }
            values.save()
            if values.options != oldValue.options { client.setOptions(options: values.options) }
            if values.options.proxy != oldValue.options.proxy { Pictures.shared.tryMissingAgain() }
            if values.scheme != oldValue.scheme { applyScheme() }
        }
    }

    /// For the whole app, with its sheets and alerts.
    func applyScheme() {
        let style: UIUserInterfaceStyle = switch values.scheme {
        case .auto: .unspecified
        case .light: .light
        case .dark: .dark
        }
        for case let scene as UIWindowScene in UIApplication.shared.connectedScenes {
            for window in scene.windows { window.overrideUserInterfaceStyle = style }
        }
    }
}

/// How the time before a message is written.
enum TimeStyle: String, Codable, CaseIterable {
    case off
    case hhmm = "HH:mm", hmm = "H:mm", hhmmss = "HH:mm:ss", hmmss = "H:mm:ss"
    case hhmma = "hh:mm a", hmma = "h:mm a", hhmmssa = "hh:mm:ss a", hmmssa = "h:mm:ss a"

    private static let formatters = Dictionary(uniqueKeysWithValues: allCases.map { style in
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = style.rawValue
        return (style, formatter)
    })

    /// `time` is in unix milliseconds, 0 when it is not known.
    func text(_ time: UInt64) -> String? {
        guard self != .off, time > 0 else { return nil }
        return Self.formatters[self]?.string(from: Date(timeIntervalSince1970: Double(time) / 1000))
    }
}

struct RGB: Codable, Hashable {
    var red, green, blue: Double

    init(red: Double, green: Double, blue: Double) { (self.red, self.green, self.blue) = (red, green, blue) }

    init(_ hex: UInt32) {
        self.init(
            red: Double(hex >> 16 & 255) / 255, green: Double(hex >> 8 & 255) / 255, blue: Double(hex & 255) / 255)
    }

    init(_ color: Color) {
        var (r, g, b, a) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0))
        UIColor(color).getRed(&r, green: &g, blue: &b, alpha: &a)
        func part(_ value: CGFloat) -> Double { min(max(Double(value), 0), 1) }
        self.init(red: part(r), green: part(g), blue: part(b))
    }

    var color: UIColor { UIColor(red: red, green: green, blue: blue, alpha: 1) }

    var isLight: Bool { max(red, green, blue) + min(red, green, blue) > 1 }

    /// With so much of `other` over it.
    func under(_ other: RGB, _ share: Double) -> RGB {
        func mix(_ a: Double, _ b: Double) -> Double { a + (b - a) * share }
        return RGB(red: mix(red, other.red), green: mix(green, other.green), blue: mix(blue, other.blue))
    }

    private var luminance: Double {
        func linear(_ c: Double) -> Double { c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4) }
        return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
    }

    private func contrast(_ other: RGB) -> Double {
        let (a, b) = (luminance, other.luminance)
        return (max(a, b) + 0.05) / (min(a, b) + 0.05)
    }

    /// Mixed with white or black until a name in it can be read on `background`.
    func readable(on background: RGB) -> RGB {
        let end = background.luminance <= 0.1791 ? RGB(0xffffff) : RGB(0)
        for step in 0..<20 {
            let mixed = under(end, Double(step) / 20)
            if mixed.contrast(background) >= 3 { return mixed }
        }
        return end
    }
}

/// The themes of Purrly for computers.
enum Theme: String, Codable, CaseIterable {
    case latte, rosePineDawn, githubLight, frappe, macchiato, mocha

    static let light = [latte, rosePineDawn, githubLight]
    static let dark = [frappe, macchiato, mocha]

    var name: String {
        switch self {
        case .latte: "Latte"
        case .rosePineDawn: "Rosé Pine Dawn"
        case .githubLight: "GitHub Light"
        case .frappe: "Frappé"
        case .macchiato: "Macchiato"
        case .mocha: "Mocha"
        }
    }

    /// The colours of a theme, mixed as the desktop app uses them, see its
    /// `ui/style.rs`.
    struct Palette {
        /// Of the chat and the bars around it, a bit darker than the theme's own,
        /// which sheets have.
        let background, popup: RGB
        /// Of every other message, if they alternate.
        let other: RGB
        /// The message field and the cards in sheets.
        let field: RGB
        /// Buttons with a text.
        let secondary: RGB
        /// Around things, and behind the selected tab.
        let border: RGB
        /// Lines between messages.
        let separator: RGB
        /// The cards of predictions and polls: what appears by itself stands out more.
        let notice, noticeBorder, noticeControl: RGB
        let text, muted, link, red, green, blue, purple, orange, teal, pink, yellow: RGB

        init(
            background: UInt32, text: UInt32, muted: UInt32, link: UInt32, border: UInt32, secondary: UInt32,
            red: UInt32, green: UInt32, blue: UInt32, purple: UInt32, orange: UInt32, teal: UInt32, pink: UInt32,
            yellow: UInt32
        ) {
            (self.text, self.muted, self.link) = (RGB(text), RGB(muted), RGB(link))
            (self.red, self.green, self.blue) = (RGB(red), RGB(green), RGB(blue))
            (self.purple, self.orange) = (RGB(purple), RGB(orange))
            (self.teal, self.pink, self.yellow) = (RGB(teal), RGB(pink), RGB(yellow))
            (self.border, self.secondary) = (RGB(border), RGB(secondary))
            let base = RGB(background)
            let light = base.isLight
            popup = base
            // As much on a light theme would be a dull grey.
            let content = base.under(RGB(0), light ? 0.03 : 0.08)
            self.background = content
            other = content.under(self.secondary, 0.35)
            field = content.under(self.secondary, 0.67)
            separator = content.under(self.border, 0.6)
            // On a warm background a cold accent would give a dull grey.
            let tint = base.red > base.blue ? self.yellow : self.link
            notice = base.under(tint, light ? 0.1 : 0.12)
            noticeBorder = notice.under(tint, 0.6)
            noticeControl = notice.under(tint, 0.16)
        }
    }

    var palette: Palette { Self.palettes[self]! }

    // From `themes/`.
    private static let palettes: [Theme: Palette] = [
        .latte: Palette(
            background: 0xeff1f5, text: 0x4c4f69, muted: 0x5c5f77, link: 0x1e66f5, border: 0xbcc0cc,
            secondary: 0xccd0da, red: 0xd20f39, green: 0x40a02b, blue: 0x1e66f5, purple: 0x8839ef, orange: 0xfe640b,
            teal: 0x179299, pink: 0xea76cb, yellow: 0xdf8e1d),
        .rosePineDawn: Palette(
            background: 0xfaf4ed, text: 0x575279, muted: 0x656084, link: 0x286983, border: 0xcecacd,
            secondary: 0xdfdad9, red: 0xb4637a, green: 0x56949f, blue: 0x286983, purple: 0x907aa9, orange: 0xd7827e,
            teal: 0x56949f, pink: 0xd7827e, yellow: 0xea9d34),
        .githubLight: Palette(
            background: 0xffffff, text: 0x1f2328, muted: 0x59636e, link: 0x0969da, border: 0xc8d1da,
            secondary: 0xdae0e7, red: 0xcf222e, green: 0x1a7f37, blue: 0x0969da, purple: 0x8250df, orange: 0xbc4c00,
            teal: 0x127e81, pink: 0xbf3989, yellow: 0x9a6700),
        .frappe: Palette(
            background: 0x303446, text: 0xc6d0f5, muted: 0xa5adce, link: 0x8caaee, border: 0x51576d,
            secondary: 0x414559, red: 0xe78284, green: 0xa6d189, blue: 0x8caaee, purple: 0xca9ee6, orange: 0xef9f76,
            teal: 0x81c8be, pink: 0xf4b8e4, yellow: 0xe5c890),
        .macchiato: Palette(
            background: 0x24273a, text: 0xcad3f5, muted: 0xa5adcb, link: 0x8aadf4, border: 0x494d64,
            secondary: 0x363a4f, red: 0xed8796, green: 0xa6da95, blue: 0x8aadf4, purple: 0xc6a0f6, orange: 0xf5a97f,
            teal: 0x8bd5ca, pink: 0xf5bde6, yellow: 0xeed49f),
        .mocha: Palette(
            background: 0x1e1e2e, text: 0xcdd6f4, muted: 0xa6adc8, link: 0x89b4fa, border: 0x45475a,
            secondary: 0x313244, red: 0xf38ba8, green: 0xa6e3a1, blue: 0x89b4fa, purple: 0xcba6f7, orange: 0xfab387,
            teal: 0x94e2d5, pink: 0xf5c2e7, yellow: 0xf9e2af),
    ]
}

extension View {
    /// The colours of the popups of the desktop app.
    func sheetColors() -> some View { modifier(SheetColors()) }
}

private struct SheetColors: ViewModifier {
    @ObservedObject private var preferences = PreferencesModel.shared

    func body(content: Content) -> some View {
        content
            .foregroundStyle(Color(preferences.values.color(\.text)))
            .presentationBackground(Color(preferences.values.color(\.popup)))
    }
}

extension Preferences {
    /// A colour that follows the light or dark mode of the phone.
    func color(_ pick: @escaping (Theme.Palette) -> RGB) -> UIColor {
        let light = pick(lightTheme.palette).color, dark = pick(darkTheme.palette).color
        return UIColor { $0.userInterfaceStyle == .dark ? dark : light }
    }

    func color(_ pick: KeyPath<Theme.Palette, RGB>) -> UIColor { color { $0[keyPath: pick] } }

    /// The colour of a user's name, made readable on its background if that is wanted.
    func nameColor(_ color: UInt32, on background: KeyPath<Theme.Palette, RGB>) -> UIColor {
        let rgb = RGB(color)
        return adjustsNames ? self.color { rgb.readable(on: $0[keyPath: background]) } : rgb.color
    }

    /// Behind a row. Opaque, which is quicker to draw. Every other row is `odd`.
    func background(of row: Row, odd: Bool) -> UIColor {
        color { [self] palette in
            if let highlighted = highlight(of: row, palette) { return highlighted }
            return odd && alternates ? palette.other : palette.background
        }
    }

    /// The colour of the label above an announcement or a raid, on its highlight.
    func labelColor(of row: Row) -> UIColor {
        color { [self] palette in
            let color = eventColor(of: row, palette) ?? palette.muted
            return color.readable(on: highlight(of: row, palette) ?? palette.background)
        }
    }

    /// A colour of the theme that can be read on the highlight of a row.
    func textColor(_ pick: KeyPath<Theme.Palette, RGB>, on row: Row) -> UIColor {
        color { [self] palette in
            palette[keyPath: pick].readable(on: highlight(of: row, palette) ?? palette.background)
        }
    }

    /// Behind a row that stands out, as in the desktop app.
    private func highlight(of row: Row, _ palette: Theme.Palette) -> RGB? {
        let tint: (RGB, Double)? = if let color = eventColor(of: row, palette) {
            if case .event(_, false) = row.kind { (color, 0.18) } else { (color, 0.22) }
        } else if row.hold != nil {
            (palette.blue, 0.18)
        } else if row.own {
            highlightsOwn ? (ownColor ?? palette.green, 0.18) : nil
        } else if row.first {
            (palette.purple, 0.18)
        } else if row.mentionsMe, highlightsMentions {
            (mentionColor ?? palette.red, 0.2)
        } else {
            nil
        }
        return tint.map { palette.background.under($0.0, $0.1) }
    }

    /// Of an announcement, a raid, a subscription and the like.
    private func eventColor(of row: Row, _ palette: Theme.Palette) -> RGB? {
        switch row.kind {
        case .announcement(let name):
            switch name {
            case "BLUE": palette.blue
            case "GREEN": palette.green
            case "ORANGE": palette.orange
            case "PURPLE": palette.purple
            default: palette.teal
            }
        case .event(_, let raid): raid ? palette.blue : palette.pink
        default: nil
        }
    }
}
