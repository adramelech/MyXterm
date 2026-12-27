---
title: MyXterm không phải trình giả lập terminal: đây là trình quản lý kết nối
slug: not-a-terminal-a-connection-manager
publish: 2026-12-05
kind: announcement
summary: Ghostty, iTerm2 và tmux cải thiện shell trên máy tính của bạn. MyXterm, như MobaXterm, quản lý kết nối tới nhiều máy khác.
source: 02d47fc2bb29
---

Người mới nghe về MyXterm thường hỏi so với Ghostty, iTerm2, WezTerm, Windows Terminal hay tmux thế nào. Tóm tắt: đó là các công cụ tốt nhưng giải quyết vấn đề khác. MyXterm thuộc loại khác, cùng loại với MobaXterm, SecureCRT và Royal TS.

## Trình giả lập terminal

Trình giả lập terminal vẽ shell trên chính máy tính của bạn. Ghostty, iTerm2, Alacritty, WezTerm và Windows Terminal cạnh tranh về tốc độ, phông chữ, màu và xử lý bàn phím. Muốn truy cập máy chủ, bạn nhập `ssh user@host` vào đó như mọi lệnh khác. Terminal không biết máy chủ tồn tại, tên gì, cần khóa nào hay có chạy production không.

## Bộ ghép kênh

tmux và GNU Screen chia một terminal thành các cửa sổ và khung, giữ shell chạy sau khi bạn ngắt kết nối. Thường chạy trên chính máy chủ. Chúng cũng hoạt động tốt trong MyXterm: mở tab SSH rồi khởi chạy tmux như ở mọi nơi khác.

## Trình quản lý kết nối

Trình quản lý kết nối bắt đầu từ đầu bên kia: danh sách máy bạn quản lý. Đó là MobaXterm, SecureCRT và Royal TS, cũng là MyXterm. Trong MyXterm:

- **Phiên đã lưu.** Máy chủ nằm trong cây có thư mục và trang Máy chủ có thể tìm kiếm, từ mười đến mười nghìn máy. Mỗi máy giữ giao thức, cổng, người dùng, khóa và tùy chọn.
- **Nhiều giao thức trong một cửa sổ.** Terminal SSH, Telnet và serial, desktop RDP và VNC, tất cả trong tab.
- **Tệp cạnh shell.** Khung SFTP mở cạnh terminal SSH, gắn với cùng máy chủ và người dùng.
- **Tunnel và máy chủ trung gian.** Chuyển tiếp cổng và proxy thiết lập một lần theo phiên.
- **Giữ thông tin đăng nhập an toàn.** Mật khẩu đã lưu ở kho khóa hệ thống (Keychain, Credential Manager hoặc Secret Service), không bao giờ trong tệp văn bản thuần.
- **Đúng máy chủ, luôn hiển thị.** Mỗi tab từ xa có dải tên máy chủ không thể ẩn. Phiên có thể đánh dấu PROD: các tab của nó cũng được đánh dấu, và thao tác rủi ro như dán bằng chuột bị tắt hoặc hỏi trước.

Trình giả lập terminal cải thiện shell cục bộ của bạn. Trình quản lý kết nối giúp làm việc trên nhiều máy tính khác mà không nhầm lẫn. Kỹ sư mạng, bảo mật và vận hành dành hầu hết ngày làm việc trong loại công cụ thứ hai.

MyXterm miễn phí và mã nguồn mở cho macOS, Windows và Linux, không có bản trả phí. Nếu chuyển từ MobaXterm, [trang so sánh](/mobaxterm-alternative) cho thấy điểm tương đồng và những gì còn thiếu. Các bản dựng nằm trên [trang tải xuống](/download).

## Bổ sung

Không có trong bài này: bài giải thích MyXterm là gì.

## Đã sửa

Không có trong bài này.

## Chưa kiểm thử

Bài này không đi kèm nội dung mới trong ứng dụng.

Câu hỏi hoặc ý tưởng? Vui lòng bắt đầu thảo luận trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc báo lỗi tại [GitHub Issues](https://github.com/adramelech/MyXterm/issues): bạn có thể mong nhận câu trả lời và bản sửa trong vài giờ hoặc vài ngày.
