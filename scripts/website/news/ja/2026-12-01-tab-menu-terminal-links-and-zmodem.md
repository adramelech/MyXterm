---
title: タブメニュー、ターミナルリンク、ZMODEM、セッション別ログ
slug: tab-menu-terminal-links-and-zmodem
publish: 2026-12-01
kind: announcement
summary: 切断を備えたタブメニュー、実際のアドレスを示すターミナルリンク、ZMODEM、セッション別ログ、SSH パスワード記憶、known_hosts の修正。
source: c2866611fc79
---

これらはすべて 2026 年 12 月 1 日に main へ追加しました。新機能は初期実装で、一部対応としています。全項目は [12 月 1 日のプレビュービルド f1fe4e2](https://github.com/adramelech/MyXterm/releases/tag/preview-f1fe4e2) に含まれています。

## 追加

### 各タブのメニュー

タブを右クリック、または Shift+F10 を押します ([#57](https://github.com/adramelech/MyXterm/pull/57))。

- **複製**、**名前の変更** (macOS では ⌘⇧R、他では Ctrl+Shift+F2)、**セッションを編集**、**ファイルを開く**、**右に分割**、**SSH コマンドをコピー**。
- **切断** は接続を終了しますが、タブと出力を保持します。R または再接続ボタンでのみ再度接続します。
- **他のタブを閉じる**、または左や右のタブを閉じる。PROD ホスト名は常に表示します。
- ドラッグでタブを並べ替えるか、タブを左または右に移動する操作を使用します。

### ターミナルリンクとコマンドマーク

OSC 8 リンク (`ls --hyperlink`、`gcc`、`git`) は何かを開く前に実際のアドレスを表示します ([#53](https://github.com/adramelech/MyXterm/pull/53))。Web リンクは ⌘-クリックまたは Ctrl-クリックで開き、ssh、mailto、rdp リンクは事前確認します。javascript と data リンクは一切開きません。シェルからの OSC 133 マークによりプロンプト間移動、失敗したコマンドのマーカー、**最後のコマンド出力をコピー** が利用できます ([シェル設定](https://github.com/adramelech/MyXterm/blob/main/docs/user/LINKS_AND_PROMPTS.md))。

### ログ、ZMODEM、パスワード

- セッションエディターに **ログ** タブを追加: 自動ログ記録または記録なし、フォルダー、ライブプレビュー付きファイル名、追記または新規ファイル、プレーンテキストまたは raw バイト、タイムスタンプ。入力内容は一切ログ記録しません。**編集 → 出力をファイルに保存** または **HTML として保存** でスクロールバックを保存します ([#58](https://github.com/adramelech/MyXterm/pull/58))。
- サーバー、スイッチ、シリアルコンソールで `sz` または `rz` を実行すると、ペインがターミナル自体を通じたファイル受信や送信を提示します ([#60](https://github.com/adramelech/MyXterm/pull/60))。受信ファイルは既存ファイルを一切置き換えません。
- macOS と Linux で既定のシステム ssh を使うと、パスワード要求は **このパスワードを記憶する** 付きカードを表示し、既定では一切チェックしません ([#25](https://github.com/adramelech/MyXterm/pull/25))。MobaXterm と同様に保存済みセッションは自動でサインインしますが、すでに known_hosts にあるホストに限ります。

### X11 と Web サイト

- X11 は XQuartz のインストール直後に実行中の XQuartz を使用し、ログアウトなしで **XQuartz を起動** を提示します。ペイン注記がターミナルを覆わなくなりました ([#62](https://github.com/adramelech/MyXterm/pull/62))。
- Web サイトには [記事](/articles/)、[ドキュメント](/docs/guides/) のガイド、mRemoteNG、Remmina、WindTerm、electerm を含む 12 ツールの [比較](/alternatives) ページがあります ([#64](https://github.com/adramelech/MyXterm/pull/64)、[#68](https://github.com/adramelech/MyXterm/pull/68))。Lighthouse が指摘した言語メニュー名には表示テキストも含まれるようになりました ([#65](https://github.com/adramelech/MyXterm/pull/65))。

## 修正

- **Windows: MyXterm が known_hosts を保存中に開いた接続が失敗する場合がありました。** 現在は書き込み側が別ファイルをロックし、新しい known_hosts を 1 ステップで交換します。読み取れない known_hosts は「既知のホストなし」とみなさず接続を停止します ([#67](https://github.com/adramelech/MyXterm/pull/67))。Windows CI で発見しました。
- セッションエディターが再びスクロールし、テキスト欄は枠内のどこでもクリックを受け付け、パレットの「選択したセッションを編集」が機能します ([#57](https://github.com/adramelech/MyXterm/pull/57))。
- 保存した出力には不可視のコマンドマークを一切含めません ([03be1dc](https://github.com/adramelech/MyXterm/commit/03be1dc))。

## 未検証

macOS の画面上で確認済み: ターミナルリンク、タブメニュー、メニューからの名前の変更と切断、左または右のタブの終了。画面上では未確認: タブのドラッグ、⌘⇧R、ログタブ、出力の保存、X11 注記バー、ZMODEM カード、パスワード記憶カード。未検証: Windows と Linux のデスクトップ、実 Telnet 経由の ZMODEM、実ホストに対する切断、Windows のシステム ssh でのパスワード記憶 (変更なし、引き続きターミナルで要求)。

試しましたか？ 動作した内容を [Issue](https://github.com/adramelech/MyXterm/issues) でお知らせください。
