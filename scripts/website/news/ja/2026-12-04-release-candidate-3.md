---
title: MyXterm 0.1.0-rc.3: より安全な PROD 再接続、キーボードのみのセッション編集
slug: release-candidate-3
publish: 2026-12-04
kind: announcement
summary: RC3: PROD の再接続には 2 回の入力が必要。Tab で全セッション編集欄へ移動でき、ファイル競合カードを明確化し、高コントラスト色を改善しました。
source: 232b734bf2ec
---

[MyXterm v0.1.0-rc.3](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.3) を [RC2](/news/release-candidate-2) の直後、2026 年 12 月 4 日に GitHub で公開しました。macOS で RC1 と RC2 を手動テストして見つかった問題を修正します。多くは操作ミスの影響が最も大きい本番セッションとキーボードに関するものです。まだプレリリースであり、最新のリリース候補版です。

## ダウンロードと確認

[リリースページ](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.3) に Apple silicon Mac 用の `.dmg` と `.zip`、Windows x64 用の `.msi` とポータブル `.zip`、Linux x64 用の `.deb`、`.rpm`、AppImage、`.tar.gz` があります。Mac アプリは署名済みで Apple による公証も済み、Windows と Linux のファイルはまだコード署名されていません。各ファイルを `SHA256SUMS` と照合してください ([確認方法](/articles/is-myxterm-safe-to-install))。

## 修正

### PROD 再接続には 2 回の入力が必要

接続が切断した後、**R** を 1 回押すか **再接続** を 1 回クリックすると PROD セッションが再接続していました。現在は最初の入力で準備状態になり、バーに「PROD: R を再度押すか再接続をクリック」と表示します。**Enter** だけでは PROD に一切再接続せず、**Esc** は準備状態を解除します。他のセッションは引き続き 1 回の入力で再接続します ([#124](https://github.com/adramelech/MyXterm/pull/124))。ワークスペースの未接続 PROD タブは **Tab** でそのカードと **接続** の間のみ移動します。

### Tab でセッションエディターの全フィールドに移動

**新しいセッション** で Tab がユーザー名とポートを飛ばして環境チップ内を循環したため、マウスなしでセッションを作成できませんでした。現在は Tab が画面の順序に従い、矢印キーでチップグループ内の選択を行います ([#128](https://github.com/adramelech/MyXterm/pull/128))。

### ファイル競合カードに場所を表示し、Esc が動作

ダウンロードやアップロードで既存ファイルに遭遇すると、カードには `user@host:port` を表示し、ファイル名は完全に保持してフォルダーのみを省略します。**Esc** は安全なボタン (スキップ、削除ならキャンセル) で回答します。リモート名の制御文字と双方向制御文字は解釈せず表示するため、細工された名前が偽装することはできません ([#127](https://github.com/adramelech/MyXterm/pull/127))。

### PROD マークの削除は明示的に確認

2 回目の保存は意図的な操作でしたが、見落としやすいものでした。現在はボタンに **保存を確認** と **確認して接続** と表示します ([#127](https://github.com/adramelech/MyXterm/pull/127))。

### 実行中のローカルシェルを閉じる際に再確認

RC2 ではプログラムを実行中のシェルを確認なしで閉じる場合がありました。修正済みです ([#122](https://github.com/adramelech/MyXterm/pull/122))。

## 追加

- タブメニューに直近 10 タブを対象とする **閉じたタブを再度開く**、インポートで書き込む前の概要 ([#122](https://github.com/adramelech/MyXterm/pull/122))。

## 改善

- **ハイコントラスト:** 全ターミナル色が少なくとも 7:1 に達し、**F2 での名前の変更** を元に戻せます ([#122](https://github.com/adramelech/MyXterm/pull/122))。
- パッケージのリリースチェックが誤って合格することはなくなりました ([#121](https://github.com/adramelech/MyXterm/pull/121))。

## RC3 の既知の問題

- フォルダーの **すべて開く** が同時に 4 接続ずつではなく全接続を一度に開始し、パスワード試行回数を使い切っても残りを一時停止しませんでした ([#130](https://github.com/adramelech/MyXterm/pull/130))。
- macOS で約 47 タブが開いていると新規タブが「Too many open files」で失敗する場合がありました ([#129](https://github.com/adramelech/MyXterm/pull/129))。

両修正はマージ済みで [プレビュービルド](https://github.com/adramelech/MyXterm/releases) に含まれ、次のリリース候補版に入ります。

## 検証済みと未検証

- 手動検証済み: macOS の RC3 (そのテストで既知の問題を発見)、Ubuntu 26.04 の X11 下での RC3 `.deb` (ターミナル、クリップボード、キリル文字入力、2× 倍率、ダークテーマ)。
- 上記の修正には自動テストがあります。競合カードは実際の SFTP サーバーではまだ検証していません。
- 手動未検証: Windows (CI のみ)、Wayland、Intel Mac。

多数の SSH セッションを管理していますか？ [ガイド](/docs/guides/manage-many-ssh-sessions) ではフォルダーと環境について紹介しています。[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) で結果をお聞かせください。
