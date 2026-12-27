---
title: RDP タブのコピー・貼り付けと、より多くのシステムで動作する Linux パッケージ
slug: rdp-clipboard-and-linux-packages
publish: 2026-11-29
kind: announcement
summary: 自分のコンピューターと RDP タブ間でテキストとファイルを双方向転送できます。Linux パッケージとハイコントラストテーマも修正しました。
source: 8ee8256d808e
---

この作業はレビューとテスト中で、レビュー完了後に次のプレビュービルドに含まれます。まず新機能を、その後修正内容を紹介します。

## 追加

### RDP タブ内のテキストのコピーと貼り付け

自分のコンピューターとリモートセッション間でテキストを双方向に転送できるようになりました ([501154b](https://github.com/adramelech/MyXterm/commit/501154b))。

- Mac や PC でコピーし、リモートデスクトップをクリックして貼り付けます。macOS ではリモートセッションでも **⌘C、⌘X、⌘V** が機能し、Microsoft 自身の Mac クライアントと同様に Ctrl+C/X/V として送信されます。
- リモートセッションでコピーし、自分のコンピューターに貼り付けます。
- テキストはそのタブがキーボードを取得している間にリモートが要求した場合にのみ送信します。最大 1 MB で、一切切り捨てません。
- リモートが自ら何かをコピーしてもクリップボードを置き換えられません。タブを操作した直後にのみテキストが届きます。それ以外はタブのバーに **リモートテキストをコピー** が表示されます。
- 本番 (PROD) ホストでは貼り付け時にのみテキストを送信し、複数行の貼り付けには 2 回目の入力が必要です。

Windows Server 2022 で手動確認済みです。

### RDP タブとのファイルコピー

ファイルも双方向で動作します ([e3b3dd9](https://github.com/adramelech/MyXterm/commit/e3b3dd9)、[caf639c](https://github.com/adramelech/MyXterm/commit/caf639c))。

- **自分のコンピューターから:** Finder またはエクスプローラーでファイルをコピーし、リモートフォルダーで ⌘V または Ctrl+V を押します。リモートデスクトップへのドロップや **ファイルを送信…** も使用できます。タブを離れるとファイルはリモートのクリップボードから取り除かれます。
- **リモートから:** リモートでファイルをコピーすると、小規模なコピー (最大 256 MB、200 ファイル) は自分のクリップボードに入り、Finder またはエクスプローラーに貼り付けられる状態になります。より大きなコピーは **クリップボードにコピー** または **リモートファイルを保存…** を待ちます。
- 一切上書きしません。既存ファイルには「report (1).pdf」などの新しい名前を付けます。危険な名前はスキップして一覧表示します。保存済みファイルにはブラウザーと同様にダウンロード済みのマークを付けます。
- PROD ホストには対応しません。フォルダーのコピーもまだ未対応です。

Windows Server 2022 で確認し、各方向に 2 ファイルがバイト単位で完全一致して届きました。

### Linux パッケージからのタブ内 RDP

`.deb`、`.rpm`、AppImage は RDP ヘルパーを同梱するようになったため、インストール直後にタブ内 RDP が機能します ([65b0e65](https://github.com/adramelech/MyXterm/commit/65b0e65))。独自の RDP クライアントのないコンピューター (Remmina や FreeRDP なし) では、RDP セッションはエラーを表示する代わりに MyXterm タブで開きます ([1a71b27](https://github.com/adramelech/MyXterm/commit/1a71b27))。

## 修正

- **古いシステム上の Linux パッケージ。** プログラムは RHEL 9、Debian 12、Ubuntu 22.04 より新しい C ライブラリが必要だったため、`.rpm` は Rocky Linux 9 にインストールできませんでした。これらのシステム以降向けにビルドし、ビルドで確認するようになりました ([388e297](https://github.com/adramelech/MyXterm/commit/388e297))。Rocky Linux 9.9 でインストールと起動を確認済みです。
- **新しい Ubuntu デスクトップでのポータブル Linux アーカイブ。** 通常の Ubuntu インストールに 2 つの小さなキーボードライブラリがないため、`.tar.gz` は起動しませんでした。アーカイブと AppImage に同梱するようになりました ([e2d7a8a](https://github.com/adramelech/MyXterm/commit/e2d7a8a))。
- **ハイコントラストテーマの白文字。** 真っ白なターミナル文字は黒地に黒で描画され、コマンドと大半の出力が消えました。Linux で発見し、全システムに影響していました ([c1e37f6](https://github.com/adramelech/MyXterm/commit/c1e37f6))。
- **テスト中に見つかった 2 件のクリップボード修正:** 古い「リモートクリップボード上のファイル」注記が残り、保存操作が実行中のクリップボードへのコピーを壊していました ([0ee3695](https://github.com/adramelech/MyXterm/commit/0ee3695)、[caf639c](https://github.com/adramelech/MyXterm/commit/caf639c))。

## 未検証

Windows セッションからのファイルコピーと Finder への貼り付け、xrdp と GNOME サーバーでのコピーと貼り付け、FAT または exFAT でフォーマットした USB メモリへの保存、非常に大規模なコピー。

試しましたか？ 動作した内容を [Issue](https://github.com/adramelech/MyXterm/issues) でお知らせください。
