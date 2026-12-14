# Notate for Windows

オンライン授業や会議で PC から流れる音と自分のマイクの声を別々に録音し、**PC の中だけで**文字起こし・要約・質問ができる Windows アプリです。音声も文字も外部のサーバーに送りません（通信はモデルのダウンロードだけ）。Android 版 [Notate](https://github.com/ichida0828/notate) と同じ考え方で作った、別のアプリです。

## 画面

<img src="docs/demo/summary.png" alt="録音の画面。左に録音の一覧とフォルダ、中央に時刻と話者（自分・相手）つきの本文、右に根拠の時刻が付いた要約が出ている" width="880">

<img src="docs/demo/ask.png" alt="同じ録音の質問の欄。質問への答えに、根拠になった本文の時刻が付いている" width="880">

> **画像についての注意**
> - ここにあるのは主な画面の一部で、すべての機能ではありません。ほかにできることは [機能の詳細](docs/features.md) にまとめています。
> - 実際の画面のスクリーンショットではなく、アプリの画面（色・文言・配置）をもとに描いたイメージです。アイコンや細かな見た目は実物と違うところがあります。
> - 録音の名前・本文・要約・質問の答えはすべて架空のものです。実際の要約や答えの中身・質は、使うモデルと録音によって変わります。

## 主な機能

- タスクトレイに常駐し、ショートカットキーで録音の開始・停止と★の印
- 「自分（マイク）」と「相手（PC の音）」を分けて録り、録音中はその場で、止めたあとはより大きなモデルで文字にし直す
- 要約・質問・用語集（根拠の時刻を押すと、その発言の位置から再生）
- 相手側の話者の区別、スクショや PDF・Word などの添付、動画からの取り込み
- フォルダ分けと、フォルダ内の全録音をまとめて検索・質問

## 技術構成

- **アプリ**: Rust（Cargo のワークスペース）と Tauri v2。画面は素の HTML / CSS / JavaScript
- **録音**: WASAPI でマイクと出力のループバックを別々に録り、2 本の時刻を揃える
- **音声認識**: C++ 製の [CrispASR](https://github.com/CrispStrobe/CrispASR) を Rust から呼ぶ。録音中は Cohere Transcribe 2 Nano、止めたあとは Cohere Transcribe 2（2B）
- **要約・質問**: PC 内で動く言語モデル（Qwen3.5-9B、設定で 4B などに変更可）
- **そのほか**: 話者の区別は pyannote ＋ TitaNet、画像の文字読み取りと動画の変換は Windows に内蔵の機能

## 工夫した点

- 録音中は軽いモデルですぐに文字を出し、止めたあとに精度の高いモデルで作り直す 2 段構えにした（どちらを使うかは、試作で速さと正確さを測って決めた）
- 要約の各項目に根拠の時刻を付け、本文に無い時刻（AI が作ったもの）は押せない印にして、誤りに気づきやすくした
- フォルダ全体への質問は、埋め込みモデルを使わず文字の 2〜3 文字の並びで探す方式（BM25）にして、追加のモデルなしで軽く動くようにした

## ドキュメント

- [機能の詳細と保存されるもの](docs/features.md)
- [ビルド・テスト・フォルダの構成](docs/development.md)
- [計画](docs/plan.md)・[試作の結果](docs/stage0-results.md)

## 注意

- 会議の相手に録音を知らせるのは本人です。アプリでは扱いません。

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

