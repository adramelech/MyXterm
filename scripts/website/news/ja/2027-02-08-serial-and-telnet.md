---
title: ネットワーク機器のシリアルコンソールと Telnet
slug: serial-and-telnet
publish: 2027-02-08
summary: ポート検出、ベンダー別プリセット、BREAK 送信に対応するシリアルセッションと、識別バーに暗号化なしと常に表示する Telnet クライアント。
source: 1bc9142df50c
---

すべての機器が SSH に対応しているわけではありません。帯域外管理コンソール、開封直後のスイッチ、ラボ機器には今もシリアルケーブルや Telnet が必要です。2026 年 11 月 27 日、両セッションタイプを MyXterm に追加しました ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796))。

## シリアル

セッションを作成し、シリアルのタイルを選ぶと、エディターに検出済みポートが表示されます。USB アダプターではベンダー ID、製品 ID、製品名も表示します。更新すると再検出します。macOS では発信接続向けの `/dev/cu.*` デバイスのみを一覧表示します。

回線の設定:

- ボーレート 9600～115200、またはカスタム値
- データビット、パリティ、ストップビット
- フロー制御: なし、RTS/CTS、XON/XOFF

Cisco、Juniper、Arista、FortiGate のコンソール用プリセット (9600 8N1) にそれぞれベンダーのドキュメントへのリンクがあり、BREAK の長さ (既定 250 ms) も設定できます。ROMMON やブートローダーが必要なときに、識別バーの BREAK を送信、または ⌘⌥B (Windows と Linux は Ctrl+Shift+Alt+B) を使えます。

ポート使用中、アクセス権不足 (Linux ではメッセージで `dialout` グループを案内)、アダプター抜線などのエラーはハングせず、明確な DISCONNECTED 状態で終了します。Unix の読み取り側はタイマーなしで `poll(2)` で待機するため、アイドル状態のコンソールが定期的に CPU を起こすことはありません。

## Telnet

Telnet セッションはホストとポート (既定 23) を指定し、通常のオプションである suppress go-ahead、echo、ターミナルタイプ、ウィンドウサイズ、binary をネゴシエーションします。エンジンはネゴシエーションがループしないよう実装されています。全 Telnet ペインの識別バーには TELNET · 暗号化なしと表示し、ツリーのツールチップには「Telnet · 暗号化されていません」と文字で表示します。

両タイプは他のセッションと同じターミナルエンジン ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)) 上で実行します。固定バッファー 1 つの読み取りスレッド、上限付き書き込みキュー、UI スレッド外での接続を使用します。回線切断時はペイン内に再接続バーが表示され ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5))、セッションログも機能します。

## 何を使って検証したか

シリアルコードは疑似ターミナルペアで入力、出力、終了、抜線、BREAK をテストしました。実際の USB ハードウェアでは**未検証**であり、回線設定の読み戻し、BREAK の受信、Windows と Linux での実行も未検証です。Windows ではタイマーなしで待機せず、500 ms ごとに読み取り側を起こします。

Telnet クライアントは 11 月 28 日に 6 つの公開 Telnet サービスで検証し、ネゴシエーションの不具合 1 件を発見して修正しました。次の記事で詳しく紹介します。以上は 2026 年 11 月 28 日時点の状況で、実際の Cisco や Juniper 機器、コンソールサーバーでの検証前です。現在の状況は [機能ページ](/features) を参照してください。ステータス: [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) の SER-001 と PROTO-001。
