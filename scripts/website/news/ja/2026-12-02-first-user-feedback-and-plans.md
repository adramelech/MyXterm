---
title: 最初のユーザーが MyXterm を試しています。寄せられた要望
slug: first-user-feedback-and-plans
publish: 2026-12-02
kind: announcement
summary: 組み込み RDP の既定化、選択時のコピー、Mac アイコンは修正済み。パスワード変更とカスタムラベルは進行中。RC テスト結果と計画も紹介。
source: 2c99e403bcc2
---

プロジェクト外の方々がプレビュービルドを使い始め、[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) に投稿しています。2026 年 12 月 1 日と 2 日に 6 スレッドが寄せられました。ありがとうございます。以下は 12 月 3 日時点の状況です。

## テスターからの要望

| 要望 | 状況 |
|---|---|
| Mac で Microsoft アプリなしに RDP セッションを開く ([#89](https://github.com/adramelech/MyXterm/discussions/89)) | [#93](https://github.com/adramelech/MyXterm/pull/93) で **修正済み** |
| PuTTY のような選択時のコピー ([#90](https://github.com/adramelech/MyXterm/discussions/90)) | [#95](https://github.com/adramelech/MyXterm/pull/95) で **修正済み** |
| 最新 macOS の空白の Dock アイコン ([#88](https://github.com/adramelech/MyXterm/discussions/88)) | [#96](https://github.com/adramelech/MyXterm/pull/96) で **修正済み** |
| 保存済みパスワードの変更と削除 ([#87](https://github.com/adramelech/MyXterm/discussions/87)) | 進行中 |
| PROD と並ぶ独自の環境ラベル ([#86](https://github.com/adramelech/MyXterm/discussions/86)) | 進行中 |
| Git プラグイン ([#66](https://github.com/adramelech/MyXterm/discussions/66)) | 後日、プラグインシステムとともに対応 |

プルリクエストのマージ後にのみ「修正済み」と記載しています。

**RDP。** MyXterm に独自の RDP タブがあるにも関わらず、テスターは Windows App のインストールを案内されました。現在は RDP セッションが既定でそのタブに開きます。**設定 → リモートデスクトップ → RDP クライアント** で組み込みとシステムアプリを切り替えられ、各セッションに独自の **開く場所** の選択肢があります。2 つの制約が残っています。SSH トンネル経由のセッションは引き続きシステムアプリが必要で、VNC は引き続きシステムビューアーで開きます。

**選択時にコピー** は既定で無効の設定で、任意のマウスボタンでの貼り付けも利用できます。PROD の貼り付けは引き続き事前確認します。**Mac アイコン** は新しい macOS が期待する形式に対応しました。当社の macOS 26 では空白アイコンを確認できていないため、報告者が修正を確認します。3 修正とも次のプレビュービルドに含まれます。

**進行中。** **パスワードを変更** と **パスワードを削除** をセッションエディターと資格情報ウィンドウに追加予定です。カスタムラベル (DEV、QA、顧客名) には色と任意の本番環境扱いフラグを設定できます。プラグインができるまでは任意のタブで `git`、`lazygit`、`tig` を使えます。

## リリース候補版のテスト結果

最初のリリース候補版ビルドは macOS、Windows、Linux で独立した手動テストを行いました。実際の問題が見つかり、RC1 はそれらを残したまま公開しません。

- macOS で資格情報を保存するとアプリが固まる場合がありました。[#99](https://github.com/adramelech/MyXterm/pull/99) で **修正済み**。
- **パスワードを記憶する** が常に機能するわけではありませんでした。進行中。
- PROD セッションへの 1 つの貼り付け経路が貼り付けガードを回避しました。進行中。
- ポータブル Linux パッケージが起動時にクラッシュしました。[#107](https://github.com/adramelech/MyXterm/pull/107) で **修正済み**。
- サイズ変更後に RDP タブが正常に再描画されない場合がありました。進行中。
- PROD ダイアログをキーボードのみで完全に操作できませんでした。[#104](https://github.com/adramelech/MyXterm/pull/104) で **修正済み**。

## Mac ダウンロードへの署名: 進行中

MyXterm は Apple Developer アカウントと Developer ID 証明書を取得しました。CI での署名と公証はマージ済み ([#98](https://github.com/adramelech/MyXterm/pull/98)) ですが、署名済みビルドはまだ確認していません。次のビルドから Mac のダウンロードは Developer ID で署名し Apple の公証を受けるため、「壊れている」や「開発元を確認できません」という警告なしで開けます。Mac App Store は使用しません。サンドボックスがシェル、ssh-agent、シリアルポート、`~/.ssh` を阻止するためです。代わりに Homebrew を予定しています。

## 今後の内容と時期

以下はすべて **計画中** です。日付は目安で変更する場合があります。

| 時期 (目安) | 内容 |
|---|---|
| 2026 年 12 月 | **RC1**、上記の残りの修正後。 |
| 2026 年 12 月または 2027 年 1 月 | **RC2**、アプリ内の署名付き更新通知のテスト。所有者の更新署名鍵は組み込み済み ([#94](https://github.com/adramelech/MyXterm/pull/94)) で、RC1 に RC2 の存在を通知できます。 |
| 2027 年 Q1 | Microsoft Store、macOS 向け Homebrew。 |
| 2027 年 | プラグインシステム (Git も含む)、保管庫画面、組み込み VNC。 |

[ロードマップ](/roadmap) にも同じ計画を掲載しています。

## 不足している機能をお聞かせください

プレビュービルドを試しましたか？ 問題や不足を [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。スクリーンショットではホスト名とアドレスを隠してください。
