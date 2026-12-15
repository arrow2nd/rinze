import Carbon
import Cocoa
import InputMethodKit

private let leftContextWindow = 80
private let startupPollInterval: TimeInterval = 0.1
private let modeFlashInterval: TimeInterval = 1

private let preeditAttributes: [NSAttributedString.Key: Any] = [
    .underlineStyle: NSUnderlineStyle.single.rawValue,
    .markedClauseSegment: 0,
]

/// 入力欄 1 つぶんの rinzed の接続。表示は最後の応答をそのまま写し、入力の状態は rinzed だけが持つ。
@objc(RinzeInputController)
final class RinzeInputController: IMKInputController {
    private var connection: OpaquePointer?
    private var shown: OpaquePointer?
    private var mode: RinzeMode?
    private var passthrough = false
    private var idle = true
    private var showsCandidates = false
    private var cachedApp: String?
    private var notice = ""
    private var diagnosis = ""
    private var modeFlash = ""
    private var marked = false
    private var shiftKey: UInt16?
    private var active = false
    private var translationTimer: Timer?
    private var startupTimer: Timer?
    private var modeTimer: Timer?

    override init!(server: IMKServer!, delegate: Any!, client inputClient: Any!) {
        super.init(server: server, delegate: delegate, client: inputClient)
        connection = rinze_client_new(Service.shared.handle)
        cachedApp = client()?.bundleIdentifier()
    }

    deinit {
        translationTimer?.invalidate()
        startupTimer?.invalidate()
        modeTimer?.invalidate()
        rinze_response_free(shown)
        rinze_client_free(connection)
    }

    private func updateCachedState() {
        shiftKey = nil
        translationTimer?.invalidate()
        guard let shown else {
            mode = nil
            passthrough = false
            idle = true
            showsCandidates = false
            return
        }
        if rinze_response_translating(shown) {
            let owner = client() as AnyObject?
            translationTimer = Timer.scheduledTimer(withTimeInterval: 0.08, repeats: false) {
                [weak self] _ in
                guard let self, self.active, let current = self.shown,
                    rinze_response_translating(current) else { return }
                guard let owner, (self.client() as AnyObject?) === owner,
                    !IsSecureEventInputEnabled(), !Service.shared.directApps.contains(self.app)
                else {
                    self.forgetSensitive()
                    return
                }
                self.apply(rinze_client_key(self.connection, "translation-poll", nil, 0))
            }
        }
        mode = rinze_response_mode(shown)
        passthrough = rinze_response_passthrough(shown)
        idle = rinze_response_idle(shown)
        showsCandidates = rinze_response_candidate_count(shown) > 0
    }

    // 機密入力中は応答を待たず、未確定入力と遅延確定を接続ごと破棄する。
    private func forgetSensitive() {
        shiftKey = nil
        guard !idle || !diagnosis.isEmpty || !notice.isEmpty else { return }
        diagnosis = ""
        if !idle || !notice.isEmpty {
            rinze_client_free(connection)
            connection = rinze_client_new(Service.shared.handle)
            rinze_response_free(shown)
            shown = nil
            notice = ""
            updateCachedState()
        }
        modeTimer?.invalidate()
        modeFlash = ""
        render()
        Panel.shared.hide(owner: self)
    }

