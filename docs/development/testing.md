# テストと評価

rinze のテストは「モデル不要で高速に回る単体テスト」「実モデルと実プロセスを使う結合テスト」「日常文コーパスによる変換精度評価」「フロントエンド固有の検証」の 4 層に分かれている。

## モデル不要の単体テスト

`cargo test --workspace` で実行する。`rinze-engine` の状態遷移、`rinze-dict` の辞書検索・更新、`rinze-socket` のパス解決や検証ロジックなど、モデルに依存しない部分を網羅的に検証する。

## 実モデルを使う結合テスト

事前に[モデルと辞書の環境変数](setup.md#モデルと辞書の環境変数)（`RINZE_MODEL`、`RINZE_DICT`）を設定して実行する。環境変数が未設定の場合、モデルが必要なテストは自動的にスキップされる。

```sh
cargo test --release -p rinzed   # 実モデルを用いたランキング検証（最適化の影響を避けるため release で実行）
cargo build --release -p rinzed
tests/nvim/run.sh                # headless Neovim と実 rinzed の結合テスト・セキュリティ検証
tests/nvim/blink.sh              # blink.cmp 連携テスト（RINZE_BLINK が必要）
```

結合テストはいずれも一時ディレクトリ上のソケット・ユーザー辞書・学習履歴を使うため、利用者の環境には影響しない。

## 日常文コーパスによる変換精度評価

`crates/rinze-engine/tests/fixtures/corpus.tsv` に、日常的な日本語の文章と SKK の打鍵列を対応付けた評価用コーパスを用意している。headless の Neovim から実際の `rinzed` に打鍵を送り、変換精度を定量的に確認できる。

```sh
cargo build --release -p rinzed
tests/nvim/corpus.sh             # RINZED / CORPUS / RINZE_DICT（: 区切り）で差し替え可能
PASSES=2 tests/nvim/corpus.sh    # 1 周目の学習を引き継いで 2 周目を評価（LEARNING=off で学習無効）
```

評価では以下の指標を集計する。

- **1 位正解率**: 最初の変換候補が期待する表記と一致した区間の割合
- **Space 回数の分布**: 期待する表記に到達するまでに要した候補送りの回数
- **未到達区間**: 生成候補まで送り切っても期待する表記が出ず、辞書登録に入った区間

なお、推論ライブラリのバージョンが変わるとスコアがわずかに変動するため、評価の再現性を保つ目的で `llama-cpp-2` のバージョンを固定している。

## フロントエンド別の検証

### fcitx5

```sh
nix build .#checks.x86_64-linux.fcitx5-rinze -L
```

fcitx5 の `testfrontend` を使い、画面なしでアドオンを読み込んで実 `rinzed` と通信させる結合テストを実行する。通常の打鍵やモード切り替えに加え、自動起動、応答遅延・タイムアウト時の復旧、起動失敗時のエラー表示、共有ライブラリのエクスポートシンボル検査まで自動化している。

### macOS

```sh
macos/test.sh
nix build .#checks.aarch64-darwin.rinze-macos -L
```

キー変換、左文脈の抽出範囲、応答待ちの間に入力先・接続・セキュア入力の状態が変わった場合の応答の破棄、直接入力アプリの設定管理など、InputMethodKit に依存しないロジックを単体テストで検証する。InputMethodKit を介した実際の打鍵やパネル・メニューバー表示は、ビルドしたアプリをインストールして手動で確認する。

署名用の権限が App Sandbox、IMK 接続名、既定ソケットの例外に限定されていることも検査する。

#### 完成品の署名

macOS 上でリポジトリのルートから実行する。通常版と Nix ストアの完成品について `codesign --verify --strict` を実行し、署名に埋め込まれた権限全体を `macos/rinze.entitlements` と照合する。App Sandbox が真であることも確認する。検査はアプリの再署名・起動・登録を行わない。

```sh
nix develop -c macos/build.sh
store=$(nix build .#rinze-macos --no-link --print-out-paths)
python3 macos/Tests/sandbox.py --verify "$store"
```

#### 隔離環境での接続試験

使い捨ての macOS VM などに、試験専用の標準ユーザー `rinze-sandbox-test` を用意してログインする。個人データを置かず、rinze、rinzed、Neovim プラグイン、LaunchAgent を導入していない環境を使う。Xcode のコマンドラインツール、Python 3、`trash` が必要である。通常のテストやビルドからは実行しない。

```sh
python3 macos/Tests/sandbox.py --isolated-network-test
```

専用ユーザー以外では実行できない。`~/Library/Caches/rinze` が既に存在する場合は、ソケットやリンクを含めて内容に触れずに中止する。既存環境を削除して再試行せず、新しい試験環境を使う。

試験用の別バンドルを本番と同じ権限で署名・検証し、親プロセスが作成した 2 個の Unix ソケットと `127.0.0.1` の動的ポートだけを使う。試験前に親から全リスナーへの接続を確認する。試験プロセスから既定ソケットへの接続が成功し、隣接ソケットと TCP がいずれも `EPERM` または `EACCES` で拒否された場合に限り合格とする。通信内容は送信しない。試験ディレクトリは終了時に `trash` で移す。OS が作成する試験アプリのコンテナは残り得る。

#### 実機での手動確認

隔離試験は IMK 登録、実際の変換、Home Manager の配置処理を検証しない。以下はテスト用の環境で通常ビルドと Home Manager の各経路について確認する。

1. [導入手順](../install/macos.md)に従い、新規導入と旧版からの更新で署名と接続を確認する。`--register` が成功し、システム設定で入力ソースを追加・選択できることを確認する。
2. アクティビティモニタの「サンドボックス」列で入力メソッドが有効であることを確認する。`log stream --predicate 'process == "rinze" OR (eventMessage CONTAINS "rinze" AND eventMessage CONTAINS "deny")'` で IMK 登録・ソケット接続の拒否を調べる。
3. テキストエディットで `C-j`、かな入力、変換、候補選択、確定、辞書登録、`C-t` の翻訳、セキュア入力解除後の `C-j` 復帰を試す。直接入力の設定が再起動後も残り、Neovim と同じプロセス・ユーザー辞書を使い、再ログイン後も登録語と学習履歴が残ることを確認する。
4. テスト用アカウントで他のクライアントと LaunchAgent を停止し、接続検査が非ゼロで終了し、打鍵が入力先に渡り、別のデーモンが起動しないことを確認する。常駐を再開して変換が復旧することを確認する。
5. テスト用の複製に権限を付けずアドホック署名し、起動時に拒否されることを確認する。使用中のバンドルや証明書は変更しない。

## ローカル翻訳

`cargo test -p rinzed` はローカルのテストサーバーに対する一文単位の要求と、言語選択・取消を検証する。実モデルでの確認には[起動手順と入力例](../usage/translation.md)を使う。各環境で翻訳中の取消、訳から原文への復帰、確定時の二重挿入の有無を確認する。
