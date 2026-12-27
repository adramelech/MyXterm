---
title: Remote Desktop Gateway và nhiều màn hình trong MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 truy cập desktop Windows qua Remote Desktop Gateway và trải một desktop trên mọi màn hình, miễn phí và mã nguồn mở.
source: 27aa0b5e426b
---

Hai chức năng mà người làm việc với desktop Windows thường yêu cầu trước tiên đã có trong [MyXterm 1.0.0](/docs/changelog#v1.0.0): RDP qua **Remote Desktop Gateway** và **một màn hình từ xa trên nhiều màn hình**. Cả hai đều miễn phí, như mọi thứ trong MyXterm.

## Qua gateway, không cần VPN

Nhiều công ty chỉ cho truy cập máy tính trong mạng nội bộ qua gateway trên cổng 443. Sửa phiên RDP, đánh dấu **Qua Remote Desktop Gateway** và nhập địa chỉ. Desktop mở trong tab cạnh các phiên SSH, trên macOS, Windows và Linux.

- Một lần đăng nhập cho gateway và máy tính, hoặc một lần cho mỗi bên. Mật khẩu chỉ được gửi sau khi đã kiểm tra chứng chỉ của nơi nhận.
- Dải trên desktop nêu đường đi, gateway › máy tính, và những gì gateway cấm.
- Nếu có lỗi, bạn biết lỗi ở gateway hay máy tính và lý do.
- Nhập từ tệp `.rdp`, Remote Desktop Connection Manager, mRemoteNG và Remmina sẽ điền gateway.

![Desktop Windows Server 2022 trong tab MyXterm; dải phía trên ghi gateway.example.net › anna@app-01.example.net và có nút Dùng các màn hình.](/assets/remote/rdp-gateway-strip-1-0.png)

[Hướng dẫn từng bước, thông tin cần hỏi quản trị viên và các lỗi thường gặp](/articles/rd-gateway-client-mac-windows-linux).

## Một desktop trên tất cả màn hình

Trên Mac hoặc PC Windows, nhấn **Dùng các màn hình** phía trên desktop đang kết nối. Mỗi màn hình có cửa sổ toàn màn hình riêng. Windows từ xa nhận các màn hình thật, mỗi màn hình có tỷ lệ riêng, nên cửa sổ phóng to chiếm một màn hình chứ không phải tất cả.

![Một desktop Windows Server 2022 trên 2 màn hình: Notepad bên trái, File Explorer bên phải, mỗi bên dưới dải MyXterm nêu gateway và máy tính.](/assets/remote/rdp-two-monitors-1-0.png)

Có thể chọn một số màn hình và giữ các màn hình khác cho chương trình của mình. **Quay về một cửa sổ**, đóng cửa sổ hoặc rút màn hình không bao giờ ngắt kết nối.

[Cách dùng, tỷ lệ hiển thị và giới hạn](/articles/rdp-multiple-monitors-mac-windows).

## Những phần mềm khác có cả hai tính năng

Chúng tôi đọc trang của 16 chương trình và các chương trình mã nguồn mở nhỏ hơn ngày 26 tháng 12, 2026. MobaXterm có cả hai trên Windows. Royal TS và Remote Desktop Manager có cả hai nhưng không phải mã nguồn mở. Remmina có cả hai trên Linux. MyXterm là chương trình miễn phí, mã nguồn mở duy nhất chúng tôi tìm được có thể tự thực hiện cả hai trong cửa sổ riêng trên macOS và Windows, bên cạnh SSH, SFTP và VNC. [Bảng có nguồn cho từng dòng](/articles/rd-gateway-client-mac-windows-linux#compare) cho thấy từng chương trình có gì. Nếu chúng tôi bỏ sót chương trình nào, hãy cho biết để bổ sung.

## Những gì chưa hoạt động

- Gateway phải chấp nhận tên người dùng và mật khẩu. Microsoft Entra ID, yếu tố xác thực thứ hai, thẻ thông minh và Kerberos không hoạt động ở đó; dùng ứng dụng riêng của Microsoft cho các trường hợp này.
- Chúng tôi thử gateway thật, Windows Server 2022, từ Mac và Windows 11. Tài khoản domain và gateway khác chưa được kiểm thử.
- Nhiều màn hình hoạt động trên macOS và Windows, không có trên Linux. Đã thử trên Windows 11 với 2 màn hình qua gateway đó; trên macOS mới chỉ có kiểm thử tự động. Máy từ xa phải chạy Windows 8.1, Windows Server 2012 R2 trở lên.

MyXterm 1.0.0 có trên [trang tải xuống](/download). Gateway của bạn hoạt động khác? Hãy viết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [mở issue](https://github.com/adramelech/MyXterm/issues) kèm văn bản trong Chi tiết, không có tên và địa chỉ. Chúng tôi thường sửa trong vài giờ đến vài ngày.
