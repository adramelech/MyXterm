---
title: MyXterm 0.1.0-rc.2: nhãn môi trường riêng và đổi mật khẩu
slug: release-candidate-2
publish: 2026-12-04
kind: announcement
summary: RC2 thêm nhãn môi trường tùy chỉnh, Đổi và Quên mật khẩu đã lưu, bảo vệ dán PROD chặt hơn và sửa RDP. macOS có chữ ký, công chứng.
source: 83979e32926c
---

[MyXterm v0.1.0-rc.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) công bố trên GitHub ngày 4 tháng 12, 2026, vài giây trước RC3. Đây là RC1 ([tin tức](/news/release-candidate-1)) cộng mọi thứ đã merge ngày 3 tháng 12, bài [Từ RC1](/news/since-rc1-labels-and-password-changes) mô tả chi tiết. Đây vẫn là bản phát hành sớm: chưa có bản ổn định. Nếu cài hôm nay, lấy [RC3](/news/release-candidate-3), bản sửa các vấn đề đã biết dưới đây.

## Tải xuống và kiểm tra

[Trang phát hành](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) có `.dmg` và `.zip` cho Mac Apple silicon, `.msi` và `.zip` portable cho Windows x64, `.deb`, `.rpm`, AppImage và `.tar.gz` cho Linux x64. Ứng dụng Mac được ký bằng Developer ID của chúng tôi và Apple công chứng. Tệp Windows và Linux chưa ký mã, nên Windows SmartScreen cảnh báo trước lần khởi chạy đầu. Kiểm tra từng tệp với `SHA256SUMS`, chẳng hạn bằng `shasum -a 256 -c SHA256SUMS --ignore-missing`; [cách kiểm tra tệp tải xuống](/articles/is-myxterm-safe-to-install).

## Bổ sung

### Nhãn môi trường riêng

Các nhóm đặt tên môi trường khác nhau: DEV, QA, UAT, tên khách hàng. **Cài đặt → Máy chủ → Nhãn môi trường** nay nhận nhãn riêng của bạn, mỗi nhãn có màu và công tắc **như production**. Nhãn như production nhận mọi biện pháp bảo vệ PROD: bảo vệ thao tác dán, không tự kết nối lại và dải PROD, nên mạng đang hoạt động của khách hàng được bảo vệ như production của bạn ([#105](https://github.com/adramelech/MyXterm/pull/105)). Cách đánh dấu PROD hoạt động nằm trong [mô hình bảo mật](/docs/security).

### Đổi và Quên mật khẩu đã lưu

Mật khẩu được thay định kỳ. **Đổi mật khẩu…** và **Quên mật khẩu** trong trình sửa phiên cập nhật hoặc xóa mật khẩu trong kho khóa hệ điều hành mà không xóa phiên ([#101](https://github.com/adramelech/MyXterm/pull/101)).

### Option làm Meta và Alt làm Meta

Cho Emacs và di chuyển theo từ trong shell: phím Option trái, phải hoặc cả hai trên macOS, Alt trên Windows và Linux; mặc định tắt ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Đã sửa

- **Bảo vệ thao tác dán PROD:** một lệnh kết thúc bằng xuống dòng từng chạy ngay trên PROD. Nay mọi thao tác dán có xuống dòng đều hỏi trước ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **Ghi nhớ mật khẩu này** hoạt động sau khi nhập sai ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **RDP:** không có desktop đen sau đổi kích thước ([#97](https://github.com/adramelech/MyXterm/pull/97)), tệp lớn qua bảng nhớ tạm đến kèm tiến trình ([#103](https://github.com/adramelech/MyXterm/pull/103)), và tên người dùng có khoảng trắng hoạt động ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** đến chương trình terminal ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Cải thiện

- **Cmd+nhấp** địa chỉ web thuần hỏi trước khi mở; **Enter** mở máy chủ duy nhất còn trong bộ lọc, trừ khi là PROD; **Di chuyển tab sang trái** và **phải** trong menu Window macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- Cửa sổ Giới thiệu hiển thị biểu tượng mới ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Vấn đề đã biết, đã sửa trong RC3

- Đóng tab shell cục bộ có thể bỏ qua câu hỏi khi chương trình đang chạy trong một số shell ([#122](https://github.com/adramelech/MyXterm/pull/122)).
- Trên PROD, một lần nhấn Kết nối lại đã kết nối lại sau khi mất kết nối ([#124](https://github.com/adramelech/MyXterm/pull/124)).
- Trong phiên mới, Tab bỏ qua trường tên người dùng và cổng ([#128](https://github.com/adramelech/MyXterm/pull/128)).

## Chưa kiểm thử

- RC1 và RC2 được thử thủ công trên macOS; các lần đó phát hiện vấn đề trên. Trên Windows, CI cài và khởi chạy tệp; RC2 chưa được thử thủ công ở đó.
- Gói Linux RC2 thủ công trên desktop.
- Tệp bảng nhớ tạm RDP lớn với máy chủ Windows.
- Thông báo cập nhật từ RC1 lên RC2.

Câu hỏi hay vấn đề? Cho chúng tôi biết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
