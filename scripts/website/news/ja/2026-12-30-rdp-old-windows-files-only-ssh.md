---
title: 次の MyXterm: Windows Server 2012 R2 への RDP と、ファイル専用の SSH セッション
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: MyXterm 1.0.1 の後に取り込んだ変更: 古い Windows サーバーへのリモートデスクトップ、ファイルだけを開く SSH セッション、変わった証明書の置き換え。
source: a622c86232ef
---

[MyXterm 1.0.1](/news/myxterm-1-0-1) の公開から 3 日、次のバージョンの変更が増えました。その多くは @bolausson さんが書いたものです。まだどのリリースにも含まれていません。最新版は引き続き 1.0.1 で、12 月 28 日の最後のプレビュービルドも、これらの変更より前のものです。

## 追加

- **ファイルだけを開く SSH セッション** ([#516](https://github.com/adramelech/MyXterm/pull/516))。ファイル転送はできても、ターミナルを使えないアカウントがあります。これまで MyXterm は先にターミナルを要求し、セッションはエラーで終わっていました。今後は、セッションの編集画面で開き方を「Files only」(ファイルのみ) にすると、2 画面のファイル表示が直接開きます。サーバーがターミナルをすぐに閉じた場合は、タブからファイルを開けます。
- **変わった証明書の置き換え** ([#530](https://github.com/adramelech/MyXterm/pull/530))。Windows はリモートデスクトップの証明書を約 6 か月ごとに更新します。そのとき MyXterm が接続を止めるのは正しい動作ですが、続けるにはファイルを手で編集する必要がありました。今後は画面に「Replace certificate…」(証明書を置き換える) があり、新旧のフィンガープリントを表示してもう一度確認します。PROD ホストでは、新しいフィンガープリントの末尾を入力します。RDP、RD ゲートウェイ、FTPS、S3 で使えます。
- **ウィンドウを広く使う**。作者は @bolausson さんです。セッション一覧とファイルパネルに、非表示や幅の変更ができるハンドルが付きました ([#522](https://github.com/adramelech/MyXterm/pull/522))。転送一覧の高さを個別に変えられ ([#531](https://github.com/adramelech/MyXterm/pull/531))、コンパクトなセッション一覧ではより多くの行が見えます ([#533](https://github.com/adramelech/MyXterm/pull/533))。
- **探す手間を減らす**。作者は @bolausson さんです。セッションのフォルダーと保存済みログインを検索付きの一覧から選べ ([#518](https://github.com/adramelech/MyXterm/pull/518))、すべてのインポートが 1 つのサブメニューにまとまりました ([#519](https://github.com/adramelech/MyXterm/pull/519))。
- **メッセージの文字をコピー**。作者は @bolausson さんです。エラーやフィンガープリントを画面から直接コピーできます ([#532](https://github.com/adramelech/MyXterm/pull/532))。

## 修正

- **Windows Server 2012 R2 と 2008 R2 へのリモートデスクトップ** ([#534](https://github.com/adramelech/MyXterm/pull/534))。Windows が自分で作る証明書の場合、これらのサーバーは古い暗号スイートしか提示せず、TLS ハンドシェイク中に接続が切れていました。MyXterm はその 1 つを最後の候補として提示するようになりました。新しいサーバーは、これまでどおりより良いものを使います。古い暗号で接続したときは、タブに「Old cipher」と表示されます。Windows Server 2008 R2 には、Microsoft の更新プログラム KB3080079 も必要です。
- **タブを閉じるとコピーが途切れることがある問題** ([#527](https://github.com/adramelech/MyXterm/pull/527))。@bolausson さんが修正しました。シェルが終了した後もファイルのコピーが続いている場合、タブは確認なしに閉じていました。今後は確認します。
- **読みやすい色** ([#530](https://github.com/adramelech/MyXterm/pull/530))。Midnight Commander や htop のような色付きの背景の上の文字が、どの配色でも読めます。

## 未検証の項目

- RDP の修正は、2012 R2 の暗号スイートだけに制限した Windows Server 2022 で試しました。本物の 2012 R2 や 2008 R2 では試していません。
- 証明書の置き換えは、FTPS とリモートデスクトップで手作業で試しました。RD ゲートウェイと S3 では試していません。
- 転送一覧の高さ、コンパクトな一覧、メッセージからのコピー、閉じる前の確認を手作業で試したのは Windows 11 だけです。

## 次のバージョンまでの対処

古い Windows サーバーに接続を切られますか？ リモートデスクトップのタブで「Open in system client」を押すと、システムのプログラムが接続を行います。証明書が変わった場合は、まずフィンガープリントを照合してください。`cert_pins.txt` から削除する行は画面に表示されます。

MyXterm のリモートデスクトップが初めての方は、[Mac での RDP](/articles/free-rdp-client-mac) や [RD ゲートウェイ経由の接続](/articles/rd-gateway-client-mac-windows-linux)の記事をご覧ください。ファイルについては[ターミナルの横の SFTP](/articles/sftp-side-panel-ssh-terminal)で紹介しています。

本物の Windows Server 2012 R2 をまだお使いですか？ 結果を [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせいただくか、[Issue を作成](https://github.com/adramelech/MyXterm/issues)してください。通常は数時間から数日で修正します。
