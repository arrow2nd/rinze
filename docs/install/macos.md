# macOS で入れる

対象は Apple Silicon 搭載の macOS 14 以降。入力メソッドと、辞書・モデルを扱う同一ユーザーの `rinzed` を別々に導入する。[保護範囲と接続方式](../frontends/macos.md#app-sandbox-と通信)を確認し、以下のどちらか一方の方法を選ぶ。ソケットへの例外は非公開仕様に依存するため、導入後は必ず署名と接続を確認する。

## 旧版からの移行

- 更新前に入力ソースを切り替え、直接入力にしているアプリを控える（旧版では `defaults read io.github.arrow2nd.inputmethod.rinze directApps`）。コンテナ移行後に設定が見えなければ、入力メニューで再設定する。診断用の `debug` は必要な場合にのみ有効にする。
- 旧版の `defaults` の `socket` と `rinzed`、ビルド時の `RINZED` と `RinzedPath` は使わない。独自のソケットを使っていた場合は、共有するクライアントの指定も外し、既定の `~/Library/Caches/rinze/rinze.sock` に揃える。
- `~/Library/Application Support/rinze/` の `user.jisyo` と `history.tsv` は移動しない。独自の辞書・モデル・履歴を使う場合は、常駐プロセスに従来と同じ引数やラッパーを指定する。別ソケットのプロセスから同じファイルに同時に書き込まない。
- Neovim などを閉じ、`pgrep -fl rinzed` で旧版が自動起動したプロセスを確認し、該当する PID だけを終了する。既存の常駐設定があれば管理元で更新または停止する。先に別のプロセスが待ち受けていると LaunchAgent は正常終了し、そのプロセスが終了しても自動では再起動しない。

## home-manager で導入する

[rinzed を常駐させる](flake.md#rinzed-を常駐させる)モジュールを利用する。

```nix
{ inputs, ... }:
{
  imports = [ inputs.rinze.homeManagerModules.default ];
  services.rinzed = {
    enable = true;
    macos.enable = true;
  };
}
```

初回は設定を反映する。更新時は利用側の flake で `nix flake update rinze` を実行し、再度反映する。launchd が `services.rinzed.package` を起動する。アプリは Nix ストアで署名し、Home Manager が実体を複製してアドホック署名をやり直す。配置元が同じ場合も署名と権限を検査し、不一致なら再配置する。独自パッケージの旧 `rinze-macos.override { rinzed = ...; }` は外し、デーモンを `services.rinzed.package` に指定する。

## ローカルビルドして試す

Xcode の Swift コンパイラと `trash` を用意する。リポジトリのルートで次を実行する。例では辞書・モデル付きのラッパーを固定の場所から参照するため、出力リンクを残す。

```sh
mkdir -p "$HOME/.local"
nix build .#rinzed --out-link "$HOME/.local/rinzed"
nix develop -c macos/build.sh
sh macos/launch-agent.sh "$HOME/.local/rinzed/bin/rinzed"
sh macos/install.sh macos/build/rinze.app
```

更新時も同じ手順でビルドし直す。`launch-agent.sh` は指定した実行ファイルをログイン時に起動するユーザー用 LaunchAgent を登録し、更新時は読み込み直す。既に辞書・モデルを指定した実行可能なラッパーがあれば、その絶対パスを渡せる。`nix build .#rinze-macos` の成果物を手動で入れる場合は、最後のコマンドを `sh macos/install.sh "result/Library/Input Methods/rinze.app"` に置き換える。

## 署名と接続を確認する

```sh
app="$HOME/Library/Input Methods/rinze.app"
codesign --verify --strict "$app"
codesign -d --entitlements - "$app"
sh macos/sign.sh "$app" macos/rinze.entitlements --verify
"$app/Contents/MacOS/rinze" --check-connection
```

権限は App Sandbox が真、Mach 登録が IMK 接続名 1 件、SBPL が既定ソケット 1 件であることを確認する。照合には導入した版のソースを使う。最後のコマンドは入力内容を送らずに接続を試し、成功時に 0 で終了する。

起動直後は辞書の読み込み後に再試行する。失敗が続く場合は `lsof -U "$HOME/Library/Caches/rinze/rinze.sock"`、手動導入では `launchctl print "gui/$(id -u)/io.github.arrow2nd.rinzed"` で待ち受けを確認する。常駐している場合は[実機テスト](../development/testing.md#macos)に従い拒否ログを調べる。署名や保護を外して運用しない。

## 入力ソースを有効にする

初回はシステム設定の「キーボード」→「入力ソース」→「編集」→「＋」から「日本語」配下の `rinze` を追加し、入力メニューで選択する。一覧に出ない場合は再ログインする。

## アンインストール

入力ソースから `rinze` を削除する。Home Manager では `services.rinzed.macos.enable` を外し、常駐も不要なら `services.rinzed.enable` も外して反映する。手動導入で常駐を終了する場合は次を実行する。

```sh
launchctl bootout "gui/$(id -u)/io.github.arrow2nd.rinzed"
trash "$HOME/Library/LaunchAgents/io.github.arrow2nd.rinzed.plist"
```

最後に `~/Library/Input Methods/` の `rinze.app` と、存在すれば `.rinze.app.source` を `trash` で取り除く。ユーザー辞書と履歴は他のクライアントでも利用する。
