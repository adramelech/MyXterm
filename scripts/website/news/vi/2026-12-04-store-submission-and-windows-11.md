---
title: MyXterm tới Microsoft Store và RC5 gặp Windows 11
slug: store-submission-and-windows-11
publish: 2026-12-04
kind: announcement
summary: MyXterm 0.1.0-rc.5 đã gửi tới Microsoft Store và chờ rà soát. Chúng tôi cũng thử thủ công RC5 trên Windows 11: những gì hoạt động và đang sửa.
source: debced16e6dc
---

Ngày 4 tháng 12, 2026, chúng tôi gửi [MyXterm 0.1.0-rc.5](/news/release-candidate-5) tới Microsoft Store. Rà soát (chứng nhận) của Microsoft thường mất một đến ba ngày làm việc; chúng tôi sẽ đăng lại khi mục niêm yết hoạt động. Đến lúc đó, người dùng Windows có thể dùng `.msi` hoặc `.zip` portable từ [trang tải xuống](/download).

## Vì sao có bản Store

- **Không có cảnh báo SmartScreen.** Tệp Windows chưa được ký mã, nên Windows cảnh báo về `.msi`; Microsoft ký gói Store khi phân phối.
- **Cập nhật bởi Windows.** Windows cài và cập nhật như ứng dụng Store khác; kiểm tra cập nhật riêng của MyXterm tắt ở đó. Như mọi bản MyXterm, miễn phí và không cần tài khoản.
- **Cùng ứng dụng.** Dựng bởi cùng CI từ cùng commit như bản GitHub.

Ảnh chụp trên mục niêm yết lấy từ bản Windows thật, với máy chủ giả lập và địa chỉ tài liệu:

![Trang Máy chủ trên Windows](/assets/news/store-windows/hosts.png)
![Hai khung PowerShell cạnh nhau](/assets/news/store-windows/split.png)
![Bảng lệnh](/assets/news/store-windows/palette.png)
![Chủ đề Sáng](/assets/news/store-windows/light.png)

## RC5 trên Windows 11, kiểm thử thủ công

RC5 trải qua hai vòng kiểm thử thủ công trên máy thử mới với Windows 11 Enterprise 24H2.

### Những gì hoạt động

- **Cài đặt.** `.msi` tải bằng Edge khớp `SHA256SUMS`. Edge và SmartScreen cảnh báo tệp "không thường được tải xuống" và không rõ nhà phát hành, như dự kiến với tệp chưa ký; Smart App Control không chặn. **Giới thiệu** hiển thị 0.1.0-rc.5.
- **Shell cục bộ.** PowerShell và cmd trong tab, màu, tìm kiếm lịch sử cuộn, Ctrl+Shift+C / Ctrl+Shift+V. Dán bằng chuột phải hoạt động khi bật (**Cài đặt › Terminal › Dán bằng chuột**; mặc định tắt).
- **Tab và khung.** Đổi tên, nhân bản, sắp xếp lại, chia khung, **Đóng các tab khác**, Ctrl+Shift+T và bảng lệnh bằng Ctrl+Shift+P.
- **SSH, SFTP và tunnel.** Đăng nhập bằng khóa, kiểm tra khóa máy chủ khi kết nối lần đầu (không hỏi sau đó), tải xuống, tải lên với lựa chọn "tệp đã tồn tại", chuyển tiếp cổng cục bộ và proxy SOCKS.
- **Bảng nhớ tạm qua Remote Desktop.** Văn bản Cyrillic đi cả hai chiều giữa Mac và Windows nguyên vẹn.
- **Chủ đề.** Tối, Sáng và Tương phản cao; phóng to, khôi phục và bố cục Snap Windows 11 (Win+Z).
- **Xuất.** Dữ liệu đầu ra terminal lưu dạng văn bản và HTML.
- **Bộ nhớ.** Bản thân MyXterm dùng khoảng 15 MB khi không có tab và 149 MB với 30 tab PowerShell, 0% CPU khi rảnh; hộp thoại thoát đếm đủ 30 phiên.
- **Gỡ cài đặt.** **Settings › Apps** xóa chương trình và giữ các phiên đã lưu.

Phần mềm Remote Desktop tích hợp cũng lần đầu đăng nhập Windows 11 bằng Network Level Authentication (NLA).

### Phát hiện và đang sửa cho RC6

- **Thẻ đăng nhập Remote Desktop:** Tab không di chuyển giữa trường tên người dùng và mật khẩu; khi máy chủ cần NLA và chưa nhập mật khẩu, các trường biến mất; thông tin đăng nhập đã lưu có thể tên "RDP RDP …". Đã sửa ([#138](https://github.com/adramelech/MyXterm/pull/138)).
- **SSH:** nếu tệp khóa phiên không tồn tại, MyXterm âm thầm hỏi mật khẩu thay vì báo thiếu tệp.
- **Khung Tệp:** khi đổi tên tệp, Ctrl+A không chọn tên cũ, nên tên mới được thêm vào đó.
- **Thanh tiêu đề:** trên Windows theo chế độ sáng hoặc tối của Windows, không theo chủ đề MyXterm.

### Chưa kiểm thử

- Cập nhật từ trong ứng dụng trên Windows và lần khởi động đầu với hồ sơ trống: đang chạy.
- Tỷ lệ hiển thị 125% và 150%: không thể đổi qua Remote Desktop.
- Narrator ngoài chức năng cơ bản và 60 tab (máy thử có 4 GB bộ nhớ).
- Chuyển tiếp X11 và Remote Desktop đến máy khác từ trong Windows.

Phát hiện gì? Cho chúng tôi biết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
