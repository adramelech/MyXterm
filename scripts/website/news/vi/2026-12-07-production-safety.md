---
title: An toàn production: biết mình đang ở máy chủ nào
slug: production-safety
publish: 2026-12-07
summary: MyXterm đánh dấu production: dải nhận diện mỗi khung, chữ PROD, gợi ý "Kết nối tới PROD" và xác nhận mà chỉ Enter không thể vượt qua.
image: assets/crops/hosts-detail.png
image_alt: Trang Máy chủ MyXterm: phiên đã lưu dạng thẻ, mỗi thẻ có người dùng, địa chỉ và nhãn PROD hoặc STG.
image_full: assets/shots1120/hosts-dark.png
image_caption: Thẻ máy chủ đánh dấu PROD và STG. Dữ liệu minh họa giả lập.
source: 877ee61b6e49
---

Hầu hết sự cố terminal không có gì lạ. Một người nhập đúng lệnh vào nhầm cửa sổ. MyXterm xem "đây là máy chủ nào và có phải production không?" là câu hỏi giao diện phải trả lời ở mọi nơi, không chỉ dựa vào màu sắc. Hầu hết những gì sau đây được bổ sung ngày 27 và 28 tháng 11, 2026.

## Dải nhận diện

Mỗi khung terminal có dải nhận diện không thể ẩn. Từ ngày 28 tháng 11, dải bắt đầu bằng nhãn môi trường tô kín (PROD, STG, LAB hoặc nhãn riêng của bạn) và dải màu, tiếp theo là máy chủ và các chặng ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). Từ ngày 3 tháng 12 có thể định nghĩa nhãn riêng kèm màu; nhãn đánh dấu như production nhận mọi biện pháp bảo vệ PROD ([#105](https://github.com/adramelech/MyXterm/pull/105)). Trong tab chia khung, mỗi khung có dải riêng. Chính tab hiển thị môi trường nghiêm ngặt nhất trong các khung, nên tab chứa một khung production được nhận diện là production.

Phiên Telnet giữ nhãn cảnh báo ghi rõ không mã hóa.

## Chọn không phải kết nối

- Trên trang Máy chủ, một lần nhấp chọn thẻ. Nhấp đúp hoặc Enter kết nối ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- Chọn máy chủ production đưa nhận diện của nó vào thanh trạng thái cùng gợi ý **↩ Kết nối tới PROD** màu đỏ, bằng chữ ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- Bảng lệnh chỉ chọn trước máy chủ đã lưu khi bộ lọc còn đúng một mục và không bao giờ chọn trước máy chủ production. Dòng cuối ghi "Kết nối tới PROD" khi Enter sẽ thực hiện việc đó ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## Xác nhận không thể vượt qua chỉ bằng Enter

Trên production, thẻ xác nhận không có lựa chọn Enter mặc định, nên nhấn Enter theo phản xạ không làm gì. Tab đến mọi nút, Enter chỉ nhấn nút có tiêu điểm ([#104](https://github.com/adramelech/MyXterm/pull/104)). Hầu hết thẻ cũng cần nhấn lần hai trên nút nguy hiểm. Quy tắc áp dụng cho:

- đóng tab hoặc khung có phiên đang kết nối ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5));
- ghi đè, xóa và thay đổi quyền trong khung Tệp ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b));
- sao chép, di chuyển và xóa trong Commander hai khung ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2));
- kết nối lại khung production bị ngắt: Enter không làm gì, R hoặc Kết nối lại phải nhấn hai lần ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124));
- tin cậy khóa máy chủ mới trên phiên production ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5));
- mở phiên RDP hoặc VNC đánh dấu PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9));
- dán vào khung production: dán có xuống dòng luôn hỏi trước, vì xuống dòng thực thi lệnh ([#102](https://github.com/adramelech/MyXterm/pull/102)).

Một số thao tác mặc định loại production. Nhập nhiều nơi (nhập đồng thời vào mọi khung của tab) bỏ qua khung PROD cho đến khi bạn đưa vào bằng lần nhấp thứ hai có chủ ý ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). Tunnel không bao giờ chọn máy chủ vận chuyển thay bạn, cũng không tự khởi chạy qua máy chủ PROD ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). "Mở tất cả" trên thư mục hỏi trước khi thư mục có phiên production ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

Một số chỉnh sửa phiên production hiển thị chính xác thay đổi và cần Lưu lần hai: thay đổi nơi kết nối (máy chủ, người dùng, cổng, máy chủ trung gian, khóa hoặc thông tin đăng nhập), bật chuyển tiếp tác nhân hoặc hạ môi trường ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## Quy tắc được ghi ở đâu

Quy tắc lấy từ phần an toàn production của đặc tả giao diện ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), mọi tính năng phải tuân thủ. Tính đến 28 tháng 11, 2026, chưa có tệp chính sách để, chẳng hạn, bắt buộc ghi nhật ký trên khung production. Điều đó đã được lên kế hoạch.
