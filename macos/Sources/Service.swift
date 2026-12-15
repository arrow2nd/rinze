import Darwin
import Foundation

/// rinzed の待ち受け 1 つ。プロセスに 1 つだけ作り、入力欄ごとの接続はここから作る。
final class Service {
    static let shared = Service()

    let handle: OpaquePointer
    let debug: Bool
    let directApps = DirectApps(defaults: .standard)

    private init() {
        let defaults = UserDefaults.standard
        // Sandbox 内の HOME はコンテナを指し得る。launchd と同じ利用者のホームを使う。
        guard let directory = getpwuid(getuid())?.pointee.pw_dir,
            let home = String(validatingUTF8: directory), home.hasPrefix("/"),
            let handle = rinze_service_new(home + "/Library/Caches/rinze/rinze.sock", nil)
        else {
            fatalError("rinze: 利用者のホームからソケットのパスを決められない")
        }
        self.handle = handle
        debug = defaults.bool(forKey: "debug")
    }

    func poll() -> (RinzeStatus, String) {
        var message: UnsafePointer<CChar>?
        let status = rinze_service_poll(handle, &message)
        return (status, message.map { String(cString: $0) } ?? "")
    }
}
