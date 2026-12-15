/// 1 回のフォーカスと接続を対応付ける。ポインタのアドレスが再利用されても別の接続と区別する。
final class InputSession {
    weak var owner: AnyObject?
    let connection: OpaquePointer?
    private let release: (OpaquePointer?) -> Void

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
