---
title: SSH プロキシ、複数ホストでのコマンド実行、ネットワーク機器向け SCP
slug: ssh-proxies-run-on-many-hosts-and-scp
publish: 2026-11-29
kind: announcement
summary: SOCKS5、HTTP、プロキシコマンド経由の SSH、カナリアから始める複数ホストへのコマンド実行、SFTP 非対応機器用 SCP。すべて初期プレビューです。
source: c0b711fb87a6
---

以下は特記がない限り main ブランチにマージ済みで、次のプレビュービルドに含まれます。新機能は初期実装で、一部対応としています。

## 追加

### プロキシ経由の SSH

保存済み SSH セッションは SOCKS5 プロキシ、HTTP CONNECT プロキシ、クラウドセッションマネージャーなどのプロキシコマンド (`aws ssm start-session --target %h`) を経由できます。セッションエディターの **ネットワーク → プロキシ** で設定します ([#38](https://github.com/adramelech/MyXterm/pull/38))。

- 踏み台ホストの手前でも機能します。
- プロキシコマンドは引数の一覧であり、シェルのコマンド行ではありません。
- プロキシパスワードはホスト一覧にプロキシを含む名前付きパスワード資格情報からのみ取得し、組み込み SSH エンジンが必要です。
- プロキシ設定が無効なセッションは開かず、直接接続にフォールバックすることはありません。
- システム OpenSSH エンジンでは現時点で Windows のプロキシコマンドを拒否します。

### 1 つのコマンドを複数ホストで実行

**ツール → ホストでコマンドを実行…** はサイドバーで選択したホストを対象にします ([#40](https://github.com/adramelech/MyXterm/pull/40))。

- **プレビュー** に全ホストを環境、アドレス、踏み台チェーン、サインイン方法とともに一覧表示します。
- 最初にカナリアホストで実行します。結果を読んで続行を押します。
- PROD ホストと環境未設定ホストは個々にチェックが必要で、専用のカナリアがあります。
- 何かを送信する前に監査記録を書き込みます。
- 結果は同一出力ごとにグループ化し、TSV または JSON でエクスポートできます。

組み込みエンジンのみです。複数行コマンドはまだありません。

### SFTP 非対応機器向けの SCP

ルーター、スイッチ、アプライアンスは SFTP を拒否することがよくあります。ファイルパネルは **SCP モード** に切り替わるようになりました。パスを入力し、ターミナル自身の接続経由で **ダウンロード** または **ファイルをアップロード…** を行います ([#41](https://github.com/adramelech/MyXterm/pull/41))。

- チェックサムを有効にすると両方向を SHA-256 で確認します。
- SCP は一時名に書き込めないため、既存ファイルの置き換えは事前に確認します。
- 単一ファイルのみ。フォルダーはまだ未対応です。

### 小規模な追加

- tmux、vim、neovim はクリップボードにコピーできます (OSC 52)。そのペインに入力した直後で最大 1 MB の場合のみです。⌘-クリック (Windows と Linux では Ctrl-クリック) で Web アドレスを開きます ([#34](https://github.com/adramelech/MyXterm/pull/34))。
- 組み込み SSH エンジンは耐量子 ML-KEM 鍵交換を最初に提示します ([#37](https://github.com/adramelech/MyXterm/pull/37))。
- サイトに [ロードマップ](/roadmap) ページを追加 ([#42](https://github.com/adramelech/MyXterm/pull/42))。

## 修正

- 接続欄で `rdp://` と `vnc://` アドレスを受け付け、接続中 RDP タブを閉じると「接続中セッション 0 件」ではなくセッション名を表示します ([#32](https://github.com/adramelech/MyXterm/pull/32))。
- ハイコントラストテーマで白文字が見えない問題の修正をマージしました ([#30](https://github.com/adramelech/MyXterm/pull/30))。
- curve25519-dalek のセキュリティ勧告に対するライブラリ更新。当社のビルドは影響のあるコードを使っていませんでした ([#36](https://github.com/adramelech/MyXterm/pull/36))。
- [プライバシー](/privacy) ページにクッキーを設定しない Cloudflare Web Analytics を記載しました ([#35](https://github.com/adramelech/MyXterm/pull/35)、[#39](https://github.com/adramelech/MyXterm/pull/39))。
- **RDP コピー・貼り付けプレビュー (まだレビュー中、未マージ):** リモートセッションで複数ファイルをコピーすると Mac のクリップボードには最初のファイルしか入りませんでした。Finder に貼り付けられるのは 1 ファイルだけでした。現在は全ファイルがクリップボードに入り、書き込みが不完全ならエラーとして報告します。Windows Server 2022 の実環境で発見しました ([a0cfb84](https://github.com/adramelech/MyXterm/commit/a0cfb84))。

## 未検証

GitHub の macOS と Windows のテストは現時点でスキップされ、これらの変更は Linux の実行のみ合格しています。プロキシ、SCP、ホストでの実行は Windows や Linux で手動未検証で、新画面は実行中のアプリで未確認です。SCP は実際のネットワーク機器で未検証で、システム OpenSSH エンジン経由の SCP はエンドツーエンドでテストしていません。

試しましたか？ 動作した内容を [Issue](https://github.com/adramelech/MyXterm/issues) でお知らせください。
