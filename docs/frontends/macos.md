# macOS

macOS 環境では InputMethodKit ベースの入力メソッド（`rinze.app`）として rinze を利用できる。Neovim と同じ `rinzed` を共有し、システム全体の入力欄で左文脈を活かした変換が行える。

導入手順は [macOS で入れる](../install/macos.md)、テストは [macOS のテスト](../development/testing.md#macos) を参照。

## 構成と責務分担

アプリ（`macos/`）は Swift で実装し、InputMethodKit との連携およびパネル・メニュー表示のみを担当する。`rinzed` との通信、応答の解釈、左文脈の整形は [fcitx5 アドオン](fcitx5.md)と共通の Rust クレート `rinze-client` に集約し、静的リンクの C ABI 経由で呼び出している。Xcode プロジェクトは持たず、`swiftc` で直接ビルドするシンプルな構成としている。

## 挙動と設計方針

基本的な[打ち方](../usage/typing.md)は Neovim や fcitx5 と共通であり、macOS 固有の環境に合わせて以下の方針をとっている。

- **入力ソースとモード管理**: 入力ソースは `rinze` 1 つとし、メニューバーのアイコンは固定のまま、入力モード（`かな` / `カナ` / `ｶﾅ` / `全英` / `aA`）を入力欄ごとに管理する。新しい入力欄は ASCII モード（`aA`）で始まり、`C-j` でかな入力へ切り替える。モード切り替え時にはカーソル下に短時間ラベルを表示する。
- **直接入力アプリの除外**: メニューバーの入力メニューから「このアプリで直接入力」を選ぶと、対象アプリ（バンドル ID で識別）では `C-j` を含めすべての打鍵をそのまま渡す。設定は `defaults` に保存され再起動後も維持される。
- **表示と操作**: 未確定文字列は下線付きでインライン表示し、候補一覧・辞書登録・削除確認・エラー通知はカーソル下のパネルに表示する。候補一覧では `x` / Space に加えて Up / Down でもページ送りできる。
- **フォーカス喪失と確定**: 入力欄からフォーカスが外れたときは未確定文字列を確定せずに破棄し、学習履歴にも残さず ASCII モードへ戻す。入力ソースを切り替えたときやアプリから確定を求められたときは表示どおりに確定する。
- **左文脈の取得**: 入力欄からカーソル直前のテキストを取得して `rinze-client` 経由で `rinzed` へ送る。取得できないアプリでは空の左文脈として扱う。パスワード欄では macOS 側が入力メソッドを自動的に無効化するため、打鍵は rinze に届かない。

## App Sandbox と通信

[App Sandbox](https://developer.apple.com/documentation/security/app-sandbox) の対象は打鍵と左文脈を受け取る `rinze.app` である。通常ビルドと Nix の両方で同じ権限を指定する。起動時にも App Sandbox の権限を確認する。

- [Apple の Mach 登録例外](https://developer.apple.com/library/archive/documentation/Miscellaneous/Reference/EntitlementKeyReference/Chapters/AppSandboxTemporaryExceptionEntitlements.html)と [macSKK の署名設定](https://github.com/mtgto/macSKK/blob/e012ebcdb9e4ab1aa7e2c4bb3e8ec2a5769e3075/macSKK/macSKK.entitlements)を参考に、InputMethodKit の `InputMethodConnectionName` だけを登録対象にする。
- 追加の通信許可は `~/Library/Caches/rinze/rinze.sock` のメタデータ参照と接続に限定する。一般のネットワーククライアント・サーバー権限や、ホーム、辞書、キャッシュディレクトリの読み書き権限を追加しない。使用する `temporary-exception.sbpl` と `home-literal` は Apple の公開仕様に含まれず、OS によって起動や接続が拒否される可能性がある。
- [App Groups](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.application-groups) で Unix ソケットを共有する場合はグループコンテナ内に配置する必要がある。ここでは登録済みグループやチーム ID を前提とせず、既存の Neovim と同じ場所を使う。アドホック署名でのグループ利用可否は未検証である。

コンテナ内のホームと区別するため、入力メソッドは利用者のアカウント情報からホームを求める。接続前にソケット種別と所有者、接続後に相手の実効 UID を確認する。同一 UID の別プログラムを識別する仕組みはない。

`rinzed` は Sandbox の外で動く。打鍵と左文脈を受け取り、辞書・モデルを読み込み、ユーザー辞書と学習履歴を更新できる。入力メソッドの保護はこのプロセスやほかのクライアントには及ばない。信頼できる実行ファイルを [launchd で常駐させる](../install/macos.md)。未起動時は接続エラーを表示して打鍵を入力先に渡す。入力メソッドは子プロセスを起動せず、次の接続時に再試行する。

## 設定と診断

設定はコンテナ内の `UserDefaults.standard` で管理する。`directApps` 以外の変更は `pkill -x rinze` で再起動すると反映される。

| キー | 意味 |
| --- | --- |
| `directApps` | 直接入力にするアプリのバンドル ID の配列（入力メニューからも更新可能） |
| `debug` | 打鍵ごとに左文脈の取得状況と内容をパネルに表示する（真偽値） |

接続エラーなどのログは `NSLog` に出力されるため、`log stream --predicate 'process == "rinze"'` で確認できる。

旧版の `rinzed` は訳のプレビュー中であることを通知しないため、`debug` が有効だとプレビュー中の打鍵で左文脈が診断出力に含まれる場合がある。更新中は診断を無効にし、フロントエンドと `rinzed` を同時に更新して両方を再起動する。

## 予測候補の選択

[予測候補](../usage/typing.md)の表示中は Shift を単独で押して離すと次を選ぶ。修飾キーのイベントが届かない環境では `C-j` / `C-k` または `Tab` / `Shift-Tab` を使う。

## 文の翻訳

[設定と入力例](../usage/translation.md)に従って llama-server を起動する。かな入力に切り替えてから `C-t` を押す。入力先を離れると下書きを破棄する。同じ入力先でもセキュア入力を検知すると、下書き・訳のプレビューと遅れて届く確定を破棄する。

確定文の挿入やプレビューの表示の直前にも、要求時と入力先・接続が同じでセキュア入力が無効であることを確認する。応答待ちの間に入力先や接続が変わった場合は、遅れて届いた確定文を含めて古い応答を破棄する。
