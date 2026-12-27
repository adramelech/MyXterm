---
title: Menu tab, liên kết terminal, ZMODEM và nhật ký theo phiên
slug: tab-menu-terminal-links-and-zmodem
publish: 2026-12-01
kind: announcement
summary: Menu tab có Ngắt kết nối, liên kết terminal hiển thị địa chỉ thật, ZMODEM, nhật ký theo phiên, ghi nhớ mật khẩu SSH và sửa known_hosts.
source: c2866611fc79
---

Tất cả được bổ sung vào main ngày 1 tháng 12, 2026. Tính năng mới là những phần đầu, đánh dấu một phần. Tất cả nằm trong [bản xem trước f1fe4e2 ngày 1 tháng 12](https://github.com/adramelech/MyXterm/releases/tag/preview-f1fe4e2).

## Bổ sung

### Menu trên mọi tab

Nhấp phải tab hoặc nhấn Shift+F10 trên tab ([#57](https://github.com/adramelech/MyXterm/pull/57)):

- **Nhân bản**, **Đổi tên** (⌘⇧R trên macOS, Ctrl+Shift+F2 ở nơi khác), **Sửa phiên**, **Mở Tệp**, **Chia phải**, **Sao chép lệnh SSH**.
- **Ngắt kết nối** kết thúc kết nối nhưng giữ tab và đầu ra. Chỉ R hoặc nút Kết nối lại mới kết nối lại.
- **Đóng các tab khác**, hoặc tab bên trái hay phải. Máy chủ PROD luôn được nêu tên.
- Kéo tab để sắp xếp lại hoặc dùng Di chuyển tab sang trái và phải.

### Liên kết terminal và dấu lệnh

Liên kết OSC 8 (`ls --hyperlink`, `gcc`, `git`) hiển thị địa chỉ thật trước khi mở gì ([#53](https://github.com/adramelech/MyXterm/pull/53)). Liên kết web mở bằng ⌘+nhấp hoặc Ctrl+nhấp; liên kết ssh, mailto và rdp hỏi trước; liên kết javascript và data không bao giờ mở. Với dấu OSC 133 từ shell, bạn có thể nhảy giữa dấu nhắc, có dấu trên lệnh thất bại và **Sao chép đầu ra lệnh cuối** ([thiết lập shell](https://github.com/adramelech/MyXterm/blob/main/docs/user/LINKS_AND_PROMPTS.md)).

### Ghi nhật ký, ZMODEM và mật khẩu

- Trình sửa phiên có tab **Ghi nhật ký**: ghi tự động hoặc không bao giờ, thư mục, tên tệp với xem trước trực tiếp, nối thêm hoặc tệp mới, văn bản thuần hoặc byte thô, dấu thời gian. Nội dung nhập không bao giờ được ghi. **Chỉnh sửa → Lưu đầu ra vào tệp** hoặc **dưới dạng HTML** lưu lịch sử cuộn ([#58](https://github.com/adramelech/MyXterm/pull/58)).
- Chạy `sz` hoặc `rz` trên máy chủ, switch hoặc console serial, khung đề nghị nhận hoặc gửi tệp qua chính terminal ([#60](https://github.com/adramelech/MyXterm/pull/60)). Tệp nhận không bao giờ thay tệp hiện có.
- Với ssh hệ thống mặc định trên macOS và Linux, câu hỏi mật khẩu hiển thị thẻ có **Ghi nhớ mật khẩu này**, mặc định không bao giờ đánh dấu ([#25](https://github.com/adramelech/MyXterm/pull/25)). Như MobaXterm, phiên đã lưu sau đó tự đăng nhập, nhưng chỉ đến máy chủ đã có trong known_hosts.

### X11 và website

- X11 dùng XQuartz đang chạy ngay sau khi cài, không cần đăng xuất, và đề nghị **Khởi chạy XQuartz**. Ghi chú khung không còn che terminal ([#62](https://github.com/adramelech/MyXterm/pull/62)).
- Website có [Bài viết](/articles/), hướng dẫn dưới [Tài liệu](/docs/guides/) và trang [So sánh](/alternatives) với 12 công cụ, gồm mRemoteNG, Remmina, WindTerm và electerm ([#64](https://github.com/adramelech/MyXterm/pull/64), [#68](https://github.com/adramelech/MyXterm/pull/68)). Tên menu ngôn ngữ nay chứa văn bản hiển thị, điều Lighthouse từng cảnh báo ([#65](https://github.com/adramelech/MyXterm/pull/65)).

## Đã sửa

- **Windows: kết nối mở khi MyXterm lưu known_hosts có thể thất bại.** Trình ghi nay khóa tệp riêng và hoán đổi known_hosts mới trong một bước; known_hosts không đọc được dừng kết nối thay vì tính là "không có máy chủ đã biết" ([#67](https://github.com/adramelech/MyXterm/pull/67)). CI Windows phát hiện lỗi.
- Trình sửa phiên cuộn được trở lại, trường văn bản nhận nhấp ở mọi vị trí trong ô và "Sửa phiên đã chọn" của bảng lệnh hoạt động ([#57](https://github.com/adramelech/MyXterm/pull/57)).
- Đầu ra đã lưu không bao giờ chứa dấu lệnh ẩn ([03be1dc](https://github.com/adramelech/MyXterm/commit/03be1dc)).

## Chưa kiểm thử

Đã thấy trên màn hình macOS: liên kết terminal, menu tab, Đổi tên và Ngắt kết nối từ menu, đóng tab bên trái hoặc phải. Chưa thấy trên màn hình: kéo tab, ⌘⇧R, tab Ghi nhật ký, Lưu đầu ra, thanh ghi chú X11, thẻ ZMODEM và thẻ ghi nhớ mật khẩu. Chưa kiểm thử: desktop Windows và Linux, ZMODEM qua Telnet thật, Ngắt kết nối với máy chủ thật, mật khẩu ghi nhớ bằng ssh hệ thống Windows (không đổi, vẫn hỏi trong terminal).

Đã thử? Cho chúng tôi biết những gì hoạt động trong một [issue](https://github.com/adramelech/MyXterm/issues).
