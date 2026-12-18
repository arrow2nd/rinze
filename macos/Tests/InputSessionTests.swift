// 同期 RPC の開始と応答の間に入力先の状態を切り替える。InputMethodKit は不要。
@main
struct InputSessionTests {
    final class Field {
        var inserted = ""
        var preview = ""
    }

    static func main() {
        let original = Field()
        let other = Field()
        var field = original
        var active = true
        var secure = false
        var releases = 0
        func open() -> InputSession {
            // 同じハンドル値が再利用された場合も接続を識別する。
            InputSession(owner: field, connection: OpaquePointer(bitPattern: 1)) { _ in
                releases += 1
            }
        }
        var session: InputSession? = open()
        func receive(_ commit: String, _ preview: String, duringWait: () -> Void) {
            let request = session!
            duringWait()
            let valid = request.accepts(
                current: session, client: field, active: active, secure: secure
            ) { session = nil }
            if valid {
                field.inserted += commit
                field.preview = preview
            }
        }

        receive("遅延確定", "訳") { secure = true }
        precondition(session == nil && releases == 1)
        secure = false
        session = open()
        receive("遅延確定", "訳") { field = other }
        precondition(session == nil && releases == 2)
        session = open()
        receive("遅延確定", "訳") { active = false }
        precondition(session == nil && releases == 3)
        active = true
        session = open()
        let replacement = open()
        receive("遅延確定", "訳") { session = replacement }
        precondition(session === replacement && releases == 4)
        precondition(original.inserted.isEmpty && original.preview.isEmpty)
        precondition(other.inserted.isEmpty && other.preview.isEmpty)
        receive("あ", "次") {}
        precondition(other.inserted == "あ" && other.preview == "次")

        for reactivate in [false, true] {
            let old = open()
            session = old
            precondition(InputSession.route("a", current: session) == .passThrough)
            receive("遅延確定", "訳") { secure = true }
            precondition(session == nil)
            secure = false
            if reactivate { session = open() }

            // 通常キーは接続・文脈取得・送信のいずれにも進まない。
            precondition(InputSession.route("a", current: session) == .passThrough)
            let route = InputSession.route("ctrl-j", current: session)
            precondition(route == (reactivate ? .send : .startKana))
            if route == .startKana { session = open() }
            session!.passthrough = false // かな開始の応答
            precondition(!old.accepts(
                current: session, client: field, active: active, secure: secure
            ) { preconditionFailure("新しい接続を破棄した") })
            precondition(InputSession.route("a", current: session) == .send)
            precondition(other.inserted == "あ" && other.preview == "次")
        }
    }
}
