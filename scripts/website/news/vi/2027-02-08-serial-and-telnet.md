---
title: Console serial và Telnet cho thiết bị mạng
slug: serial-and-telnet
publish: 2027-02-08
summary: Phiên serial có phát hiện cổng, cấu hình sẵn của nhà cung cấp và Gửi BREAK; dải nhận diện Telnet luôn báo không mã hóa.
source: 1bc9142df50c
---

Không phải thiết bị nào cũng hỗ trợ SSH. Console ngoài băng, switch vừa mở hộp và thiết bị lab vẫn cần cáp serial hoặc Telnet. Cả hai loại phiên được bổ sung vào MyXterm ngày 27 tháng 11, 2026 ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Serial

Tạo phiên, chọn ô Serial, trình sửa sẽ liệt kê các cổng tìm được. Với bộ chuyển đổi USB, hiển thị ID nhà cung cấp và sản phẩm cùng tên sản phẩm. Làm mới sẽ tìm lại. Trên macOS chỉ liệt kê thiết bị `/dev/cu.*`, chính là những thiết bị cần cho kết nối đi ra.

Cài đặt đường truyền:

- tốc độ baud 9600 đến 115200 hoặc giá trị tùy chỉnh;
- bit dữ liệu, parity và bit dừng;
- điều khiển luồng: không, RTS/CTS hoặc XON/XOFF.

Có cấu hình sẵn cho console Cisco, Juniper, Arista và FortiGate (9600 8N1), mỗi mục có liên kết đến tài liệu nhà cung cấp, và độ dài BREAK (mặc định 250 ms). Gửi BREAK nằm trên dải nhận diện và phím ⌘⌥B (Ctrl+Shift+Alt+B trên Windows và Linux), dùng khi cần ROMMON hoặc boot loader.

Lỗi kết thúc ở trạng thái DISCONNECTED rõ ràng thay vì treo: cổng bận, thiếu quyền (trên Linux thông báo chỉ tới nhóm `dialout`), hoặc bộ chuyển đổi bị rút. Trên Unix, trình đọc chờ trong `poll(2)` không dùng bộ định thời, nên console rảnh không đánh thức CPU định kỳ.

## Telnet

Phiên Telnet nhận máy chủ và cổng (mặc định 23), thương lượng các tùy chọn thông thường: suppress go-ahead, echo, loại terminal, kích thước cửa sổ và binary. Bộ máy được viết để thương lượng không thể lặp vòng. Dải nhận diện ghi TELNET · không mã hóa trên mọi khung Telnet, chú giải của cây phiên ghi rõ "Telnet · không mã hóa".

Cả hai loại chạy trên cùng bộ máy terminal như mọi phiên khác ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)): luồng đọc có một bộ đệm cố định, hàng đợi ghi có giới hạn và kết nối ngoài luồng giao diện. Có thanh kết nối lại trong khung khi đứt đường truyền ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)); ghi nhật ký phiên cũng hoạt động.

## Đã kiểm thử với gì?

Mã serial được kiểm thử trên một cặp pseudo-terminal: đầu vào và đầu ra, đóng, rút thiết bị và BREAK. **Chưa** xác minh trên phần cứng USB thật, cũng chưa xác minh đọc lại cài đặt đường truyền, nhận BREAK hay chạy trên Windows và Linux. Windows cũng đánh thức trình đọc mỗi 500 ms thay vì chờ không có bộ định thời.

Phần mềm Telnet đã được kiểm thử với 6 dịch vụ Telnet công khai ngày 28 tháng 11 và phát hiện, sửa một lỗi thương lượng. Bài tiếp theo sẽ dành riêng cho việc đó. Tất cả là trạng thái ngày 28 tháng 11, 2026, trước khi thử thiết bị Cisco, Juniper thật hoặc máy chủ console; [trang tính năng](/features) có trạng thái hiện tại. Trạng thái: SER-001 và PROTO-001 trong [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
