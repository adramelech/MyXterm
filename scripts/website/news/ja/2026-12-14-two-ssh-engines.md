---
title: 2 種類の SSH エンジンとホスト鍵カード
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm はシステムの OpenSSH と独自の組み込みエンジンに対応しています。選択方法、組み込みエンジンの確認事項、ペイン内のサインインを説明します。
image: assets/crops/editor-detail.png
image_alt: PROD を選択したセッションエディター、SSH フィールドとコマンドプレビュー。
image_full: assets/shots1120/editor-dark.png
image_caption: セッションエディター。合成デモデータ。
source: 68fc2108ac34
---

MyXterm には SSH 接続を行う 2 つの方法があり、セッションごとに選択できます。両方とも 2026 年 11 月 27 日に追加しました。

## システムの OpenSSH

macOS と Linux では、SSH タブは既定でシステムの `ssh` を実行します。`~/.ssh/config`、エージェント、known_hosts は他のターミナルとまったく同様に機能します。MyXterm は制御ソケット付きで起動するため、分割ペイン、複製タブ、ファイルパネルは同じ接続を使い、サインインは 1 回で済みます。

## 組み込みエンジン

2 つ目は Rust ライブラリ russh を基盤とする MyXterm 独自エンジンです ([0201703](https://github.com/adramelech/MyXterm/commit/0201703))。選択理由は [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md) にあります。セッションエディターの SSH 詳細設定にある「組み込み SSH エンジン」チェックボックスで有効化します ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0))。同梱の OpenSSH がペイン間で 1 接続を共有できない Windows では既定です。

機能:

- 踏み台チェーンの **全ホップで known_hosts を確認**: 平文とハッシュ化項目、`[host]:port`、ワイルドカード、`@revoked`。変更、失効、読み取り不能の鍵は強制停止します。両フィンガープリントを表示し、唯一のボタンは切断で、そのサーバーに何も送信しません。
- **認証ブローカー** がエージェント、鍵ファイル、パスワード、キーボード対話認証の順で、サーバーが提示した方式のみを試行します。各ホップで各プロンプトは 1 回だけ表示し、誤ったパスワードが自動再送されることはありません。
- **踏み台ホスト** (ProxyJump チェーン)、サイズ変更可能な PTY シェル、exec、SFTP、ローカル転送。

未対応のオプション (X11、エージェント転送、リモートコマンド) は黙って無視せず、エディターで拒否します。

## ペイン内のサインイン

組み込みエンジンでは、すべての確認が別ウィンドウではなく要求元ペイン内のカードとして表示されます ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5)、[c767083](https://github.com/adramelech/MyXterm/commit/c767083))。ペインには接続中、ホスト鍵検証中、サインイン中、シェルを開いています、という進捗を表示します。

ホスト鍵カードにはフィンガープリントとそのホップ、信頼して保存、1 回だけ信頼、キャンセルを表示します。本番セッションは Enter の既定操作なしです。パスワードとパスフレーズのカードは使用後消去するマスクされたフィールドを使用します。キーボード対話認証のテキストは「サーバーからの情報、未検証」として区別されます。

バックグラウンドタブ内のカードは待機し、タブにバッジを付けます。入力中のタブからフォーカスを奪うことはありません。シェルが開く前にターミナルに入力した内容は破棄され、後で送信されることはありません。

## テスト

エンジンには単体テスト 22 件、プロセス内 SSH サーバーでのテスト 17 件、Docker テストサーバーでのテスト 9 件があります。OpenSSH が読み書きする known_hosts ファイルの双方向の検証も含みます。公開サーバーでの結果は後日別記事で紹介します。

2026 年 11 月 28 日時点では、組み込みエンジンは [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) で一部対応とされています (SSH-001、SSH-013)。自動再接続と証明書ベースのホスト鍵はまだありません。
