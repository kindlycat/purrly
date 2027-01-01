import Network
import SwiftUI

/// Knows whether the phone is online through its cellular network, where the
/// stream may have another quality.
@MainActor
final class Cellular: ObservableObject {
    static let shared = Cellular()
    @Published private(set) var isUsed = false
    private let monitor = NWPathMonitor()

    private init() {
        monitor.pathUpdateHandler = { [weak self] path in
            // Without a connection, what it was before stays.
            guard path.status == .satisfied else { return }
            let isUsed = path.usesInterfaceType(.cellular) && !path.usesInterfaceType(.wifi)
            MainActor.assumeIsolated {
                if let self, self.isUsed != isUsed { self.isUsed = isUsed }
            }
        }
        monitor.start(queue: .main)
    }
}
