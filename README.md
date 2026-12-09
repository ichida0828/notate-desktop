# Notate（Windows 版）

PC で再生しているオンライン授業や会議の音と、自分のマイクの声を録音して、端末の中だけで文字にするアプリです。Windows 専用の個人用アプリです。Android 版の Notate とは別のアプリです。計画は [docs/plan.md](docs/plan.md)、段階 0 の試作結果は [docs/stage0-results.md](docs/stage0-results.md) にあります。

## 今できること（段階 1・段階 2 の前半）

- タスクトレイに常駐（メニュー: 開く／録音を開始・停止／終了）。メインの窓を閉じてもトレイに残る。Windows 起動時の自動起動はしない。
- ショートカットキー（既定）: `Ctrl+Alt+R` = 録音の開始・停止、`Ctrl+Alt+B` = ★（今の時刻に印）。設定画面か `settings.json` で変えられる。
- マイク（自分）と PC の音（相手、ループバック）を別々に録音し、16kHz モノラルの `mic.wav`・`system.wav` と、聞き直し用に混ぜた `mix.wav` に保存する。PC から音が出ていない間は無音を詰めて、2 本の時刻を揃える。
- 録音中は、無音で区切った区間ごとに Cohere Transcribe 2 Nano でその場で文字にする（モデルは録音開始時に 1 回だけ読む）。
- 録音を止めると、Cohere Transcribe 2（2B）で同じ区切りを文字にし直して本文を置き換える。2B を読めなければ Nano の結果のまま残す。
- 保存先は普通のフォルダ。録音ごとに `YYYY-MM-DD_HHMM` のフォルダができる。
- 画面: 録音の一覧（新しい順）と本文、行を押すとその位置から再生、行ごとの★、録音中の小さな窓（常に手前）。
- **本文の編集**（段階 2）: 行をダブルクリック（または行の ✎）で文字を直す。Enter で確定、Esc で取り消し。編集中に「自分／相手」も付け替えられる。時刻と★は保たれ、直した行には「編集済」の印（`meta.json` の `edited: true`）が付く。録音中・保存中・作り直し中の録音は直せない（★と同じ）。2B の作り直しは録音を止めた直後にだけ走るので、今は直した行が消える場面はない。手動の「作り直し」を足すときは、`RecordingMeta::edited_count()` が 0 でなければ先に確認を出すこと。
- **メモ欄**: 本文の右の列（窓が狭いと下）。「＋ メモを足す」（Alt+N）で書き始めると、そのときの再生位置（録音中は経過時間）が時刻になる。時刻を押すとそこから再生。追加・編集・削除でき、録音フォルダの `notes.md`（`- [mm:ss] 本文`）に自動で保存される。時刻は秒の単位。録音中にも書ける。
- **検索**: 一覧の上の欄で全録音の本文・メモ・題名を探す（空白区切りは「すべて含む」）。当たった録音と行を前後の文脈つきで出し、押すとその録音のその行へ飛んで再生位置を合わせる。「この録音の中で探す」（Ctrl+F、Enter で次・Shift+Enter で前）もある。全角半角・ひらがなカタカナ・大文字小文字の違いは区別しない（漢字とかなの違いは区別する）。
- **題名**: 見出しの ✎（か題名のダブルクリック）で付ける。空にすると日時に戻る。一覧・`transcript.md` の見出し・書き出しに出る（`meta.json` の `title`）。
- **無音を飛ばす再生と速さ**: 再生バーの横の「無音を飛ばす」で、両方の音が無い区間（本文の行と行のすき間が 0.8 秒以上）を飛ばす。速さは 0.75〜2.0 倍。どちらも設定（`settings.json` の `skip_silence`・`playback_rate`）に覚える。
- **書き出し**: 「書き出し」から Markdown（時刻・話者・★・★の一覧・メモ）、テキスト（1 行 1 区間）、字幕（SRT、文頭に話者）。保存先はファイル選択ダイアログ。Markdown とテキストは BOM 付き UTF-8。
- **★の一覧**: 本文の上に★の付いた行を並べ、押すとその行へ飛ぶ。
- まだ無いもの: エコー除去（差し込み口 `crates/notate-core/src/aec.rs` だけある）、要約・質問、用語集、話者の区別、スクショ、動画の取り込み、フォルダ分け。