    override func recognizedEvents(_ sender: Any!) -> Int {
        Int(NSEvent.EventTypeMask([.keyDown, .flagsChanged]).rawValue)
    }

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        let held = shiftKey
        shiftKey = nil
        if IsSecureEventInputEnabled() {
            forgetSensitive()
            return false
        }
        guard let event, !Service.shared.directApps.contains(app) else {
            return false
        }
        let predicting = shown.map { rinze_response_prediction_count($0) > 0 } ?? false
        if event.type == .flagsChanged {
            guard predicting else { return false }
            let tap = shiftTap(held: held, keyCode: event.keyCode, modifiers: event.modifierFlags)
            shiftKey = tap.held
            return tap.select && press("tab")
        }
        guard event.type == .keyDown else { return false }
        var name = keyName(event)
        if predicting && name == "ctrl-j" { name = "tab" }
        if name == "ctrl-k" { name = predicting ? "shift-tab" : nil }
        if passthrough && name != "ctrl-j" {
            return false
        }
        if showsCandidates {
            if event.keyCode == KeyCode.up {
                name = "x"
            } else if event.keyCode == KeyCode.down {
                name = "space"
            }
        }
        if name == nil {
            if idle {
                return false
            }
            if event.keyCode != KeyCode.escape {
                flush()
                return false
            }
            name = "ctrl-g"
        }
        return press(name!)
    }

    override func activateServer(_ sender: Any!) {
        active = true
        if IsSecureEventInputEnabled() {
            forgetSensitive()
            return
        }
        cachedApp = client()?.bundleIdentifier()
        if shown == nil {
            apply(rinze_client_discard_to(connection, RINZE_MODE_ASCII), announce: false)
        } else {
            render()
        }
    }

    // フォーカスが外れたときは、入力途中のものを確定せずに捨て、ASCII モードに戻す
    override func deactivateServer(_ sender: Any!) {
        active = false
        diagnosis = ""
        shiftKey = nil
        modeTimer?.invalidate()
        modeFlash = ""
        if shown != nil && (!idle || mode != RINZE_MODE_ASCII) {
            apply(rinze_client_discard_to(connection, RINZE_MODE_ASCII), announce: false)
        }
        Panel.shared.hide(owner: self)
    }

    // 入力ソースを切り替えたときやアプリが確定を求めたときは、表示どおりに確定する
    override func commitComposition(_ sender: Any!) {
        flush()
    }

    /// メニューバーの入力メニューに足す項目。
    override func menu() -> NSMenu! {
        let menu = NSMenu()
        let item = NSMenuItem(
            title: "このアプリで直接入力", action: #selector(toggleDirect(_:)), keyEquivalent: "")
        item.state = Service.shared.directApps.contains(app) ? .on : .off
        menu.addItem(item)
        return menu
    }

    // 直接入力にしたアプリでは、打鍵をすべてアプリに渡し、rinzed に送らない
    @objc func toggleDirect(_ sender: Any!) {
        guard let app else {
            return
        }
        if Service.shared.directApps.toggle(app) {
            flush()
            flash("直接入力")
        } else {
            flash(mode.map(modeLabel) ?? "")
        }
        render()
    }

    private var app: String? {
        if let cachedApp {
            return cachedApp
        }
        let id = client()?.bundleIdentifier()
        cachedApp = id
        return id
    }

    private func press(_ key: String) -> Bool {
        let surrounding = Service.shared.debug || !passthrough ? leftSurrounding() : nil
        let response = rinze_client_key(
            connection, key, surrounding?.text, surrounding?.cursor ?? 0)
        if key == "ctrl-t" || shown.map({ rinze_response_translation_active($0) }) == true {
            diagnosis = ""
        } else if Service.shared.debug {
            var left: UnsafePointer<CChar>?
            let origin = rinze_client_left_context(connection, &left)
            let text = left.map { String(cString: $0) } ?? ""
            diagnosis =
                surrounding == nil ? "左文脈 (取れない)" : "左文脈 (\(originName(origin))): \(text)"
        }
        return apply(response)
    }

    private func flush() {
        if IsSecureEventInputEnabled() {
            forgetSensitive()
        } else if !idle {
            apply(rinze_client_flush(connection))
        }
    }

    /// カーソルより前の文字列。未確定文字列があれば、その前まで。
    private func leftSurrounding() -> (text: String, cursor: Int)? {
        guard !IsSecureEventInputEnabled(), let client = client() else {
            return nil
        }
        let markedRange = client.markedRange()
        let end =
            markedRange.location != NSNotFound
            ? markedRange.location : client.selectedRange().location
        guard end != NSNotFound else {
            return nil
        }
        let range = leftRange(end: end, window: leftContextWindow)
        if range.length == 0 {
            return ("", 0)
        }
        var actual = NSRange(location: NSNotFound, length: 0)
        guard let text = client.string(from: range, actualRange: &actual) else {
            return nil
        }
        return (text, text.unicodeScalars.count)
    }

    @discardableResult
    private func apply(_ response: OpaquePointer?, announce: Bool = true) -> Bool {
        guard let response else {
            var message: UnsafePointer<CChar>?
            let failure = rinze_client_failure(connection, &message)
            notice = message.map { String(cString: $0) } ?? ""
            NSLog("rinze: %@", notice)
            if failure == RINZE_FAILURE_DELAYED {
                render()
                return true
            }
            rinze_response_free(shown)
            shown = nil
            updateCachedState()
            render()
            if failure == RINZE_FAILURE_STARTING {
                watchStartup()
            }
            return false
        }
        let commitPtr = rinze_response_commit(response)!
        if commitPtr.pointee != 0 {
            let commit = String(cString: commitPtr)
            client()?.insertText(commit, replacementRange: NSRange(location: NSNotFound, length: 0))
            marked = false
        }
        let before = mode
        let handled = rinze_response_handled(response)
        rinze_response_free(shown)
        shown = response
        updateCachedState()
        notice = ""
        if announce, let before, let after = mode, before != after {
            flash(modeLabel(after))
        }
        render()
        return handled
    }

    private func render() {
        if IsSecureEventInputEnabled() && (!idle || !diagnosis.isEmpty || !notice.isEmpty) {
            forgetSensitive()
            return
        }
        guard let client = client() else {
            return
        }
        let preedit: String
        if let shown, let ptr = rinze_response_preedit(shown), ptr.pointee != 0 {
            preedit = String(cString: ptr)
        } else {
            preedit = ""
        }
        if !preedit.isEmpty || marked {
            let text = NSAttributedString(string: preedit, attributes: preeditAttributes)
            client.setMarkedText(
                text, selectionRange: NSRange(location: preedit.utf16.count, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: 0))
        }
        marked = !preedit.isEmpty
        // フォーカスの無い入力欄がタイマーから描き直しても、いま打っている入力欄のパネルに触れない
        guard active else {
            return
        }

        var lines: [PanelLine] = []
        if !notice.isEmpty {
            lines.append(PanelLine("rinze: \(notice)"))
        }
        if let shown {
            var prompt: UnsafePointer<CChar>?
            var text: UnsafePointer<CChar>?
            var typing: UnsafePointer<CChar>?
            if rinze_response_minibuffer(shown, &prompt, &text, &typing),
                let prompt, let text, let typing
            {
                lines.append(
                    PanelLine(
                        String(cString: prompt) + String(cString: text) + String(cString: typing)))
            }
            let count = rinze_response_candidate_count(shown)
            for index in 0..<count {
                let label = String(cString: rinze_response_candidate_label(shown, index))
                let word = String(cString: rinze_response_candidate_word(shown, index))
                let note = String(cString: rinze_response_candidate_annotation(shown, index))
                lines.append(
                    PanelLine("\(label): \(word)", note: note.isEmpty ? nil : note))
            }
            if count > 0 {
                lines.append(
                    PanelLine(
                        "[\(rinze_response_page(shown) + 1)/\(rinze_response_pages(shown))]",
                        secondary: true))
            } else {
                let predCount = rinze_response_prediction_count(shown)
                if predCount > 0 {
                    let selected = Int(rinze_response_prediction_selected(shown))
                    for index in 0..<predCount {
                        let word = String(cString: rinze_response_prediction_word(shown, index))
                        let note = String(
                            cString: rinze_response_prediction_annotation(shown, index))
                        lines.append(
                            PanelLine(
                                word,
                                note: note.isEmpty ? nil : note,
                                selected: index == selected))
                    }
                } else {
                    let note = String(cString: rinze_response_annotation(shown))
                    if !note.isEmpty {
                        lines.append(PanelLine(note, secondary: true))
                    }
                }
            }
        }
        if lines.isEmpty && !modeFlash.isEmpty {
            lines.append(PanelLine(modeFlash))
        }
        if Service.shared.debug && !diagnosis.isEmpty {
            lines.append(PanelLine(diagnosis, secondary: true))
        }
        if lines.isEmpty {
            Panel.shared.hide(owner: self)
        } else {
            Panel.shared.show(lines: lines, below: cursorRect(client), owner: self)
        }
    }

    /// カーソルの画面上の位置。未確定文字列が無いときは選択範囲から取り、どちらも取れなければ nil。
    private func cursorRect(_ client: IMKTextInput & NSObjectProtocol) -> NSRect? {
        var rect = NSRect.zero
        client.attributes(forCharacterIndex: 0, lineHeightRectangle: &rect)
        if rect == .zero {
            var actual = NSRange(location: NSNotFound, length: 0)
            rect = client.firstRect(forCharacterRange: client.selectedRange(), actualRange: &actual)
        }
        return rect == .zero ? nil : rect
    }

    private func flash(_ label: String) {
        modeFlash = label
        modeTimer?.invalidate()
        modeTimer = Timer.scheduledTimer(withTimeInterval: modeFlashInterval, repeats: false) {
            [weak self] _ in
            self?.modeFlash = ""
            self?.render()
        }
    }

    // rinzed の起動を待つ間、待ち受けを始めたか起動に失敗したかを確かめ、打鍵の無いうちに表示を直す
    private func watchStartup() {
        startupTimer?.invalidate()
        startupTimer = Timer.scheduledTimer(withTimeInterval: startupPollInterval, repeats: true) {
            [weak self] timer in
            guard let self else {
                timer.invalidate()
                return
            }
            let (status, message) = Service.shared.poll()
            if status == RINZE_STATUS_STARTING {
                return
            }
            timer.invalidate()
            if status == RINZE_STATUS_READY {
                self.apply(rinze_client_discard_to(self.connection, RINZE_MODE_ASCII), announce: false)
            } else {
                self.notice = message
                self.render()
            }
        }
    }
}

private func originName(_ origin: RinzeLeftContext) -> String {
    switch origin {
    case RINZE_LEFT_CONTEXT_SURROUNDING: return "surrounding"
    case RINZE_LEFT_CONTEXT_PREEDIT_REMOVED: return "未確定文字列を除いた"
    default: return "なし"
    }
}
