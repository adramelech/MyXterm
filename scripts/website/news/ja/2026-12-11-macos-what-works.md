---
title: "Mac 用 MobaXterm？ macOS の MyXterm 0.1.0"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm は Windows 専用。MyXterm 0.1.0 は Mac 向け無料の SFTP 対応 SSH クライアントです。公証済み .dmg または Homebrew、~/.ssh/config、キーチェーン、タブ内 RDP に対応。
image: assets/shots1120/hosts-dark.png
image_alt: PROD、STG、LAB とタグ付けされた保存済みセッションがある Mac のホストページ、ダークテーマ。
image_caption: macOS、2026 年 12 月 6 日。ドキュメント用アドレスのデモホスト。
source: 66bd67618f6b
---

MobaXterm は Windows 用プログラムなので Mac 用 MobaXterm はありません。MyXterm は Mac で開発された無料のオープンソース代替製品、SFTP ブラウザー付き SSH クライアントです。0.1.0 は Apple silicon 搭載 Mac と、別パッケージを使った Intel Mac で動作します。動作する機能、インストール方法、未検証の点を紹介します。Gatekeeper からシリアルデバイス名まで、詳細は新しいガイド [macOS の MyXterm](/articles/myxterm-on-macos) にあります。

## インストール

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`、更新は `brew upgrade --cask myxterm`。
- **ディスクイメージ:** [ダウンロードページ](/download-macos) の `.dmg` を利用し、MyXterm を Applications にドラッグします。同じアプリの `.zip` も用意しています。

アプリは Developer ID で署名済みで Apple による公証も済んでいるため、macOS はインターネットからダウンロードしたアプリを開くか 1 回だけ確認します。引き続き `shasum -a 256` でファイルを `SHA256SUMS` と照合できます。

## 動作する機能

- **SSH** は既定でシステムの OpenSSH を使用するため、`~/.ssh/config`、エージェント、鍵はターミナルと同様に機能します。`~/.ssh/config` のホストはサイドバーに表示します。組み込みエンジンはセッションごとに選択可能です。
- **ファイルと Commander:** 同じ接続でターミナル横に SFTP を表示し、Mac とサーバー間で 2 パネルコピーを行えます。
- **パスワード** はログインキーチェーンに保持し、iCloud に同期せず、ファイルには一切保存しません。パスワード欄にキーボードフォーカスがある間は Secure Keyboard Entry が有効です。
- ⌘ を使う **ショートカット**、ネイティブメニューバー、任意で Option を Meta として使用。
- タブ内の **リモートデスクトップ** (まだ実験的機能)。Windows サーバーのデスクトップを SSH セッションの横に表示できます。VNC は画面共有で開きます。組み込み VNC タブは [ロードマップ](/roadmap) にあります。
- `/dev/cu.*` デバイスでの **シリアルコンソール** と XQuartz を使った X11 転送。

これらのスクリーンショットは 12 月 6 日、macOS からプロジェクトのラボマシンに接続したときのものです。

![MyXterm タブ内のリモートデスクトップ経由の Windows 11 デスクトップ](/assets/remote/rdp-windows-1-0.png)

## 既知の制約

- Intel パッケージは CI で起動したのみで手動未検証です。macOS 26 より前のバージョンでは何もテストしていません。
- X11 転送は一部対応で、リモートデスクトップタブはまだ GNOME Remote Desktop に接続できません。
- ターミナルのズームは再起動後に記憶されません。
- シリアルは仮想ポートペアでテストしましたが、実際の USB アダプターでは未検証です。

## フィードバックをお寄せください

Mac で異常な動作があれば、[GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) を始めるか、[Issue](https://github.com/adramelech/MyXterm/issues) を作成してください。ほとんどの修正は数時間から数日で行います。
