---
title: X11 転送、SSH 鍵タブ、クリーンなシステムで起動するダウンロード
slug: x11-forwarding-and-ssh-keys
publish: 2026-11-30
kind: announcement
summary: 両 SSH エンジンの X11 転送、鍵生成・配置用 SSH 鍵タブ、マージごとのプレビュー、Windows と macOS のダウンロード修正。
source: a97b0713b782
---

これらはすべて 2026 年 11 月 30 日に main へ追加しました。新機能は初期実装で、一部対応としています。X11 転送、SSH 鍵タブ、SFTP 修正は次のプレビュービルドに含まれ、その他はすでに 11 月 30 日の [プレビュービルド](/download) に入っています。

## 追加

### X11 転送

セッションの詳細設定に **X11 転送** と、その下に **信頼済み X11** があります ([#50](https://github.com/adramelech/MyXterm/pull/50))。

- 信頼しないモードが既定です。リモート X プログラムは X SECURITY 拡張で制限され、黙って信頼済みに変更しません。
- 両 SSH エンジンで対応。組み込みエンジンは X サーバーへの到達前に各 X 接続でランダムなクッキーを確認します。
- MyXterm は X サーバー (XQuartz、Xorg、XWayland、WSLg、VcXsrv、X410) を検出します。存在しない場合はペインに理由を表示します。
- PROD セッションを信頼済みに変更するには 2 回目の保存を求めます。

macOS の XQuartz から Ubuntu サーバーへ手動接続し、CI では実 OpenSSH サーバーと Xvfb を使って両エンジンを確認しました。[詳細](https://github.com/adramelech/MyXterm/blob/main/docs/user/X11_FORWARDING.md)。

### SSH 鍵と既知のホスト

**ツール → SSH 鍵と既知のホスト** ([#51](https://github.com/adramelech/MyXterm/pull/51)):

- `~/.ssh` 内の **鍵**。種類、フィンガープリント、証明書の有効期限、秘密鍵に一致しない `.pub` などの問題を表示します。秘密鍵は一切表示、コピーしません。
- Ed25519、ECDSA、RSA 鍵の **生成**。既存ファイルは一切上書きしません。
- **エージェント**: ssh-agent または Pageant が保持する鍵。
- **既知のホスト**: 項目を絞り込み、削除。フィンガープリント末尾の入力で確認し、他の全行はそのままです。
- **配置…** は開いている SSH タブ経由で、再サインインなしでホストの `authorized_keys` に公開鍵を追加します ([#52](https://github.com/adramelech/MyXterm/pull/52))。カードは先にアカウントとホスト鍵を表示し、ファイルを書き換えることはありません。組み込みエンジンのタブのみ。

### ビルドとプロジェクト

- main へのマージごとに 8 パッケージすべてがチェックに合格した場合だけ、署名なしプレビューを公開します ([#56](https://github.com/adramelech/MyXterm/pull/56))。アプリのアップデーターはプレビューを一切提示しません。
- Microsoft Store に MyXterm の名前を確保し、Store パッケージをビルドしました ([#44](https://github.com/adramelech/MyXterm/pull/44)、[#45](https://github.com/adramelech/MyXterm/pull/45))。提出はまだです。
- ユーザー調査で機能一覧に 10 項目を追加 ([#47](https://github.com/adramelech/MyXterm/pull/47))、ドキュメントページを更新 ([#49](https://github.com/adramelech/MyXterm/pull/49))。

## 修正

- **Windows のダウンロードがクリーンな Windows で起動しませんでした** (「VCRUNTIME140.dll が見つかりません」)。C ランタイムを再び静的リンクし、ビルドで確認します ([#48](https://github.com/adramelech/MyXterm/pull/48))。Windows Server 2022 で `--self-check` により確認済みです。
- **macOS のダウンロードは「壊れている」と報告されていました。** アプリ全体をアドホック署名し、代わりに macOS の通常の「検証できません」確認を表示します ([#54](https://github.com/adramelech/MyXterm/pull/54))。
- **RDP タブの音声入力と合成入力** がわずかな不規則な文字として Windows コンソールに届いていました。Windows Server 2022 に実際に接続して確認しました ([#46](https://github.com/adramelech/MyXterm/pull/46))。
- **低速回線の SFTP** が転送途中で「Timeout」により失敗しなくなり、停止回線でキャンセルが機能します。エミュレートした 50 ms でのアップロードは 6.4 から 22.3 MiB/s に向上しました ([#55](https://github.com/adramelech/MyXterm/pull/55))。
- 組み込み SSH エンジンは MyXterm が要求していないサーバー開設チャネルを拒否します ([#50](https://github.com/adramelech/MyXterm/pull/50))。
- ファイルパネルの「..」行、列の位置揃え、開始ページのテキスト折り返しは 11 月 30 日のプレビューで初めてダウンロードに含まれました ([80e4ddb](https://github.com/adramelech/MyXterm/commit/80e4ddb)、[ef9d779](https://github.com/adramelech/MyXterm/commit/ef9d779))。
- 不安定な CI テスト ([#59](https://github.com/adramelech/MyXterm/pull/59))。

**レビュー中:** ターミナルリンク、タブメニュー、ログ設定、ZMODEM、保存済みパスワード。

## 未検証

Windows 10 と 11 デスクトップ (Windows Server のみ検証)、Linux パッケージの手動検証。実 WAN 回線または Windows からの SFTP。Windows または Linux クライアントからの X11。Windows 上および画面上での SSH 鍵タブ。ネットワーク機器への鍵配置。macOS の画面上での確認表示。Microsoft Store の認定審査。

試しましたか？ 動作した内容を [Issue](https://github.com/adramelech/MyXterm/issues) でお知らせください。
