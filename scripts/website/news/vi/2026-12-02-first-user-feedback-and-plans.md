---
title: Người dùng đầu tiên đang thử MyXterm. Họ yêu cầu gì?
slug: first-user-feedback-and-plans
publish: 2026-12-02
kind: announcement
summary: RDP tích hợp mặc định, sao chép khi chọn và biểu tượng Mac đã sửa; đổi mật khẩu, nhãn riêng đang thực hiện. Kết quả thử RC và kế hoạch.
source: 2c99e403bcc2
---

Người ngoài dự án đã bắt đầu dùng bản xem trước và viết cho chúng tôi trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions). Có 6 chủ đề đến ngày 1 và 2 tháng 12, 2026. Cảm ơn bạn. Đây là trạng thái ngày 3 tháng 12.

## Người thử nghiệm yêu cầu gì

| Yêu cầu | Trạng thái |
|---|---|
| Mở phiên RDP trên Mac không cần ứng dụng Microsoft ([#89](https://github.com/adramelech/MyXterm/discussions/89)) | **Đã sửa** trong [#93](https://github.com/adramelech/MyXterm/pull/93) |
| Sao chép khi chọn, như PuTTY ([#90](https://github.com/adramelech/MyXterm/discussions/90)) | **Đã sửa** trong [#95](https://github.com/adramelech/MyXterm/pull/95) |
| Biểu tượng Dock trống trên macOS mới nhất ([#88](https://github.com/adramelech/MyXterm/discussions/88)) | **Đã sửa** trong [#96](https://github.com/adramelech/MyXterm/pull/96) |
| Đổi hoặc quên mật khẩu đã lưu ([#87](https://github.com/adramelech/MyXterm/discussions/87)) | Đang thực hiện |
| Nhãn môi trường riêng bên cạnh PROD ([#86](https://github.com/adramelech/MyXterm/discussions/86)) | Đang thực hiện |
| Plugin Git ([#66](https://github.com/adramelech/MyXterm/discussions/66)) | Đến cùng hệ thống plugin, sau này |

Chúng tôi chỉ ghi "đã sửa" khi pull request được merge.

**RDP.** Một người thử nghiệm được yêu cầu cài Windows App, dù MyXterm có tab RDP riêng. Nay phiên RDP mặc định mở trong tab đó. **Cài đặt → Màn hình từ xa → Phần mềm RDP** chuyển giữa Tích hợp và Ứng dụng hệ thống, mỗi phiên có lựa chọn **Mở trong** riêng. Còn hai giới hạn: phiên qua tunnel SSH vẫn cần ứng dụng hệ thống, VNC vẫn mở trong trình xem hệ thống.

**Sao chép khi chọn** là cài đặt mặc định tắt, có tùy chọn dán bằng nút chuột; dán vào PROD vẫn hỏi trước. **Biểu tượng Mac** nay mang định dạng macOS mới hơn yêu cầu; chúng tôi chưa gặp biểu tượng trống trên macOS 26, nên người báo cáo sẽ xác nhận bản sửa. Cả ba bản sửa vào bản xem trước tiếp theo.

**Đang thực hiện.** **Đổi mật khẩu** và **Quên mật khẩu** đến trình sửa phiên và cửa sổ Thông tin đăng nhập. Nhãn tùy chỉnh (DEV, QA, tên khách hàng) có màu và cờ tùy chọn như production. Cho đến khi có plugin, `git`, `lazygit` và `tig` hoạt động trong mọi tab.

## Kiểm thử ứng viên phát hành phát hiện gì

Bản dựng ứng viên đầu tiên trải qua kiểm thử thủ công độc lập trên macOS, Windows và Linux. Phát hiện vấn đề thật và RC1 sẽ không phát hành với chúng:

- Trên macOS, lưu thông tin đăng nhập có thể làm treo ứng dụng. **Đã sửa** trong [#99](https://github.com/adramelech/MyXterm/pull/99).
- **Ghi nhớ mật khẩu** không luôn hoạt động. Đang thực hiện.
- Một cách dán vào phiên PROD bỏ qua bảo vệ thao tác dán. Đang thực hiện.
- Gói Linux portable gặp sự cố khi khởi chạy. **Đã sửa** trong [#107](https://github.com/adramelech/MyXterm/pull/107).
- Tab RDP không luôn vẽ lại sau đổi kích thước. Đang thực hiện.
- Hộp thoại PROD không thể dùng hoàn toàn bằng bàn phím. **Đã sửa** trong [#104](https://github.com/adramelech/MyXterm/pull/104).

## Tệp tải Mac có chữ ký: đang thực hiện

MyXterm nay có tài khoản Apple Developer và chứng chỉ Developer ID. Ký và công chứng trong CI đã merge ([#98](https://github.com/adramelech/MyXterm/pull/98)), nhưng chưa kiểm tra bản dựng có chữ ký. Từ bản tiếp theo, tệp tải Mac được ký bằng Developer ID và Apple công chứng, nên mở không có cảnh báo "damaged" hay "unidentified developer". Chúng tôi sẽ không dùng Mac App Store: sandbox của nó chặn shell, ssh-agent, cổng serial và `~/.ssh`. Thay vào đó lên kế hoạch Homebrew.

## Tiếp theo là gì và khi nào

Tất cả đều **đã lên kế hoạch**. Ngày tháng chỉ là ước tính và có thể thay đổi.

| Khi nào (ước tính) | Nội dung |
|---|---|
| Tháng 12, 2026 | **RC1**, sau các bản sửa còn lại bên trên. |
| Tháng 12, 2026 hoặc tháng 1, 2027 | **RC2**, để kiểm thử thông báo cập nhật có chữ ký trong ứng dụng. Khóa ký cập nhật của chủ sở hữu đã tích hợp ([#94](https://github.com/adramelech/MyXterm/pull/94)), nên RC1 có thể được thông báo có RC2. |
| Quý 1 2027 | Microsoft Store; Homebrew cho macOS. |
| 2027 | Hệ thống plugin (và Git cùng nó), màn hình kho bảo mật, VNC tích hợp. |

[Lộ trình](/roadmap) có cùng kế hoạch.

## Hãy cho chúng tôi biết còn thiếu gì

Đã thử bản xem trước? Cho chúng tôi biết có gì hỏng hoặc thiếu trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions). Vui lòng che tên và địa chỉ máy chủ trong ảnh chụp màn hình.
