---
title: RC1 以降: 独自の環境ラベル、パスワード変更、その他の修正
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: カスタム環境ラベル、保存済みパスワードの変更と削除、より厳格な PROD 貼り付けガード、RDP 修正。現在プレビュービルド、次に RC2 に含まれます。
source: e790c9a5a601
---

以下はすべて [RC1](/news/release-candidate-1) のビルド後、2026 年 12 月 3 日に main ブランチへマージされました。最新プレビュービルド [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1) に含まれ、RC2 にも入ります。RC2 は準備中であり、まだ公開していません。2 項目は [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) で要望がありました。ありがとうございます。

## 追加

- **独自の環境ラベル** ([#105](https://github.com/adramelech/MyXterm/pull/105)、[#86](https://github.com/adramelech/MyXterm/discussions/86) で要望)。**設定 → ホスト → 環境ラベル** で DEV、QA、顧客名などのラベルを追加し、それぞれに色と **本番環境扱い** スイッチを設定できます。本番環境扱いラベルにはすべての PROD 保護 (貼り付けガード、自動再接続なし、PROD バー) が適用されます。PROD 自体は組み込みのままです。ラベルファイルを読み取れない場合は読み取れるまで全カスタムラベルを本番環境扱いとし、通知でその旨を表示します。
- **保存済みパスワードの変更と削除** ([#101](https://github.com/adramelech/MyXterm/pull/101)、[#87](https://github.com/adramelech/MyXterm/discussions/87) で要望)。セッションエディターの **サインイン方法** の下で **パスワードを変更…** は 2 つのマスク付き欄を開き、**パスワードを削除** は 2 回の入力が必要で OS キーチェーンからパスワードを削除します。資格情報ウィンドウのボタン名も同じです。
- macOS では **Option を Meta として使用** (左、右、または両 Option キー)、Windows と Linux では **Alt を Meta として使用**。既定で無効 ([#106](https://github.com/adramelech/MyXterm/pull/106))。
- macOS のウィンドウメニューに **タブを左に移動** と **タブを右に移動** ([#106](https://github.com/adramelech/MyXterm/pull/106))。

## 修正

- **入力間違い後の「このパスワードを記憶する」。** チェックして誤ったパスワードを入力し、その後正しいものを入力しても何も保存されませんでした。2 回目の試行でもチェックが残るようになりました ([#101](https://github.com/adramelech/MyXterm/pull/101))。
- **PROD 貼り付けガード。** 末尾に改行のある単一コマンドがそのまま PROD セッションに届き実行されました。現在は改行の種類に関わらず改行を含む貼り付けすべてを事前確認します ([#102](https://github.com/adramelech/MyXterm/pull/102))。
- **サイズ変更後の RDP。** タブのサイズ変更後に xrdp デスクトップが黒いままになる場合がありました ([#97](https://github.com/adramelech/MyXterm/pull/97))。
- **RDP クリップボード経由の大きなファイル。** 16 MB のファイルが届かず、エラーも表示されませんでした。大きなファイルが届くようになり、タブに進捗を表示し、失敗時にはファイル名と理由を表示します ([#103](https://github.com/adramelech/MyXterm/pull/103))。
- Windows アカウント「John Smith」など **スペースを含む RDP ユーザー名** や非ラテン文字のユーザー名が拒否されていました ([#117](https://github.com/adramelech/MyXterm/pull/117))。
- **Shift+F10** はターミナルプログラムに届き、通常の Web アドレスを **Cmd-クリック** すると開く前に確認し、保存済みホスト 1 件に絞り込むと PROD 以外は **Enter** で開き、アイドル状態のローカルシェルを閉じる際には確認しなくなりました ([#106](https://github.com/adramelech/MyXterm/pull/106))。
- About ウィンドウに新しい Trail アイコンを表示 ([#110](https://github.com/adramelech/MyXterm/pull/110))。

## 未検証

以下は自動テストのみで確認し、実行中のアプリでは試していません。

- 画面上のラベル設定ページ (ダーク、ライト、ハイコントラスト)
- 両 SSH エンジンでの変更と削除、および入力間違い後の記憶操作
- 実 PROD セッションおよび Windows と Linux での貼り付けガード
- Windows サーバーとの大きなファイルコピー (xrdp のサイズ変更修正は CI で実 xrdp を使ってテスト済み)
- 実際のキーボードでの Option を Meta として使用、Windows 独自のクライアントと Remmina でのスペースを含む RDP ユーザー名

プレビューを試しましたか？ 動作するもの、しないものを [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。
