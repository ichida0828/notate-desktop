# 開発者向け: ビルド・テスト・構成

アプリの概要は [README](../README.md)、機能の詳細は [features.md](features.md) にあります。

## 必要なもの

Rust（`rustup`）、Visual Studio Build Tools（C++）、CMake と Ninja、Microsoft Edge WebView2（Windows 11 には入っている）。npm や Tauri CLI は要りません（画面は素の HTML/CSS/JS で、`ui/` に置いてあります）。

### 1. CrispASR の用意

文字起こしは CrispASR（0.8.57）を使います。ソースは Android 版リポジトリの `lecture-transcriber/third_party/CrispASR` にあり、**このソースは変更しません**。`crates/notate-asr/Cargo.toml` の `crispasr-sys` のパスは、このソースを指しています（別の場所に置いたときは書き換える）。

CPU 版を別フォルダにビルドします（例: `C:\Users\<ユーザー>\notate-bench\build-cpu`）。

```bat
call "C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
set PATH=%LOCALAPPDATA%\Android\Sdk\cmake\3.31.6\bin;%PATH%
cmake -G Ninja -S <CrispASR のソース> -B <ビルドフォルダ> -DCMAKE_BUILD_TYPE=Release
cmake --build <ビルドフォルダ> --target crispasr-cli crispasr-chat -j 12
```

このビルドで `<ビルドフォルダ>\src\crispasr.lib`（リンク用）と `<ビルドフォルダ>\bin\*.dll`（crispasr.dll・ggml*.dll）ができます。Notate のビルド時に、環境変数 `CRISPASR_SYS_LIB_DIR` でこのフォルダを教えます。DLL は自動で `target\debug`（`target\release`）にコピーされます。

### 2. モデルの置き場所

既定の置き場所は次のとおり（`settings.json` か設定画面で変えられる）。

| 用途 | 既定のパス |
|---|---|
| その場の文字起こし（Nano） | `%USERPROFILE%\models\cohere-transcribe-2-nano\cohere-transcribe-2-nano-q8_0.gguf` |
| 作り直し（2B） | `%USERPROFILE%\models\cohere-transcribe-2\cohere-transcribe-2-q5_k.gguf` |
| 要約・質問・用語集（既定は 9B） | `%USERPROFILE%\models\llm\Qwen3.5-9B-Q4_K_M.gguf`（予備: `Qwen3.5-4B-Q4_K_M.gguf`、軽い予備: `LFM2.5-1.2B-JP-202606-Q4_K_M.gguf`。設定画面で選べる） |
| 話者の区別（2 ファイル、合計約 50.6 MB） | `%APPDATA%\app.notate.desktop\diar\`（`pyannote-seg-3.0.gguf`・`titanet-large.gguf`）。設定画面の「話者の区別のモデルをダウンロード」を押したときだけ取得する。Windows 付属の `curl.exe` で Hugging Face（cstr のリポジトリ）から落とし、大きさと SHA-256 が合ったときだけ確定する。途中からの再開つき |

モデルのファイル（`*.gguf`）はリポジトリに入れません。

### 3. 起動・ビルド

PowerShell の例:

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:CRISPASR_SYS_LIB_DIR = "C:/Users/<ユーザー>/notate-bench/build-cpu"   # 1. でビルドしたフォルダ
cargo run            # アプリを起動（開発ビルド）
cargo build --release   # 速い版。target\release\notate.exe
```

- 開発ビルドでも、依存クレートは最適化する設定にしてあります。
- セキュリティソフト（Apex One など）が、自分でビルドした `notate.exe` を「新たなプログラム」として止めることがあります。その場合は許可してから起動してください。

### 4. テスト

```powershell
cargo test --workspace
```

モデルも音声デバイスも要らない単体テストです（フォルダの作成・名前変更・削除・移動、索引の作成と更新判定、BM25 の順位、段落分け、根拠 `[#N mm:ss]` の解析と録音・行への割り当て、フォルダへの質問とまとめ〔偽のモデルで〕、要約の区切りと流れ・指示文の組み立て・思考の除去・`ask.json` の読み書きと質問の文脈の選び方・用語集・要約の時刻リンクの解析・話者の区別の割り当てと名前の付け替え〔偽のモデルで通しも〕・SHA-256 とダウンロードの検証・VAD・WAV の書き出しと範囲読み・時刻揃え・リサンプル・transcript.md の組み立て・保存と一覧・本文の編集と題名・notes.md の読み書き・検索の正規化と一致・無音区間の計算・Markdown/テキスト/SRT の書き出し・録音から作り直しまでの流れ〔偽のデバイスと偽のモデルで〕）。`notate-asr` と `notate` は crispasr.dll を読むのでテストとしては実行しません。

### 5. 実際に日本語が出るかの確認（モデルが要る）

WAV（16kHz）の先頭を VAD で区切って、モデルで文字にします。

```powershell
cargo run -p notate-asr --bin transcribe-file -- C:\Users\<ユーザー>\notate-bench\audio\lecture30.wav --seconds 150
# 2B で: --big を付ける。モデルやスレッド数: --model <gguf> --threads 6
```

