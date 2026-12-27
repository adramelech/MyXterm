---
title: Trang Máy chủ và cây phiên
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: Nơi bạn bắt đầu trong MyXterm: trang Máy chủ có thẻ và danh sách, cây phiên có thư mục, biểu tượng loại, kéo thả và hoàn tác.
image: assets/shots1120/hosts-dark.png
image_alt: Cửa sổ Máy chủ tối với thanh bên Phiên và thẻ gắn PROD, STG và LAB.
image_caption: Trang Máy chủ và thanh bên Phiên trong chủ đề tối. Dữ liệu minh họa giả lập.
source: f0871b475c7b
---

> Cập nhật, 5 tháng 12, 2026: MyXterm không còn ở giai đoạn pre-alpha. Nay là ứng viên phát hành 0.1.0-rc.5, chưa có bản ổn định. Xem [ghi chú phát hành](/docs/changelog).

MyXterm là workstation miễn phí, mã nguồn mở (Apache-2.0) cho người dành cả ngày trong terminal: shell cục bộ, SSH, truyền tệp, tunnel và console serial trong một cửa sổ, cho macOS, Windows và Linux. Được viết bằng Rust trên bộ công cụ GPUI và đang ở giai đoạn pre-alpha. Phát triển và chạy trên macOS, bản Windows và Linux đến từ CI, chưa có bản phát hành có chữ ký. Các bài hàng tuần này đi qua từng phần ứng dụng, có liên kết đến commit tương ứng.

Bài đầu nói về nơi bạn bắt đầu: danh sách máy tính bạn kết nối tới.

## Trang Máy chủ

Tab Máy chủ được ghim làm tab đầu tiên. Được bổ sung ngày 27 tháng 11, 2026 ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) và vẽ lại ngày 28 tháng 11 ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). Mỗi phiên đã lưu là thẻ nhỏ gọn với tên, địa chỉ và chuỗi chặng (`bastion01 › ops@192.0.2.30`), cùng một dấu môi trường. Thẻ được nhóm theo thư mục, tiêu đề mỗi nhóm tóm tắt nội dung, production trước.

Một quy tắc quan trọng hơn vẻ ngoài: một lần nhấp chỉ chọn thẻ, nhấp đúp hoặc Enter kết nối. Nhấp nhầm không thể mở phiên production. Với hơn 200 máy chủ, trang mặc định chuyển sang danh sách ảo hóa, có công tắc Thẻ / Danh sách ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## Cây phiên

Thanh bên hiển thị cùng danh mục dưới dạng cây. Ngày 28 tháng 11 chuyển sang chỉ mục lưu đệm ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). Chỉ mục chỉ dựng lại khi kho, bộ lọc hoặc tập hợp thư mục thu gọn thay đổi, cây được vẽ thành danh sách ảo hóa có hàng 28 px. Trên danh mục giả lập 10,000 phiên trong 867 thư mục, dựng chỉ mục mất khoảng 5 ms và lần nhấn phím lọc khoảng 0.09 ms ở trung vị trên Mac phát triển ([ghi chú benchmark](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). Chưa đo thời gian khung hình trong ứng dụng đang chạy, nên phần đó vẫn là mục tiêu.

Cùng ngày có các cải tiến thư mục:

- **Thư mục thật.** Thư mục trống tồn tại độc lập. Mỗi thao tác tạo, đổi tên, di chuyển, bỏ nhóm hoặc xóa là một lần ghi vào tệp phiên, kèm thông báo Hoàn tác ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **Xóa cẩn thận.** Xóa thư mục mở bảng đếm phiên, thư mục con, phiên PROD và tab đang mở. Nêu rõ thông tin đăng nhập không bị xóa và Hủy là mặc định.
- **Kéo thả** phiên, thư mục hoặc vùng chọn nhiều mục (Cmd/Ctrl+nhấp, Shift+nhấp), cùng "Di chuyển đến…", cắt và dán, tự mở rộng khi trỏ và Escape để hủy ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). Thả thư mục vào chính nó bị từ chối. "Khóa cây phiên" trong Cài đặt ngăn mọi thao tác di chuyển.
- **Một biểu tượng cho mỗi loại kết nối.** SSH, mosh, Telnet, shell cục bộ, serial, RDP, VNC, SFTP và FTP đều có biểu tượng riêng; chú giải ghi rõ "Telnet · không mã hóa" ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

Cây hoạt động hoàn toàn bằng bàn phím. Mũi tên di chuyển, Trái và Phải thu gọn và mở rộng, Enter mở, Shift+F10 mở menu hàng, nhập liệu quay lại bộ lọc.

## Chưa hoàn tất

Tính đến 28 tháng 11, 2026, thư mục chưa truyền cài đặt mặc định xuống phiên. Bộ biểu tượng cũng chưa được kiểm tra kết xuất ở mọi kích thước và chủ đề. Cả hai được theo dõi trong [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SESS-002).
