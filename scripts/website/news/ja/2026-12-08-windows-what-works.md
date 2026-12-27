---
title: "Windows 向け無料 SSH クライアント: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0 は Windows 10 と 11 向け無料の SFTP 対応 SSH クライアントです。MSI、zip、Scoop、PowerShell と WSL タブ、RDP、未検証事項。
image: assets/os/windows-hosts-dark.png
image_alt: PROD、STG、LAB とタグ付けした保存済みセッションがある Windows 11 のホストページ、ダークテーマ。
image_caption: Windows 11、2026 年 12 月 6 日。ドキュメント用アドレスのデモホスト。
source: c871430e8463
---

MyXterm 0.1.0 は x64 PC の Windows 10 と 11 向け無料のオープンソース SSH クライアントで、SFTP ブラウザーを備えます。この記事は概要であり、動作する機能、インストール方法、未検証事項を紹介します。WSL タブから COM ポートまで、詳細は新しいガイド [Windows の MyXterm](/articles/myxterm-on-windows) にあります。

## インストール

- **インストーラー:** `.msi` は全ユーザー向けに `C:\Program Files\MyXterm` へインストールし、その場でアップグレードします。サイレントインストールは `msiexec /i <file>.msi /qn`。
- **ポータブル版:** `.zip` はインストーラーや管理者権限が不要です。セッション、設定、信頼済みホストは `myxterm.exe` 横の `data` フォルダーに保持されるため、USB メモリからも起動できます。
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket` の後に `scoop install myxterm/myxterm`。
- **Microsoft Store:** 12 月 4 日に提出し、まだ認定審査中です。

Windows ファイルはまだコード署名されていないため、SmartScreen は「Windows によって PC が保護されました」と表示します。ファイルを `SHA256SUMS` と照合してから **詳細情報** と **実行** を選択します。全ファイルは [ダウンロードページ](/download-windows) にあります。

## 動作する機能

- **ローカルタブ:** 既定で PowerShell 7 または Windows PowerShell。シェル選択で cmd、Git Bash、MSYS2、Cygwin、すべての WSL ディストリビューションに対応。
- **SSH:** Windows の OpenSSH クライアントはペイン間で 1 接続を共有できないため、組み込みエンジンが既定です。システムの OpenSSH はセッションごとに選択できます。ホスト鍵は初回接続時に確認し、OpenSSH と同じ `known_hosts` ファイルに保持します。
- **ファイルと Commander:** 同じ接続でターミナル横に SFTP を表示し、PC とサーバー間で 2 パネルコピー。
- タブ内の **リモートデスクトップ** (まだ実験的機能)。好みに応じてリモートデスクトップ接続でも開けます。VNC は VNC ビューアーで開き、組み込み VNC タブは [ロードマップ](/roadmap) にあります。COM ポート上のシリアルコンソールにも対応。
- **パスワード** は Windows 資格情報マネージャーに保持し、ファイルには一切保存しません。
- Windows Terminal と同様に Ctrl+Shift を使う **ショートカット**。@ や { などの AltGr 文字はターミナルで機能します。

0.1.0-rc.1 以降の各リリースは公開前に Windows 11 と Windows Server 2022 で SSH、SFTP、リモートデスクトップを含む手動テストを行いました。リリース候補版 5 ではインストーラー、PowerShell と cmd タブ、分割、鍵を使った SSH、SFTP、ポート転送、SOCKS プロキシを検証しました。これらのスクリーンショットは 12 月 6 日の Windows 11 で、同じ PC に SSH 接続したものです。

![1 つのタブに 2 つの PowerShell ペイン、両方とも LOCAL と表示](/assets/os/windows-terminal-split-dark.png)
![SHA256 フィンガープリントと、信頼して保存、1 回だけ信頼、キャンセルのボタンを備えた新しいホスト鍵カード](/assets/os/windows-hostkey-dark.png)
![SSH ターミナルと横のファイルパネル (SFTP)](/assets/os/windows-files-dark.png)
![Commander: この PC とサーバーを並べて表示、検証済みコピー](/assets/os/windows-commander-dark.png)
![PROD タブを閉じる前に確認](/assets/os/windows-prod-strip-dark.png)

## 既知の制約

- コード署名はまだなく、ARM64 ビルドもありません。
- Windows で手動未検証: 実際のアダプターによるシリアル、X11 転送、125 % と 150 % の表示倍率、アプリ内からの更新。
- Shift と句読点キーのショートカットは US 配列に従います。ドイツ語配列では Ctrl+Shift+, で設定を開けません。

## フィードバックをお寄せください

問題やお使いの PC で異なる動作があれば、[GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) を始めるか、[Issue](https://github.com/adramelech/MyXterm/issues) を作成してください。ほとんどの修正は数時間から数日で行います。
