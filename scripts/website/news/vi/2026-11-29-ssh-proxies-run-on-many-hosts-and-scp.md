---
title: Proxy SSH, một lệnh trên nhiều máy chủ và SCP cho thiết bị mạng
slug: ssh-proxies-run-on-many-hosts-and-scp
publish: 2026-11-29
kind: announcement
summary: SSH qua SOCKS5, HTTP và lệnh proxy, một lệnh trên nhiều máy chủ với máy thử trước, SCP cho thiết bị không SFTP. Đều là bản xem trước đầu tiên.
source: c0b711fb87a6
---

Mọi thứ bên dưới đã merge vào nhánh chính và nằm trong bản xem trước tiếp theo, trừ khi đánh dấu khác. Tính năng mới là những phần đầu, đánh dấu một phần.

## Bổ sung

### SSH qua proxy

Phiên SSH đã lưu có thể qua proxy SOCKS5, proxy HTTP CONNECT hoặc lệnh proxy, chẳng hạn trình quản lý phiên đám mây (`aws ssm start-session --target %h`). Đặt trong **Mạng → Proxy** ở trình sửa phiên ([#38](https://github.com/adramelech/MyXterm/pull/38)).

- Cũng hoạt động trước máy chủ trung gian.
- Lệnh proxy là danh sách đối số, không bao giờ là dòng shell.
- Mật khẩu proxy chỉ lấy từ thông tin đăng nhập mật khẩu có tên, danh sách máy chủ chứa proxy, và cần bộ máy SSH tích hợp.
- Phiên có cài đặt proxy không hợp lệ không mở; không bao giờ chuyển sang kết nối trực tiếp.
- Với bộ máy OpenSSH hệ thống, hiện từ chối lệnh proxy trên Windows.

### Chạy một lệnh trên nhiều máy chủ

**Công cụ → Chạy lệnh trên các máy chủ…** nhận các máy chủ được chọn trong thanh bên ([#40](https://github.com/adramelech/MyXterm/pull/40)).

- **Xem trước** liệt kê mọi máy chủ với môi trường, địa chỉ, chuỗi máy chủ trung gian và cách đăng nhập.
- Một máy chủ thử nghiệm chạy trước; đọc kết quả rồi nhấn Tiếp tục.
- Máy chủ PROD và máy chủ không có môi trường cần dấu xác nhận riêng và có máy thử nghiệm riêng.
- Bản ghi kiểm toán được ghi trước khi gửi gì.
- Kết quả nhóm theo đầu ra giống nhau và có thể xuất TSV hoặc JSON.

Chỉ bộ máy tích hợp; chưa có lệnh nhiều dòng.

### SCP khi thiết bị không có SFTP

Router, switch và thiết bị mạng thường từ chối SFTP. Khung Tệp nay chuyển sang **Chế độ SCP**: nhập đường dẫn rồi **Tải xuống** hoặc **Tải tệp lên…**, qua kết nối riêng của terminal ([#41](https://github.com/adramelech/MyXterm/pull/41)).

- Khi bật tổng kiểm tra, cả hai chiều được kiểm tra bằng SHA-256.
- Hỏi trước khi thay tệp đã có: SCP không thể ghi vào tên tạm.
- Chỉ tệp đơn; chưa có thư mục.

### Bổ sung nhỏ hơn

- tmux, vim và neovim có thể sao chép vào bảng nhớ tạm (OSC 52), chỉ ngay sau khi bạn nhập trong khung đó và tối đa 1 MB. ⌘+nhấp (Ctrl+nhấp trên Windows và Linux) mở địa chỉ web ([#34](https://github.com/adramelech/MyXterm/pull/34)).
- Bộ máy SSH tích hợp ưu tiên trao đổi khóa hậu lượng tử ML-KEM ([#37](https://github.com/adramelech/MyXterm/pull/37)).
- Website có trang [lộ trình](/roadmap) ([#42](https://github.com/adramelech/MyXterm/pull/42)).

## Đã sửa

- Ô Kết nối nhận địa chỉ `rdp://` và `vnc://`; đóng tab có RDP đang kết nối nêu phiên thay vì "0 phiên đang kết nối" ([#32](https://github.com/adramelech/MyXterm/pull/32)).
- Bản sửa chữ trắng không nhìn thấy trong chủ đề Tương phản cao đã merge ([#30](https://github.com/adramelech/MyXterm/pull/30)).
- Cập nhật thư viện cho cảnh báo bảo mật curve25519-dalek; bản dựng của chúng tôi không dùng mã bị ảnh hưởng ([#36](https://github.com/adramelech/MyXterm/pull/36)).
- Trang [quyền riêng tư](/privacy) nay nêu Cloudflare Web Analytics, không đặt cookie ([#35](https://github.com/adramelech/MyXterm/pull/35), [#39](https://github.com/adramelech/MyXterm/pull/39)).
- **Bản xem trước sao chép và dán RDP (vẫn đang rà soát, chưa merge):** sao chép nhiều tệp trong phiên từ xa chỉ đưa tệp đầu vào bảng nhớ tạm Mac, nên Finder dán một tệp. Nay mọi tệp vào bảng nhớ tạm và ghi thiếu dữ liệu được báo lỗi. Phát hiện trong kiểm thử trực tiếp với Windows Server 2022 ([a0cfb84](https://github.com/adramelech/MyXterm/commit/a0cfb84)).

## Chưa kiểm thử

Kiểm thử macOS và Windows trên GitHub hiện bị bỏ qua; các thay đổi chỉ đạt kiểm thử Linux. Proxy, SCP và Chạy lệnh trên các máy chủ chưa thử thủ công trên Windows hoặc Linux, giao diện mới chưa được kiểm tra trong ứng dụng đang chạy. SCP chưa gặp thiết bị mạng thật và SCP qua bộ máy OpenSSH hệ thống chưa kiểm thử đầu cuối.

Đã thử? Cho chúng tôi biết những gì hoạt động trong một [issue](https://github.com/adramelech/MyXterm/issues).
