---
title: "MobaXterm cho Linux? MyXterm 0.1.0 trên Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm chỉ có Windows. MyXterm 0.1.0 là phần mềm SSH miễn phí có SFTP cho Linux: .deb, .rpm hoặc AppImage, Wayland, X11, kho khóa và serial.
image: assets/os/linux-hosts-dark.png
image_alt: Trang Máy chủ trên Linux với phiên đã lưu gắn PROD, STG và LAB, chủ đề tối.
image_caption: Linux, 6 tháng 12, 2026. Máy chủ minh họa dùng địa chỉ tài liệu.
source: ea9e70f42dea
---

MobaXterm là chương trình Windows, nên không có MobaXterm cho Linux. MyXterm là lựa chọn thay thế miễn phí, mã nguồn mở: phần mềm SSH có trình duyệt SFTP, và 0.1.0 chạy trên desktop Linux x64 với Wayland hoặc X11 có trình điều khiển Vulkan. Đây là những gì hoạt động, cách cài và những gì chưa kiểm thử. Chi tiết, từ quy tắc cửa sổ đến nhóm `dialout`, nằm trong hướng dẫn mới [MyXterm trên Linux](/articles/myxterm-on-linux).

## Cài đặt

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Giữ `./` để apt dùng tệp cục bộ.
- **Fedora, RHEL và tương thích, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`, hoặc `sudo zypper install` với cùng tệp.
- **Ở nơi khác:** AppImage (cần FUSE hoặc `--appimage-extract-and-run`) hoặc `.tar.gz` portable, giữ dữ liệu trong thư mục cạnh chương trình.

Các gói chưa có chữ ký GPG; kiểm tra bằng `sha256sum -c SHA256SUMS --ignore-missing`. Mọi tệp nằm trên [trang tải xuống](/download-linux).

Hàng đêm CI cài, khởi chạy, nâng cấp và gỡ gói trong container mới: `.deb` trên Ubuntu 22.04, 24.04, 26.04 và Debian 12, `.rpm` trên Rocky Linux 9, AlmaLinux 9 và Fedora, AppImage trên Ubuntu 24.04. Trong thử nghiệm thủ công, MyXterm chạy trên desktop GNOME Ubuntu 26.04 dùng Wayland và X11.

## Những gì hoạt động

- **SSH** qua OpenSSH hệ thống theo mặc định, nên `~/.ssh/config`, tác nhân và khóa của bạn hoạt động như trong terminal. Máy chủ trong `~/.ssh/config` được liệt kê ở thanh bên. Có thể chọn bộ máy tích hợp theo từng phiên.
- **Tệp và Commander:** SFTP trên cùng kết nối, sao chép hai khung giữa máy tính và máy chủ.
- **Mật khẩu** trong Secret Service: GNOME Keyring, KWallet hoặc KeePassXC. Nếu không có, MyXterm báo rõ và không bao giờ chuyển sang lưu tệp.
- **Console serial:** thêm mình vào nhóm `dialout` (`uucp` trên Arch) một lần rồi đăng nhập lại.
- **Remote Desktop** trong tab (vẫn thử nghiệm), với xrdp và máy chủ Windows; Remmina hoặc FreeRDP nếu thích. VNC mở trong vncviewer hoặc Remmina; tab VNC tích hợp nằm trong [lộ trình](/roadmap).
- **Phím tắt** với Ctrl+Shift, như GNOME Terminal.

Các ảnh này chụp trên desktop Linux ngày 6 tháng 12, SSH tới chính máy tính đó:

![Tab chia thành hai khung terminal](/assets/os/linux-terminal-split-dark.png)

## Giới hạn đã biết

- Chỉ x64, chưa có chữ ký GPG và kho apt hay dnf.
- Wayland được kiểm tra ít hơn X11, desktop ngoài GNOME chưa được kiểm thử thủ công.
- Tab Remote Desktop chưa thể kết nối GNOME Remote Desktop; chuyển tiếp X11 mới hoạt động một phần.
- Serial với bộ chuyển đổi thật và phương thức nhập như IBus, fcitx5 chưa được kiểm thử trên Linux.

## Hãy cho chúng tôi biết

Dùng bản phân phối hoặc desktop khác? Cho chúng tôi biết trải nghiệm. Bắt đầu [thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc mở [issue](https://github.com/adramelech/MyXterm/issues); hầu hết bản sửa phát hành trong vài giờ đến vài ngày.
