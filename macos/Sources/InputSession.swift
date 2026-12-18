/// 1 回のフォーカスと接続を対応付ける。ポインタのアドレスが再利用されても別の接続と区別する。
final class InputSession {
    weak var owner: AnyObject?
    let connection: OpaquePointer?
    var passthrough = true
    private let release: (OpaquePointer?) -> Void

    enum KeyRoute {
        case passThrough, startKana, send
    }

    // セキュア入力の解除時には activateServer が呼ばれない場合がある。
    // 接続がない間も ASCII として扱い、接続や左文脈の取得より先に判定する。
    static func route(_ key: String, current: InputSession?) -> KeyRoute {
        guard current?.passthrough ?? true else { return .send }
        guard key == "ctrl-j" else { return .passThrough }
        return current == nil ? .startKana : .send
    }

    init(owner: AnyObject, connection: OpaquePointer?, release: @escaping (OpaquePointer?) -> Void) {
        self.owner = owner
        self.connection = connection
        self.release = release
    }

    deinit {
        release(connection)
    }

    /// 応答待ちの間に新しい接続が作られた場合は、その接続に触れない。
    func accepts(
        current: InputSession?, client: AnyObject?, active: Bool, secure: Bool,
        discard: () -> Void
    ) -> Bool {
        guard current === self else { return false }
        guard active, !secure, let owner, client === owner else {
            discard()
            return false
        }
        return true
    }
}
