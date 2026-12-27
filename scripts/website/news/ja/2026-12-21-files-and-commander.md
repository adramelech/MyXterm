---
title: ファイルパネルと 2 パネル Commander
slug: files-and-commander
publish: 2026-12-21
summary: ターミナル自身の接続を使う SFTP、完了前に検証される転送、Total Commander のキー操作を備えた 2 パネル Commander。
source: f5ae291d08c0
---

MyXterm で SSH タブを開くと、横のファイルドックは同じ接続で動作します。再サインインも 2 回目のホスト鍵確認も不要です。この記事では、その仕組みと転送の「完了」の意味を説明します。

## タブ自身の接続を使うファイルパネル

最初の版は 2026 年 11 月 27 日に追加され、システム OpenSSH の制御ソケットを使用しました ([6001002](https://github.com/adramelech/MyXterm/commit/6001002))。11 月 28 日には組み込み SSH エンジンにも対応し、タブの接続上の新規チャネルとして SFTP を開きます ([588d0bf](https://github.com/adramelech/MyXterm/commit/588d0bf))。そのチャネルが失敗すると、ファイルパネルだけがその旨を示し、再接続を提示します。ターミナルは動作し続けます。

ファイルパネルは自動でも開くようになりました。SSH タブのシェルが起動すると、MyXterm は静かに SFTP を試します。Linux または Unix サーバーではホームフォルダーにドックを開きます。SFTP を持たないスイッチ、ルーター、ファイアウォールではエラーを表示せず閉じたままです。手動で開くと「この機器は SFTP 非対応です」と表示します。表示 > 「ファイルを自動的に開く」で無効化できます。

ドックは明示的なホストと識別情報に紐付けられます。プロンプトのテキストから接続先を推測することはありません。

## 転送完了の意味

転送は検証された後にのみ完了として報告します ([b58a6f4](https://github.com/adramelech/MyXterm/commit/b58a6f4)、[f7290fc](https://github.com/adramelech/MyXterm/commit/f7290fc))。

1. データを対象の隣の新しいランダム名の隠し一時ファイルに配置します。既存ファイルには一切書き込みません。
2. サイズと変更時刻を確認します。SHA-256 検証は既定で有効です。同じ接続で `sha256sum` または `shasum` を実行し、パスは標準入力に渡し、コマンドラインには一切配置しません。
3. その後にのみファイルを所定位置に移動します。新しい名前は途中で現れたファイルを上書きできず、置き換え時は旧ファイルのアクセス権を保持します。

対象がすでに存在する場合は、カードにホスト、完全なパス、両側のサイズと日付を表示します。スキップ、名前の変更、新しい方のみ、上書きとバッチ全体の「すべてに適用」を提示します ([101c56d](https://github.com/adramelech/MyXterm/commit/101c56d))。フォルダーは内容ごとコピーし、リンクは一切たどらず、100,000 項目または 64 階層で走査を停止してその旨を表示します ([170bbf8](https://github.com/adramelech/MyXterm/commit/170bbf8))。

## Commander

11 月 28 日にツール > 「Commander で開く」を追加しました ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2))。SSH タブの既存接続を使い、左にこのコンピューター、右にサーバーを表示するタブを開きます。Total Commander と同じキー操作です。Tab でパネル切り替え、F5 でコピー、F6 で移動、F7 でフォルダー作成、F8 で削除、F2 で名前の変更。パネル間でファイルをドラッグすることもできます。

各コピー、移動、削除は両側を特定するカードを表示し、本番環境では 2 回目の入力が必要です。移動時はコピーが検証された後にのみ元ファイルを削除します。ローカルでの削除は macOS 15 以降、Linux では `gio` がインストールされている場合にゴミ箱に移動します。それ以外では完全削除である旨をカードに表示します。ファイルパネルと Commander は 1 つの転送キューを共有し、それぞれ自分のペインから環境を取得します ([01089ff](https://github.com/adramelech/MyXterm/commit/01089ff))。

## 制約

2026 年 11 月 28 日時点では、Windows の SFTP は組み込みエンジンが必要で、Windows や Linux の Commander はまだ目視で確認していません。転送機能は一部対応とされています ([features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) の SFTP-001、SFTP-005、XFER-002)。
