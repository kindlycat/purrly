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

/// A colour that the user chose, as it is saved.
struct RGB: Codable, Hashable {
    var red, green, blue: Double

    init(_ color: Color) {
        var (r, g, b, a) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0))
        UIColor(color).getRed(&r, green: &g, blue: &b, alpha: &a)
        func part(_ value: CGFloat) -> Double { min(max(Double(value), 0), 1) }
        (red, green, blue) = (part(r), part(g), part(b))
    }

    var color: UIColor { UIColor(red: red, green: green, blue: blue, alpha: 1) }

    /// As the core takes it, `0xrrggbb`.
    var hex: UInt32 {
        [red, green, blue].reduce(0) { $0 << 8 | UInt32(($1 * 255).rounded()) }
    }
}

extension UIColor {
    /// A colour of the core, `0xrrggbb`.
    convenience init(hex: UInt32) {
        func part(_ shift: UInt32) -> CGFloat { CGFloat(hex >> shift & 255) / 255 }
        self.init(red: part(16), green: part(8), blue: part(0), alpha: 1)
    }
}

/// Saved by its name in the code.
extension Theme: Codable {
    private static let all: [Theme] = [.latte, .rosePineDawn, .githubLight, .frappe, .macchiato, .mocha]
    private static let palettes = Dictionary(uniqueKeysWithValues: all.map { ($0, themeColors(theme: $0)) })
    static let light = all.filter { !$0.palette.isDark }
    static let dark = all.filter { $0.palette.isDark }

    var palette: ThemeColors { Self.palettes[self]! }

    private var key: String {
        switch self {
        case .latte: "latte"
        case .rosePineDawn: "rosePineDawn"
        case .githubLight: "githubLight"
        case .frappe: "frappe"
        case .macchiato: "macchiato"
        case .mocha: "mocha"
        }
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        let key = try container.decode(String.self)
        guard let theme = Self.all.first(where: { $0.key == key }) else {
            throw DecodingError.dataCorruptedError(in: container, debugDescription: "no theme \(key)")
        }
        self = theme
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(key)
    }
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
    private func color(of pick: (Theme) -> UInt32) -> UIColor {
        let light = UIColor(hex: pick(lightTheme)), dark = UIColor(hex: pick(darkTheme))
        return UIColor { $0.userInterfaceStyle == .dark ? dark : light }
    }

    func color(_ pick: (ThemeColors) -> UInt32) -> UIColor { color(of: { pick($0.palette) }) }

    func color(_ pick: KeyPath<ThemeColors, UInt32>) -> UIColor { color { $0[keyPath: pick] } }

    /// The colour of a user's name, made readable on its background if that is wanted.
    func nameColor(_ color: UInt32, on background: KeyPath<ThemeColors, UInt32>) -> UIColor {
        guard adjustsNames else { return UIColor(hex: color) }
        return self.color { readableColor(color: color, background: $0[keyPath: background]) }
    }

    /// Behind a row. Opaque, which is quicker to draw. Every other row is `odd`.
    func background(of row: Row, odd: Bool) -> UIColor {
        color(of: { theme in
            highlight(of: row, theme)?.background
                ?? (odd && alternates ? theme.palette.other : theme.palette.background)
        })
    }

    /// The colour of the label above an announcement or a raid, on its highlight.
    func labelColor(of row: Row) -> UIColor {
        color(of: { highlight(of: row, $0)?.label ?? $0.palette.muted })
    }

    /// A colour of the theme that can be read on the highlight of a row.
    func textColor(_ pick: KeyPath<ThemeColors, UInt32>, on row: Row) -> UIColor {
        color(of: { theme in
            let background = highlight(of: row, theme)?.background ?? theme.palette.background
            return readableColor(color: theme.palette[keyPath: pick], background: background)
        })
    }

    /// Of a row that stands out, unless the user does not want that.
    private func highlight(of row: Row, _ theme: Theme) -> HighlightColors? {
        guard let highlight = row.highlight else { return nil }
        var chosen: RGB?
        switch highlight {
        case .own:
            guard highlightsOwn else { return nil }
            chosen = ownColor
        case .mention:
            guard highlightsMentions else { return nil }
            chosen = mentionColor
        default: break
        }
        return highlightColors(theme: theme, highlight: highlight, chosen: chosen?.hex)
    }
}
