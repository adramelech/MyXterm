---
title: Tệp và Commander hai khung
slug: files-and-commander
publish: 2026-12-21
summary: SFTP qua kết nối riêng của terminal, truyền tệp được xác minh trước khi hoàn tất, và Commander hai khung có phím Total Commander.
source: f5ae291d08c0
---

Khi mở tab SSH trong MyXterm, khung Tệp cạnh nó chạy qua cùng kết nối: không cần đăng nhập lần hai và không hỏi khóa máy chủ lần hai. Bài viết trình bày cách hoạt động và ý nghĩa của "hoàn tất" đối với truyền tệp.

## Tệp trên kết nối riêng của tab

Phiên bản đầu tiên được bổ sung ngày 27 tháng 11, 2026 và dùng socket điều khiển của OpenSSH hệ thống ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)). Ngày 28 tháng 11, tính năng hỗ trợ cả bộ máy SSH tích hợp, trong đó SFTP mở dưới dạng kênh mới trên kết nối của tab ([588d0bf](https://github.com/adramelech/MyXterm/commit/588d0bf)). Nếu kênh thất bại, chỉ Tệp báo lỗi và đề nghị Kết nối lại. Terminal vẫn hoạt động.

Tệp hiện cũng tự mở. Khi shell của tab SSH chạy, MyXterm âm thầm thử SFTP. Trên máy chủ Linux hoặc Unix, khung mở ở thư mục home của bạn. Trên switch, router hoặc firewall không có SFTP, khung giữ đóng, không báo lỗi. Nếu mở thủ công ở đó, sẽ ghi "Thiết bị này không có SFTP". Xem > "Tự động mở Tệp" để tắt.

Khung gắn với máy chủ và nhận diện rõ ràng. Không bao giờ đoán vị trí của bạn từ văn bản dấu nhắc.

## Truyền tệp hoàn tất có nghĩa gì

Lượt truyền chỉ được báo hoàn tất sau khi kiểm tra ([b58a6f4](https://github.com/adramelech/MyXterm/commit/b58a6f4), [f7290fc](https://github.com/adramelech/MyXterm/commit/f7290fc)):

1. Dữ liệu vào tệp tạm ẩn, tên ngẫu nhiên mới cạnh đích. Không bao giờ ghi vào tệp hiện có.
2. Kiểm tra kích thước và thời gian sửa đổi. Xác minh SHA-256 mặc định bật: chạy `sha256sum` hoặc `shasum` qua cùng kết nối, đường dẫn qua stdin chứ không bao giờ trên dòng lệnh.
3. Chỉ sau đó tệp mới được chuyển vào vị trí. Tên mới không thể ghi đè tệp xuất hiện trong thời gian đó, và khi thay thế vẫn giữ quyền tệp cũ.

Nếu đích tồn tại, thẻ nêu máy chủ và đường dẫn đầy đủ cùng kích thước, ngày ở cả hai bên. Đề nghị Bỏ qua, Đổi tên, Chỉ bản mới hơn và Ghi đè, có "áp dụng cho tất cả" trong đợt ([101c56d](https://github.com/adramelech/MyXterm/commit/101c56d)). Thư mục được sao chép cùng mọi thứ bên trong, không bao giờ đi theo liên kết, việc duyệt dừng và thông báo ở 100,000 mục hoặc 64 cấp ([170bbf8](https://github.com/adramelech/MyXterm/commit/170bbf8)).

## Commander

Ngày 28 tháng 11, Công cụ > "Mở trong Commander" được bổ sung ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2)). Mở tab với máy tính này ở bên trái, máy chủ bên phải, qua kết nối hiện có của tab SSH. Các phím như Total Commander: Tab chuyển khung, F5 sao chép, F6 di chuyển, F7 tạo thư mục, F8 xóa và F2 đổi tên. Bạn cũng có thể kéo tệp giữa các khung.

Mọi lượt sao chép, di chuyển và xóa đều hiển thị thẻ nêu cả hai bên, và trên production cần nhấn lần hai. Di chuyển chỉ xóa tệp gốc sau khi xác minh bản sao. Xóa cục bộ đưa vào Thùng rác trên macOS 15 trở lên và Linux khi cài `gio`. Ở nơi khác, thẻ ghi rõ xóa vĩnh viễn. Tệp và Commander dùng chung hàng đợi truyền, mỗi bên lấy môi trường từ khung riêng ([01089ff](https://github.com/adramelech/MyXterm/commit/01089ff)).

## Giới hạn

Tính đến 28 tháng 11, 2026, SFTP trên Windows cần bộ máy tích hợp và Commander chưa được kiểm tra trực quan trên Windows hoặc Linux. Các tính năng truyền tệp có trạng thái một phần (SFTP-001, SFTP-005 và XFER-002 trong [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml)).
