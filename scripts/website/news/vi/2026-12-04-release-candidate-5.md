---
title: MyXterm 0.1.0-rc.5: phím tắt Shift trên Windows và Linux, lệnh nguyên vẹn trong nhật ký và tìm RC tiếp theo
slug: release-candidate-5
publish: 2026-12-04
kind: announcement
summary: RC5 sửa phím tắt Shift trên Windows và Linux, lệnh dài trong nhật ký văn bản thuần và kiểm tra cập nhật. RC1 đến RC4 cần tải RC5 một lần.
source: 45a379546f85
---

[MyXterm v0.1.0-rc.5](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.5) công bố trên GitHub ngày 4 tháng 12, 2026. Bản này sửa những gì kiểm thử [RC4](/news/release-candidate-4) trên Linux phát hiện: phím tắt, nhật ký phiên văn bản thuần và kiểm tra cập nhật. Đây vẫn là bản phát hành sớm; chưa có bản ổn định.

## Đang dùng RC1 đến RC4? Tải RC5 thủ công một lần

Với cài đặt mặc định, RC1 đến RC4 không được báo có RC5: mọi bản MyXterm đến nay là bản phát hành sớm, và chúng chỉ tìm bản phát hành sớm khi bật **Bao gồm bản dựng xem trước**, tùy chọn mặc định tắt. Tải RC5 một lần từ [trang tải xuống](/download), hoặc mở **Trợ giúp › Cập nhật…**, bật **Bao gồm bản dựng xem trước** và nhấp **Kiểm tra ngay**. Từ RC5, ứng viên phát hành mặc định tìm ứng viên mới hơn.

## Tải xuống và kiểm tra

Trên [trang phát hành](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.5): `.dmg` và `.zip` cho Mac Apple silicon, `.msi` và `.zip` portable cho Windows x64, `.deb`, `.rpm`, AppImage và `.tar.gz` cho Linux x64. Ứng dụng Mac có chữ ký và Apple công chứng; tệp Windows và Linux chưa ký mã, nên Windows SmartScreen cảnh báo. Kiểm tra từng tệp với `SHA256SUMS` ([cách làm](/articles/is-myxterm-safe-to-install)). Trên Mac, `brew install --cask adramelech/tap/myxterm@rc` cũng cài RC5.

## Đã sửa

### Phím tắt Shift trên Windows và Linux

**Ctrl+Shift+,** nhập `<` vào shell thay vì mở Cài đặt, còn **Alt+Shift+=** và **Alt+Shift+-** không chia khung. Windows và Linux báo Shift với phím dấu câu thành ký tự đã chuyển mà không có Shift, nên các phím tắt không khớp. Nay cũng khớp dạng đó và shell không còn nhận ký tự. macOS không đổi ([#133](https://github.com/adramelech/MyXterm/pull/133)).

### Lệnh dài trong nhật ký phiên văn bản thuần

Lệnh rộng hơn khung được lưu lỗi, phần cuối ghi đè lên dấu nhắc: nhật ký không biết chiều rộng khung. Nay nhật ký theo chiều rộng qua mỗi lần đổi kích thước và tái hiện chỉnh sửa dòng như màn hình: lệnh xuống dòng vẫn là một dòng trong nhật ký. Đã kiểm thử với phiên bash và zsh đã ghi lại ([#135](https://github.com/adramelech/MyXterm/pull/135)).

### Kiểm tra cập nhật

- Ứng viên phát hành nay mặc định tìm ứng viên mới hơn. Bản ổn định vẫn chỉ nhận bản ổn định; lựa chọn của bạn và chính sách quản trị viên vẫn được ưu tiên.
- Trong các bản có chữ ký, chọn phiên bản cao nhất chứ không phải bản đầu tiên GitHub liệt kê.
- Trên Linux, bản `.tar.gz` trên máy đã cài `.deb` không còn bị nhầm là bản cài `.deb` ([#136](https://github.com/adramelech/MyXterm/pull/136)).

## Cải thiện

- Nhật ký văn bản thuần trong chế độ **Tệp mới** có dòng đầu và cuối nêu phiên, máy chủ và thời gian. **Cài đặt › Ghi nhật ký › Dòng đầu và cuối** mặc định bật, kể cả cài đặt hiện có. Nhật ký thô không đổi ([#135](https://github.com/adramelech/MyXterm/pull/135)).

## Vấn đề đã biết

- Nơi Alt+Shift đổi bố cục bàn phím, không thể nhập phím tắt có Alt và Shift: hệ thống nhận trước. Dùng menu tab, menu **Khung** hoặc bảng lệnh (BUG-048, đang mở).
- Các dạng mới dùng ký tự bố cục US; chẳng hạn trên bố cục tiếng Đức, Ctrl+Shift+, vẫn không mở được Cài đặt.

## Chưa kiểm thử

- Windows 11 thủ công: máy lab vẫn đang thiết lập. Trên Windows chỉ CI kiểm tra các bản sửa này; bản sửa cập nhật đã kiểm tra trực tiếp trên Linux.
- Cài cập nhật từ trong ứng dụng.
- Bố cục bàn phím ngoài US và Wayland: phím tắt Linux được kiểm tra dưới X11 với phím mô phỏng.
- Nhật ký phiên SSH thật và kiểm thử lại thủ công các bản sửa này trên macOS.

Phát hiện gì? Cho chúng tôi biết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
