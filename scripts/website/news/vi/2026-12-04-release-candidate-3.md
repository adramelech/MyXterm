---
title: MyXterm 0.1.0-rc.3: kết nối lại PROD an toàn hơn và sửa phiên chỉ bằng bàn phím
slug: release-candidate-3
publish: 2026-12-04
kind: announcement
summary: RC3: kết nối lại PROD cần hai lần nhấn, Tab đến mọi trường sửa phiên, thẻ xung đột tệp rõ hơn và màu tương phản cao hơn.
source: 232b734bf2ec
---

[MyXterm v0.1.0-rc.3](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.3) công bố trên GitHub ngày 4 tháng 12, 2026, ngay sau [RC2](/news/release-candidate-2). Bản này sửa những gì kiểm thử thủ công RC1 và RC2 trên macOS phát hiện, hầu hết ở nơi thao tác nhầm gây hậu quả lớn: phiên production và bàn phím. Đây vẫn là bản phát hành sớm và là ứng viên mới nhất.

## Tải xuống và kiểm tra

Trên [trang phát hành](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.3): `.dmg` và `.zip` cho Mac Apple silicon, `.msi` và `.zip` portable cho Windows x64, `.deb`, `.rpm`, AppImage và `.tar.gz` cho Linux x64. Ứng dụng Mac có chữ ký và Apple công chứng; tệp Windows và Linux chưa ký mã. Kiểm tra từng tệp với `SHA256SUMS` ([cách làm](/articles/is-myxterm-safe-to-install)).

## Đã sửa

### Kết nối lại PROD cần hai lần nhấn

Sau khi mất kết nối, một lần nhấn **R** hoặc nhấp **Kết nối lại** đã kết nối lại phiên PROD. Nay lần nhấn đầu bật chờ xác nhận và thanh ghi "PROD: nhấn R lần nữa hoặc nhấp Kết nối lại". Chỉ **Enter** không bao giờ kết nối lại PROD, **Esc** hủy chờ xác nhận. Phiên khác vẫn kết nối lại bằng một lần nhấn ([#124](https://github.com/adramelech/MyXterm/pull/124)). Tab PROD chưa kết nối từ workspace hiện dùng **Tab** chỉ di chuyển giữa thẻ và **Kết nối**.

### Tab đến mọi trường của trình sửa phiên

Trong **Phiên mới**, Tab bỏ qua tên người dùng và cổng rồi lặp quanh nút môi trường, nên không thể tạo phiên mà không dùng chuột. Tab nay theo thứ tự trên màn hình; phím mũi tên chọn trong nhóm nút ([#128](https://github.com/adramelech/MyXterm/pull/128)).

### Thẻ xung đột tệp nêu vị trí, Esc hoạt động

Khi tải xuống hoặc lên gặp tệp hiện có, thẻ nêu `user@host:port`, giữ nguyên tên tệp và chỉ rút gọn thư mục. **Esc** trả lời bằng nút an toàn (Bỏ qua, hoặc Hủy khi xóa). Ký tự điều khiển và hai chiều trong tên từ xa được hiển thị, không diễn giải, nên tên được chế tạo không thể ngụy trang ([#127](https://github.com/adramelech/MyXterm/pull/127)).

### Bỏ đánh dấu PROD hỏi rõ ràng

Lần Lưu thứ hai có chủ ý nhưng dễ bỏ sót. Nút nay ghi **Xác nhận lưu** và **Xác nhận & kết nối** ([#127](https://github.com/adramelech/MyXterm/pull/127)).

### Đóng shell cục bộ đang bận lại hỏi

RC2 có thể đóng shell đang chạy chương trình mà không hỏi. Đã sửa ([#122](https://github.com/adramelech/MyXterm/pull/122)).

## Bổ sung

- **Mở lại tab đã đóng** trong menu tab, cho mười tab cuối, và bản tóm tắt trước khi ghi bất cứ nội dung nhập nào ([#122](https://github.com/adramelech/MyXterm/pull/122)).

## Cải thiện

- **Tương phản cao:** mọi màu terminal đạt ít nhất 7:1; **đổi tên bằng F2** có thể hoàn tác ([#122](https://github.com/adramelech/MyXterm/pull/122)).
- Kiểm tra phát hành trên các gói không còn tình cờ đạt ([#121](https://github.com/adramelech/MyXterm/pull/121)).

## Vấn đề đã biết trong RC3

- **Mở tất cả** trên thư mục khởi chạy mọi kết nối cùng lúc thay vì bốn một lần, mật khẩu hết lần thử không tạm dừng phần còn lại ([#130](https://github.com/adramelech/MyXterm/pull/130)).
- Khi mở khoảng 47 tab trên macOS, tab mới có thể thất bại với "Too many open files" ([#129](https://github.com/adramelech/MyXterm/pull/129)).

Cả hai bản sửa đã merge và có trong [bản dựng xem trước](https://github.com/adramelech/MyXterm/releases), sẽ nằm trong ứng viên phát hành tiếp theo.

## Đã kiểm thử và chưa kiểm thử

- Thử thủ công: RC3 trên macOS (lần đó phát hiện các vấn đề đã biết), và `.deb` RC3 trên Ubuntu 26.04 dưới X11: terminal, bảng nhớ tạm, nhập Cyrillic, tỷ lệ 2×, chủ đề tối.
- Các bản sửa trên có kiểm thử tự động; thẻ xung đột chưa thử với máy chủ SFTP thật.
- Chưa thử thủ công: Windows (chỉ CI), Wayland, Mac Intel.

Quản lý nhiều phiên SSH? [Hướng dẫn](/docs/guides/manage-many-ssh-sessions) của chúng tôi đề cập thư mục và môi trường. Hãy cho chúng tôi biết phát hiện của bạn trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
