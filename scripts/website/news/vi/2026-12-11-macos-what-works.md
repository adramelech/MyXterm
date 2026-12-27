---
title: "MobaXterm cho Mac? MyXterm 0.1.0 trên macOS"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm chỉ có Windows. MyXterm 0.1.0 là phần mềm SSH miễn phí có SFTP cho Mac: .dmg công chứng hoặc Homebrew, ~/.ssh/config, Keychain, RDP trong tab.
image: assets/shots1120/hosts-dark.png
image_alt: Trang Máy chủ trên Mac có phiên đã lưu gắn PROD, STG và LAB, chủ đề tối.
image_caption: macOS, 6 tháng 12, 2026. Máy chủ minh họa dùng địa chỉ tài liệu.
source: 66bd67618f6b
---

MobaXterm là chương trình Windows, nên không có MobaXterm cho Mac. MyXterm là lựa chọn thay thế miễn phí, mã nguồn mở: phần mềm SSH có trình duyệt SFTP, phát triển trên Mac. 0.1.0 chạy trên Mac Apple silicon và, với gói riêng, Mac Intel. Đây là những gì hoạt động, cách cài và những gì chưa kiểm thử. Chi tiết, từ Gatekeeper đến tên thiết bị serial, nằm trong hướng dẫn mới [MyXterm trên macOS](/articles/myxterm-on-macos).

## Cài đặt

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`, và `brew upgrade --cask myxterm` để cập nhật.
- **Ảnh đĩa:** `.dmg` từ [trang tải xuống](/download-macos); kéo MyXterm vào Applications. Cũng có `.zip` chứa cùng ứng dụng.

Ứng dụng được ký bằng Developer ID và Apple công chứng, nên macOS chỉ hỏi một lần có mở ứng dụng tải từ Internet không. Vẫn có thể kiểm tra tệp bằng `shasum -a 256` với `SHA256SUMS`.

## Những gì hoạt động

- **SSH** qua OpenSSH hệ thống theo mặc định, nên `~/.ssh/config`, tác nhân và khóa của bạn hoạt động như trong Terminal. Máy chủ trong `~/.ssh/config` được liệt kê ở thanh bên. Có thể chọn bộ máy tích hợp theo từng phiên.
- **Tệp và Commander:** SFTP cạnh terminal trên cùng kết nối, sao chép hai khung giữa Mac và máy chủ.
- **Mật khẩu** trong kho khóa đăng nhập, không đồng bộ iCloud và không bao giờ trong tệp. Secure Keyboard Entry bật khi trường mật khẩu nhận bàn phím.
- **Phím tắt** với ⌘, thanh menu gốc và Option làm Meta khi muốn.
- **Remote Desktop** trong tab (vẫn thử nghiệm), nên desktop máy chủ Windows nằm cạnh phiên SSH. VNC mở trong Screen Sharing; tab VNC tích hợp nằm trong [lộ trình](/roadmap).
- **Console serial** trên thiết bị `/dev/cu.*`, chuyển tiếp X11 với XQuartz.

Các ảnh này chụp trên macOS ngày 6 tháng 12, kết nối đến máy lab của dự án:

![Desktop Windows 11 qua Remote Desktop trong tab MyXterm](/assets/remote/rdp-windows-1-0.png)

## Giới hạn đã biết

- Gói Intel mới được khởi chạy trong CI, chưa thử thủ công, và chưa kiểm thử gì trên macOS trước 26.
- Chuyển tiếp X11 mới hoạt động một phần, tab Remote Desktop chưa thể kết nối GNOME Remote Desktop.
- Thu phóng terminal không được ghi nhớ sau khởi động lại.
- Serial kiểm thử trên cặp cổng ảo, chưa thử với bộ chuyển đổi USB thật.

## Hãy cho chúng tôi biết

Có gì lạ trên Mac của bạn? Bắt đầu [thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc mở [issue](https://github.com/adramelech/MyXterm/issues). Hầu hết bản sửa phát hành trong vài giờ đến vài ngày.
