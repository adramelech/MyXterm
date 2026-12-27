---
title: MyXterm 0.1.1: thanh cuộn cho terminal
slug: myxterm-0-1-1-terminal-scrollbar
publish: 2026-12-07
kind: announcement
summary: MyXterm 0.1.1 thêm thanh cuộn terminal và cuộn bằng Shift+PgUp / Shift+PgDn, sau báo cáo đầu ra dài không có thanh cuộn.
source: 356fec8ec573
---

[MyXterm v0.1.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.1) đã phát hành trên GitHub. Đây là bản cập nhật nhỏ cho [0.1.0](/news/myxterm-0-1-0): terminal nay có thanh cuộn, tab mới trên Windows không còn bắt đầu với lịch sử trống và nút trượt thanh cuộn đi theo thao tác kéo giữ. Cảm ơn người dùng [báo thiếu thanh cuộn trong issue #175](https://github.com/adramelech/MyXterm/issues/175): khi đầu ra dài hơn một màn hình, không có gì cho biết vị trí hoặc để kéo.

## Bổ sung

- **Thanh cuộn trên mép phải terminal.** Lớp phủ mảnh vẽ trên đầu ra, nên terminal giữ kích thước và số cột. Xuất hiện khi cuộn, khi màn hình đang xem lịch sử và khi trỏ vào thanh, rồi ẩn sau khoảng một giây.
- **Kéo thanh cuộn** để di chuyển qua lịch sử cuộn, hoặc **nhấp rãnh thanh** để di chuyển một trang.
- **Shift+PgUp và Shift+PgDn** di chuyển một trang qua lịch sử cuộn trên mọi hệ điều hành. Trong chương trình toàn màn hình như vim, less và htop, phím được gửi đến chương trình và không vẽ thanh cuộn. Shift+Home và Shift+End cố ý không gán vì trình sửa dòng PowerShell dùng chúng.
- **Gói Mac Intel** nay đến từ chính quy trình phát hành, cạnh gói Apple silicon. Bản 0.1.0 đã có gói này, bổ sung sau tag từ cùng mã nguồn.

## Đã sửa

- Đầu ra dài hơn một màn hình không có thanh cuộn hay cách cuộn lại bằng bàn phím ([#175](https://github.com/adramelech/MyXterm/issues/175)).
- Tab cục bộ mới trên Windows từng hiển thị thanh cuộn hết chiều cao trước khi chạy gì, vì terminal giữ một hàng trống trong lịch sử khi console xóa màn hình trống lúc bắt đầu. Lịch sử chỉ có hàng trống mà không chương trình nào ghi nay bị bỏ, nên tab mới không có lịch sử trên mọi hệ điều hành (BUG-093).
- Kéo nút trượt thanh cuộn không có tác dụng khi chuyển động con trỏ được báo mà không giữ nút (đầu vào từ phiên màn hình từ xa và công cụ tự động hóa) vì chuyển động đầu tiên kết thúc thao tác kéo. Nút trượt hiện theo con trỏ đến khi nhả nút (BUG-094).

Không có thay đổi khác cho người dùng: các commit khác từ 0.1.0 là kiểm thử, CI và website. [Ghi chú phát hành](/docs/changelog#v0.1.1) có mục này và [giới hạn đã biết của 0.1.0](/docs/changelog#v0.1.0-limitations) vẫn áp dụng.

## Chưa kiểm thử

- Thanh cuộn và Shift+PgUp / Shift+PgDn thủ công trên mọi hệ điều hành. Hiện chỉ có kiểm thử tự động.
- Kéo nút trượt thủ công trên bất kỳ hệ điều hành nào. Có kiểm thử tự động.
- Bản sửa tab mới thủ công trên Windows. Có kiểm thử tự động, gồm console Windows thật trong CI.
- Gói Mac Intel trên Mac Intel. Mới chỉ khởi chạy trong CI.

## Cập nhật

Lấy 0.1.1 từ [trang tải xuống](/download). Miễn phí, mã nguồn mở, không tài khoản và không thu thập dữ liệu từ xa. Kiểm tra từng tệp tải xuống với `SHA256SUMS` ([cách làm](/articles/is-myxterm-safe-to-install)).

Còn thiếu gì trong terminal? Bắt đầu thảo luận trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [mở issue](https://github.com/adramelech/MyXterm/issues). Chúng tôi thường trả lời trong vài giờ, tối đa vài ngày, và bản sửa như thế này có thể đến ngay ngày đó. Kế hoạch tiếp theo nằm trên [lộ trình](/roadmap): tab VNC tích hợp được lên kế hoạch cho bản tiếp theo.
