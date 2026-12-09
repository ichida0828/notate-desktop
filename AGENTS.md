# Notate Windows 版（ichida0828/notate-desktop）の作業ルール

- 返答・コミットメッセージ・コード内コメントは日本語。
- 計画と決めたことは docs/plan.md が正。変えたら plan.md も直す。
- push は本人が頼んだときだけ。作業ごとにブランチを切る。
- git の作者はコマンドごとに指定する: `git -c user.name=Claude -c user.email=noreply@anthropic.com commit ...`
- モデル（*.gguf）・録音・ビルド出力・秘密情報はコミットしない。
