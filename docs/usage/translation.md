# PLaMo で文を翻訳する

かな入力で `C-t` を押すと、日本語の文を組み立てる下書きが開く。下書き内では SKK の変換を何度確定しても、入力先にはまだ何も入らない。入力済みの文や選択範囲を読み取って置換する機能はない。

## 準備

[公式の PLaMo 3 Translate 0.8B GGUF](https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF) の利用条件を確認し、Hugging Face CLI と `--jinja`・`--no-prefill-assistant` に対応した [llama.cpp](https://github.com/ggml-org/llama.cpp) を用意する。初回はモデルを取得し、翻訳を使う間は次のサーバーを別の端末で動かす。

```sh
hf download pfnet/plamo-3-translate-0.8b-GGUF plamo-3-translate-0.8b-Q4_K_M.gguf --local-dir ./plamo
llama-server -m ./plamo/plamo-3-translate-0.8b-Q4_K_M.gguf \
  --host 127.0.0.1 --port 8000 --alias plamo-3-translate \
  -c 16384 --jinja --no-prefill-assistant
```

`rinzed` を実行するユーザーの下記ファイルに設定を書く。Neovim、fcitx5、macOS で同じ設定を使う。設定は下書き開始時と単語翻訳の要求時に読み込む。

| 環境 | 設定ファイル |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME/rinze/config.toml`（既定は `~/.config/rinze/config.toml`） |
| macOS | `~/Library/Application Support/rinze/config.toml` |

```toml
[translation]
port = 8000
target = "en"
languages = ["en", "ko", "zh", "fr"]
```

- `port` は必須で、接続先は `127.0.0.1` に固定する。信頼できるローカルの llama-server のポートを指定する。未設定や設定不備の場合は翻訳を開始しない。
- `target` と `languages` の既定値は上記のとおり。既定の翻訳先を一覧に含める。同じ言語コードを複数回指定した場合は最初の位置だけを使う。[公式の言語コード](https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF#supported-languages)から日本語以外を指定できる。`zh` は簡体字（`zh-hans`）を表す。繁体字には `zh-hant` を使う。
- 言語を切り替えると、そのコードだけを Linux では `$XDG_STATE_HOME/rinze/translation-target`（既定は `~/.local/state/rinze/translation-target`）、macOS では設定ファイルと同じディレクトリの `translation-target` に保存する。再起動後も前回の翻訳先を使い、一覧から外れた場合は `target` に戻る。

## 文を入力する

1. かな入力で見出しも未確定文字もないときに `C-t` を押す。初回は `[JA → EN]` が表示される。
2. `Asita Space ha Toukyou Space desu.` と打つ（区切りの空白は打たない）。`[JA → EN] 明日は東京です。` になる。英数字は `l` で ASCII に入り、`C-j` でかなに戻る。下書き末尾の文字は Backspace で消せる。
3. 必要なら `Tab` で次、`Shift-Tab` で前の言語へ切り替える。設定順に循環する。見出し・変換・予測候補の操作中は SKK 側のキー操作を優先する。
4. もう一度 `C-t` を押すと、文全体を一度に翻訳する。`…` の間は Enter で確定できない。訳が `▼` の後ろに出たら Enter で訳だけを挿入する。

下書きは編集中の表示を含めて UTF-8 で 8192 バイトまで入力できる。確定時に `n` が「ん」に変わる場合は展開後の長さも数える。上限を超える操作は受け付けず、直前の状態を保つ。Backspace で短くするか、原文を確定して文を分ける。

推論中や訳の表示中に `C-g` を押すと原文の編集に戻る。別の文字を打つか翻訳先を変えても旧訳は破棄される。翻訳に失敗した場合も原文が残る。編集時に変換中の語がなければ Enter で原文を挿入し、`C-g` で下書きを破棄する。語の編集中の Enter と `C-g` は通常の SKK 確定・取消に使う。

`C-t` を押した時点のインライン候補（▼）、選択中の予測候補、読み（▽）、abbrev は末尾に含める。入力途中の子音、送り仮名の入力、候補ページ、辞書登録・削除確認中は先にその操作を済ませる。下書きでは辞書の登録・削除や学習履歴の書き込みを行わない。フォーカス移動時は各環境の未確定入力の扱いに従い、原文を確定または破棄する。

## 単語だけを翻訳する

下書きに入らず `Asita Space C-t` と打つと「明日」を現在の翻訳先に訳す。読みや選択した予測候補からも同じ操作ができる。`/hello C-t` のように abbrev から実行すると英語を日本語に訳す。Enter で訳だけを確定し、`C-g` で元の候補や読みへ戻る。
