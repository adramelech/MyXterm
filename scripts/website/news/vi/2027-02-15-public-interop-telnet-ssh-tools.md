---
title: Kiểm thử Telnet, SSH và công cụ mạng với máy chủ công khai
slug: public-interop-telnet-ssh-tools
publish: 2027-02-15
summary: Kiểm thử chỉ đọc 6 dịch vụ Telnet, 4 triển khai SSH và công cụ mạng ngày 28 tháng 11, 2026. Phát hiện và sửa 2 lỗi thực tế.
source: 41bbdb8031f6
---

Kiểm thử với mã của chính mình chỉ chứng minh mã đó tự tương thích với chính nó. Ngày 28 tháng 11, 2026, phần mềm Telnet, bộ máy SSH tích hợp và công cụ mạng của MyXterm đã được chạy thử với các dịch vụ công khai dành cho truy cập ẩn danh. Bản ghi chi tiết ở [PUBLIC_INTEROP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/f9b76f6e4d3b69458f12ea57a6480626d7d6d765/docs/testing/PUBLIC_INTEROP_2026-11-28.md).

## Quy tắc

Mỗi lần chạy đều nhẹ và chỉ đọc: một kết nối cho mỗi máy chủ và chế độ, không tài khoản, không mật khẩu (kể cả mật khẩu demo được công bố), không mở kênh SSH và không quét dải địa chỉ. RDP và VNC được chủ ý loại bỏ vì không có máy chủ thử nghiệm công khai hợp lệ cho hai giao thức này.

## Telnet: 6 máy chủ, một lỗi

Một trình kiểm tra chạy phần mềm thực qua bộ ghi từng byte theo cả hai chiều. Sau đó kiểm tra văn bản MyXterm hiển thị khớp từng byte với kết quả giải mã độc lập dữ liệu do máy chủ gửi. Các máy chủ là telehack.com, freechess.org, nethack.alt.org, towel.blinkenlights.nl, aardmud.org và một BBS dành cho người đam mê. Chúng đề nghị xác thực, mã hóa, nén MUD, GMCP và chế độ dòng, nhưng phần mềm từ chối. Luồng hiển thị khớp với dữ liệu tham chiếu trên mọi máy chủ, không có vòng lặp thương lượng.

**Lỗi:** BBS hỏi loại terminal trước khi chính thức chấp nhận đề nghị gửi của MyXterm. Phần mềm chỉ trả lời khi tùy chọn được thống nhất, nên máy chủ không bao giờ biết đang giao tiếp với `xterm-256color`. Vì chính MyXterm đưa ra đề nghị, yêu cầu như vậy được tính là chấp nhận, cũng như cách BSD telnet hoạt động. Đã sửa trong [559f224](https://github.com/adramelech/MyXterm/commit/559f224), với kiểm thử hồi quy thất bại trên mã cũ.

## SSH: 4 triển khai, một lỗi

Bộ máy tích hợp kết nối tới github.com, gitlab.com, test.rebex.net và máy chủ ssh-chat, chỉ đề nghị khóa dùng một lần vừa tạo, chưa đăng ký ở đâu. Dùng tệp known_hosts tạm thời và không bao giờ đọc `~/.ssh`. Các lần chạy bao gồm lần dùng đầu tiên, khóa ghim, khóa ghim dạng băm và khóa ghim cố ý sai. Dấu vân tay khóa máy chủ khớp thông tin GitHub và GitLab công bố; trên cả hai, khóa ghim sai bị từ chối là "khóa máy chủ đã thay đổi" trước khi bắt đầu xác thực. Trên ssh-chat, nơi chấp nhận mọi khóa công khai, khóa dùng một lần đăng nhập được và bộ máy ngắt kết nối ngay mà không mở kênh.

**Lỗi:** khi đăng nhập ssh-chat, bộ máy báo HMAC bên cạnh `chacha20-poly1305`. HMAC đó được thương lượng nhưng không bao giờ dùng vì mã hóa AEAD có kiểm tra tính toàn vẹn riêng, và `ssh -v` in `<implicit>` cho chúng. Hiển thị thuật toán không bảo vệ gì trong giao diện bảo mật là dễ gây hiểu lầm. Đã sửa trong [035a9d1](https://github.com/adramelech/MyXterm/commit/035a9d1), kèm kiểm thử.

## Công cụ mạng

Kiểm tra cổng với github.com và scanme.nmap.org (máy chủ do dự án Nmap cung cấp cho mục đích này) hiển thị chính xác cổng mở, đóng và bị lọc. Cũng kiểm tra DNS thành công và thất bại, ping có phản hồi và mất toàn bộ, cùng traceroute có chặng im lặng và chặng qua nhiều router. Không phát hiện lỗi.

## Những gì chưa kiểm thử

Mọi lần chạy đều từ một Mac qua IPv4. Telnet chưa được kiểm thử với thiết bị mạng thực, còn đăng nhập SSH bằng mật khẩu, shell, SFTP và chuyển tiếp cổng chưa được kiểm thử qua Internet. Bản ghi cũng liệt kê các bước tiếp theo, như hiển thị thuật toán đã thương lượng khi đăng nhập thất bại và cảnh báo máy chủ không có trao đổi khóa nghiêm ngặt.
