---
title: Những gì sẽ có trong MyXterm 0.1.6
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: Kế hoạch MyXterm 0.1.6: nhập MobaXterm kèm mật khẩu, giám sát máy chủ, mã dùng một lần, hàng đợi truyền, xem trước tệp và hơn nữa.
source: af5229f90db6
---

*Bản phát hành này được công bố ngày 27 tháng 12, 2026 dưới tên [MyXterm 1.0.0](/docs/changelog#v1.0.0). Kế hoạch bên dưới được giữ nguyên như lúc viết.*

Đây là kế hoạch MyXterm 0.1.6, bản phát hành sau 0.1.5. **Mọi thứ bên dưới đều là kế hoạch, chưa hoàn tất.** Thứ tự có thể thay đổi, các mục nhỏ hơn có thể lùi sang 0.1.7.

## Đã merge cho 0.1.6

- Bản portable Windows lại có thể tự cập nhật ([#435](https://github.com/adramelech/MyXterm/issues/435)). Trình cập nhật trong ứng dụng đã được sửa.
- Website nay cung cấp bản sao có chữ ký của siêu dữ liệu cập nhật, nên kiểm tra cập nhật vẫn hoạt động khi GitHub chậm hoặc bị chặn.

## Kế hoạch cho 0.1.6

1. **Nhập MobaXterm kèm mật khẩu đã lưu và đường dẫn khóa.** Tính năng tùy chọn. Bạn nhập mật khẩu chính MobaXterm, mật khẩu đi thẳng vào kho khóa hệ điều hành và không có gì đã giải mã được ghi vào đĩa.
2. **Giám sát máy chủ** cho phiên SSH: CPU, bộ nhớ, đĩa, mạng và tiến trình đứng đầu. Chỉ đọc và chỉ thăm dò khi khung mở.
3. **Mã dùng một lần (TOTP và HOTP)** lưu trong kho khóa hệ điều hành, hỗ trợ nhập QR. Mã chỉ được điền cho máy chủ mà mã gắn với.
4. **Hàng đợi truyền tệp** có tạm dừng, tiếp tục và thử lại.
5. **Xem trước tệp từ xa** mà không tải xuống: văn bản, JSON, CSV và hình ảnh.
6. **Dấu thời gian** cạnh dòng terminal; nhấp địa chỉ IP hoặc host:port sẽ mở phiên.
7. **Ảnh nền và độ trong suốt** cho terminal. Mặc định tắt. Dải nhận diện máy chủ và dấu PROD luôn không trong suốt.
8. **Nhập từ Xshell và WindTerm.**
9. **Xuất mã hóa mọi cài đặt** vào một tệp. Không chứa mật khẩu trừ khi đánh dấu "bao gồm bí mật"; khi đánh dấu, chúng nằm trong tệp mã hóa.
10. **Thanh bên phiên:** kéo đổi kích thước (ghi nhớ chiều rộng), sắp xếp thư mục thủ công và tiêu đề mục riêng ([#448](https://github.com/adramelech/MyXterm/issues/448)).
11. **Bản dựng Windows trên ARM64** và bản Linux cho hệ thống cũ hơn (glibc 2.31, Ubuntu 20.04).
12. Sửa VNC cho TurboVNC ([#445](https://github.com/adramelech/MyXterm/issues/445), [#422](https://github.com/adramelech/MyXterm/issues/422)) và sửa lỗi nhỏ được báo trên GitHub.

## Sau này, trong 0.1.7

Khung Docker, đồng bộ mã hóa tới WebDAV hoặc S3 của bạn, khóa ứng dụng, biểu tượng khay và ghi chú theo phiên.

[Lộ trình](/roadmap#planned-0-1-6) có cùng danh sách. Thiếu gì hoặc phát hiện lỗi? Bắt đầu thảo luận trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [mở issue](https://github.com/adramelech/MyXterm/issues). Chúng tôi thường sửa trong vài giờ, tối đa vài ngày.
