---
title: Sao chép và dán trong tab RDP, gói Linux chạy trên nhiều hệ thống hơn
slug: rdp-clipboard-and-linux-packages
publish: 2026-11-29
kind: announcement
summary: Văn bản và tệp nay đi hai chiều giữa máy tính và tab RDP. Cùng sửa gói Linux và chủ đề Tương phản cao.
source: 8ee8256d808e
---

Nội dung này đang rà soát và kiểm thử; sẽ đến bản xem trước tiếp theo khi rà soát xong. Trước tiên là tính năng mới, rồi bản sửa.

## Bổ sung

### Sao chép và dán văn bản trong tab RDP

Văn bản nay đi hai chiều giữa máy tính và phiên từ xa ([501154b](https://github.com/adramelech/MyXterm/commit/501154b)).

- Sao chép trên Mac hoặc PC, nhấp vào desktop từ xa rồi dán. Trên macOS, **⌘C, ⌘X và ⌘V** cũng hoạt động trong phiên từ xa; được gửi dưới dạng Ctrl+C/X/V, như phần mềm Mac của Microsoft.
- Sao chép trong phiên từ xa và dán trên máy tính.
- Văn bản chỉ đi qua khi máy từ xa yêu cầu trong lúc tab đó giữ bàn phím; tối đa 1 MB, không bao giờ cắt.
- Máy từ xa tự sao chép gì đó không thể thay thế bảng nhớ tạm của bạn: văn bản chỉ đến ngay sau khi bạn dùng tab. Nếu không, **Sao chép văn bản từ xa** xuất hiện trên dải tab.
- Trên máy chủ production (PROD), văn bản chỉ đi qua khi bạn dán, dán nhiều dòng cần nhấn lần hai.

Đã kiểm tra thủ công với Windows Server 2022.

### Sao chép tệp đến và từ tab RDP

Tệp cũng hoạt động hai chiều ([e3b3dd9](https://github.com/adramelech/MyXterm/commit/e3b3dd9), [caf639c](https://github.com/adramelech/MyXterm/commit/caf639c)).

- **Từ máy tính của bạn:** sao chép tệp trong Finder hoặc Explorer và nhấn ⌘V hoặc Ctrl+V trong thư mục từ xa. Cũng có thể thả tệp vào desktop từ xa hoặc dùng **Gửi tệp…**. Tệp được lấy khỏi bảng nhớ tạm từ xa khi bạn rời tab.
- **Từ máy từ xa:** sao chép tệp ở đó, bản sao nhỏ (tối đa 256 MB và 200 tệp) đến bảng nhớ tạm, sẵn sàng dán trong Finder hoặc Explorer. Bản sao lớn hơn chờ **Sao chép vào bảng nhớ tạm** hoặc **Lưu tệp từ xa…**.
- Không bao giờ ghi đè: tệp đã tồn tại nhận tên mới như "report (1).pdf". Tên nguy hiểm bị bỏ qua và liệt kê. Tệp đã lưu được đánh dấu là đã tải xuống, như trình duyệt làm.
- Không dành cho máy chủ PROD. Chưa sao chép thư mục.

Kiểm tra với Windows Server 2022: hai tệp mỗi chiều đến khớp từng byte.

### RDP trong tab từ gói Linux

`.deb`, `.rpm` và AppImage nay chứa trình hỗ trợ RDP, nên RDP trong tab hoạt động ngay sau khi cài ([65b0e65](https://github.com/adramelech/MyXterm/commit/65b0e65)). Trên máy tính không có phần mềm RDP riêng (không Remmina hay FreeRDP), phiên RDP mở trong tab MyXterm thay vì báo lỗi ([1a71b27](https://github.com/adramelech/MyXterm/commit/1a71b27)).

## Đã sửa

- **Gói Linux trên hệ thống cũ.** `.rpm` không cài được trên Rocky Linux 9 do chương trình cần thư viện C mới hơn RHEL 9, Debian 12 hay Ubuntu 22.04. Nay được dựng cho các hệ đó trở lên và bản dựng kiểm tra ([388e297](https://github.com/adramelech/MyXterm/commit/388e297)). Kiểm tra trên Rocky Linux 9.9: cài và khởi chạy được.
- **Tệp nén Linux portable trên desktop Ubuntu sạch.** `.tar.gz` không khởi chạy do bản cài Ubuntu thông thường thiếu hai thư viện bàn phím nhỏ. Tệp nén và AppImage nay kèm chúng ([e2d7a8a](https://github.com/adramelech/MyXterm/commit/e2d7a8a)).
- **Chữ trắng trong chủ đề Tương phản cao.** Chữ terminal trắng thuần được vẽ đen trên đen, nên lệnh và hầu hết đầu ra biến mất. Phát hiện trên Linux; ảnh hưởng mọi hệ thống ([c1e37f6](https://github.com/adramelech/MyXterm/commit/c1e37f6)).
- **Hai bản sửa bảng nhớ tạm phát hiện khi kiểm thử:** ghi chú cũ "tệp trên bảng nhớ tạm từ xa" và Lưu làm hỏng lượt sao chép vào bảng nhớ tạm còn đang chạy ([0ee3695](https://github.com/adramelech/MyXterm/commit/0ee3695), [caf639c](https://github.com/adramelech/MyXterm/commit/caf639c)).

## Chưa kiểm thử

Sao chép tệp từ phiên Windows rồi dán trong Finder, sao chép và dán với máy chủ xrdp và GNOME, lưu vào USB định dạng FAT hoặc exFAT, và bản sao rất lớn.

Đã thử? Cho chúng tôi biết những gì hoạt động trong một [issue](https://github.com/adramelech/MyXterm/issues).
