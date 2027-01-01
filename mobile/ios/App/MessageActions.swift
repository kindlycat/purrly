import SwiftUI
import UIKit

/// How a message in a thread leads back to the chat.
struct ThreadActions {
    let chat: Chat
    /// Closes the thread, and then runs it.
    let leave: @MainActor (@escaping @MainActor () -> Void) -> Void
    /// Opens the sheet for moderators over the thread.
    let moderate: @MainActor (ModeratedMessage) -> Void
}

/// What taps and long presses on a message do, in the chat and in a thread.
extension Chat {
    /// `point` is in the row. `false` if nothing was there.
    func tap(_ row: LaidRow, at point: CGPoint, in window: UIWindow?, thread: ThreadActions? = nil) -> Bool {
        let block = row.blocks.first { $0.frame.insetBy(dx: 0, dy: -4).contains(point) }
        if case .button(let links) = block?.kind {
            Previews.shared.ask(links)
            return true
        }
        if let url = block?.url ?? row.link(at: point) {
            if case .image(let file) = block?.kind {
                show(ImageViewer(url, file: file), in: window)
            } else if block == nil, isImageLink(url: url.absoluteString) {
                show(ImageViewer(url), in: window)
            } else {
                UIApplication.shared.open(url)
            }
            return true
        }
        guard case .signedIn = AccountModel.shared.state, block == nil, let name = row.name(at: point) else { return false }
        if let thread {
            thread.leave { self.draft.mention(name) }
        } else {
            draft.mention(name)
        }
        return true
    }

    func menu(for row: Row, in window: UIWindow?, thread: ThreadActions? = nil) -> UIContextMenuConfiguration? {
        // A held message is not in the chat: it can only be decided about.
        if let hold = row.hold {
            guard case .signedIn = AccountModel.shared.state, hold.status == .pending else { return nil }
            return UIContextMenuConfiguration(actionProvider: { [weak window] _ in
                UIMenu(children: self.review(row, in: window))
            })
        }
        func action(_ title: String.LocalizationValue, _ symbol: String, _ run: @escaping @MainActor () -> Void) -> UIAction {
            UIAction(title: String(localized: title), image: UIImage(systemName: symbol)) { _ in run() }
        }
        /// For what leads back to the chat.
        func leaving(_ title: String.LocalizationValue, _ symbol: String, _ run: @escaping @MainActor () -> Void) -> UIAction {
            action(title, symbol) {
                if let thread { thread.leave(run) } else { run() }
            }
        }
        var actions: [UIAction] = []
        if case .signedIn = AccountModel.shared.state {
            if !row.id.isEmpty, !row.deleted {
                actions.append(leaving("Reply", "arrowshape.turn.up.left") { self.draft.reply(to: row) })
            }
            if let name = row.mentionName {
                actions.append(leaving("Mention", "at") { self.draft.mention(name) })
            }
        }
        if let reply = row.reply, thread == nil {
            actions.append(action("View thread", "bubble.left.and.bubble.right") { [weak window] in
                window?.endEditing(true)
                self.showThread(reply.thread)
            })
        }
        if !row.text.isEmpty {
            actions.append(action("Copy", "doc.on.doc") { UIPasteboard.general.string = row.text })
        }
        if case .signedIn = AccountModel.shared.state {
            if !row.text.isEmpty, row.kind != .notice {
                actions.append(leaving("Copy & send", "paperplane") {
                    UIPasteboard.general.string = row.text
                    Task {
                        if await self.draft.send(copy: row.text) { self.list?.scrollToEnd() }
                    }
                })
            }
        }
        if case .signedIn = AccountModel.shared.state, !row.own, !row.login.isEmpty {
            if client.isBlocked(userId: row.userId) {
                actions.append(action("Unblock", "person.badge.plus") { [weak window] in
                    self.changeBlocked(row, false, in: window)
                })
            } else {
                actions.append(action("Block", "person.slash") { [weak window] in
                    self.askToBlock(row, in: window)
                })
            }
            actions.append(leaving("Report", "flag") { self.page = .report(row.login) })
        }
        if case .signedIn = AccountModel.shared.state, moderates, let message = ModeratedMessage(row) {
            actions.append(action("Moderate", "shield") { [weak window] in
                window?.endEditing(true)
                if let thread { thread.moderate(message) } else { self.moderated = message }
            })
        }
        guard !actions.isEmpty else { return nil }
        return UIContextMenuConfiguration(actionProvider: { _ in UIMenu(children: actions) })
    }

    /// What a moderator can do about a message that AutoMod holds.
    private func review(_ row: Row, in window: UIWindow?) -> [UIAction] {
        func action(
            _ title: String.LocalizationValue, _ symbol: String, _ attributes: UIMenuElement.Attributes = [],
            _ moderation: Moderation
        ) -> UIAction {
            UIAction(title: String(localized: title), image: UIImage(systemName: symbol), attributes: attributes) { [weak window] _ in
                Task {
                    do {
                        try await self.moderate(moderation)
                    } catch {
                        self.tell(error as? ModerationError ?? .Failed, in: window)
                    }
                }
            }
        }
        return [
            action("Allow", "checkmark", .init(), .allow(message: row.id)),
            action("Deny", "xmark", .init(), .deny(message: row.id)),
            action("Ban", "nosign", .destructive, .denyAndBan(message: row.id, login: row.login, userId: row.userId)),
        ]
    }

    private func askToBlock(_ row: Row, in window: UIWindow?) {
        window?.endEditing(true)
        let alert = UIAlertController(
            title: String(localized: "Block \(row.name)?"),
            message: String(localized: "Their messages are hidden, except in channels you moderate."),
            preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: String(localized: "Block"), style: .destructive) { [weak window] _ in
            self.changeBlocked(row, true, in: window)
        })
        alert.addAction(UIAlertAction(title: String(localized: "Cancel"), style: .cancel))
        top(of: window)?.present(alert, animated: true)
    }

    private func changeBlocked(_ row: Row, _ blocked: Bool, in window: UIWindow?) {
        Task {
            do {
                try await self.setBlocked(row, blocked)
            } catch {
                self.tell(error as? ModerationError ?? .Failed, in: window)
            }
        }
    }

    private func tell(_ error: ModerationError, in window: UIWindow?) {
        let alert = UIAlertController(title: error.explanation, message: nil, preferredStyle: .alert)
        if error == .SignedOut || error == .NotAllowed {
            alert.addAction(UIAlertAction(title: String(localized: "Sign in"), style: .default) { _ in
                guard self.thread != nil else { return SignInModel.shared.start() }
                // Its page would not be shown over the thread.
                self.afterThread = { SignInModel.shared.start() }
                self.thread = nil
            })
        }
        alert.addAction(UIAlertAction(title: String(localized: "OK"), style: .cancel))
        top(of: window)?.present(alert, animated: true)
    }

    private func show(_ viewer: ImageViewer, in window: UIWindow?) {
        window?.endEditing(true)
        top(of: window)?.present(viewer, animated: true)
    }

    /// The controller that is over all others.
    private func top(of window: UIWindow?) -> UIViewController? {
        var shown = window?.rootViewController
        while let above = shown?.presentedViewController { shown = above }
        return shown
    }
}
