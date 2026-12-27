---
title: RDP trong tab: bản thử nghiệm đầu tiên
slug: rdp-in-a-tab
publish: 2026-11-28
kind: announcement
summary: MyXterm nay có thể hiển thị desktop Windows trong tab riêng cạnh phiên SSH. Thử nghiệm, mặc định tắt: cách hoạt động và những gì còn thiếu.
source: e29a2f39fafd
---

Đến nay phiên RDP mở phần mềm riêng của hệ thống (Windows App trên macOS, `mstsc` trên Windows, FreeRDP hoặc Remmina trên Linux). Điều đó vẫn mặc định. Cách mới thứ hai: màn hình từ xa mở **bên trong tab MyXterm**, với cùng dải nhận diện và quy tắc bàn phím như mọi khung SSH.

Đây là thử nghiệm. Bật trong **Cài đặt → Màn hình từ xa → "Mở phiên RDP trong tab"**, hoặc theo từng phiên với **"Mở trong: Tab MyXterm"** ở trình sửa phiên.

## Cách hoạt động

Giao thức RDP được xử lý bởi [IronRDP](https://github.com/Devolutions/IronRDP), triển khai Rust mã nguồn mở, chạy trong **tiến trình hỗ trợ riêng cho mỗi tab** ([9c6d93e](https://github.com/adramelech/MyXterm/commit/9c6d93e), [13243c1](https://github.com/adramelech/MyXterm/commit/13243c1)). Máy chủ làm trình hỗ trợ gặp sự cố chỉ khiến mất một tab đó, không gì khác. Ứng dụng coi mọi thứ trình hỗ trợ báo là không tin cậy, trình hỗ trợ thoát khi MyXterm biến mất.

Chỉ phần thay đổi của desktop được vẽ lại, không vẽ khi tab ẩn, desktop từ xa theo kích thước cửa sổ khi máy chủ cho phép. Nhấp vào đó để cấp bàn phím; ⌘; (macOS) hoặc Ctrl+Shift+Space trả lại. **Ctrl+Alt+Del** và **Ngắt kết nối** nằm trên dải.

## Chứng chỉ trước, mật khẩu sau

Đây là phần chúng tôi quan tâm nhất.

- MyXterm tự kiểm tra chứng chỉ máy chủ, với cùng trình xác minh phần mềm FTPS dùng. Ở lần kết nối đầu, bạn thấy chứng chỉ, dấu vân tay SHA-256 và lý do không tin cậy, và **chưa gửi gì**. Bạn tin cậy cho máy chủ và cổng đó, chứng chỉ được ghim. Nếu chứng chỉ thay đổi sau này, kết nối dừng ngay, kể cả khi chứng chỉ mới do cơ quan tin cậy ký.
- **Chỉ đọc mật khẩu sau khi chứng chỉ đã được chấp nhận**, một lần mỗi kết nối, chỉ bên trong Network Level Authentication (NLA).
- Mặc định bắt buộc NLA. Phiên có thể cho phép rõ TLS không NLA, khi đó **không gửi mật khẩu nào**; bạn đăng nhập trên màn hình đăng nhập Windows thay thế. Không bao giờ đề nghị chế độ "Standard RDP Security" cũ.
- **"Ghi nhớ mật khẩu này trong kho khóa"** mặc định tắt. Khi đánh dấu, mật khẩu chỉ được lưu sau đăng nhập NLA thành công, dưới dạng thông tin đăng nhập có tên chỉ cho máy chủ đó. Nếu máy chủ từ chối mật khẩu đã lưu sau này, MyXterm hỏi lại; không bao giờ tự thử lại, nên một mật khẩu cũ không thể khóa tài khoản.
- Phiên production cần nhấn Kết nối lần hai.

Hai vòng sửa bảo mật được đưa vào trước khi bổ sung ([a958f58](https://github.com/adramelech/MyXterm/commit/a958f58), [7794d4e](https://github.com/adramelech/MyXterm/commit/7794d4e)): byte gửi không mã hóa trước khi mã hóa bắt đầu bị từ chối, mật khẩu chỉ có thể đến kết nối đã hỏi nó.

## Đã kiểm thử những gì

- Trong CI với mọi thay đổi: máy chủ **xrdp** thật trên Linux, cùng máy chủ giả cố hạ mức bảo mật.
- Thủ công ngày 28 tháng 11, 2026: từ macOS tới máy **Windows Server 2022** qua NLA. Thẻ chứng chỉ, desktop, chuột, bàn phím, đổi kích thước, Ctrl+Alt+Del và Ngắt kết nối hoạt động. Hai lỗi bàn phím xuất hiện và đang sửa: văn bản nhập không có phím vật lý (đọc chính tả, một số công cụ nhập tự động) đến thành chữ sai, và một phím trong loạt nhấn nhanh bị mất.
- Chưa kiểm thử: tab trên desktop Windows và Linux, và chi phí kết xuất khung hình trên desktop bận.

## Chưa có

Bảng nhớ tạm, chia sẻ ổ đĩa và máy in, âm thanh, nhiều màn hình, RD Gateway, tự kết nối lại và RDP qua tunnel SSH trong tab (phiên qua tunnel hiện mở trong phần mềm hệ thống). Gói `.deb`, `.rpm`, AppImage và `.msi` sẽ nhận trình hỗ trợ tiếp theo; đến lúc đó đề nghị phần mềm hệ thống.

Đã thử? Cho chúng tôi biết những gì hoạt động trong một [issue](https://github.com/adramelech/MyXterm/issues).
