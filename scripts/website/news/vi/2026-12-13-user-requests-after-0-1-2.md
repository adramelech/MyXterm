---
title: Người dùng yêu cầu gì từ 0.1.2 và chúng tôi đã làm gì
slug: user-requests-after-0-1-2
publish: 2026-12-13
kind: announcement
summary: Từ 0.1.2, bạn yêu cầu phông, chữ sắc nét, thu phóng và VNC. Đây là trạng thái cho 0.1.3: đã có trong main, đang làm, kế hoạch và chưa kiểm thử.
source: 1c1e1c1ff400
---

[0.1.2](/news/myxterm-0-1-2-mouse-and-jump-hosts) ra mắt ngày 12 tháng 12. Từ đó bạn tiếp tục viết trên GitHub và Habr. Cảm ơn bạn. Đây là trạng thái từng yêu cầu ngày 13 tháng 12, 2026. **0.1.3 chưa phát hành.** Mọi mục dưới "Bổ sung" chỉ ở `main`.

## Bổ sung

- **Phông chữ, kích thước và màu terminal** ([#225](https://github.com/adramelech/MyXterm/issues/225), phần phông chữ của [#212](https://github.com/adramelech/MyXterm/issues/212), [PR #276](https://github.com/adramelech/MyXterm/pull/276)). Cài đặt > Terminal có bộ chọn phông, cỡ chữ mặc định và bảng màu không còn theo chủ đề ứng dụng: Tự động, Night, Day, Night HC và hai bảng mới, Slate và Sand.
- **Thu phóng bằng Ctrl và con lăn chuột** ([#278](https://github.com/adramelech/MyXterm/issues/278), [PR #283](https://github.com/adramelech/MyXterm/pull/283)), trên mọi hệ điều hành.
- **Kiểm tra cập nhật mặc định bật** ([PR #274](https://github.com/adramelech/MyXterm/pull/274)). Siêu dữ liệu có chữ ký, không có gì nhận diện bạn và có thể tắt. Cập nhật không bao giờ khởi động lại ứng dụng khi đang có phiên kết nối.
- **VNC trong tab MyXterm, kể cả qua tunnel SSH** ([PR #268](https://github.com/adramelech/MyXterm/pull/268)). Bảng nhớ tạm và mật khẩu VNC đã lưu sẽ đến sau.

## Đã sửa

- **Chữ sắc nét hơn trên Windows** ([#277](https://github.com/adramelech/MyXterm/issues/277), [PR #283](https://github.com/adramelech/MyXterm/pull/283)). Khi tắt làm mịn phông, chữ bị mờ. Nay được vẽ không mờ và ô terminal căn theo pixel nguyên trên mọi hệ điều hành. Cũng chỉ trong `main`.

## Đang thực hiện

Bản sửa đã được viết; các pull request đang mở và được kiểm thử.

- Không thể di chuyển cửa sổ khi ẩn thanh lệnh ([PR #284](https://github.com/adramelech/MyXterm/pull/284), báo trên Habr).
- Trên Windows 10 1809 không thể kéo cửa sổ và bị mất tiêu điểm ([#287](https://github.com/adramelech/MyXterm/issues/287), [PR #290](https://github.com/adramelech/MyXterm/pull/290)).
- Chọn văn bản dài hơn một màn hình và Shift+nhấp để mở rộng vùng chọn ([#275](https://github.com/adramelech/MyXterm/issues/275), [PR #291](https://github.com/adramelech/MyXterm/pull/291)).
- Tên người dùng SSH có dấu @, chẳng hạn `a@b.com` ([#261](https://github.com/adramelech/MyXterm/issues/261)).
- Ghi nhớ chế độ danh sách hoặc lưới Tệp, khung SFTP không còn mở lại mỗi lần ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- Cài đặt để Ctrl+PgUp và Ctrl+PgDn đến vim thay vì chuyển tab ([#201](https://github.com/adramelech/MyXterm/issues/201)).

## Đã lên kế hoạch

Chưa có ngày. Xem [lộ trình](/roadmap).

- Các bước đăng nhập sau SSH: chuyển sang root bằng `su -` hoặc `sudo -i`, với mật khẩu lấy từ kho khóa hệ điều hành, không bao giờ trong tệp phiên ([#292](https://github.com/adramelech/MyXterm/issues/292)).
- Duy trì kết nối RDP để máy từ xa không khóa khi rảnh ([#288](https://github.com/adramelech/MyXterm/issues/288)).
- Chỉnh sửa tệp từ xa từ khung Tệp bằng trình soạn thảo ngoài ([#270](https://github.com/adramelech/MyXterm/issues/270)).
- Mở kết nối trong tab mới bằng nhấp chuột giữa ([#259](https://github.com/adramelech/MyXterm/issues/259)).
- Bảng màu ANSI ([#238](https://github.com/adramelech/MyXterm/issues/238)).
- Thứ tự phiên thủ công ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- Tùy chọn bỏ qua xác nhận đóng ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Hiển thị văn bản bảng nhớ tạm trước khi dán nhiều dòng ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Kéo tab vào tab hiện tại để xem cả hai cạnh nhau, như Termius ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Ghi nhật ký mọi lệnh ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Gán lại toàn bộ phím trong Cài đặt ([#201](https://github.com/adramelech/MyXterm/issues/201)).

Ứng dụng di động iOS và Android đến sau khi ứng dụng máy tính ổn định và đầy đủ.

## Chờ phản hồi của bạn

Ba bản sửa 0.1.2 cần phản hồi từ người báo cáo: đăng nhập SSH bằng mật khẩu ([#208](https://github.com/adramelech/MyXterm/issues/208)), cổng COM bị treo ([#217](https://github.com/adramelech/MyXterm/issues/217)) và cửa sổ trên màn hình nhỏ ([#221](https://github.com/adramelech/MyXterm/issues/221)). 0.1.2 hiện hoạt động với bạn chưa? Một bình luận ngắn trên issue là đủ.

## Chưa kiểm thử

Hầu hết mục 0.1.3 chỉ có kiểm thử tự động. Chúng tôi kiểm thử thủ công trên Windows và Linux trước khi phát hành. Đến lúc đó, hãy xem chúng là chưa kiểm thử.

## Hãy cho chúng tôi biết

Có gì sai hoặc thiếu? [Mở issue](https://github.com/adramelech/MyXterm/issues) hoặc bắt đầu [thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions). Chúng tôi thường sửa trong vài giờ đến vài ngày.
