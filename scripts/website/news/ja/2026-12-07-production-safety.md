---
title: 本番環境の安全性: どのホストに接続中かを知る
slug: production-safety
publish: 2026-12-07
summary: MyXterm の本番環境表示: 全ペインの識別バー、文字での PROD 表示、「PROD に接続」のヒント、Enter だけでは通過できない確認。
image: assets/crops/hosts-detail.png
image_alt: MyXterm のホストページ。ユーザー、アドレス、PROD または STG タグ付きの保存済みセッションカード。
image_full: assets/shots1120/hosts-dark.png
image_caption: PROD と STG と記されたホストカード。合成デモデータ。
source: 877ee61b6e49
---

ターミナルの事故の多くは特殊なものではありません。正しいコマンドを間違ったウィンドウに入力してしまいます。MyXterm は「これはどのホストか、本番環境なのか」を、色だけに頼らずインターフェースのあらゆる場所で答えるべき質問として扱います。以下のほとんどは 2026 年 11 月 27 日と 28 日に追加しました。

## 識別バー

全ターミナルペインには非表示にできない識別バーがあります。11 月 28 日以降、塗りつぶした環境バッジ (PROD、STG、LAB、または独自ラベル) とその色の帯が先頭にあり、その後にホストとホップが続きます ([c281596](https://github.com/adramelech/MyXterm/commit/c281596))。12 月 3 日以降、色付きの独自ラベルを定義でき、本番環境扱いのラベルにはすべての PROD 保護が適用されます ([#105](https://github.com/adramelech/MyXterm/pull/105))。分割タブでは各ペインが専用バーを持ちます。タブ自体には含まれるペインの最も厳しい環境が表示されるため、本番ペインが 1 つあれば本番環境と表示されます。

Telnet セッションは暗号化されていないと示す警告バッジを維持します。

## 選択と接続は別

- ホストページで 1 回クリックするとカードを選択します。ダブルクリックまたは Enter で接続します ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13))。
- 本番ホストを選択するとステータスバーに識別情報と赤い **↩ PROD に接続** のヒントを文字で表示します ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239))。
- コマンドパレットはフィルター結果がちょうど 1 件の保存済みホストの場合にのみ事前選択し、本番ホストは一切事前選択しません。Enter で本番に接続する場合、フッターに「PROD に接続」と表示します ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)、[b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)、[#106](https://github.com/adramelech/MyXterm/pull/106))。

## Enter だけでは通過できない確認

本番環境の確認カードには Enter の既定操作がなく、反射的に Enter を押しても何も起きません。Tab で全ボタンに移動でき、Enter でフォーカスされたボタンのみを押します ([#104](https://github.com/adramelech/MyXterm/pull/104))。ほとんどのカードは危険なボタンを 2 回押す必要もあります。このルールは次の事項に適用されます。

- 接続中のセッションを含むタブやペインを閉じる ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5))
- ファイルパネルの上書き、削除、アクセス権変更 ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b))
- 2 パネル Commander のコピー、移動、削除 ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2))
- 切断された本番ペインの再接続。Enter では何も起きず、R または再接続を 2 回押す必要があります ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)、[#104](https://github.com/adramelech/MyXterm/pull/104)、[#124](https://github.com/adramelech/MyXterm/pull/124))
- 本番セッションでの新しいホスト鍵の信頼 ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5))
- PROD と記された RDP または VNC セッションを開く ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9))
- 本番ペインへの貼り付け: 改行でコマンドが実行されるため、改行を含む貼り付けはすべて事前に確認します ([#102](https://github.com/adramelech/MyXterm/pull/102))。

一部の操作は既定で本番環境を除外します。マルチ入力 (タブ内の全ペインに一度に入力) は明示的な 2 回目のクリックで含めるまで PROD ペインをスキップします ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b))。トンネルは経由ホストを自動選択せず、PROD ホスト経由で自動起動することは一切ありません ([737b696](https://github.com/adramelech/MyXterm/commit/737b696)、[387de43](https://github.com/adramelech/MyXterm/commit/387de43))。本番セッションを含むフォルダーの「すべて開く」は事前に確認します ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b))。

本番セッションの一部の編集は正確な変更を表示し、2 回目の保存が必要です。接続先の変更 (ホスト、ユーザー、ポート、踏み台ホスト、鍵、資格情報)、エージェント転送の有効化、環境の格下げです ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b))。

## ルールの記載場所

ルールは全機能が従うべき UI 仕様の本番環境安全性セクション ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)) に基づきます。2026 年 11 月 28 日時点では、たとえば本番ペインのログ記録を強制するポリシーファイルはまだありません。計画中です。
