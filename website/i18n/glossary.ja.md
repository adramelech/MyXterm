# Japanese (ja) glossary

Status: machine draft. Not reviewed by a native speaker. Vocabulary follows what Japanese
administrators meet in Windows / Microsoft, Windows Terminal, PuTTY, Tera Term, RLogin and VS Code in Japanese; it was
written from the translator's knowledge of those products, without opening them for this draft.

## Conventions

- **Tone:** です・ます in sentences. Buttons, menu items, headings and field labels are short noun forms or the plain
  dictionary form (保存, 削除, 閉じる, 開く), never ます形. Instructions: 「…してください」.
- **Punctuation:** 、。 in Japanese sentences; ？！ full-width. Colons, parentheses and slashes are half-width `: ( ) /`,
  a colon is followed by a space. Quoted UI names and quoted values are in 「」, 『』 inside them.
- **Ellipsis:** one character `…`, no space before it ("接続中…").
- **Width:** Latin letters and digits are always half-width. Katakana is always full-width.
- **Spacing:** one half-width space between Japanese text (kana, kanji) and a Latin letter, digit or `{placeholder}`, in
  both directions ("SSH 鍵", "{n} 件", "この Mac"). No space next to 、。「」？！ or a full-width mark. No space inside a
  Japanese or katakana compound (ホスト鍵, チームフォルダー). Keyword lists are not spaced by this rule.
- **Long vowel:** current Microsoft spelling: サーバー, ユーザー, フォルダー, コンピューター, プロバイダー.
- **Keys:** key names stay as printed (`Ctrl`, `Shift`, `Alt`, `Enter`, `Esc`, `Tab`, `F2`); no 「キー」 is added
  unless the sentence needs it.
- **鍵 and キー:** 鍵 is a cryptographic key (SSH 鍵, 秘密鍵, ホスト鍵). キー is a keyboard key only.
- **Never translated:** MyXterm, product and protocol names, PROD / STG / LAB / ADMIN / LOCAL / LEGACY / LAN / TELNET,
  `{placeholders}`, file names, paths, commands and option names.
- **Keyword lists** ("... search words"): Japanese words and the useful English words, separated by ASCII commas.
- **Safety text:** exactly the meaning of the English: every object, every condition and every "not" is kept.

## Terms

| English | Japanese | Note |
|---|---|---|
| session | セッション | |
| saved session | 保存済みセッション | |
| host | ホスト | |
| hostname | ホスト名 | |
| server | サーバー | |
| device | デバイス | network gear: 機器 |
| tab | タブ | |
| pane | ペイン | |
| panel | パネル | ファイルパネル |
| split | 分割 | 右に分割, 下に分割 |
| window | ウィンドウ | |
| sidebar | サイドバー | |
| workspace | ワークスペース | |
| layout | レイアウト | |
| profile | プロファイル | |
| folder | フォルダー | |
| directory | ディレクトリ | path on a server |
| terminal | ターミナル | |
| shell | シェル | |
| command line | コマンドライン | |
| command palette | コマンドパレット | |
| scrollback | スクロールバック | |
| tunnel | トンネル | |
| port forwarding / forward | ポート転送 / 転送 | ポートフォワーディング as a search word |
| local / remote / dynamic forward | ローカル転送 / リモート転送 / ダイナミック転送 | |
| listen / listener | 待ち受け / リスナー | |
| loopback | ループバック | |
| bind address | バインドアドレス | |
| jump host | 踏み台ホスト | ProxyJump stays |
| gateway | ゲートウェイ | |
| proxy | プロキシ | |
| host key | ホスト鍵 | |
| fingerprint | フィンガープリント | |
| key | 鍵 | SSH 鍵 |
| private / public key | 秘密鍵 / 公開鍵 | |
| passphrase | パスフレーズ | |
| password | パスワード | |
| master password | マスターパスワード | |
| credential | 資格情報 | |
| sign in / sign-in | サインイン | 認証 for authentication |
| authentication | 認証 | |
| one-time code | ワンタイムコード | |
| vault | 保管庫 | as in Bitwarden |
| keychain | キーチェーン | |
| certificate | 証明書 | |
| encryption | 暗号化 | |
| trust | 信頼 | |
| allow / deny | 許可 / 拒否 | |
| approve / approval | 承認 | |
| connect / connection | 接続 | |
| disconnect | 切断 | |
| reconnect | 再接続 | |
| timeout | タイムアウト | |
| keep-alive | キープアライブ | |
| file | ファイル | |
| transfer | 転送 | file transfer: ファイル転送 |
| transfer queue | 転送キュー | |
| upload / download | アップロード / ダウンロード | |
| overwrite | 上書き | |
| resume | 再開 | |
| permissions | アクセス権 | Unix mode: パーミッション |
| owner / group | 所有者 / グループ | |
| symbolic link | シンボリックリンク | |
| snippet | スニペット | |
| macro | マクロ | |
| broadcast | 一斉送信 | |
| recording | 記録 | session recording |
| log | ログ | |
| history | 履歴 | |
| search | 検索 | |
| filter | フィルター | |
| settings | 設定 | |
| preferences / option | オプション | |
| theme | テーマ | |
| font | フォント | |
| keyboard shortcut | キーボードショートカット | |
| clipboard | クリップボード | |
| selection | 選択範囲 | |
| copy / paste | コピー / 貼り付け | |
| save | 保存 | button |
| cancel | キャンセル | button |
| delete | 削除 | button |
| remove | 削除 / 除去 | 削除 from a list; 解除 for a binding |
| close | 閉じる | button |
| open | 開く | button |
| rename | 名前の変更 | button |
| skip | スキップ | button |
| OK | OK | |
| retry / try again | 再試行 / もう一度試す | |
| dismiss | 閉じる | |
| browse | 参照 | |
| undo | 元に戻す | |
| apply | 適用 | |
| import / export | インポート / エクスポート | |
| sync | 同期 | |
| update | 更新 | app update: アップデート is not used |
| release notes | リリースノート | |
| offline mode | オフラインモード | |
| policy | ポリシー | |
| portable | ポータブル版 | |
| AI agent | AI エージェント | |
| grant | 権限付与 | agent access |
| identity strip | 識別バー | the strip naming host and user |
| plate / badge | バッジ | |
| environment label | 環境ラベル | |
| team folder | チームフォルダー | |
| container | コンテナー | Microsoft spelling |
| pod | Pod | |
| monitoring | モニタリング | |
| load / memory / disk | 負荷 / メモリ / ディスク | |
| network tools | ネットワークツール | |
| scanner | スキャナー | |
| packet capture | パケットキャプチャ | |
| serial port | シリアルポート | |
| baud rate | ボーレート | |
| break signal | ブレーク信号 | BREAK stays when written so |
| wake | 起動 | Wake-on-LAN stays |
