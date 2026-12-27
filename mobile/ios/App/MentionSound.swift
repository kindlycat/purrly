import AudioToolbox
import UIKit

/// Played when somebody mentions the user where they are not looking. Silent
/// when the phone is.
@MainActor
enum MentionSound {
    private static let sound: SystemSoundID? = {
        guard let file = Bundle.main.url(forResource: "pop-up-sound", withExtension: "wav") else { return nil }
        var sound: SystemSoundID = 0
        return AudioServicesCreateSystemSoundID(file as CFURL, &sound) == noErr ? sound : nil
    }()
    private static var last = Date.distantPast

    static func play() {
        // Not for each of many at once.
        guard PreferencesModel.shared.values.mentionSound, -last.timeIntervalSinceNow > 2, let sound else { return }
        last = .now
        AudioServicesPlaySystemSound(sound)
    }
}
