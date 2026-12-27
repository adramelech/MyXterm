---
title: "Linux 用 MobaXterm？ Linux の MyXterm 0.1.0"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm は Windows 専用。MyXterm 0.1.0 は Linux 向け無料の SFTP 対応 SSH クライアントです。.deb、.rpm、AppImage、Wayland、X11、キーリング、シリアルポートに対応。
image: assets/os/linux-hosts-dark.png
image_alt: PROD、STG、LAB とタグ付けした保存済みセッションがある Linux のホストページ、ダークテーマ。
image_caption: Linux、2026 年 12 月 6 日。ドキュメント用アドレスのデモホスト。
source: ea9e70f42dea
---

MobaXterm は Windows 用プログラムなので Linux 用 MobaXterm はありません。MyXterm は無料のオープンソース代替製品で、SFTP ブラウザー付き SSH クライアントです。0.1.0 は Vulkan ドライバーを備えた x64 Linux デスクトップの Wayland または X11 上で動作します。動作する機能、インストール方法、未検証の点を紹介します。ウィンドウのルールから `dialout` グループまで、詳細は新しいガイド [Linux の MyXterm](/articles/myxterm-on-linux) にあります。

## インストール

- **Debian、Ubuntu、Mint、Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`。apt がローカルファイルを使うよう `./` は残してください。
- **Fedora、RHEL と互換ディストリビューション、openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`、または同じファイルを `sudo zypper install` でインストールします。
- **その他:** AppImage (FUSE または `--appimage-extract-and-run` が必要)、またはプログラム横のフォルダーにデータを保持するポータブル `.tar.gz`。

パッケージはまだ GPG 署名されていません。`sha256sum -c SHA256SUMS --ignore-missing` で確認してください。全ファイルは [ダウンロードページ](/download-linux) にあります。

CI は毎晩新しいコンテナーでパッケージのインストール、起動、アップグレード、削除を行います。`.deb` は Ubuntu 22.04、24.04、26.04、Debian 12、`.rpm` は Rocky Linux 9、AlmaLinux 9、Fedora、AppImage は Ubuntu 24.04 で検証します。手動では Ubuntu 26.04 の GNOME デスクトップの Wayland と X11 で MyXterm を実行しました。

## 動作する機能

- **SSH** は既定でシステムの OpenSSH を使用するため、`~/.ssh/config`、エージェント、鍵がターミナルと同様に機能します。`~/.ssh/config` のホストはサイドバーに一覧表示します。組み込みエンジンはセッションごとに選択可能です。
- **ファイルと Commander:** 同じ接続の SFTP と、このコンピューターとサーバー間の 2 パネルコピー。
- **パスワード** は Secret Service (GNOME Keyring、KWallet、KeePassXC) に保持します。いずれもなければ MyXterm はその旨を表示し、ファイルへフォールバックすることはありません。
- **シリアルコンソール:** 自分を `dialout` グループ (Arch は `uucp`) に 1 回追加し、再ログインしてください。
- タブ内の **リモートデスクトップ** (まだ実験的機能) は xrdp と Windows サーバーに対応。好みに応じて Remmina または FreeRDP を使用できます。VNC は vncviewer または Remmina で開き、組み込み VNC タブは [ロードマップ](/roadmap) にあります。
- GNOME Terminal と同様に Ctrl+Shift を用いる **ショートカット**。

これらのスクリーンショットは 12 月 6 日の Linux デスクトップで、同じコンピューターに SSH 接続したものです。

![2 つのターミナルペインに分割したタブ](/assets/os/linux-terminal-split-dark.png)

## 既知の制約

- x64 のみ、GPG 署名なし、apt や dnf リポジトリはまだありません。
- Wayland は X11 より確認範囲が少なく、GNOME 以外のデスクトップは手動未検証です。
- リモートデスクトップタブは GNOME Remote Desktop にまだ接続できず、X11 転送は一部対応です。
- 実際のアダプターを用いたシリアルや、IBus、fcitx5 などの入力メソッドは Linux で未検証です。

## フィードバックをお寄せください

別のディストリビューションやデスクトップを使っていますか？ 結果をお聞かせください。[GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) を始めるか、[Issue](https://github.com/adramelech/MyXterm/issues) を作成してください。ほとんどの修正は数時間から数日で行います。
