---
title: MyXterm 0.1.0 リリース候補版 1 を公開
slug: release-candidate-1
publish: 2026-12-03
kind: announcement
summary: 最初のリリース候補版 v0.1.0-rc.1。署名・公証済み Mac アプリ、Windows と Linux 向けパッケージ、12 月 1 日以降の全変更を含みます。
source: c9dbda3c0002
---

[MyXterm v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1) を 2026 年 12 月 3 日に GitHub で公開しました。リリース候補版とは、テストで重大な問題が見つからなければ 0.1.0 として公開するビルドです。まだプレリリースであり、安定版はありません。

## ダウンロード

| システム | ファイル |
|---|---|
| macOS (Apple silicon) | `.dmg`、`.zip`、または `brew install --cask adramelech/tap/myxterm@rc` |
| Windows (x64) | `.msi`、ポータブル `.zip` |
| Linux (x64) | `.deb`、`.rpm`、AppImage、`.tar.gz` |

Mac アプリは当社の Developer ID で署名済み、Apple による公証も済んでいます ([ニュース](/news/mac-signed-and-notarized))。Windows と Linux ファイルはまだコード署名されていないため Windows SmartScreen が警告します。**詳細情報**、次に **実行** を選択します。全ファイルを `SHA256SUMS` と照合してください。リリースには Store 提出用の Microsoft Store パッケージ (`.msix`) も含まれます。MyXterm はまだ Store に掲載されていません。以前のプレビューの保存済みセッション、設定、キーチェーン項目は引き継がれます。

## 前回の記事以降の追加

- **ワークスペース:** タブ、分割、タイトルを名前付きで保存し、要求したときだけ接続する未接続タブとして再度開きます。任意で起動時に前回のセッションを復元し、フォルダー全体や選択項目を一度に開くこともできます ([#70](https://github.com/adramelech/MyXterm/pull/70))。
- **タブ内の RDP:** 組み込みが既定になり Mac で Microsoft アプリが不要 ([#93](https://github.com/adramelech/MyXterm/pull/93))。xrdp など NLA のないサーバー、GNOME のグラフィックスパイプライン ([#28](https://github.com/adramelech/MyXterm/pull/28))、テキストとファイルのコピー・貼り付け ([#74](https://github.com/adramelech/MyXterm/pull/74))。
- **選択時にコピー** とマウスボタンによる貼り付け。両方とも既定で無効です ([#95](https://github.com/adramelech/MyXterm/pull/95))。
- 自分のコンピューターに留まる **クラッシュレポート** と次回起動時の注記。何も外部に送信しません ([#83](https://github.com/adramelech/MyXterm/pull/83))。
- **署名付き更新通知:** 更新署名鍵を組み込み、RC1 の更新メタデータは署名済みなので RC1 に次のリリースを通知できます ([#94](https://github.com/adramelech/MyXterm/pull/94))。
- Dock、Finder、スタートメニュー、Linux ランチャーの **Trail** アイコン ([#96](https://github.com/adramelech/MyXterm/pull/96)、[#108](https://github.com/adramelech/MyXterm/pull/108))。
- **内部の改善:** アプリ全体の脅威モデル ([#92](https://github.com/adramelech/MyXterm/pull/92)) と、CI 実行ごとのターミナル・ZMODEM パーサーのファジング。ファイル名の不具合を 1 件発見しました ([#85](https://github.com/adramelech/MyXterm/pull/85)、[#91](https://github.com/adramelech/MyXterm/pull/91))。

## 修正

- **SSH フロー制御。** 高速なサーバーにビジータブが追いつけないと組み込みエンジンがチャネルを閉じていました。現在はサーバーが待機します ([#80](https://github.com/adramelech/MyXterm/pull/80))。パスフレーズ確認が他タブを停止しなくなりました ([#75](https://github.com/adramelech/MyXterm/pull/75))。
- **保存途中のクラッシュでも保存済みファイルを維持し**、破損した設定ファイルは失われず退避します ([#73](https://github.com/adramelech/MyXterm/pull/73))。
- macOS で資格情報を保存するとウィンドウが固まる場合がありました ([#99](https://github.com/adramelech/MyXterm/pull/99))。
- PROD ダイアログをキーボードだけで完全に操作できます ([#104](https://github.com/adramelech/MyXterm/pull/104))。
- ポータブル Linux パッケージは起動時にクラッシュしていました ([#107](https://github.com/adramelech/MyXterm/pull/107))。
- 同じホストへの異なるポートの 2 つの RDP セッションは別々のタブに開きます ([#100](https://github.com/adramelech/MyXterm/pull/100))。

## RC1 の既知の問題

カスタム環境ラベル、保存済みパスワードの変更や削除、PROD 貼り付けガード、RDP のサイズ変更、大きな RDP クリップボードファイル、スペースを含む RDP ユーザー名の修正は RC1 後に追加しました。最新のプレビュービルドに含まれ、RC2 に入ります。[次の記事](/news/since-rc1-labels-and-password-changes) で紹介します。

## 未検証

- Windows と Linux で RC1 ファイルを手動検証。現在は CI がインストールして起動し、手動テストは RC1 前のビルドで行いました。
- クリーンな Mac での `brew install` コマンド。
- RC1 から新しいリリースへの更新通知。RC2 が必要です。

問題があれば [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。
