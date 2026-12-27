---
title: MyXterm 0.1.0-rc.4: hàng chục tab không lỗi "Too many open files" và Mở tất cả 4 máy một lần
slug: release-candidate-4
publish: 2026-12-04
kind: announcement
summary: RC4 tăng giới hạn tệp mở để hàng chục tab không lỗi "Too many open files", và Mở tất cả thật sự đăng nhập 4 máy chủ một lần.
source: 9892a38e69b1
---

[MyXterm v0.1.0-rc.4](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.4) công bố trên GitHub ngày 4 tháng 12, 2026. Bản này sửa hai vấn đề đã biết của [RC3](/news/release-candidate-3), đều phát hiện khi thử RC3 thủ công trên macOS, và không thay đổi gì khác. Đây vẫn là bản phát hành sớm: chưa có bản ổn định.

## Tải xuống và kiểm tra

Trên [trang phát hành](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.4): `.dmg` và `.zip` cho Mac Apple silicon, `.msi` và `.zip` portable cho Windows x64, `.deb`, `.rpm`, AppImage và `.tar.gz` cho Linux x64. Ứng dụng Mac có chữ ký và Apple công chứng; tệp Windows và Linux chưa ký mã, nên Windows SmartScreen cảnh báo. Kiểm tra từng tệp với `SHA256SUMS` ([cách làm](/articles/is-myxterm-safe-to-install)).

## Đã sửa

### Hàng chục tab không lỗi "Too many open files"

Khi mở 47 tab (30 phiên SSH từ **Mở tất cả** và 17 shell cục bộ), shell cục bộ tiếp theo thất bại với "Too many open files (os error 24)", kể cả khi thử lại. Ứng dụng Mac khởi chạy từ Finder hoặc Dock nhận giới hạn mềm 256 tệp mở; MyXterm không bao giờ tăng giới hạn, trong khi mỗi tab terminal giữ vài bộ mô tả tệp. Nay MyXterm tăng giới hạn mềm riêng khi khởi động, đến giới hạn cứng nhưng tối đa 10,240, trên macOS và Linux. Không bao giờ hạ giới hạn và không bao giờ thất bại khi khởi chạy vì điều đó. Windows không có giới hạn như vậy ([#129](https://github.com/adramelech/MyXterm/pull/129)).

### Mở tất cả đăng nhập bốn máy chủ một lần

**Mở tất cả** trên thư mục 12 máy chủ báo bốn đang kết nối, tám đang chờ, nhưng máy chủ thấy cả 12 kết nối trước khi nhập mật khẩu. Khi mật khẩu thất bại liên tục, không có gì dừng lại. Bốn máy một lần quan trọng trên mạng thật: OpenSSH bắt đầu từ chối kết nối chưa xác thực vượt cài đặt `MaxStartups`, và thử một mật khẩu sai trên nhiều máy chủ có thể khóa tài khoản. Nay tab giữ vị trí cho đến khi đăng nhập kết thúc: đăng nhập thành công, thất bại, hết lần thử, ngắt kết nối hoặc đóng. Dấu nhắc mật khẩu còn mở cũng giữ vị trí. Đăng nhập thất bại tạm dừng phần còn lại, với **Tiếp tục** và **Hủy phần còn lại**, kể cả khi bạn đã đóng thanh đó. Phiên PROD không bao giờ vào hàng đợi ([#130](https://github.com/adramelech/MyXterm/pull/130)).

## Cải thiện

- Mỗi tab terminal dùng ít hơn một bộ mô tả tệp: 4 thay vì 5 trên macOS, đo bằng kiểm thử ([#129](https://github.com/adramelech/MyXterm/pull/129)).
- Nếu vẫn chạm giới hạn, thông báo nêu giới hạn và số terminal đang mở, gợi ý đóng tab.
- **Mở tất cả** bị tạm dừng mà không có gì đang chạy sẽ dừng bộ định thời, nên cửa sổ rảnh không làm việc ([#130](https://github.com/adramelech/MyXterm/pull/130)).

## Bổ sung

- `MYXTERM_DEBUG_FDS=1` in giới hạn tệp mở trước và sau khi tăng, dùng báo lỗi.

## Chưa kiểm thử

- Cả hai bản sửa có kiểm thử hồi quy: một giảm giới hạn xuống 256 rồi mở 70 phiên terminal cục bộ; một đếm kết nối được chấp nhận trong lab mô phỏng và thất bại với 12 thay vì 4 trên mã cũ.
- Chưa lặp lại thủ công: ứng dụng có chữ ký từ Finder với 47 tab thật trở lên, và **Mở tất cả** với máy chủ SSH thật bằng mật khẩu sai.
- Windows và Linux: chỉ CI cho các bản sửa này.

Làm việc với danh mục lớn? Xem hướng dẫn [quản lý nhiều phiên SSH](/docs/guides/manage-many-ssh-sessions) và cho chúng tôi biết những gì bạn phát hiện trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
