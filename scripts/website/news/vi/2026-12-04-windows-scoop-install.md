---
title: Cài MyXterm trên Windows bằng Scoop
slug: windows-scoop-install
publish: 2026-12-04
kind: announcement
summary: MyXterm có bucket Scoop riêng: hai lệnh cài ứng viên phát hành trên Windows, tệp tải xuống được kiểm tra và dữ liệu giữ nguyên qua cập nhật.
source: e53cd93dee50
---

Từ ngày 4 tháng 12, 2026, MyXterm có bucket [Scoop](https://scoop.sh/) riêng, [adramelech/scoop-bucket](https://github.com/adramelech/scoop-bucket). Nếu đã dùng Scoop trên Windows, hai lệnh trong PowerShell cài ứng viên phát hành hiện tại:

```
scoop bucket add myxterm https://github.com/adramelech/scoop-bucket
scoop install myxterm/myxterm-rc
```

## Bổ sung

- **Gói `myxterm-rc`.** Đây là `.zip` portable từ [GitHub Releases](https://github.com/adramelech/MyXterm/releases), được Scoop giải nén, có lối tắt menu Start. Không cần quyền quản trị viên. Các ứng viên phát hành chưa được ký mã.
- **Tệp tải xuống được kiểm tra.** Scoop so sánh tệp với SHA-256 công bố cùng bản phát hành và từ chối nếu khác.
- **Dữ liệu giữ nguyên qua cập nhật.** Cài đặt, phiên, nhật ký và máy chủ SSH tin cậy nằm trong thư mục persist của Scoop, `~\scoop\persist\myxterm-rc\data`, nên vẫn còn qua cập nhật và cài lại. `scoop uninstall --purge myxterm-rc` cũng xóa chúng. Mật khẩu đã lưu nằm trong Windows Credential Manager như thường lệ.
- **Tự nhận bản mới.** Bucket kiểm tra GitHub Releases mỗi bốn giờ và nhận ứng viên phát hành mới mà không cần thao tác.
- **MyXterm biết mình đến từ Scoop.** Từ ứng viên phát hành tiếp theo, bản cài kiểu này không còn tự thay tệp khi kiểm tra tìm được bản mới. Trang Cập nhật hiển thị lệnh thay thế: `scoop update myxterm-rc`. Điều đó giữ đúng phiên bản mà Scoop ghi nhận. Đến lúc đó, trong 0.1.0-rc.5, cập nhật bằng lệnh đó, không cập nhật trong ứng dụng.

Chi tiết trên [trang tải xuống Windows](/download-windows) và [MyXterm lưu dữ liệu ở đâu](https://github.com/adramelech/MyXterm/blob/main/docs/user/DATA_LOCATIONS.md).

## Đã sửa

Không có trong bài này.

## Chưa kiểm thử

- Cài đặt đạt trên runner GitHub Actions `windows-latest`, trong [các kiểm tra](https://github.com/adramelech/scoop-bucket/actions) riêng của bucket. Chưa thử thủ công trên desktop Windows 10 hoặc 11.
- Cách MyXterm nhận biết bản cài Scoop có kiểm thử tự động bố cục thư mục, chưa chạy trong bản cài Scoop thật.

Nếu thử, hãy cho chúng tôi biết trải nghiệm trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
