---
title: MyXterm 0.1.0 ứng viên phát hành 1 đã ra mắt
slug: release-candidate-1
publish: 2026-12-03
kind: announcement
summary: Ứng viên phát hành đầu tiên, v0.1.0-rc.1: ứng dụng Mac có chữ ký và công chứng, gói Windows và Linux, cùng mọi thứ bổ sung từ 1 tháng 12.
source: c9dbda3c0002
---

[MyXterm v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1) công bố trên GitHub ngày 3 tháng 12, 2026. Ứng viên phát hành là bản dựng chúng tôi sẽ phát hành thành 0.1.0 nếu kiểm thử không phát hiện gì nghiêm trọng. Đây vẫn là bản phát hành sớm: chưa có bản ổn định.

## Tải xuống

| Hệ thống | Tệp |
|---|---|
| macOS (Apple silicon) | `.dmg`, `.zip`, hoặc `brew install --cask adramelech/tap/myxterm@rc` |
| Windows (x64) | `.msi`, `.zip` portable |
| Linux (x64) | `.deb`, `.rpm`, AppImage, `.tar.gz` |

Ứng dụng Mac được ký bằng Developer ID của chúng tôi và Apple công chứng ([tin tức](/news/mac-signed-and-notarized)). Tệp Windows và Linux chưa ký mã, nên Windows SmartScreen cảnh báo: **More info**, rồi **Run anyway**. Kiểm tra từng tệp với `SHA256SUMS`. Bản phát hành cũng mang gói Microsoft Store (`.msix`) để gửi Store; MyXterm chưa có trên Store. Phiên đã lưu, cài đặt và mục kho khóa được chuyển từ các bản xem trước.

## Bổ sung từ các bài trước

- **Workspace:** lưu tab, khung chia và tiêu đề theo tên rồi mở lại dưới dạng tab chưa kết nối, chỉ kết nối khi yêu cầu. Tùy chọn: khôi phục phiên cuối khi khởi chạy, và mở cả thư mục hoặc vùng chọn cùng lúc ([#70](https://github.com/adramelech/MyXterm/pull/70)).
- **RDP trong tab:** tích hợp mặc định, nên Mac không cần ứng dụng Microsoft ([#93](https://github.com/adramelech/MyXterm/pull/93)); máy chủ không có NLA như xrdp và chuỗi xử lý đồ họa GNOME ([#28](https://github.com/adramelech/MyXterm/pull/28)); sao chép và dán văn bản, tệp ([#74](https://github.com/adramelech/MyXterm/pull/74)).
- **Sao chép khi chọn** và dán bằng nút chuột, cả hai mặc định tắt ([#95](https://github.com/adramelech/MyXterm/pull/95)).
- **Báo cáo sự cố** ở lại trên máy tính, kèm ghi chú khi khởi động tiếp theo. Không gửi gì đi đâu ([#83](https://github.com/adramelech/MyXterm/pull/83)).
- **Thông báo cập nhật có chữ ký:** khóa ký cập nhật được tích hợp, siêu dữ liệu cập nhật RC1 có chữ ký, nên RC1 có thể được thông báo bản tiếp theo ([#94](https://github.com/adramelech/MyXterm/pull/94)).
- Biểu tượng **Trail** trong Dock, Finder, menu Start và trình khởi chạy Linux ([#96](https://github.com/adramelech/MyXterm/pull/96), [#108](https://github.com/adramelech/MyXterm/pull/108)).
- **Bên trong:** mô hình mối đe dọa toàn ứng dụng ([#92](https://github.com/adramelech/MyXterm/pull/92)), và kiểm thử fuzz bộ phân tích terminal, ZMODEM trong mọi lần chạy CI, phát hiện một lỗi tên tệp ([#85](https://github.com/adramelech/MyXterm/pull/85), [#91](https://github.com/adramelech/MyXterm/pull/91)).

## Đã sửa

- **Kiểm soát luồng SSH.** Bộ máy tích hợp đóng kênh khi máy chủ nhanh vượt khả năng tab bận. Nay máy chủ chờ thay thế ([#80](https://github.com/adramelech/MyXterm/pull/80)). Kiểm tra cụm mật khẩu không còn làm dừng tab khác ([#75](https://github.com/adramelech/MyXterm/pull/75)).
- **Tệp đã lưu chịu được sự cố giữa lúc lưu**, tệp cài đặt hỏng được giữ riêng thay vì mất ([#73](https://github.com/adramelech/MyXterm/pull/73)).
- Lưu thông tin đăng nhập có thể làm treo cửa sổ trên macOS ([#99](https://github.com/adramelech/MyXterm/pull/99)).
- Hộp thoại PROD có thể dùng hoàn toàn bằng bàn phím ([#104](https://github.com/adramelech/MyXterm/pull/104)).
- Gói Linux portable gặp sự cố khi khởi chạy ([#107](https://github.com/adramelech/MyXterm/pull/107)).
- Hai phiên RDP tới một máy chủ trên cổng khác nhau nay mở tab riêng ([#100](https://github.com/adramelech/MyXterm/pull/100)).

## Vấn đề đã biết trong RC1

Nhãn môi trường tùy chỉnh, đổi hoặc quên mật khẩu đã lưu, cùng sửa bảo vệ dán PROD, đổi kích thước RDP, tệp bảng nhớ tạm RDP lớn và tên người dùng RDP có khoảng trắng được bổ sung sau RC1. Có trong bản xem trước mới nhất và sẽ nằm trong RC2. [Bài tiếp theo](/news/since-rc1-labels-and-password-changes) trình bày chúng.

## Chưa kiểm thử

- Tệp RC1 trên Windows và Linux thủ công: hiện CI cài và khởi chạy; đợt kiểm thử thực hành dùng bản dựng trước RC1.
- Lệnh `brew install` trên Mac sạch.
- Thông báo cập nhật từ RC1 lên bản mới hơn: cần RC2.

Phát hiện vấn đề? Cho chúng tôi biết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
