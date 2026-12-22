# Notate Windows 版（ichida0828/notate-desktop）の作業ルール

- 返答・コミットメッセージ・コード内コメントは日本語。
- 計画と決めたことは docs/plan.md が正。変えたら plan.md も直す。
- push は本人が頼んだときだけ。作業ごとにブランチを切る。
- git の作者はコマンドごとに指定する: `git -c user.name=ichida0828 -c user.email=354779577+ichida0828@users.noreply.github.com commit ...`（GitHub がメールを隠すために用意したアドレス。プロフィールの活動グラフに数えられる）。コミットメッセージの最後に、作業した AI を実際のモデル名で `Co-Authored-By:` に書く（Claude の例: `Co-Authored-By: Claude <使ったモデル名> <noreply@anthropic.com>`）。どの AI で作業してもこの形にする。
- モデル（*.gguf）・録音・ビルド出力・秘密情報はコミットしない。
