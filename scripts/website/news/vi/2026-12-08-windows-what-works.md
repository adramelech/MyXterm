---
title: "Phần mềm SSH miễn phí cho Windows: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, phần mềm SSH miễn phí có SFTP cho Windows 10 và 11: MSI, zip hoặc Scoop, tab PowerShell và WSL, RDP, những gì chưa kiểm thử.
image: assets/os/windows-hosts-dark.png
image_alt: Trang Máy chủ trên Windows 11 với phiên đã lưu gắn PROD, STG và LAB, chủ đề tối.
image_caption: Windows 11, 6 tháng 12, 2026. Máy chủ minh họa dùng địa chỉ tài liệu.
source: c871430e8463
---

MyXterm 0.1.0 là phần mềm SSH miễn phí, mã nguồn mở có trình duyệt SFTP cho Windows 10 và 11 trên PC x64. Bài này tóm tắt những gì hoạt động, cách cài và những gì chưa kiểm thử. Mọi chi tiết, từ tab WSL đến cổng COM, nằm trong hướng dẫn mới [MyXterm trên Windows](/articles/myxterm-on-windows).

## Cài đặt

- **Trình cài đặt:** `.msi` cài cho mọi người dùng vào `C:\Program Files\MyXterm` và nâng cấp tại chỗ. Cài đặt im lặng: `msiexec /i <file>.msi /qn`.
- **Portable:** `.zip` không cần trình cài đặt hay quyền quản trị viên. Phiên, cài đặt và máy chủ tin cậy nằm trong thư mục `data` cạnh `myxterm.exe`, nên cũng chạy từ USB.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, rồi `scoop install myxterm/myxterm`.
- **Microsoft Store:** gửi ngày 4 tháng 12 và vẫn đang chứng nhận.

Tệp Windows chưa được ký mã nên SmartScreen hiển thị "Windows protected your PC". Kiểm tra tệp với `SHA256SUMS`, sau đó chọn **More info** và **Run anyway**. Mọi tệp có trên [trang tải xuống](/download-windows).

## Những gì hoạt động

- **Tab cục bộ:** PowerShell 7 hoặc Windows PowerShell mặc định; cmd, Git Bash, MSYS2, Cygwin và mọi bản phân phối WSL trong bộ chọn shell.
- **SSH:** bộ máy tích hợp mặc định, vì OpenSSH trong Windows không thể chia sẻ một kết nối giữa các khung; có thể chọn OpenSSH hệ thống theo phiên. Khóa máy chủ được kiểm tra ở lần kết nối đầu và lưu trong cùng tệp `known_hosts` như OpenSSH.
- **Tệp và Commander:** SFTP cạnh terminal trên cùng kết nối, sao chép hai khung giữa PC và máy chủ.
- **Remote Desktop** trong tab (vẫn thử nghiệm), hoặc trong Remote Desktop Connection nếu thích. VNC mở trong trình xem VNC của bạn; tab VNC tích hợp nằm trong [lộ trình](/roadmap). Console serial trên cổng COM.
- **Mật khẩu** trong Windows Credential Manager, không bao giờ trong tệp.
- **Phím tắt** với Ctrl+Shift, như Windows Terminal. Ký tự AltGr như @ và { hoạt động trong terminal.

Mỗi bản phát hành từ 0.1.0-rc.1 được kiểm thử thủ công trên Windows 11 và Windows Server 2022 trước khi công bố, gồm SSH, SFTP và Remote Desktop. Với ứng viên phát hành 5, kiểm thử bao gồm trình cài đặt, tab PowerShell và cmd, chia khung, SSH bằng khóa, SFTP, chuyển tiếp cổng và proxy SOCKS. Các ảnh này chụp trên Windows 11 ngày 6 tháng 12, SSH tới cùng PC:

![Hai khung PowerShell trong một tab, mỗi khung đánh dấu LOCAL](/assets/os/windows-terminal-split-dark.png)
![Thẻ khóa máy chủ mới với dấu vân tay SHA256 và nút Tin cậy và lưu, Tin cậy một lần và Hủy](/assets/os/windows-hostkey-dark.png)
![Terminal SSH cạnh khung Tệp (SFTP)](/assets/os/windows-files-dark.png)
![Commander: PC này và máy chủ cạnh nhau, với bản sao đã xác minh](/assets/os/windows-commander-dark.png)
![Đóng tab PROD sẽ hỏi trước](/assets/os/windows-prod-strip-dark.png)

## Giới hạn đã biết

- Chưa ký mã, chưa có bản ARM64.
- Chưa thử thủ công trên Windows: serial với bộ chuyển đổi thật, chuyển tiếp X11, tỷ lệ hiển thị 125% và 150%, cập nhật trong ứng dụng.
- Phím tắt có Shift và phím dấu câu theo bố cục US: trên bố cục tiếng Đức, Ctrl+Shift+, không mở Cài đặt.

## Hãy cho chúng tôi biết

Phát hiện vấn đề hoặc có gì hoạt động khác trên PC của bạn? Bắt đầu [thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc mở [issue](https://github.com/adramelech/MyXterm/issues). Hầu hết bản sửa phát hành trong vài giờ đến vài ngày.
