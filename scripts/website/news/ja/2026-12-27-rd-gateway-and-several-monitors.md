---
title: MyXterm 1.0 の Remote Desktop Gateway と複数モニター
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 は Remote Desktop Gateway 経由で Windows デスクトップに接続し、1 つのデスクトップを全モニターに表示します。無料、オープンソース。
source: 27aa0b5e426b
---

Windows デスクトップで作業するユーザーから最初に要望が寄せられる 2 つの機能が [MyXterm 1.0.0](/docs/changelog#v1.0.0) に追加されました。**Remote Desktop Gateway** 経由の RDP と、**1 つのリモートデスクトップを複数モニターに表示**する機能です。MyXterm の全機能と同様、どちらも無料です。

## VPN なしでゲートウェイ経由

多くの企業では、ネットワーク内のコンピューターへはポート 443 のゲートウェイ経由でのみアクセスできます。RDP セッションを編集し、**リモートデスクトップゲートウェイ経由** にチェックしてアドレスを入力します。macOS、Windows、Linux で SSH セッションの横のタブにデスクトップを開きます。

- ゲートウェイとコンピューターに共通のサインイン、または個別のサインインを使用します。パスワードは対応する接続先の証明書を確認した後にのみ送信します。
- デスクトップ上のバーにゲートウェイ › コンピューターの経路と、ゲートウェイが禁止する操作を表示します。
- 失敗時にはゲートウェイとコンピューターのどちらで発生したか、その理由も確認できます。
- `.rdp` ファイル、Remote Desktop Connection Manager、mRemoteNG、Remmina からのインポートでゲートウェイを設定します。

![MyXterm タブ内の Windows Server 2022 デスクトップ。上部バーに gateway.example.net › anna@app-01.example.net とモニターを使用するボタンを表示。](/assets/remote/rdp-gateway-strip-1-0.png)

[操作手順、管理者に確認すべき項目、よくあるエラー](/articles/rd-gateway-client-mac-windows-linux)。

## 全モニターで 1 つのデスクトップ

Mac または Windows PC で接続済みデスクトップ上部の **モニターを使用** を押します。各モニターに全画面ウィンドウが開きます。リモートの Windows は倍率が個別に設定された実モニターを認識し、最大化したウィンドウは全画面ではなく 1 台のモニターに収まります。

![2 台のモニターに表示した 1 つの Windows Server 2022 デスクトップ。左にメモ帳、右にエクスプローラーがあり、各 MyXterm バーにゲートウェイとコンピューター名を表示。](/assets/remote/rdp-two-monitors-1-0.png)

一部のモニターだけを選択し、残りは自分のプログラムのために確保できます。**1 ウィンドウに戻る** 操作、ウィンドウを閉じること、モニターの抜線で切断されることはありません。

[使用方法、拡大率、制約](/articles/rdp-multiple-monitors-mac-windows)。

## 両機能を備える他の製品

2026 年 12 月 26 日、16 製品と小規模なオープンソース製品のページを確認しました。MobaXterm は Windows で両機能に対応しています。Royal TS と Remote Desktop Manager は両機能を備え、オープンソースではありません。Remmina は Linux で両機能を備えています。確認した中で macOS と Windows の両方で、SSH、SFTP、VNC と並べて、自身のウィンドウで両機能を提供する無料のオープンソース製品は MyXterm のみでした。[各行に出典のある比較表](/articles/rd-gateway-client-mac-windows-linux#compare) で各製品の対応状況を確認できます。見落とした製品があればお知らせください。追加します。

## 未対応の点

- ゲートウェイはユーザー名とパスワードを受け入れる必要があります。Microsoft Entra ID、第 2 認証要素、スマートカード、Kerberos は動作しません。それらには Microsoft 自身のアプリを使用してください。
- 実際の Windows Server 2022 ゲートウェイに Mac と Windows 11 から接続して検証しました。ドメインアカウントとその他のゲートウェイは未検証です。
- 複数モニターは macOS と Windows で動作し、Linux では未対応です。Windows 11 からそのゲートウェイ経由で 2 台のモニターを使って検証しました。macOS は自動テストのみです。リモートコンピューターは Windows 8.1、Windows Server 2012 R2 以降が必要です。

MyXterm 1.0.0 は [ダウンロードページ](/download) にあります。ゲートウェイの動作が異なりますか？ 名前やアドレスを除いた「詳細」のテキストを添えて [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) に投稿するか、[Issue を作成](https://github.com/adramelech/MyXterm/issues)してください。通常は数時間から数日で修正します。
