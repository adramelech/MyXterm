---
title: Mac 版 MyXterm は Apple の署名・公証済みに、Microsoft Store は RC1 から
slug: mac-signed-and-notarized
publish: 2026-12-03
kind: announcement
summary: Mac ビルドは Developer ID で署名し Apple による公証を受け、macOS で警告なしに開けます。Microsoft Store と Homebrew は RC1 から。
source: 52271690d222
---

本日まで Mac 用 MyXterm のダウンロードはすべて未署名で、macOS は「開発元を確認できません」、あるいは「壊れている」と表示していました。これが変わります。以下はすべて 2026 年 12 月 3 日時点の状況です。

## 新機能

### macOS の署名と公証

main ブランチの Mac ビルドはプロジェクトの Apple Developer ID、**Developer ID Application: Pavel Stegnii** で署名し、Apple による公証も受けるようになりました ([#98](https://github.com/adramelech/MyXterm/pull/98))。最初のビルド 0bbbf8d をビルドログで確認しました。`spctl` はアプリと .dmg の両方で `source=Notarized Developer ID` と報告し、公証チケットは両方にステープルされています。ステープルとは Mac が Apple に問い合わせる前にチケットを確認できるという意味です。

ユーザーはダブルクリックで MyXterm を開けます。初回のみ App Store 外の他のアプリと同様、macOS がインターネットからダウンロードしたアプリを開くか確認します。**プライバシーとセキュリティ** の **このまま開く** に移動したり、`xattr` コマンドを実行したりする必要はありません。[MyXterm は安全にインストールできるか？](/articles/is-myxterm-safe-to-install) の記事でターミナルから自分で署名を確認する方法を紹介しています。

新しい **Trail** アイコンもアプリに含まれ、Dock と Finder に表示されます ([#96](https://github.com/adramelech/MyXterm/pull/96)、[#108](https://github.com/adramelech/MyXterm/pull/108))。About ウィンドウはまだ旧タイルを表示し、修正はレビュー中です。

### RC1 から Homebrew

Homebrew の tap は準備済みです。v0.1.0-rc.1 が公開されると、このコマンドでリリース候補版をインストールできます。

```
brew install --cask adramelech/tap/myxterm@rc
```

まだ動作しません。tap に最初の cask が入るのは RC1 のときです。

### RC1 から Microsoft Store

開発者アカウントと Store 名の設定は完了しました。リリースパイプラインから各リリースを Store へ提出するジョブはレビュー中です。最初のバージョンは RC1 とともに Microsoft に提出します。Microsoft の審査は通常 1～3 営業日かかります。承認後の Store ページは apps.microsoft.com/detail/9P17PJMVCL8P です。まだ公開されておらず、本日時点で MyXterm は Store に掲載されていません。

Store の意義: Microsoft は配信するファイルに署名するため、Store からのインストールで SmartScreen 警告は表示されません。GitHub の .msi と .zip は現時点ではまだ未署名なので、Windows が警告する場合があります。

## 修正

- 0bbbf8d 以降のビルドで、macOS の「壊れている」と「開発元を確認できません」というメッセージ。
- 最新 macOS で Dock アイコンが空白になる問題 ([#88](https://github.com/adramelech/MyXterm/discussions/88))。

## 未検証

- 署名はビルドログで確認し、新しい Mac でプレビューをダウンロードして開くことはまだ行っていません。
- Mac ビルドは Apple silicon のみ。Intel ビルドはまだありません。
- Homebrew コマンドと Store 掲載は RC1 ができた後にしか検証できません。

ダウンロードには今も `SHA256SUMS` ファイルが付属し、MyXterm はアカウントもテレメトリーもない無料のままです。質問やまだ表示される警告があれば [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。
