---
title: Chuyển tiếp X11, tab khóa SSH và bản tải chạy trên hệ thống sạch
slug: x11-forwarding-and-ssh-keys
publish: 2026-11-30
kind: announcement
summary: Chuyển tiếp X11 trên cả hai bộ máy SSH, tab khóa SSH tạo và triển khai khóa, bản xem trước sau mỗi merge và sửa bản tải Windows, macOS.
source: a97b0713b782
---

Tất cả được bổ sung vào main ngày 30 tháng 11, 2026. Tính năng mới là những phần đầu, đánh dấu một phần. Chuyển tiếp X11, tab khóa SSH và bản sửa SFTP vào bản xem trước tiếp theo; các bản sửa khác đã có trong [bản dựng xem trước](/download) ngày 30 tháng 11.

## Bổ sung

### Chuyển tiếp X11

Cài đặt Nâng cao của phiên có **Chuyển tiếp X11** và bên dưới là **X11 tin cậy** ([#50](https://github.com/adramelech/MyXterm/pull/50)).

- Không tin cậy là mặc định: chương trình X từ xa bị giới hạn bởi phần mở rộng X SECURITY, không bao giờ âm thầm chuyển thành tin cậy.
- Cả hai bộ máy SSH hỗ trợ. Bộ máy tích hợp kiểm tra cookie ngẫu nhiên trên mọi kết nối X trước khi có gì đến máy chủ X của bạn.
- MyXterm tìm máy chủ X (XQuartz, Xorg, XWayland, WSLg, VcXsrv, X410). Nếu không có, khung báo lý do.
- Chuyển phiên PROD thành tin cậy cần Lưu lần hai.

Kiểm tra thủ công từ macOS với XQuartz tới máy chủ Ubuntu, và trong CI với cả hai bộ máy qua máy chủ OpenSSH thật và Xvfb. [Chi tiết](https://github.com/adramelech/MyXterm/blob/main/docs/user/X11_FORWARDING.md).

### Khóa SSH và máy chủ đã biết

**Công cụ → Khóa SSH và máy chủ đã biết** ([#51](https://github.com/adramelech/MyXterm/pull/51)):

- **Khóa** trong `~/.ssh` với loại, dấu vân tay, hạn chứng chỉ và vấn đề, chẳng hạn `.pub` không khớp khóa riêng. Khóa riêng không bao giờ hiển thị hoặc sao chép.
- **Tạo** khóa Ed25519, ECDSA hoặc RSA. Không bao giờ ghi đè tệp có sẵn.
- **Tác nhân:** khóa mà ssh-agent hoặc Pageant của bạn giữ.
- **Máy chủ đã biết:** lọc và xóa mục. Xác nhận bằng cách nhập phần cuối dấu vân tay; mọi dòng khác giữ nguyên.
- **Triển khai…** thêm khóa công khai vào `authorized_keys` của máy chủ qua tab SSH đang mở, không đăng nhập lần hai ([#52](https://github.com/adramelech/MyXterm/pull/52)). Thẻ hiển thị tài khoản và khóa máy chủ trước; không bao giờ ghi lại tệp. Chỉ tab bộ máy tích hợp.

### Bản dựng và dự án

- Mỗi lần merge vào main nay công bố bản xem trước không ký, chỉ khi cả 8 gói đạt kiểm tra ([#56](https://github.com/adramelech/MyXterm/pull/56)). Trình cập nhật ứng dụng không bao giờ đề nghị bản xem trước.
- Tên MyXterm được giữ chỗ trong Microsoft Store, gói Store đã được dựng ([#44](https://github.com/adramelech/MyXterm/pull/44), [#45](https://github.com/adramelech/MyXterm/pull/45)). Chưa gửi.
- Nghiên cứu người dùng thêm 10 mục vào danh sách tính năng ([#47](https://github.com/adramelech/MyXterm/pull/47)), trang tài liệu được làm mới ([#49](https://github.com/adramelech/MyXterm/pull/49)).

## Đã sửa

- **Bản tải Windows không khởi chạy trên Windows sạch** ("VCRUNTIME140.dll was not found"). C runtime lại liên kết tĩnh và bản dựng kiểm tra ([#48](https://github.com/adramelech/MyXterm/pull/48)). Kiểm tra trên Windows Server 2022 bằng `--self-check`.
- **Bản tải macOS được báo là "damaged".** Toàn bộ ứng dụng nay được ký ad hoc, nên macOS hiện dấu nhắc "can't be verified" thông thường ([#54](https://github.com/adramelech/MyXterm/pull/54)).
- **Đọc chính tả và nhập liệu tổng hợp trong tab RDP** đến console Windows dưới dạng vài chữ rời. Kiểm tra trực tiếp với Windows Server 2022 ([#46](https://github.com/adramelech/MyXterm/pull/46)).
- **SFTP trên kết nối chậm** không còn thất bại với "Timeout" giữa lúc truyền; Hủy hoạt động trên kết nối bị đình trệ. Tốc độ tải lên ở 50 ms mô phỏng từ 6.4 lên 22.3 MiB/s ([#55](https://github.com/adramelech/MyXterm/pull/55)).
- Bộ máy SSH tích hợp từ chối kênh máy chủ mở trừ khi MyXterm yêu cầu ([#50](https://github.com/adramelech/MyXterm/pull/50)).
- Hàng ".." của khung Tệp, cột căn thẳng và văn bản xuống dòng trên trang đầu chỉ đến bản tải trong bản xem trước ngày 30 tháng 11 ([80e4ddb](https://github.com/adramelech/MyXterm/commit/80e4ddb), [ef9d779](https://github.com/adramelech/MyXterm/commit/ef9d779)).
- Một kiểm thử CI không ổn định ([#59](https://github.com/adramelech/MyXterm/pull/59)).

**Đang rà soát:** liên kết terminal, menu tab, cài đặt ghi nhật ký, ZMODEM và mật khẩu ghi nhớ.

## Chưa kiểm thử

Desktop Windows 10 và 11 (chỉ Windows Server), gói Linux thủ công. SFTP qua WAN thật hoặc từ Windows. X11 từ máy khách Windows hoặc Linux. Tab khóa SSH trên Windows và trên màn hình. Triển khai với thiết bị mạng. Dấu nhắc macOS trên màn hình. Chứng nhận Microsoft Store.

Đã thử? Cho chúng tôi biết những gì hoạt động trong một [issue](https://github.com/adramelech/MyXterm/issues).
