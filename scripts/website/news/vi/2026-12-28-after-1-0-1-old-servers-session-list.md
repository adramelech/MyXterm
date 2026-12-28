---
title: Sau MyXterm 1.0.1: khóa RSA trên máy chủ rất cũ, danh sách phiên gọn hơn
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: Đã sẵn sàng cho phiên bản sau MyXterm 1.0.1: khóa RSA dùng được với máy chủ cũ hơn OpenSSH 7.2, nhóm phiên có thể thu gọn và năm bản sửa lỗi.
source: c014c6aacaaf
---

Một ngày sau [MyXterm 1.0.1](/news/myxterm-1-0-1), những thay đổi đầu tiên cho phiên bản tiếp theo đã được hợp nhất. Phần lớn đến từ những người đã viết cho chúng tôi. Chúng chưa có trong bản phát hành nào: 1.0.1 vẫn là bản mới nhất.

## Đã thêm

**Thu gọn các nhóm trong danh sách phiên.** Nhấp vào Local, Yêu thích hoặc `~/.ssh/config` ở thanh bên, nhóm đó sẽ thu gọn lại. Khi `~/.ssh/config` dài, bạn lại thấy ngay các thư mục của mình. Số phiên vẫn hiển thị, bộ lọc vẫn tìm được phiên trong nhóm đã thu gọn, và lần khởi chạy sau vẫn giữ nguyên trạng thái. Hộp lệnh cũng có lệnh tương tự. Phiên mà bạn không nhìn thấy sẽ không còn được chọn, nên phím Delete không thể xóa nhầm. Tác giả: @bolausson ([#508](https://github.com/adramelech/MyXterm/pull/508)).

## Đã sửa

- **Khóa RSA trên máy chủ SSH rất cũ** ([#501](https://github.com/adramelech/MyXterm/issues/501)). Máy chủ trước OpenSSH 7.2 không cho biết chúng chấp nhận loại chữ ký nào. Khi đó bộ máy SSH của MyXterm ký bằng SHA-256, kể cả khi đã bật tùy chọn chữ ký SHA-1 cho khóa RSA (ssh-rsa), và máy chủ cũ từ chối khóa. Giờ tùy chọn này cũng có tác dụng ở đó. Mặc định nó tắt và được đặt riêng cho từng phiên, vì SHA-1 yếu. Khi khóa bị từ chối, thông báo sẽ nêu tên tùy chọn.
- **Nút cập nhật không có tác dụng** ([#502](https://github.com/adramelech/MyXterm/issues/502)). Trên Windows, MyXterm không cài bản cập nhật khi đang chạy với quyền quản trị viên, và nếu tắt User Account Control thì lúc nào cũng vậy. Trang Cập nhật giờ nói rõ điều đó và cho tải xuống bằng trình duyệt.
- **Ba lỗi bàn phím**, do @bolausson tìm ra và sửa ([#489](https://github.com/adramelech/MyXterm/discussions/489)). Sau khi đóng danh sách thông báo, nội dung bạn gõ lại vào terminal. “Chỉ quan sát” giữ lại những gì bạn đã viết trong hộp “Soạn văn bản…”, và cùng phím đó mở khóa khung. Giữ Esc quá lâu khi kết thúc chế độ sao chép không còn gửi phím tới chương trình.

## Đã cải thiện

**Quét mạng** dùng ping để hỏi các thiết bị không trả lời khi không đọc được bảng ARP, tức danh sách thiết bị trong mạng cục bộ mà máy tính lưu. Trước đây các thiết bị này bị bỏ sót.

## Chưa kiểm thử

- Việc thu gọn nhóm mới được thử bằng tay trên Windows 11. Trên Linux có kiểm thử tự động; macOS chưa được thử.
- Bản sửa RSA đã được thử với OpenSSH 6.8 thật, chưa thử với switch hay router cũ.
- Với trang cập nhật, quét mạng và bàn phím, chúng tôi chưa có lần thử bằng tay nào để báo cáo.

## Trong khi chờ phiên bản tiếp theo

Máy chủ cũ đang từ chối khóa RSA của bạn? Hãy sửa phiên và tắt bộ máy SSH tích hợp trong phần SSH nâng cao: OpenSSH của hệ thống sẽ thực hiện kết nối. Nếu lỗi liên quan đến khóa máy chủ, bài viết về [“no matching host key type found”](/articles/ssh-no-matching-host-key-type-ssh-rsa) có những dòng bạn cần.

Nếu nút cập nhật không có tác dụng, hãy lấy 1.0.1 từ [trang tải xuống](/download). Các bản dựng xem trước với mã mới nhất nằm trên [GitHub Releases](https://github.com/adramelech/MyXterm/releases). Chúng dùng để thử, không dành cho máy chủ production.

Bạn có thiết bị cũ mà MyXterm không kết nối được? [Mở issue](https://github.com/adramelech/MyXterm/issues) hoặc viết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions). Chúng tôi thường sửa trong vài giờ đến vài ngày.
