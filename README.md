# Notate（Windows 版）

PC で再生しているオンライン授業や会議の音と、自分のマイクの声を録音して、端末の中だけで文字にするアプリです。Windows 専用の個人用アプリです。Android 版の Notate とは別のアプリです。計画は [docs/plan.md](docs/plan.md)、段階 0 の試作結果は [docs/stage0-results.md](docs/stage0-results.md) にあります。

## 今できること（段階 1〜4）

- タスクトレイに常駐（メニュー: 開く／録音を開始・停止／終了）。メインの窓を閉じてもトレイに残る。Windows 起動時の自動起動はしない。
- ショートカットキー（既定）: `Ctrl+Alt+R` = 録音の開始・停止、`Ctrl+Alt+B` = ★（今の時刻に印）、`Ctrl+Alt+S` = スクショ。設定画面か `settings.json` で変えられる。
- マイク（自分）と PC の音（相手、ループバック）を別々に録音し、16kHz モノラルの `mic.wav`・`system.wav` と、聞き直し用に混ぜた `mix.wav` に保存する。PC から音が出ていない間は無音を詰めて、2 本の時刻を揃える。
- 録音中は、無音で区切った区間ごとに Cohere Transcribe 2 Nano でその場で文字にする（モデルは録音開始時に 1 回だけ読む）。
- 録音を止めると、Cohere Transcribe 2（2B）で同じ区切りを文字にし直して本文を置き換える。2B を読めなければ Nano の結果のまま残す。
- 保存先は普通のフォルダ。録音ごとに `YYYY-MM-DD_HHMM` のフォルダができる。
- 画面: 録音の一覧（新しい順）と本文、行を押すとその位置から再生、行ごとの★、録音中の小さな窓（常に手前）。
- **本文の編集**（段階 2）: 行をダブルクリック（または行の ✎）で文字を直す。Enter で確定、Esc で取り消し。編集中に「自分／相手」も付け替えられる。時刻と★は保たれ、直した行には「編集済」の印（`meta.json` の `edited: true`）が付く。録音中・保存中・作り直し中の録音は直せない（★と同じ）。直した行は、2B での作り直し（下の「手動の作り直し」）をすると元に戻る。
- **メモ欄**: 本文の右の列（窓が狭いと下）。「＋ メモを足す」（Alt+N）で書き始めると、そのときの再生位置（録音中は経過時間）が時刻になる。時刻を押すとそこから再生。追加・編集・削除でき、録音フォルダの `notes.md`（`- [mm:ss] 本文`）に自動で保存される。時刻は秒の単位。録音中にも書ける。
- **検索**: 一覧の上の欄で全録音の本文・メモ・題名を探す（空白区切りは「すべて含む」）。当たった録音と行を前後の文脈つきで出し、押すとその録音のその行へ飛んで再生位置を合わせる。「この録音の中で探す」（Ctrl+F、Enter で次・Shift+Enter で前）もある。全角半角・ひらがなカタカナ・大文字小文字の違いは区別しない（漢字とかなの違いは区別する）。
- **題名**: 見出しの ✎（か題名のダブルクリック）で付ける。空にすると日時に戻る。一覧・`transcript.md` の見出し・書き出しに出る（`meta.json` の `title`）。
- **無音を飛ばす再生と速さ**: 再生バーの横の「無音を飛ばす」で、両方の音が無い区間（本文の行と行のすき間が 0.8 秒以上）を飛ばす。速さは 0.75〜2.0 倍。どちらも設定（`settings.json` の `skip_silence`・`playback_rate`）に覚える。
- **書き出し**: 「書き出し」から Markdown（時刻・話者・★・★の一覧・メモ）、テキスト（1 行 1 区間）、字幕（SRT、文頭に話者）。保存先はファイル選択ダイアログ。Markdown とテキストは BOM 付き UTF-8。
- **★の一覧**: 本文の上に★の付いた行を並べ、押すとその行へ飛ぶ。
- **要約**（段階 2 後半）: 右の列の「要約」タブで「要約を作る」。本文が文脈に入りきるときは 1 回で、長いときは区切って部分ごとの要点メモ → 全体の要約（map-reduce。区切りはトークン数から見積もる）。各項目の末尾に根拠の時刻 `[mm:ss]` が付き、押すと本文のその行へ飛んで再生位置を合わせる。本文にない時刻（AI が作ったもの）は灰色の取り消し線で押せない。進み具合（状況の文）と中止ボタンがあり、結果は録音フォルダの `summary.md`。思考（`<think>…</think>`）は表示にも保存にも出さない。
- **質問**: 「質問」タブのチャット欄。本文を文脈に渡して答え、答えは文字ごとに流れて出る。本文が長いときは、質問（と直前の質問）に関係しそうな部分（文字の 2 つ組の一致で選ぶ）と、あれば要約だけを渡す。答えにも根拠の時刻が付く。会話は録音フォルダの `ask.json` に残り、開き直しても続きが見える。「会話を消す」で消す。
- **用語集**: 「用語集」タブで「用語集を作る」。AI が専門用語と短い説明を抜き出し（長い本文は区切って部分ごとに抜き出してからまとめる）、`glossary.md` に保存。用語を押すと、その録音の中でその語を探す。
- **相手の話者の区別**: 本文の上の「相手の話者」の行で「相手の話者を区別する」を押したときだけ、`system.wav`（相手側）に pyannote（区切り）＋ TitaNet（声の特徴）をかけ、「相手」の行を「相手1」「相手2」…に分ける（人数は自動。指定もできる）。名前は ✎ で付け替えられ（「相手1」→「山田さん」）、本文・書き出し・AI への入力にも反映される。結果は `meta.json`（行の `other_no` と `other_names`）。「区別を消す」で戻せる。モデルが無いときは設定画面のダウンロードへ案内する。
- **手動の作り直し**: 録音を開いて「2B で作り直す」。直した行（`edited_count()`）か話者の区別があるときは、先に確認を出す（本文が置き換わり、直した内容と話者の区別は消える。★は時刻で付け直す。メモ・要約・会話は残る）。作り直しの区間は、保存済みの行の時刻をそのまま使う。
- **メモリと順番**（計画書 4 章）: AI のモデルは使うときに読み込み、終わったら下ろす。重い処理（要約・質問・用語集・話者の区別・作り直し）は同時に 1 つだけ。録音中と、録音の保存・作り直しの最中は AI を始めない。AI の処理の最中に録音を始めると、AI を中止してから録音を始める（作り直しだけは止めない）。
- **スクショ**（段階 3）: ショートカット（既定 `Ctrl+Alt+S`）か画面の「スクショ」ボタン・小窓の「撮」で、メイン画面（主モニター）を撮って範囲を囲む（Esc・右クリックで取り消し）。録音中は経過時間、そうでなければ開いている録音の再生位置の時刻に紐付き、本文のその行の前に小さな画像として差し込まれる（クリックで拡大）。画像の文字は Windows 内蔵の文字認識（日本語）で読み、検索・要約・質問に使う。保存は `images\`。撮る間は小窓（とボタンで撮るときはメイン窓）を隠す。
- **PC 内ファイルの添付**: 右の列の「添付」タブ（ファイルを選ぶか、画面へドラッグ＆ドロップ）。ファイルは複製せずリンクで持ち、元のファイルは変えない。「AI に読ませる」で文字を取り出し（PDF・Word・PowerPoint・テキスト・Markdown・画像。Shift_JIS も読む）、要約・質問の材料にする。「この時刻に差し込む」で本文中に印を置ける。移動・削除されたファイルは「見つかりません」と表示。実行できる形式のファイルは開かず、場所を示すだけにする。
- **動画・音声の取り込み**: サイドバーの「動画・音声を取り込む」で mp4・mov・mp3・m4a・wav などを選ぶと、Windows 内蔵の変換で音声を取り出し、声のある区間を探して 2B で文字起こしし、新しい録音として保存する（話者は「相手」、`model: 2b`）。進み具合の表示と中止がある。長い動画は時間がかかる（2B は実時間の約 3 倍速）。
- **フォルダ分け**（段階 4）: 左の「フォルダ」の木で、保存先ルートの下のサブフォルダを扱う（エクスプローラーで見ても同じ形）。「新規」「名前変更」「削除」は今開いているフォルダに対して働く（消せるのは中が空のときだけ）。録音は、一覧からフォルダの行へドラッグするか、録音を開いて「フォルダへ移動」で、録音フォルダごと移せる。新しい録音は今開いているフォルダ（「すべての録音」ならルート直下）に入る。一覧と検索は、開いているフォルダとその下に絞られる。ルート直下の既存の録音はそのまま読める。録音の id はルートからの相対パス（`授業/2026-12-09_1930`）。録音中・保存中・作り直し中・AI の処理中は、フォルダの名前変更・削除・録音の移動を断る。
- **フォルダ全体への質問**（段階 4）: フォルダを開く（木の名前を押す）と、メインに「質問」「まとめ」の画面が出る。質問では、フォルダ（とその下）の全録音の本文を段落（約 600 文字・5 分以内・話の切れ目で区切る。時刻つき）に分けた索引から、質問に関係しそうな段落を**語の一致（BM25。日本語は文字の 2-gram と 3-gram。埋め込みモデルは使わない）**で選んで AI に渡す。答えの根拠は `[録音名 mm:ss]` の押せる印になり、押すとその録音のその行へ飛んで再生位置を合わせる（録音と時刻が実在しないものは灰色の取り消し線）。会話はフォルダの `.notate\ask.json`。
- **フォルダのまとめ**（段階 4）: 各録音の要約（`summary.md`）を材料に、全体のまとめを作る（長ければ区切って要点メモ → 全体）。要約が無い録音があるときは、先に作るか・ある分だけでまとめるかを聞く。根拠は録音名と時刻の押せる印。結果は `.notate\summary.md`。
- **索引**（段階 4）: 段落は `.notate\index.json` に保存する（フォルダごと。そのフォルダとその下の録音を含む）。録音の追加・本文や題名の編集・移動・削除は、録音ごとの中身の SHA-256（題名・開始日時・本文。id・★・メモは含めない）で見分け、変わった録音だけ作り直す。移動しただけの録音は段落を使い回す。BM25 の表は保存せず、読み込むときにメモリ上で作る。
- まだ無いもの: エコー除去（差し込み口 `crates/notate-core/src/aec.rs` だけある）。

## 保存されるもの

```
<保存先>\2026-12-09_1930\
  mic.wav        自分（マイク）。16kHz モノラル 16bit
  system.wav     相手（PC の音）。同じ長さ・同じ時刻
  mix.wav        聞き直し用に 2 本を混ぜたもの
  transcript.md  本文。見出しは題名（無ければ日時）。各行 `[mm:ss] 自分: …`、★の行は末尾に ` ★`
  meta.json      題名・区間・話者（自分／相手。区別したときは相手N の番号と名前）・★・編集済みの印・どのモデルの結果か（model: nano / 2b）
  attachments.json  添付の一覧（スクショ・ファイル。meta.json とは別に持つ）
  images\        スクショの画像（PNG）
  attachments\   添付ファイルから取り出した文字（<id>.txt）
  notes.md       メモ（あれば）。各項目 `- [mm:ss] 本文`
  summary.md     要約（作ったとき）。各項目の末尾に根拠の時刻 `[mm:ss]`
  ask.json       質問の会話（質問したとき）。[{role, content}]
  glossary.md    用語集（作ったとき）。各項目 `- **用語**: 説明`
