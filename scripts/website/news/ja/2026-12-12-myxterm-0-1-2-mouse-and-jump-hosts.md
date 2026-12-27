---
title: MyXterm 0.1.2: mc と vim のマウス操作、踏み台ホストの維持
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: MyXterm 0.1.2 は mc、htop、vim、tmux のマウス操作、~/.ssh/config の踏み台ホストを維持し、0.1.0 以降のユーザー報告を修正します。
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) を GitHub で公開しました。[0.1.1](/news/myxterm-0-1-1-terminal-scrollbar) 以降のユーザーの報告を修正しています。投稿してくださった皆さま、また [#196](https://github.com/adramelech/MyXterm/issues/196) のテスト付き修正を送ってくださったユーザーに感謝します。

## 追加

- **ターミナルプログラムでのマウス操作。** Midnight Commander、htop、`mouse=a` を指定した vim、tmux がマウスを要求すると、クリック、ドラッグ、ホイールを受け取ります ([#220](https://github.com/adramelech/MyXterm/issues/220))。従来どおりのテキスト選択やスクロールバックは **Shift** を押しながら行います。Windows 11、Linux、macOS で手動確認済みです。
- **ウィンドウのサイズと位置を記憶** し、以前と同じく最大化または全画面で復元します ([#212](https://github.com/adramelech/MyXterm/issues/212))。
- **MobaXterm インポートの RDP と VNC セッション**、ホスト、ポート、ユーザー名 (RDP)、フォルダー、コメントを含みます。SSH ゲートウェイまたは RD ゲートウェイの背後にあるセッションは理由付きでスキップします。パスワードは引き続き一切インポートしません。

## 修正

- `~/.ssh/config` のホストは、`ProxyCommand`、`Host *.lab` などのワイルドカードブロック、`Match` ブロックで踏み台を設定していると迂回していました ([#205](https://github.com/adramelech/MyXterm/issues/205))。各ホストは `ssh` と同様に解決します。MyXterm が経路を確定できないホストはインポートせず、通知に名前を示します。
- 標準の bash など、シェルが OSC 7 でフォルダーを報告しない場合、ファイルパネルはターミナルフォルダーに追従しませんでした ([#207](https://github.com/adramelech/MyXterm/issues/207))。Linux サーバーでは Enter を押すと専用チャネルでサーバーに問い合わせます。ターミナルには何も入力しません。
- 資格情報が保存された MobaXterm セッションのインポートでユーザー名が `[admin]` となっていました。現在は `admin` です。
- サインイン拒否時にはサーバーが提示した方式を表示します ([#208](https://github.com/adramelech/MyXterm/issues/208))。報告された失敗については調査中です。
- 設定と他のツールページはウィンドウより高い場合にスクロールします ([#175](https://github.com/adramelech/MyXterm/issues/175)、[#203](https://github.com/adramelech/MyXterm/issues/203))。
- 小画面や拡大表示では最初のウィンドウのタイトルバーが画面上端の外にありました ([#221](https://github.com/adramelech/MyXterm/issues/221))。ウィンドウが収まるようになりました。
- ダークとハイコントラストテーマでトンネルページの一部テキストが黒でした ([#219](https://github.com/adramelech/MyXterm/issues/219))。
- システム OpenSSH の SSH タブが「too long for Unix domain socket」で終了する場合がありました ([#196](https://github.com/adramelech/MyXterm/issues/196))。
- リモートデスクトップライセンス付き Windows Server への RDP が「invalid securityHeaderFlags」で失敗しました ([#199](https://github.com/adramelech/MyXterm/pull/199))。該当サーバーで手動確認済みです。
- Microsoft Store パッケージは Store の仮想化ポリシーに従い ([#209](https://github.com/adramelech/MyXterm/pull/209))、Windows 11 が必要になりました。Windows 10 では .msi、zip、winget のパッケージを使用してください。
- Windows の COM ポートで入力するとデータを待っている間に止まっていました ([#217](https://github.com/adramelech/MyXterm/issues/217))。
- ウィンドウの X ボタンで閉じる場合も終了操作と同様にセッションログを完成させます。

全項目は [リリースノート](/docs/changelog#v0.1.2) にあり、P-521 署名コードのセキュリティ更新も含まれます。

## 未検証

- Windows のシリアル、ソケット修正、小画面への収まり: 自動テストのみ。
- mc、htop、vim、tmux 上の Shift+ドラッグによる選択: 自動テストのみ。
- ウィンドウのサイズと位置: macOS と最大化した Linux で手動確認済み。Windows では未確認。
- 2 種類のインポート: テストファイルで手動確認済み。実際の踏み台ホスト経由では未検証。
- ターミナルのフォルダーに追従: Check Point では未検証。
- トンネルの色: Linux で完全には確認していません。
- Store パッケージ: Store からのインストールは未実施。

## 更新

[ダウンロードページ](/download) から 0.1.2 を入手してください。各ダウンロードを `SHA256SUMS` と照合してください ([確認方法](/articles/is-myxterm-safe-to-install))。

まだ問題や不足があれば、[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) で議論を始めるか、[Issue を作成](https://github.com/adramelech/MyXterm/issues)してください。通常は数時間、長くても数日以内に回答します。
