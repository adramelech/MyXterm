---
title: MyXterm 0.1.2: chuột trong mc và vim, giữ máy chủ trung gian
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: MyXterm 0.1.2 đưa chuột vào mc, htop, vim và tmux, giữ máy chủ trung gian của ~/.ssh/config và sửa lỗi được báo sau 0.1.0.
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) đã phát hành trên GitHub. Sửa những gì người dùng báo sau [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Cảm ơn mọi người đã viết và người dùng gửi bản sửa [#196](https://github.com/adramelech/MyXterm/issues/196) kèm kiểm thử.

## Bổ sung

- **Chuột trong chương trình terminal.** Midnight Commander, htop, vim với `mouse=a` và tmux nay nhận nhấp, kéo và con lăn khi yêu cầu chuột ([#220](https://github.com/adramelech/MyXterm/issues/220)). Giữ **Shift** để chọn văn bản hoặc cuộn lại như trước. Đã kiểm tra thủ công trên Windows 11, Linux và macOS.
- **Cửa sổ ghi nhớ kích thước và vị trí**, trở lại trạng thái phóng to hoặc toàn màn hình nếu trước đó như vậy ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **Phiên RDP và VNC trong trình nhập MobaXterm**, với máy chủ, cổng, tên người dùng (RDP), thư mục và ghi chú. Phiên sau gateway SSH hoặc RD Gateway bị bỏ qua kèm lý do. Mật khẩu vẫn không bao giờ được nhập.

## Đã sửa

- Máy chủ từ `~/.ssh/config` bỏ qua máy chủ trung gian khi đặt bằng `ProxyCommand`, trong khối ký tự đại diện như `Host *.lab` hay khối `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). Mỗi máy chủ hiện được phân giải giống cách `ssh` phân giải. Máy chủ có tuyến MyXterm không chắc chắn sẽ không được nhập và được nêu trong thông báo.
- Khung Tệp không theo thư mục terminal khi shell không báo bằng OSC 7, chẳng hạn bash mặc định ([#207](https://github.com/adramelech/MyXterm/issues/207)). Trên máy chủ Linux, nay hỏi máy chủ trên kênh riêng khi bạn nhấn Enter; không nhập gì vào terminal.
- Phiên MobaXterm có thông tin đăng nhập đã lưu được nhập với tên người dùng `[admin]`; nay là `admin`.
- Đăng nhập bị từ chối nay nêu phương thức máy chủ đề nghị ([#208](https://github.com/adramelech/MyXterm/issues/208)); lỗi được báo tại đó vẫn đang được tìm hiểu.
- Cài đặt và các trang công cụ khác cuộn được khi cao hơn cửa sổ ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- Trên màn hình nhỏ hoặc đã đổi tỷ lệ, thanh tiêu đề cửa sổ đầu tiên nằm trên màn hình ([#221](https://github.com/adramelech/MyXterm/issues/221)). Nay cửa sổ vừa màn hình.
- Một số chữ trang Tunnel màu đen trong chủ đề Tối và Tương phản cao ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Tab SSH trên OpenSSH hệ thống có thể thoát với "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP đến Windows Server có giấy phép Remote Desktop thất bại với "invalid securityHeaderFlags" ([#199](https://github.com/adramelech/MyXterm/pull/199)). Đã kiểm tra thủ công với máy chủ như vậy.
- Gói Microsoft Store hiện tuân chính sách ảo hóa Store ([#209](https://github.com/adramelech/MyXterm/pull/209)), nên cần Windows 11. Trên Windows 10 dùng gói .msi, zip hoặc winget.
- Nhập trên cổng COM Windows bị treo khi cổng chờ dữ liệu ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- Đóng cửa sổ bằng nút X nay hoàn tất nhật ký phiên, như Thoát.

[Ghi chú phát hành](/docs/changelog#v0.1.2) có mọi mục, gồm cập nhật bảo mật mã ký P-521.

## Chưa kiểm thử

- Serial trên Windows, bản sửa socket và phù hợp màn hình nhỏ: chỉ kiểm thử tự động.
- Chọn bằng Shift+kéo trong mc, htop, vim và tmux: chỉ kiểm thử tự động.
- Kích thước và vị trí cửa sổ: kiểm tra thủ công trên macOS, và ở chế độ phóng to trên Linux; chưa trên Windows.
- Hai trình nhập: kiểm tra thủ công bằng tệp thử, chưa qua máy chủ trung gian thật.
- Theo thư mục terminal: chưa trên Check Point.
- Màu Tunnel: chưa kiểm tra đầy đủ trên Linux.
- Gói Store: chưa cài từ Store.

## Cập nhật

Lấy 0.1.2 từ [trang tải xuống](/download). Kiểm tra từng tệp tải xuống với `SHA256SUMS` ([cách làm](/articles/is-myxterm-safe-to-install)).

Còn gì sai hoặc thiếu? Bắt đầu thảo luận trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [mở issue](https://github.com/adramelech/MyXterm/issues). Chúng tôi thường trả lời trong vài giờ, tối đa vài ngày.
