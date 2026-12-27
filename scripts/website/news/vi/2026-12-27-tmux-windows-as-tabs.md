---
title: Cửa sổ tmux dưới dạng tab trong MyXterm 1.0
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 mở từng cửa sổ phiên tmux trong tab riêng, cuộn trực tiếp và không cần phím tiền tố, trên macOS, Windows và Linux.
source: 148b40887808
---

tmux giữ các chương trình chạy trên máy chủ khi mất kết nối. Trong [MyXterm 1.0.0](/docs/changelog#v1.0.0), mỗi cửa sổ của một phiên tmux có thể mở dưới dạng **tab riêng**, các khung của nó tạo thành bố cục chia của tab đó. Bạn cuộn, tìm kiếm và sao chép như trong mọi tab khác, không cần phím tiền tố. Tính năng hoạt động trên macOS, Windows và Linux, miễn phí như mọi thứ trong MyXterm.

![Các cửa sổ của một phiên tmux trong tab MyXterm, với các khung của cửa sổ phía trước trong bố cục chia.](/assets/shots1120/v1-tmux-tabs-dark.png)

## Mở phiên

Khi tab SSH ở phía trước, nhập “tmux” trong ô tìm kiếm và chọn **Phiên tmux của máy chủ này…**. Mỗi phiên xuất hiện hai lần trong danh sách:

- **Tên** của phiên mở một tab với tmux như bạn quen dùng, có dòng trạng thái và các phím riêng.
- **Mỗi cửa sổ một tab** mở một tab cho mỗi cửa sổ.

Các hàng cuối khởi chạy phiên mới. Mọi thứ đi qua kết nối bạn đã có.

![Các phiên tmux của máy chủ trong MyXterm: mở mỗi phiên trong một tab hoặc mở mỗi cửa sổ thành tab.](/assets/shots1120/v1-tmux-list-dark.png)

## Thay đổi đi cả hai chiều

- Chia tab thì tmux chia khung. Nhân bản tab thì tmux mở cửa sổ. Đổi tên tab thì cửa sổ có tên mới.
- Kéo đường giữa hai khung hoặc nhấp đúp để có kích thước bằng nhau. **Đổi bố cục chia** và thu phóng cũng hoạt động.
- Cửa sổ do đồng nghiệp hay chương trình mở trở thành tab phía sau các tab khác. Không bao giờ lấy bàn phím khỏi bạn.
- Mọi khung có thanh tên máy chủ. Trên máy chủ đánh dấu PROD, mọi khung đều là PROD.

## Không kết thúc nhầm

Đóng tab chỉ cất nó đi: cửa sổ và chương trình vẫn chạy trên máy chủ. MyXterm hỏi trước khi kết thúc khung hoặc cửa sổ. Khi mất kết nối, nhấn **Kết nối lại** trong một tab, mọi tab của phiên trở lại cùng những gì xảy ra trong thời gian đó.

## Phần tmux phía sau

tmux có chế độ điều khiển `tmux -CC` cho chương trình hiển thị cửa sổ theo cách riêng. iTerm2 dùng nó trên macOS. MyXterm dùng nó trên macOS, Windows và Linux, và tự khởi chạy cho bạn.

## Yêu cầu và giới hạn

- tmux 3.2 trở lên trên máy chủ và bộ máy SSH của MyXterm. macOS và Linux dùng OpenSSH hệ thống lúc đầu: đổi trong Sửa phiên, SSH nâng cao.
- Phím riêng của tmux không có tác dụng trong các tab này và không có dòng trạng thái. Mở phiên bằng tên nếu muốn dùng chúng.
- Tối đa 40 cửa sổ mở dưới dạng tab, mỗi tab có tối đa 32 khung. MyXterm không tự kết nối lại các tab này.
- Chúng tôi đã thử thủ công từ macOS và Windows 11 với tmux 3.2a, và từ Linux với 3.2a và 3.8, chưa thử đường truyền chậm.

[Hướng dẫn từng bước, kèm bảng đối chiếu thao tác trong tmux](/articles/tmux-windows-as-tabs).

MyXterm 1.0.0 có trên [trang tải xuống](/download). tmux của bạn hoạt động khác? Hãy viết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [mở issue](https://github.com/adramelech/MyXterm/issues) cùng phiên bản tmux. Chúng tôi thường sửa trong vài giờ đến vài ngày.
