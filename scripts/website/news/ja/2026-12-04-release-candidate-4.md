---
title: MyXterm 0.1.0-rc.4: 多数のタブのファイル上限と 4 ホストずつの「すべて開く」
slug: release-candidate-4
publish: 2026-12-04
kind: announcement
summary: RC4 はファイルオープン上限を引き上げ、多数のタブでの「Too many open files」を解消し、「すべて開く」で実際に 4 ホストずつサインインします。
source: 9892a38e69b1
---

[MyXterm v0.1.0-rc.4](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.4) を 2026 年 12 月 4 日に GitHub で公開しました。macOS で RC3 を手動テストして判明した [RC3](/news/release-candidate-3) の既知の問題 2 件を修正し、他の変更はありません。まだプレリリースであり、安定版はありません。

## ダウンロードと確認

[リリースページ](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.4) に Apple silicon Mac 用の `.dmg` と `.zip`、Windows x64 用の `.msi` とポータブル `.zip`、Linux x64 用の `.deb`、`.rpm`、AppImage、`.tar.gz` があります。Mac アプリは署名済みで Apple による公証も済み、Windows と Linux のファイルはまだコード署名されていないため Windows SmartScreen が警告します。各ファイルを `SHA256SUMS` と照合してください ([確認方法](/articles/is-myxterm-safe-to-install))。

## 修正

### 数十タブでも「Too many open files」が発生しない

47 タブ (「**すべて開く**」の SSH セッション 30 個とローカルシェル 17 個) が開いている状態で次のローカルシェルが「Too many open files (os error 24)」で失敗し、再試行でも失敗しました。Finder や Dock から起動した Mac アプリのファイルオープンソフト上限は 256 で、ターミナルタブごとにいくつかのファイルディスクリプターを保持するにも関わらず MyXterm は上限を引き上げていませんでした。現在は macOS と Linux で起動時に自身のソフト上限をハード上限まで (最大 10,240) 引き上げます。一切引き下げず、これが原因で起動に失敗することもありません。Windows にはこのような上限はありません ([#129](https://github.com/adramelech/MyXterm/pull/129))。

### 「すべて開く」で 4 ホストずつサインイン

12 ホストのフォルダーで **すべて開く** を実行すると、4 件が接続中で 8 件が待機中と表示したのに、パスワード入力前にサーバーは全 12 接続を認識していました。パスワードの失敗が繰り返されても止まりませんでした。実ネットワークでは同時 4 件という制限が重要です。OpenSSH は `MaxStartups` 設定を超える認証前接続を拒否し始め、多数のホストで間違ったパスワードを試行するとアカウントがロックされる可能性があります。現在はサインインが終了するまでタブが自身の枠を保持します。サインイン成功、失敗、試行回数超過、切断、終了のいずれかで解放します。開いたままのパスワードプロンプトも枠を保持します。サインイン失敗時は残りを一時停止し、バーを閉じていた場合も **再開** と **残りをキャンセル** を表示します。PROD セッションをキューに入れることはありません ([#130](https://github.com/adramelech/MyXterm/pull/130))。

## 改善

- ターミナルタブごとのファイルディスクリプター使用数を 1 つ削減。macOS では 5 個から 4 個となり、テストで測定済みです ([#129](https://github.com/adramelech/MyXterm/pull/129))。
- 上限に達した場合は、メッセージで上限と開いているターミナル数を示し、タブを閉じることを提案します。
- 実行中のものがない一時停止状態の **すべて開く** はタイマーを停止するため、アイドルウィンドウが処理を行いません ([#130](https://github.com/adramelech/MyXterm/pull/130))。

## 追加

- `MYXTERM_DEBUG_FDS=1` はバグ報告用に引き上げ前後のファイルオープン上限を出力します。

## 未検証

- 両修正ともリグレッションテストがあります。1 つは上限を 256 に下げて 70 個のローカルターミナルセッションを開き、もう 1 つはシミュレートしたラボで受け入れられた接続を数え、旧コードでは 4 件ではなく 12 件になって失敗します。
- 手動再検証は未実施: Finder から起動した署名済みアプリで実タブ 47 個以上、実 SSH サーバーへの誤ったパスワードでの **すべて開く**。
- Windows と Linux: これらの修正は CI のみです。

大規模な台帳で作業していますか？ [多数の SSH セッションを管理するガイド](/docs/guides/manage-many-ssh-sessions) を参照し、[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) で結果をお聞かせください。
