# Notate Windows 版（ichida0828/notate-desktop）の作業ルール

- 返答・コミットメッセージ・コード内コメントは日本語。
- 計画と決めたことは docs/plan.md が正。変えたら plan.md も直す。
- push は本人が頼んだときだけ。作業ごとにブランチを切る。
- git の作者はコマンドごとに指定する: `git -c user.name=ichida0828 -c user.email=354779577+ichida0828@users.noreply.github.com commit ...`（GitHub がメールを隠すために用意したアドレス。プロフィールの活動グラフに数えられる。2026-12-14 に Claude 名義から切り替え、過去のコミットも書き換え済み）。コミットメッセージの最後に、作業した AI を `Co-Authored-By:` で書く（例: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`）。どの AI で作業してもこの形にする。
- モデル（*.gguf）・録音・ビルド出力・秘密情報はコミットしない。
