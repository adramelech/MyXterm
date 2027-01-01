---
title: MyXterm 1.0 が Microsoft Store で公開されました
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft が MyXterm 1.0.0 を承認しました。Windows 11 向けの安定版です。無料で、Microsoft の署名付き、SmartScreen の警告は出ません。
source: 7f12c5a7d45d
---

Microsoft が **MyXterm 1.0.0** を承認し、2027 年 1 月 1 日から Microsoft Store で入手できるようになりました：[Microsoft Store で MyXterm を入手](https://apps.microsoft.com/detail/9P17PJMVCL8P)。これは安定版で、ほかの入手方法と同じく無料です。このバージョンには Microsoft の署名が付くため、インストール時に SmartScreen の警告は出ません。Windows 11 が必要です。

![MyXterm：左にセッションツリー、中央に SSH ターミナル、右にファイルパネル（SFTP）。](/assets/shots1120/v1-workstation-dark.png)

## すでに Store 版をお使いの場合

これまで Store にあったのは 0.1.5 でした。新しいバージョンは自動で届くので、操作は不要です。すぐに使いたい場合は、Store アプリで更新を確認してください。セッション、設定、保存したパスワードはそのまま残ります。

## 0.1.5 からの新機能

- **リモートデスクトップ**：[リモートデスクトップゲートウェイ](/articles/rd-gateway-client-mac-windows-linux)経由の接続と[複数モニター](/articles/rdp-multiple-monitors-mac-windows)に対応。許可すれば音声と共有フォルダーも使えます。
- **FTP、FTPS、S3 ストレージ**：2 画面の Commander で、SFTP と並べて使えます。
- **ホストモニター**：作業しながら Linux サーバーの負荷、メモリ、ディスク、ネットワークを確認できます。サーバーには何もインストールしません。
- **管理者シェル**：コマンドプロンプトと PowerShell を専用ウィンドウで開けます。Store 版でも使えるようになりました。
- **Windows 用 X サーバー**：実験的な機能で、セッションごとに有効にするまではオフです。

そのほかの内容は画像付きの [1.0 のニュース](/news/myxterm-1-0-0)、すべての変更点は[リリースノート](/docs/changelog#v1.0.0)をご覧ください。

## Store とダウンロード、どちらを選ぶか

- **Microsoft Store**：Windows 11 用。Microsoft の署名付きで、更新は Store が行います。ポータブルモードと、エクスプローラーのフォルダーメニューの項目はありません。
- **.zip、.msi、Scoop、Chocolatey**：Windows 10 と 11 用。これらのファイルにはまだコード署名がないため、初回起動の前に SmartScreen が警告します。手順は [Windows 用ダウンロードページ](/download-windows)にあります。

ダウンロード版はすでに 1.0.1 です。このバージョンは主にポータブル版 .zip の更新機能を直したもので、Store 版はその機能を使いません。Microsoft は公開前にすべてのバージョンを確認するため、Store 版は数日遅れることがあります。

## ご意見をお寄せください

Store 版で想定と違う動きがありましたか。[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) に書き込むか、[issue を作成](https://github.com/adramelech/MyXterm/issues)してください。通常は数時間から数日で修正します。