### 6. 実際のモデルで AI を確かめる（モデルが要る）

要約・質問・用語集を、実際の言語モデルで 1 回ずつ走らせて、時間と出力を表示します（入力ファイルは読むだけ）。`--text` の本文は句点で区切り、文字数に比例した時刻を付けます（目安の時刻で、実際の発話時刻ではありません）。`--rec` なら録音フォルダの `meta.json` の行をそのまま使います。

```powershell
cargo run -p notate-asr --bin ai-check -- llm --text C:\Users\<ユーザー>\notate-bench\out\2b.txt --duration 1800 --model C:\Users\<ユーザー>\models\llm\Qwen3.5-9B-Q4_K_M.gguf --glossary --out result.md
# 話者の区別（録音フォルダの system.wav を読むだけ。結果は表示だけで保存しない）
cargo run -p notate-asr --bin ai-check -- diarize --rec C:\Users\<ユーザー>\OneDrive\Documents\Notate\2026-12-09_2313
```

### 6b. スクショ・添付・取り込みの部品の確認

```
# 画像の文字・ファイルの文字の取り出し・画面の撮影・動画の変換（録音は作らない）
cargo run -p notate-core --example attach_check -- ocr <画像>
cargo run -p notate-core --example attach_check -- extract <ファイル>
cargo run -p notate-core --example attach_check -- capture
cargo run -p notate-core --example attach_check -- transcode <動画> <出力.wav> [N 秒で中止]
# 取り込み全体（変換 → 区間検出 → 2B）。--out は空か無いフォルダ。モデルが要る
cargo run -p notate-asr --bin import-check -- <動画> --out <録音フォルダ> --seconds 240
```

### 6c. フォルダ全体の質問・まとめの確認

フォルダ全体の質問とまとめも、同じツールで実際のモデルを動かして確かめられる。一時フォルダに「授業/」（本文を前半・後半の 2 録音にしたもの）と、`--rec` の録音の `meta.json` の写しを置き、質問と、各録音の要約・フォルダのまとめを 1 回ずつ走らせて時間を表示する（元のファイルは読むだけ）。

```powershell
cargo run -p notate-asr --bin ai-check -- folder --text C:\Users\<ユーザー>\notate-bench\out\2b.txt --duration 1800 --rec C:\Users\<ユーザー>\OneDrive\Documents\Notate\2026-12-09_2313 --model C:\Users\<ユーザー>\models\llm\Qwen3.5-4B-Q4_K_M.gguf --ask "質問" --out result.md
```

### 7. マイク・出力の確認（音声デバイスが要る）

入力デバイスと出力デバイスの一覧を出し、マイクと「PC の音（出力のループバック）」をそれぞれ 4 秒拾って、届いた量と音の大きさを表示します。設定のマイク・出力で拾う（引数なし）／`-- --default` でマイクを既定／`-- <デバイスID>` でマイクを指定／`-- --out-default` で出力を既定／`-- --out <デバイスID>` で出力を指定。マイクが無音（peak が 0 付近）なら、選んだマイクが違う可能性があります。出力側は、PC から音が鳴っていなければ無音で正常です。

```powershell
cargo run -p notate-core --example mic_check
```

## フォルダの構成

| 場所 | 役割 |
|---|---|
| `crates/notate-core` | 中核。フォルダ分け（`folders.rs`）・フォルダの索引と BM25（`index.rs`）・フォルダ全体の質問とまとめ（`llm/folder.rs`）。録音（wasapi）・時刻揃え・VAD・WAV・保存・録音セッション、本文の編集（`library.rs`）・メモ（`notes.rs`）・検索（`search.rs`）・無音区間（`silence.rs`）・書き出し（`export.rs`）、AI（`llm/` = 指示文・要約・質問と会話・用語集・時刻リンク、`diarize.rs` = 話者の区別、`download.rs` = モデルの取得と SHA-256）。画面にも CrispASR にも依存しない |
| `crates/notate-asr` | CrispASR を使う部分。文字起こし（`Transcriber`）、会話 API（`chat.rs` = `Chat`）、話者の区別（`diar.rs` = `Diarizer`。crispasr-sys に無い関数は自前で `extern "C"` 宣言）。確認用の `transcribe-file` と `ai-check` |
| `src-tauri` | Tauri の土台（トレイ・ショートカット・窓・コマンド）。AI の処理は `ai.rs`、フォルダの操作とフォルダ全体の AI は `folders.rs`。`tauri.conf.json`、アイコン |
| `ui` | 画面（素の HTML/CSS/JS）。`index.html`（メイン。`app.js` と、フォルダまわりの `folder.js`、AI まわりの `ai.js`）、`mini.html`（録音中の小窓） |
| `docs` | 計画と試作結果 |

## CrispASR のソースの場所

`crates/notate-asr/Cargo.toml` は CrispASR のソースを相対パス（`../../../lecture-transcriber/third_party/CrispASR/crispasr-sys`。for-claude フォルダの中で notate-desktop とスマホ版が並んでいる前提）で参照しています。置き場所が違うときはこのパスを直してください。
