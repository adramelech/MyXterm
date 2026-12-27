---
title: 0.1.2 以降のユーザーの要望と対応状況
slug: user-requests-after-0-1-2
publish: 2026-12-13
kind: announcement
summary: 0.1.2 以降、フォント、鮮明なテキスト、ズーム、VNC の要望がありました。0.1.3 向け main で実装済み、進行中、計画中、未検証の内容を紹介します。
source: 1c1e1c1ff400
---

[0.1.2](/news/myxterm-0-1-2-mouse-and-jump-hosts) は 12 月 12 日に公開しました。それ以降も GitHub と Habr で多くの投稿をいただき、ありがとうございます。2026 年 12 月 13 日時点の各要望の状況です。**0.1.3 はまだ公開していません。** 「追加」の全項目は `main` のみにあります。

## 追加

- **ターミナルのフォント、サイズ、配色** ([#225](https://github.com/adramelech/MyXterm/issues/225)、フォントは [#212](https://github.com/adramelech/MyXterm/issues/212) の一部、[PR #276](https://github.com/adramelech/MyXterm/pull/276))。設定 > ターミナルにフォント選択、既定フォントサイズ、アプリテーマに従わない配色があります。Automatic、Night、Day、Night HC と、新しい Slate、Sand の 2 種類です。
- 全 OS での **Ctrl とマウスホイールによるズーム** ([#278](https://github.com/adramelech/MyXterm/issues/278)、[PR #283](https://github.com/adramelech/MyXterm/pull/283))。
- **更新チェックは既定で有効** ([PR #274](https://github.com/adramelech/MyXterm/pull/274))。メタデータは署名済みで、ユーザーを識別するものはなく、無効化もできます。更新が接続中セッションを無視してアプリを再起動することは一切ありません。
- **MyXterm タブ内の VNC、SSH トンネル経由にも対応** ([PR #268](https://github.com/adramelech/MyXterm/pull/268))。VNC のクリップボードと保存済みパスワードは今後対応予定です。

## 修正

- **Windows でより鮮明なテキスト** ([#277](https://github.com/adramelech/MyXterm/issues/277)、[PR #283](https://github.com/adramelech/MyXterm/pull/283))。フォントスムージング無効時にテキストがぼやけていました。現在はぼかしなしで描画し、全 OS でターミナルセルを整数ピクセルに配置します。こちらも `main` のみです。

## 進行中

修正は実装済みで、プルリクエストが開いておりテスト中です。

- コマンドバーを非表示にするとウィンドウを移動できなかった ([PR #284](https://github.com/adramelech/MyXterm/pull/284)、Habr で報告)。
- Windows 10 1809 でウィンドウをドラッグできず、フォーカスを失った ([#287](https://github.com/adramelech/MyXterm/issues/287)、[PR #290](https://github.com/adramelech/MyXterm/pull/290))。
- 1 画面分を超えるテキストの選択と、Shift+クリックによる選択範囲の拡張 ([#275](https://github.com/adramelech/MyXterm/issues/275)、[PR #291](https://github.com/adramelech/MyXterm/pull/291))。
- `a@b.com` のようにアットマークを含む SSH ユーザー名 ([#261](https://github.com/adramelech/MyXterm/issues/261))。
- ファイルのリストまたはグリッド表示を記憶し、SFTP パネルが毎回開き直さないようにする ([#212](https://github.com/adramelech/MyXterm/issues/212))。
- Ctrl+PgUp と Ctrl+PgDn をタブの切り替えではなく vim に送信する設定 ([#201](https://github.com/adramelech/MyXterm/issues/201))。

## 計画中

時期は未定です。[ロードマップ](/roadmap) を参照してください。

- SSH ログイン後のログイン手順: `su -` または `sudo -i` で root に昇格。パスワードは OS キーチェーンから取得し、セッションファイルには一切含めません ([#292](https://github.com/adramelech/MyXterm/issues/292))。
- リモートマシンがアイドル時にロックされないようにする RDP キープアライブ ([#288](https://github.com/adramelech/MyXterm/issues/288))。
- ファイルパネルから外部エディターでリモートファイルを編集 ([#270](https://github.com/adramelech/MyXterm/issues/270))。
- 中央クリックで新しいタブに接続を開く ([#259](https://github.com/adramelech/MyXterm/issues/259))。
- ANSI パレット ([#238](https://github.com/adramelech/MyXterm/issues/238))。
- セッションの手動並べ替え ([#228](https://github.com/adramelech/MyXterm/issues/228))。
- 閉じる確認をスキップするオプション ([#227](https://github.com/adramelech/MyXterm/issues/227))。
- 複数行の貼り付け前にクリップボードのテキストを表示 ([#226](https://github.com/adramelech/MyXterm/issues/226))。
- Termius のように、タブを現在のタブへドラッグして両方を横に並べる ([#213](https://github.com/adramelech/MyXterm/issues/213))。
- 全コマンドのログ記録 ([#202](https://github.com/adramelech/MyXterm/issues/202))。
- 設定での完全なキー割り当て変更 ([#201](https://github.com/adramelech/MyXterm/issues/201))。

iOS と Android 向けモバイルアプリはデスクトップ版が安定し、機能が揃った後に対応します。

## 報告者からの回答待ち

0.1.2 の 3 件の修正について、報告してくださった方からの確認が必要です。SSH パスワードによるサインイン ([#208](https://github.com/adramelech/MyXterm/issues/208))、COM ポートのフリーズ ([#217](https://github.com/adramelech/MyXterm/issues/217))、小画面でのウィンドウ ([#221](https://github.com/adramelech/MyXterm/issues/221))。0.1.2 で動作するようになりましたか？ Issue に短いコメントを添えていただくだけで十分です。

## 未検証

0.1.3 のほとんどの項目は自動テストのみです。公開前に Windows と Linux で手動テストを行います。それまで未検証として扱ってください。

## フィードバックをお寄せください

問題や不足があれば、[Issue を作成](https://github.com/adramelech/MyXterm/issues)するか、[GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) を始めてください。通常は数時間から数日で修正します。
