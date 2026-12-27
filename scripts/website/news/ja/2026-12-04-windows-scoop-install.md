---
title: Windows で Scoop を使って MyXterm をインストール
slug: windows-scoop-install
publish: 2026-12-04
kind: announcement
summary: MyXterm 独自の Scoop バケットを用意しました。Windows で 2 コマンドでリリース候補版をインストールし、ダウンロードを検証し、更新後もデータを保持します。
source: e53cd93dee50
---

2026 年 12 月 4 日から MyXterm 独自の [Scoop](https://scoop.sh/) バケット [adramelech/scoop-bucket](https://github.com/adramelech/scoop-bucket) が利用できます。Windows ですでに Scoop を使っていれば、PowerShell の 2 コマンドで現在のリリース候補版をインストールできます。

```
scoop bucket add myxterm https://github.com/adramelech/scoop-bucket
scoop install myxterm/myxterm-rc
```

## 追加

- **パッケージ `myxterm-rc`。** [GitHub Releases](https://github.com/adramelech/MyXterm/releases) のポータブル `.zip` を Scoop が展開し、スタートメニューにショートカットを追加します。管理者権限は不要です。リリース候補版はまだコード署名されていません。
- **ダウンロードの検証。** Scoop はファイルをリリースとともに公開された SHA-256 と比較し、不一致なら拒否します。
- **更新後も保持されるデータ。** 設定、セッション、ログ、信頼済み SSH ホストは Scoop の保持フォルダー `~\scoop\persist\myxterm-rc\data` にあり、更新と再インストールを経ても残ります。`scoop uninstall --purge myxterm-rc` はそれらも削除します。保存済みパスワードは常に Windows 資格情報マネージャーにあります。
- **新リリースの自動取得。** バケットは 4 時間ごとに GitHub Releases を確認し、人が操作せずに新しいリリース候補版を取得します。
- **MyXterm が Scoop からのインストールを認識。** 次のリリース候補版以降、この方法でインストールされたコピーは更新チェックで新バージョンを検出しても自分のファイルを置き換えません。代わりに更新ページにコマンド `scoop update myxterm-rc` を表示します。これにより Scoop が記録するバージョンを正しく保ちます。それまでの 0.1.0-rc.5 ではアプリ内でなくそのコマンドで更新してください。

詳細は [Windows ダウンロードページ](/download-windows) と [MyXterm のデータ保存先](https://github.com/adramelech/MyXterm/blob/main/docs/user/DATA_LOCATIONS.md) にあります。

## 修正

この記事では修正はありません。

## 未検証

- バケット独自の [チェック](https://github.com/adramelech/scoop-bucket/actions) で GitHub Actions の `windows-latest` ランナーへのインストールに合格しています。Windows 10 または 11 デスクトップでの手動検証は未実施です。
- MyXterm が Scoop インストールを認識する仕組みはフォルダーレイアウトの自動テストのみで、実際の Scoop インストール内での実行は未検証です。

試した場合は [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) で結果をお聞かせください。