```

フォルダ（サブフォルダ）の中にも録音のフォルダが入る。フォルダごとに、隠しフォルダ `.notate` ができることがある（一覧には出ない）。

```
<保存先>\授業\
  2026-12-09_1930\   録音のフォルダ（上と同じ）
  .notate\
    index.json     段落の索引（そのフォルダとその下の録音。変わった録音だけ作り直す）
    ask.json       フォルダ全体への質問の会話。[{role, content, sources:[{n, key, title}]}]（key は録音の開始日時）
    summary.md     フォルダ全体のまとめ。根拠は `[#N mm:ss]`。末尾の「録音の対応」の表で、番号 N を録音の開始日時と題名に結びつける
```

- 保存先のルートは設定で選べる（既定は `ドキュメント\Notate`）。
- 設定は Tauri のアプリ設定フォルダの `settings.json`（`%APPDATA%\app.notate.desktop\settings.json`）。
- 録音に使うマイクは設定画面の「マイク」で選べる（既定は「Windows の既定」）。選んだマイクは WASAPI のデバイス ID と表示名で `settings.json` の `mic_device_id`・`mic_device_name` に覚える（空 = Windows の既定。項目が無い古い設定も読める）。開くたびに一覧を取り直す。録音中に変えても、反映は次の録音から。選んだマイクが見つからない（外した等）ときは、既定のマイクで録音して画面に知らせる。
- マイクと「相手の音を録る出力」は、メイン画面の左上、歯車の左にある 2 つの小さな選択欄（マイク・スピーカーのアイコン）でも選べる。設定画面の「マイク」と同じ設定（`mic_device_id`・`mic_device_name`）を読み書きするので、どちらで変えても表示は揃う。出力は `out_device_id`・`out_device_name` に覚え（空 = Windows の既定の出力。項目が無い古い設定も読める）、相手の音は選んだ出力デバイスのループバックで録る（再生の出力先は変わらない）。一覧は欄を開くたびに取り直す（USB の抜き差しに追従）。録音中はどちらの欄も押せず（灰色で、ツールチップに「録音中は変えられません」）、次の録音から使う。選んだ出力が見つからないときは、マイクと同じく既定の出力で録音して画面に知らせる。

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

### 6b. 段階 3 の部品の確認

```
# 画像の文字・ファイルの文字の取り出し・画面の撮影・動画の変換（録音は作らない）
cargo run -p notate-core --example attach_check -- ocr <画像>
cargo run -p notate-core --example attach_check -- extract <ファイル>
cargo run -p notate-core --example attach_check -- capture
cargo run -p notate-core --example attach_check -- transcode <動画> <出力.wav> [N 秒で中止]
# 取り込み全体（変換 → 区間検出 → 2B）。--out は空か無いフォルダ。モデルが要る
cargo run -p notate-asr --bin import-check -- <動画> --out <録音フォルダ> --seconds 240
```

### 6c. 段階 4 のフォルダの質問・まとめの確認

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

## 注意

- 会議の相手に録音を知らせるのは本人です。アプリでは扱いません。
- `crates/notate-asr/Cargo.toml` は CrispASR のソースを相対パス（`../../../lecture-transcriber/third_party/CrispASR/crispasr-sys`。for-claude フォルダの中で notate-desktop とスマホ版が並んでいる前提）で参照しています。置き場所が違うときはこのパスを直してください。

## ライセンス

- このリポジトリのコード: MIT（`LICENSE`）
- CrispASR（文字起こし・言語モデルの実行に使う。ソースはスマホ版の `third_party/CrispASR`）: MIT
- 使う Rust のクレート（Tauri・wasapi など）は、それぞれのライセンスに従います（`Cargo.lock` を参照）。

モデルはこのリポジトリに含めず、各自で入手して置きます（話者の区別のモデルはアプリ内でダウンロード）。モデルのライセンスは次のとおりです。

| モデル | 出典 | ライセンス |
|---|---|---|
| Cohere Transcribe 2 Nano / Cohere Transcribe 2（2B） | Cohere | Apache 2.0 |
| Qwen3.5-9B / Qwen3.5-4B | Qwen | Apache 2.0 |
| LFM2.5-1.2B-JP | Liquid AI | LFM Open License v1.0（Apache 2.0 や MIT とは条件が違うので、使う前に本文を確認） |
| `pyannote-seg-3.0.gguf` | [cstr/pyannote-v3-segmentation-GGUF](https://huggingface.co/cstr/pyannote-v3-segmentation-GGUF)（pyannote segmentation 3.0 の GGUF 変換） | MIT |
| `titanet-large.gguf` | [cstr/titanet-large-GGUF](https://huggingface.co/cstr/titanet-large-GGUF)（NVIDIA NeMo TitaNet-Large の GGUF 変換） | CC-BY-4.0（表示が必要。元モデル: NVIDIA TitaNet-Large） |
