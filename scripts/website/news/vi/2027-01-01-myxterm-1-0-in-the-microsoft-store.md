---
title: MyXterm 1.0 đã có trên Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft đã duyệt MyXterm 1.0.0: bản ổn định cho Windows 11, miễn phí, do Microsoft ký và không có cảnh báo SmartScreen.
source: 7f12c5a7d45d
---

Microsoft đã duyệt **MyXterm 1.0.0**, và bản này có trên Microsoft Store từ ngày 1 tháng 1 năm 2027: [tải MyXterm từ Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). Đây là bản ổn định, miễn phí như mọi cách cài đặt khác. Microsoft ký bản này nên SmartScreen không cảnh báo khi cài đặt. Cần Windows 11.

![MyXterm: cây phiên ở bên trái, terminal SSH ở giữa và bảng tệp (SFTP) ở bên phải.](/assets/shots1120/v1-workstation-dark.png)

## Nếu bạn đã cài MyXterm từ Store

Trước đây Store có bản 0.1.5. Bản mới sẽ tự đến, bạn không cần làm gì. Nếu không muốn chờ, hãy kiểm tra cập nhật trong ứng dụng Store. Các phiên, thiết lập và mật khẩu đã lưu vẫn được giữ nguyên.

## Có gì mới so với 0.1.5

- **Remote Desktop** qua [Remote Desktop Gateway](/articles/rd-gateway-client-mac-windows-linux) và trên [nhiều màn hình](/articles/rdp-multiple-monitors-mac-windows), có âm thanh và thư mục chia sẻ nếu bạn cho phép.
- **FTP, FTPS và lưu trữ S3** trong Commander hai bảng, bên cạnh SFTP.
- **Giám sát máy chủ**: tải, bộ nhớ, đĩa và mạng của máy chủ Linux trong lúc bạn làm việc, không cần cài gì lên máy chủ.
- **Shell quản trị viên**: Command Prompt và PowerShell trong cửa sổ riêng, nay có cả trong bản từ Store.
- **Máy chủ X cho Windows**, còn thử nghiệm và tắt cho đến khi bạn bật cho một phiên.

[Tin về bản 1.0](/news/myxterm-1-0-0) giới thiệu phần còn lại kèm hình ảnh, còn [ghi chú phát hành](/docs/changelog#v1.0.0) liệt kê mọi thay đổi.

## Chọn Store hay tải trực tiếp?

- **Microsoft Store**: Windows 11, do Microsoft ký, được Store cập nhật. Bản này không có chế độ di động và không có mục dành cho thư mục trong menu của Explorer.
- **.zip, .msi, Scoop và Chocolatey**: Windows 10 và 11. Các tệp này chưa được ký mã nên SmartScreen cảnh báo trước lần chạy đầu tiên. Các bước có trên [trang tải cho Windows](/download-windows).

Các bản tải trực tiếp đã lên 1.0.1. Bản đó chủ yếu sửa phần cập nhật của tệp .zip di động, thứ mà bản từ Store không dùng. Microsoft kiểm tra từng phiên bản trước khi phát hành, nên Store có thể chậm hơn vài ngày.

## Hãy cho chúng tôi biết

Có gì trong bản từ Store hoạt động khác với mong đợi của bạn không? Hãy mở một [thảo luận trên GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [tạo issue](https://github.com/adramelech/MyXterm/issues). Chúng tôi thường sửa trong vài giờ đến vài ngày.
