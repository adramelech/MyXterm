---
title: MyXterm 0.1.0-rc.2: 独自の環境ラベルとパスワード変更
slug: release-candidate-2
publish: 2026-12-04
kind: announcement
summary: RC2 はカスタム環境ラベル、保存済みパスワードの変更と削除、より厳格な PROD 貼り付けガード、RDP 修正を追加します。macOS 版は署名、公証済み。
source: 83979e32926c
---

[MyXterm v0.1.0-rc.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) を 2026 年 12 月 4 日、RC3 の数秒前に GitHub で公開しました。RC1 ([ニュース](/news/release-candidate-1)) に加え、12 月 3 日にマージされたすべての変更を含み、[RC1 以降](/news/since-rc1-labels-and-password-changes) の記事で詳しく説明しています。まだプレリリースであり、安定版はありません。本日インストールするなら、以下の既知の問題を修正した [RC3](/news/release-candidate-3) を入手してください。

## ダウンロードと確認

[リリースページ](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) に Apple silicon Mac 用の `.dmg` と `.zip`、Windows x64 用の `.msi` とポータブル `.zip`、Linux x64 用の `.deb`、`.rpm`、AppImage、`.tar.gz` があります。Mac アプリは当社の Developer ID で署名済みで Apple による公証も済みです。Windows と Linux のファイルはまだコード署名されていないため、Windows SmartScreen は初回起動前に警告します。全ファイルを `SHA256SUMS` と照合してください。たとえば `shasum -a 256 -c SHA256SUMS --ignore-missing` を使用できます。[ダウンロードの確認方法](/articles/is-myxterm-safe-to-install)。

## 追加

### 独自の環境ラベル

チームによって DEV、QA、UAT、顧客名など環境の命名方法は異なります。**設定 → ホスト → 環境ラベル** で独自ラベルを設定でき、それぞれ色と **本番環境扱い** スイッチがあります。本番環境扱いラベルは全 PROD 保護 (貼り付けガード、自動再接続なし、PROD バー) を受け、顧客の稼働中ネットワークを自社の本番環境と同様に保護します ([#105](https://github.com/adramelech/MyXterm/pull/105))。PROD マークの仕組みは [セキュリティモデル](/docs/security) にあります。

### 保存済みパスワードの変更と削除

パスワードは定期的に変更されます。セッションエディターの **パスワードを変更…** と **パスワードを削除** でセッションを削除せず OS キーチェーン内のパスワードを更新、削除できます ([#101](https://github.com/adramelech/MyXterm/pull/101))。

### Option を Meta として使用、Alt を Meta として使用

Emacs やシェルの単語単位移動のため、macOS の左、右、または両 Option キー、Windows と Linux の Alt を使用。既定で無効です ([#106](https://github.com/adramelech/MyXterm/pull/106))。

## 修正

- **PROD 貼り付けガード:** 末尾に改行のある 1 コマンドが PROD で即座に実行されていました。改行を含む貼り付けはすべて事前確認するようになりました ([#102](https://github.com/adramelech/MyXterm/pull/102))。
- **このパスワードを記憶する** は入力を間違えた後も機能します ([#101](https://github.com/adramelech/MyXterm/pull/101))。
- **RDP:** サイズ変更後にデスクトップが黒くならず ([#97](https://github.com/adramelech/MyXterm/pull/97))、クリップボード経由の大きなファイルは進捗表示付きで届き ([#103](https://github.com/adramelech/MyXterm/pull/103))、スペースを含むユーザー名も機能します ([#117](https://github.com/adramelech/MyXterm/pull/117))。
- **Shift+F10** がターミナルプログラムに届きます ([#106](https://github.com/adramelech/MyXterm/pull/106))。

## 改善

- 通常の Web アドレスを **Cmd-クリック** すると開く前に確認。フィルターで 1 件だけ残ったホストを **Enter** で開きます (PROD を除く)。macOS のウィンドウメニューに **タブを左に移動** と **右に移動** ([#106](https://github.com/adramelech/MyXterm/pull/106))。
- About ウィンドウに新アイコンを表示 ([#110](https://github.com/adramelech/MyXterm/pull/110))。

## 既知の問題 (RC3 で修正)

- 一部のシェルでプログラム実行中もローカルシェルタブを確認なしで閉じる場合がありました ([#122](https://github.com/adramelech/MyXterm/pull/122))。
- PROD では接続切断後、再接続を 1 回押すと再接続していました ([#124](https://github.com/adramelech/MyXterm/pull/124))。
- 新規セッションで Tab がユーザー名とポート欄を飛ばしていました ([#128](https://github.com/adramelech/MyXterm/pull/128))。

## 未検証

- RC1 と RC2 は macOS で手動テストし、その実行で上記問題を発見しました。Windows では CI がファイルをインストールして起動しますが、RC2 の手動検証は未実施です。
- デスクトップ上の RC2 Linux パッケージの手動検証。
- Windows サーバーとの大きな RDP クリップボードファイル。
- RC1 から RC2 への更新通知。

質問や問題は [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。
