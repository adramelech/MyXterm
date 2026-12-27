---
title: MyXterm 0.1.0-rc.5: Shift ショートカット、セッションログ、次の RC の更新検出
slug: release-candidate-5
publish: 2026-12-04
kind: announcement
summary: RC5 は Windows と Linux の Shift ショートカット、プレーンテキストログの長いコマンド、更新チェックを修正します。RC1～RC4 には RC5 が通知されないため一度ダウンロードしてください。
source: 45a379546f85
---

[MyXterm v0.1.0-rc.5](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.5) を 2026 年 12 月 4 日に GitHub で公開しました。Linux での [RC4](/news/release-candidate-4) テストで判明したキーボードショートカット、プレーンテキストのセッションログ、更新チェックを修正します。まだプレリリースであり、安定版はありません。

## RC1～RC4 を使用中？ RC5 を一度手動で入手してください

既定設定では RC1～RC4 に RC5 の存在が通知されません。これまでの MyXterm リリースはすべてプレリリースで、**プレビュービルドを含める** がオンの場合のみプレリリースを探すためです。既定ではオフでした。[ダウンロードページ](/download) から RC5 を一度ダウンロードするか、**ヘルプ › 更新…** を開き、**プレビュービルドを含める** を有効にして **今すぐ確認** をクリックしてください。RC5 以降はリリース候補版が既定で新しいリリース候補版を検出します。

## ダウンロードと確認

[リリースページ](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.5) に Apple silicon Mac 用の `.dmg` と `.zip`、Windows x64 用の `.msi` とポータブル `.zip`、Linux x64 用の `.deb`、`.rpm`、AppImage、`.tar.gz` があります。Mac アプリは署名済みで Apple による公証も済み、Windows と Linux のファイルはまだコード署名されていないため Windows SmartScreen が警告します。各ファイルを `SHA256SUMS` と照合してください ([確認方法](/articles/is-myxterm-safe-to-install))。Mac では `brew install --cask adramelech/tap/myxterm@rc` でも RC5 をインストールできます。

## 修正

### Windows と Linux の Shift ショートカット

**Ctrl+Shift+,** は設定を開く代わりに `<` をシェルに入力し、**Alt+Shift+=** と **Alt+Shift+-** はペインを分割しませんでした。Windows と Linux は Shift と句読点キーを Shift なしのシフト後文字として報告するため、これらのショートカットが一致しませんでした。現在はその形式にも一致し、シェルには文字が届きません。macOS は変更なしです ([#133](https://github.com/adramelech/MyXterm/pull/133))。

### プレーンテキストのセッションログ内の長いコマンド

ペインより幅広いコマンドは末尾がプロンプトに上書きされ、崩れて保存されていました。ログがペイン幅を認識していなかったためです。現在はサイズ変更ごとに幅に追従し、画面どおりに行編集を再現します。折り返されたコマンドもログでは 1 行です。記録した bash と zsh のセッションでテスト済みです ([#135](https://github.com/adramelech/MyXterm/pull/135))。

### 更新チェック

- リリース候補版は既定で新しい候補版を探します。安定版は引き続き安定版だけを検出し、ユーザー自身の選択と管理者ポリシーが優先されます。
- 署名済みリリースのうち、GitHub の一覧の先頭ではなく最上位バージョンを選択します。
- Linux では `.deb` をインストールしたコンピューター上の `.tar.gz` コピーを `.deb` インストールと誤認しなくなりました ([#136](https://github.com/adramelech/MyXterm/pull/136))。

## 改善

- **新しいファイル** モードのプレーンテキストログにセッション、ホスト、時刻を記載するヘッダー行とフッター行を追加しました。**設定 › ログ › ヘッダー行とフッター行** は既存設定も含め既定で有効です。raw ログは変更していません ([#135](https://github.com/adramelech/MyXterm/pull/135))。

## 既知の問題

- Alt+Shift でキーボード配列を切り替える環境では Alt と Shift を使うショートカットを入力できません。システムが先に取得するためです。タブメニュー、**ペイン** メニュー、またはコマンドパレットを使用してください (BUG-048、未解決)。
- 新形式は US 配列の文字を使用します。たとえばドイツ語配列では引き続き Ctrl+Shift+, で設定を開けません。

## 未検証

- Windows 11 での手動確認。ラボマシンの準備中です。Windows でのこれらの修正は CI のみで検証し、更新修正は Linux で実際に確認しました。
- アプリ内からの更新インストール。
- US 以外のキーボード配列と Wayland。Linux のショートカットは X11 下でシミュレートしたキーで確認しました。
- 接続中の SSH セッションからのセッションログと macOS でのこれらの修正の手動再テスト。

何か見つけたら [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。
