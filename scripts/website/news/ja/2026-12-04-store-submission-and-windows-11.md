---
title: MyXterm を Microsoft Store に提出、RC5 を Windows 11 で検証
slug: store-submission-and-windows-11
publish: 2026-12-04
kind: announcement
summary: MyXterm 0.1.0-rc.5 を Microsoft Store に提出し、審査待ちです。Windows 11 で RC5 を手動テストし、動作する機能と修正中の点を紹介します。
source: debced16e6dc
---

2026 年 12 月 4 日、[MyXterm 0.1.0-rc.5](/news/release-candidate-5) を Microsoft Store に提出しました。Microsoft の審査 (認定) は通常 1～3 営業日かかります。掲載が公開されたら再度お知らせします。それまでは Windows ユーザーは [ダウンロードページ](/download) の `.msi` またはポータブル `.zip` を使用できます。

## Store 版を用意する理由

- **SmartScreen 警告なし。** Windows ファイルはまだコード署名されていないため `.msi` について Windows が警告します。Microsoft は配信時に Store パッケージを署名します。
- **Windows による更新。** 他の Store アプリと同様に Windows がインストールと更新を行い、MyXterm 独自の更新チェックは無効です。MyXterm の全ビルドと同様、無料でアカウント不要です。
- **同じアプリ。** GitHub リリースと同じコミットから、同じ CI でビルドしています。

掲載用スクリーンショットは実際の Windows ビルドで作成し、架空のホストとドキュメント用アドレスを使用しています。

![Windows のホストページ](/assets/news/store-windows/hosts.png)
![並べた 2 つの PowerShell ペイン](/assets/news/store-windows/split.png)
![コマンドパレット](/assets/news/store-windows/palette.png)
![ライトテーマ](/assets/news/store-windows/light.png)

## Windows 11 での RC5 手動テスト

新しい Windows 11 Enterprise 24H2 テストマシンで RC5 を 2 回にわたり手動テストしました。

### 動作する機能

- **インストール。** Edge でダウンロードした `.msi` は `SHA256SUMS` と一致。未署名ファイルであるため想定どおり Edge と SmartScreen が「一般的にダウンロードされていません」、発行元不明と警告しましたが、Smart App Control は阻止しませんでした。**About** は 0.1.0-rc.5 を表示。
- **ローカルシェル。** タブ内の PowerShell と cmd、色、スクロールバックの検索、Ctrl+Shift+C / Ctrl+Shift+V。右クリック貼り付けは有効化すると機能します (**設定 › ターミナル › マウスで貼り付け**。既定で無効)。
- **タブとペイン。** 名前の変更、複製、並べ替え、分割、**他のタブを閉じる**、Ctrl+Shift+T、Ctrl+Shift+P でのコマンドパレット。
- **SSH、SFTP、トンネル。** 鍵でのサインイン、初回接続時のホスト鍵確認 (以降は確認なし)、ダウンロード、「ファイルがすでに存在する場合」の選択肢付きアップロード、ローカルポート転送、SOCKS プロキシ。
- **リモートデスクトップのクリップボード。** Mac と Windows の双方向でキリル文字テキストがそのまま届きます。
- **テーマ。** ダーク、ライト、ハイコントラスト。最大化、復元、Windows 11 のスナップレイアウト (Win+Z)。
- **エクスポート。** ターミナル出力をテキストと HTML として保存。
- **メモリ。** MyXterm 自体はタブなしで約 15 MB、PowerShell タブ 30 個で 149 MB、アイドル時 CPU 0% でした。終了ダイアログは全 30 セッションを数えました。
- **アンインストール。** **設定 › アプリ** からプログラムを削除し、保存済みセッションを保持します。

組み込みリモートデスクトップクライアントも初めてネットワークレベル認証 (NLA) で Windows 11 にサインインしました。

### RC6 向けに発見し修正中の問題

- **リモートデスクトップのサインインカード:** Tab でユーザー名とパスワード欄の間を移動できず、サーバーに NLA が必要でパスワード未入力の場合に欄が消え、保存済み資格情報名が「RDP RDP …」になる場合がありました。修正済み ([#138](https://github.com/adramelech/MyXterm/pull/138))。
- **SSH:** セッションの鍵ファイルが存在しない場合、MyXterm がファイルがないと表示せずパスワードを求めます。
- **ファイルパネル:** ファイルの名前変更時に Ctrl+A が旧名を選択せず、新名が旧名に追加されます。
- **タイトルバー:** Windows では MyXterm のテーマではなく Windows のライトまたはダークモードに従います。

### 未検証

- Windows でのアプリ内からの更新と空プロファイルでの初回起動: 現在実施中。
- 125% と 150% の表示倍率: リモートデスクトップ経由では変更できません。
- 基本操作以外の Narrator、60 タブ (テストマシンのメモリは 4 GB)。
- X11 転送と Windows 内から別コンピューターへのリモートデスクトップ。

何か見つけたら [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) でお知らせください。
