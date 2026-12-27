---
title: Hai bộ máy SSH và thẻ khóa máy chủ
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm dùng OpenSSH hệ thống hoặc bộ máy tích hợp. Cách chọn, những gì bộ máy tích hợp kiểm tra và cách đăng nhập trong khung.
image: assets/crops/editor-detail.png
image_alt: Trình sửa phiên với PROD được chọn, các trường SSH và xem trước lệnh.
image_full: assets/shots1120/editor-dark.png
image_caption: Trình sửa phiên. Dữ liệu minh họa giả lập.
source: 68fc2108ac34
---

MyXterm có hai cách tạo kết nối SSH và bạn chọn một cách theo từng phiên. Cả hai được bổ sung ngày 27 tháng 11, 2026.

## OpenSSH hệ thống

Mặc định trên macOS và Linux, tab SSH chạy `ssh` của bạn. `~/.ssh/config`, tác nhân và known_hosts hoạt động giống như trong mọi terminal khác. MyXterm khởi chạy với socket điều khiển, nên các khung chia, tab nhân bản và khung Tệp dùng cùng kết nối và bạn đăng nhập một lần.

## Bộ máy tích hợp

Bộ máy thứ hai là của MyXterm, xây dựng trên thư viện Rust russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). Lý do lựa chọn nằm trong [ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). Bật bằng hộp kiểm "Bộ máy SSH tích hợp" dưới SSH nâng cao trong trình sửa phiên ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). Đây là mặc định trên Windows, nơi OpenSSH đi kèm không thể chia sẻ một kết nối giữa các khung.

Bộ máy làm gì:

- **Kiểm tra known_hosts trên mỗi chặng** của chuỗi máy chủ trung gian: mục thuần và băm, `[host]:port`, ký tự đại diện và `@revoked`. Khóa thay đổi, bị thu hồi hoặc không đọc được sẽ dừng ngay. Hiển thị cả hai dấu vân tay, nút duy nhất là Ngắt kết nối và không gửi gì tới máy chủ đó.
- **Broker xác thực** thử tác nhân, rồi tệp khóa, rồi mật khẩu, sau đó xác thực tương tác bàn phím, chỉ dùng phương thức máy chủ đề nghị. Mỗi dấu nhắc hỏi một lần mỗi chặng và mật khẩu sai không bao giờ tự gửi lại.
- **Máy chủ trung gian** (chuỗi ProxyJump), shell PTY có đổi kích thước, exec, SFTP và chuyển tiếp cục bộ.

Các tùy chọn chưa hỗ trợ (X11, chuyển tiếp tác nhân và lệnh từ xa) bị từ chối trong trình sửa thay vì âm thầm bỏ qua.

## Đăng nhập trong khung

Với bộ máy tích hợp, mỗi câu hỏi xuất hiện dưới dạng thẻ trong chính khung đã hỏi, không bao giờ trong cửa sổ riêng ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). Khung hiển thị tiến trình: đang kết nối, xác minh khóa máy chủ, đăng nhập, mở shell.

Thẻ khóa máy chủ hiển thị dấu vân tay và chặng tương ứng, với Tin cậy và lưu, Tin cậy một lần và Hủy. Trên phiên production không có Enter mặc định. Thẻ mật khẩu và cụm mật khẩu dùng trường che ký tự được xóa sau khi dùng. Văn bản xác thực tương tác bàn phím được đóng khung là "từ máy chủ, chưa xác minh".

Thẻ trong tab nền chờ tại đó và đánh dấu trên tab. Không bao giờ lấy tiêu điểm khỏi tab bạn đang nhập. Mọi nội dung nhập vào terminal trước khi shell mở đều bị bỏ, không gửi sau.

## Kiểm thử

Bộ máy đi kèm 22 kiểm thử đơn vị, 17 kiểm thử với máy chủ SSH trong tiến trình và 9 kiểm thử với máy chủ thử nghiệm Docker. Bao gồm tệp known_hosts được OpenSSH đọc và ghi theo cả hai chiều. Kết quả với máy chủ công khai sẽ có bài riêng sau.

Tính đến 28 tháng 11, 2026, bộ máy tích hợp được đánh dấu một phần trong [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SSH-001, SSH-013). Chưa có kết nối lại tự động và khóa máy chủ dựa trên chứng chỉ.
