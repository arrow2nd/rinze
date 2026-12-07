import Foundation

/// 直接入力にするアプリ。defaults の `directApps` にバンドル ID を並べて覚え、入力メソッドを起動し直しても残す。
final class DirectApps {
    static let key = "directApps"

    let defaults: UserDefaults
    private var cached: Set<String>
    private var observer: NSObjectProtocol?

    init(defaults: UserDefaults) {
        self.defaults = defaults
        self.cached = Set(defaults.stringArray(forKey: Self.key) ?? [])
        self.observer = NotificationCenter.default.addObserver(
            forName: UserDefaults.didChangeNotification,
            object: defaults,
            queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.cached = Set(self.defaults.stringArray(forKey: Self.key) ?? [])
        }
    }

    deinit {
        if let observer {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    func contains(_ app: String?) -> Bool {
        app.map { cached.contains($0) } ?? false
    }

    /// `app` を直接入力にするかを入れ替え、入れ替えたあとに直接入力なら true を返す。
    @discardableResult
    func toggle(_ app: String) -> Bool {
        var apps = defaults.stringArray(forKey: Self.key) ?? []
        let enabled: Bool
        if let index = apps.firstIndex(of: app) {
            apps.remove(at: index)
            cached.remove(app)
            enabled = false
        } else {
            apps.append(app)
            cached.insert(app)
            enabled = true
        }
        defaults.set(apps, forKey: Self.key)
        return enabled
    }
}