## 保存されるもの

```
<保存先>\2026-12-09_1930\
  mic.wav        自分（マイク）。16kHz モノラル 16bit
  system.wav     相手（PC の音）。同じ長さ・同じ時刻
  mix.wav        聞き直し用に 2 本を混ぜたもの
  transcript.md  本文。見出しは題名（無ければ日時）。各行 `[mm:ss] 自分: …`、★の行は末尾に ` ★`
  meta.json      題名・区間・話者・★・編集済みの印・どのモデルの結果か（model: nano / 2b）
  notes.md       メモ（あれば）。各項目 `- [mm:ss] 本文`
```

- 保存先のルートは設定で選べる（既定は `ドキュメント\Notate`）。
- 設定は Tauri のアプリ設定フォルダの `settings.json`（`%APPDATA%\app.notate.desktop\settings.json`）。
- 録音に使うマイクは設定画面の「マイク」で選べる（既定は「Windows の既定」）。選んだマイクは WASAPI のデバイス ID と表示名で `settings.json` の `mic_device_id`・`mic_device_name` に覚える（空 = Windows の既定。項目が無い古い設定も読める）。開くたびに一覧を取り直す。録音中に変えても、反映は次の録音から。選んだマイクが見つからない（外した等）ときは、既定のマイクで録音して画面に知らせる。PC の音（ループバック）は常に既定の出力。

## 作り方（開発用）

必要なもの: Rust（`rustup`）、Visual Studio Build Tools（C++）、CMake と Ninja、Microsoft Edge WebView2（Windows 11 には入っている）。npm や Tauri CLI は要りません（画面は素の HTML/CSS/JS で、`ui/` に置いてあります）。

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

モデルも音声デバイスも要らない単体テストです（VAD・WAV の書き出しと範囲読み・時刻揃え・リサンプル・transcript.md の組み立て・保存と一覧・本文の編集と題名・notes.md の読み書き・検索の正規化と一致・無音区間の計算・Markdown/テキスト/SRT の書き出し・録音から作り直しまでの流れ〔偽のデバイスと偽のモデルで〕）。`notate-asr` と `notate` は crispasr.dll を読むのでテストとしては実行しません。

### 5. 実際に日本語が出るかの確認（モデルが要る）

WAV（16kHz）の先頭を VAD で区切って、モデルで文字にします。

```powershell
cargo run -p notate-asr --bin transcribe-file -- C:\Users\<ユーザー>\notate-bench\audio\lecture30.wav --seconds 150
# 2B で: --big を付ける。モデルやスレッド数: --model <gguf> --threads 6
```

### 6. マイクの確認（音声デバイスが要る）

入力デバイスの一覧を出し、マイクを 4 秒拾って届いた量と音の大きさを表示します。設定のマイクで拾う（引数なし）／`-- --default` で既定のマイク／`-- <デバイスID>` で指定のマイク。無音（peak が 0 付近）なら、選んだマイクが違う可能性があります。

```powershell
cargo run -p notate-core --example mic_check
```

## フォルダの構成

| 場所 | 役割 |
|---|---|
| `crates/notate-core` | 中核。録音（wasapi）・時刻揃え・VAD・WAV・保存・録音セッション、本文の編集（`library.rs`）・メモ（`notes.rs`）・検索（`search.rs`）・無音区間（`silence.rs`）・書き出し（`export.rs`）。画面にも CrispASR にも依存しない |
| `crates/notate-asr` | CrispASR を `Transcriber` として使う部分と、確認用の `transcribe-file` |
| `src-tauri` | Tauri の土台（トレイ・ショートカット・窓・コマンド）。`tauri.conf.json`、アイコン |
| `ui` | 画面（素の HTML/CSS/JS）。`index.html`（メイン）、`mini.html`（録音中の小窓） |
| `docs` | 計画と試作結果 |

## 注意

- 会議の相手に録音を知らせるのは本人です。アプリでは扱いません。
- `crates/notate-asr/Cargo.toml` は CrispASR のソースを相対パス（`../../../lecture-transcriber/third_party/CrispASR/crispasr-sys`。for-claude フォルダの中で notate-desktop とスマホ版が並んでいる前提）で参照しています。置き場所が違うときはこのパスを直してください。
