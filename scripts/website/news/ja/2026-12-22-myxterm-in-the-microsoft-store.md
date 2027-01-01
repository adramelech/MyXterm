---
title: MyXterm が Microsoft Store に登場
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: MyXterm の無料版が Microsoft Store に登場しました。現在は 0.1.2、0.1.5 は認定審査中で、更新として提供されます。
source: 569b0ef6ef58
---

**2027 年 1 月 1 日追記：** Store のバージョンは 1.0.0 になりました。

MyXterm が Microsoft Store に登場しました。[Microsoft Store から MyXterm を入手](https://apps.microsoft.com/detail/9P17PJMVCL8P) できます。他の入手方法と同様に無料で、発行元は Pavel Stegnii です。Windows のツールを Store からインストールしたい場合は本日から利用できます。Store 版には Windows 11 が必要です。Windows 10 では .zip または .msi を使用してください。

## 現在入手できるバージョン

Store には現在 **0.1.2** があります。制限付き機能を宣言しているため 12 月 12 日から認定審査待ちだった初回提出のパッケージです。最新バージョンではありません。

12 月 22 日に **0.1.5** を提出し、現在は認定審査中です。Microsoft が承認すると Store が自動でアプリを更新するので、何もする必要はありません。通常は数日かかりますが、日付は確約できません。今すぐ 0.1.5 が必要な場合は以下の別パッケージを使用してください。

## Store 版の違い

- **SmartScreen 警告なし。** Store 版は Microsoft により署名されているため、未署名の .zip と .msi で表示される「不明な発行元」警告は Windows に表示されません。
- **更新は Store から。** 組み込みアップデーターは Store 版には適用されません。Store が最新状態に維持します。
- **同じアプリ、同じ価格。** 同じ無料の MyXterm です。有料版やライセンスキーはありません。

## 他のインストール方法も継続

廃止されるものはありません。引き続き次の方法を使えます。

- データをプログラムの横に保持し、USB メモリから動作するポータブル .zip
- .msi インストーラー
- Scoop
- Chocolatey (`choco install myxterm`)

各手順は [Windows ダウンロードページ](/download-windows) にあります。winget パッケージは計画中ですが、まだ利用できません。当社から直接ダウンロードする Windows ファイルはまだコード署名されていないため、SmartScreen が警告します。実行前にダウンロードの SHA-256 を確認してください。

## フィードバックをお寄せください

Store から MyXterm をインストールしたら、特に以前使っていた .zip や .msi と動作が異なる場合、結果をぜひお聞かせください。[GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) を開始するか、[Issue を作成](https://github.com/adramelech/MyXterm/issues)してください。修正は通常数時間から数日で行います。
