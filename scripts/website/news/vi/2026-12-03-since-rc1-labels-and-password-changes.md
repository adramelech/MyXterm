---
title: Từ RC1: nhãn môi trường riêng, đổi mật khẩu và thêm bản sửa
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: Nhãn môi trường tùy chỉnh, Đổi và Quên mật khẩu đã lưu, bảo vệ dán PROD chặt hơn và sửa RDP. Hiện trong bản xem trước, tiếp theo là RC2.
source: e790c9a5a601
---

Mọi thứ bên dưới được merge vào nhánh chính ngày 3 tháng 12, 2026, sau khi dựng [RC1](/news/release-candidate-1). Có trong bản xem trước mới nhất, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), và sẽ nằm trong RC2. RC2 đang được chuẩn bị và chưa phát hành. Hai mục được yêu cầu trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions); cảm ơn bạn.

## Bổ sung

- **Nhãn môi trường riêng** ([#105](https://github.com/adramelech/MyXterm/pull/105), được yêu cầu trong [#86](https://github.com/adramelech/MyXterm/discussions/86)). **Cài đặt → Máy chủ → Nhãn môi trường** thêm nhãn như DEV, QA hoặc tên khách hàng, mỗi nhãn có màu và công tắc **như production**. Nhãn như production nhận mọi biện pháp bảo vệ PROD: bảo vệ thao tác dán, không tự kết nối lại, dải PROD. Bản thân PROD vẫn tích hợp sẵn. Nếu không đọc được tệp nhãn, mọi nhãn tùy chỉnh được tính là như production cho đến khi đọc được, kèm thông báo.
- **Đổi và quên mật khẩu đã lưu** ([#101](https://github.com/adramelech/MyXterm/pull/101), được yêu cầu trong [#87](https://github.com/adramelech/MyXterm/discussions/87)). Trong trình sửa phiên, dưới **Đăng nhập bằng**: **Đổi mật khẩu…** mở hai trường che ký tự; **Quên mật khẩu** cần hai lần nhấn và xóa mật khẩu khỏi kho khóa hệ điều hành. Cửa sổ Thông tin đăng nhập đặt tên nút giống vậy.
- **Option làm Meta** trên macOS (Option trái, phải hoặc cả hai) và **Alt làm Meta** trên Windows và Linux, mặc định tắt ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Di chuyển tab sang trái** và **Di chuyển tab sang phải** trong menu Window macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## Đã sửa

- **Ghi nhớ mật khẩu này sau khi nhập sai.** Nếu đánh dấu, nhập mật khẩu sai rồi nhập đúng, không lưu gì. Dấu kiểm nay giữ ở lần thử thứ hai ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **Bảo vệ thao tác dán PROD.** Một lệnh kết thúc bằng xuống dòng đi thẳng đến phiên PROD và chạy ở đó. Nay PROD hỏi trước mọi thao tác dán có xuống dòng, bất kể loại xuống dòng ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP sau đổi kích thước.** Desktop xrdp có thể vẫn đen sau khi đổi kích thước tab ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **Tệp lớn qua bảng nhớ tạm RDP.** Tệp 16 MB không bao giờ đến và không hiện lỗi. Tệp lớn nay đến, tab hiển thị tiến trình, khi thất bại nêu tệp và lý do ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **Tên người dùng RDP có khoảng trắng** hoặc chữ ngoài Latin, như tài khoản Windows "John Smith", bị từ chối ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** nay đến chương trình terminal; **Cmd+nhấp** địa chỉ web thuần hỏi trước khi mở; bộ lọc còn một máy chủ đã lưu sẽ mở bằng **Enter**, trừ khi là PROD; đóng shell cục bộ rảnh không còn hỏi xác nhận ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- Cửa sổ Giới thiệu hiển thị biểu tượng Trail mới ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## Chưa kiểm thử

Những mục này chỉ được kiểm tra bằng kiểm thử tự động, không phải trong ứng dụng đang chạy:

- trang cài đặt nhãn trên màn hình, trong chủ đề tối, sáng và tương phản cao;
- Đổi và Quên, chuỗi Ghi nhớ sau khi nhập sai, trên cả hai bộ máy SSH;
- bảo vệ thao tác dán trong phiên PROD thật, và trên Windows, Linux;
- sao chép tệp lớn với máy chủ Windows (bản sửa đổi kích thước xrdp được thử với xrdp thật trong CI);
- Option làm Meta trên bàn phím thật và tên người dùng RDP có khoảng trắng trong phần mềm Windows và Remmina.

Đã thử bản xem trước? Cho chúng tôi biết những gì hoạt động và không hoạt động trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
