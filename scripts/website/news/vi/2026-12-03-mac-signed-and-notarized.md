---
title: MyXterm cho Mac nay được ký và Apple công chứng; Microsoft Store cùng RC1
slug: mac-signed-and-notarized
publish: 2026-12-03
kind: announcement
summary: Bản Mac nay được ký bằng Developer ID và Apple công chứng, nên macOS mở không cảnh báo. Microsoft Store và Homebrew đến cùng RC1.
source: 52271690d222
---

Cho đến hôm nay, mọi bản tải MyXterm cho Mac đều chưa ký và macOS báo như vậy: "unidentified developer", hay thậm chí "damaged". Điều đó nay thay đổi. Mọi thông tin bên dưới là trạng thái ngày 3 tháng 12, 2026.

## Có gì mới

### Có chữ ký và công chứng trên macOS

Bản Mac từ nhánh chính nay được ký bằng Apple Developer ID của dự án, **Developer ID Application: Pavel Stegnii**, và Apple công chứng ([#98](https://github.com/adramelech/MyXterm/pull/98)). Chúng tôi kiểm tra bản đầu tiên, build 0bbbf8d, trong nhật ký dựng: `spctl` báo `source=Notarized Developer ID` cho cả ứng dụng và .dmg, vé công chứng được đính vào cả hai. Đính vé nghĩa là Mac có thể kiểm tra vé mà không cần hỏi Apple trước.

Với bạn, điều này nghĩa là nhấp đúp mở MyXterm. Lần đầu, macOS hỏi một lần có mở ứng dụng tải từ Internet không, như mọi ứng dụng ngoài App Store. Không cần vào **Privacy & Security** để chọn **Open Anyway**, không cần lệnh `xattr`. Bài [Cài MyXterm có an toàn không?](/articles/is-myxterm-safe-to-install) chỉ cách tự kiểm tra chữ ký trong Terminal.

Biểu tượng **Trail** mới cũng có trong ứng dụng: Dock và Finder nay hiển thị nó ([#96](https://github.com/adramelech/MyXterm/pull/96), [#108](https://github.com/adramelech/MyXterm/pull/108)). Cửa sổ Giới thiệu vẫn hiển thị ô cũ; bản sửa đang được rà soát.

### Homebrew, cùng RC1

Homebrew tap đã sẵn sàng. Khi v0.1.0-rc.1 được công bố, lệnh này sẽ cài ứng viên phát hành:

```
brew install --cask adramelech/tap/myxterm@rc
```

Chưa hoạt động: tap nhận cask đầu tiên cùng RC1.

### Microsoft Store, cùng RC1

Tài khoản nhà phát triển và tên Store đã thiết lập. Tác vụ gửi mỗi bản phát hành đến Store từ quy trình phát hành đang được rà soát. Bản đầu gửi Microsoft cùng RC1. Rà soát Microsoft thường mất một đến ba ngày làm việc. Sau khi được chấp thuận, trang Store sẽ là apps.microsoft.com/detail/9P17PJMVCL8P. Chưa hoạt động, và MyXterm hôm nay chưa có trên Store.

Vì sao Store quan trọng: Microsoft ký những gì phân phối, nên bản cài Store không hiển thị cảnh báo SmartScreen. Tệp .msi và .zip trên GitHub hiện vẫn chưa ký, nên Windows có thể cảnh báo với chúng.

## Đã sửa

- Thông báo "damaged" và "unidentified developer" trên macOS cho bản dựng từ 0bbbf8d trở đi.
- Biểu tượng Dock trống trên macOS mới nhất ([#88](https://github.com/adramelech/MyXterm/discussions/88)).

## Chưa kiểm thử

- Chữ ký được kiểm tra trong nhật ký dựng, chưa bằng cách tải bản xem trước trên Mac sạch rồi mở.
- Bản Mac chỉ dành cho Apple silicon. Chưa có bản Intel.
- Lệnh Homebrew và mục niêm yết Store chỉ có thể kiểm thử khi RC1 tồn tại.

Mọi tệp tải xuống vẫn đi kèm tệp `SHA256SUMS`, MyXterm vẫn miễn phí, không tài khoản và không thu thập dữ liệu từ xa. Có câu hỏi hay vẫn thấy cảnh báo? Cho chúng tôi biết trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions).
