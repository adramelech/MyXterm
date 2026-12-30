---
title: Sắp có trong MyXterm: RDP tới Windows Server 2012 R2, phiên SSH chỉ mở tệp
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: Đã hợp nhất sau MyXterm 1.0.1: Remote Desktop tới máy chủ Windows cũ, phiên SSH chỉ mở tệp và thay chứng chỉ đã đổi.
source: a622c86232ef
---

Ba ngày sau [MyXterm 1.0.1](/news/myxterm-1-0-1), danh sách cho phiên bản tiếp theo đã dài hơn. Nhiều mục do @bolausson viết. Chưa có mục nào nằm trong bản phát hành: 1.0.1 vẫn là bản mới nhất, và bản dựng xem trước gần nhất, ngày 28 tháng 12, cũ hơn những thay đổi này.

## Đã thêm

- **Phiên SSH chỉ mở tệp** ([#516](https://github.com/adramelech/MyXterm/pull/516)). Một số tài khoản được truyền tệp nhưng không có terminal. Trước đây MyXterm yêu cầu terminal trước, nên phiên kết thúc với lỗi. Giờ hãy chọn cách mở “Files only” (chỉ tệp) trong trình sửa phiên, và hai khung tệp sẽ mở ngay. Khi máy chủ đóng terminal lập tức, tab sẽ đề nghị mở tệp.
- **Thay chứng chỉ đã đổi** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Windows tự gia hạn chứng chỉ Remote Desktop khoảng sáu tháng một lần. Khi đó MyXterm dừng lại, và như vậy là đúng, nhưng muốn tiếp tục bạn phải sửa một tệp. Giờ thông báo có nút “Replace certificate…” (thay chứng chỉ): nó hiện cả hai dấu vân tay và hỏi lại lần nữa. Với máy chủ PROD, bạn gõ phần cuối của dấu vân tay mới. Dùng được cho RDP, RD Gateway, FTPS và S3.
- **Cửa sổ rộng rãi hơn**, do @bolausson thực hiện. Danh sách phiên và bảng tệp có tay nắm để ẩn hoặc đổi chiều rộng ([#522](https://github.com/adramelech/MyXterm/pull/522)), danh sách truyền tệp có chiều cao riêng ([#531](https://github.com/adramelech/MyXterm/pull/531)), và danh sách phiên thu gọn hiện được nhiều hàng hơn ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **Đỡ phải tìm**, do @bolausson thực hiện. Thư mục và thông tin đăng nhập đã lưu của phiên được chọn từ danh sách có ô tìm kiếm ([#518](https://github.com/adramelech/MyXterm/pull/518)), và một menu con chứa mọi kiểu nhập ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **Sao chép chữ trong thông báo**, do @bolausson thực hiện: lỗi hoặc dấu vân tay, lấy thẳng từ thông báo ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## Đã sửa

- **Remote Desktop tới Windows Server 2012 R2 và 2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). Với chứng chỉ do Windows tự tạo, các máy chủ này chỉ đưa ra những bộ mã hóa cũ, và kết nối bị ngắt khi bắt tay TLS. Giờ MyXterm đưa ra một bộ trong số đó làm lựa chọn cuối cùng, nên máy chủ mới hơn vẫn dùng bộ tốt hơn. Khi đó tab hiện “Old cipher”. Windows Server 2008 R2 còn cần bản cập nhật KB3080079 của Microsoft.
- **Đóng tab có thể làm đứt việc sao chép** ([#527](https://github.com/adramelech/MyXterm/pull/527)), do @bolausson sửa. Nếu shell đã kết thúc khi tệp vẫn đang được sao chép, tab đóng mà không hỏi. Giờ nó sẽ hỏi.
- **Màu dễ đọc** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Chữ trên nền màu, như trong Midnight Commander hay htop, đọc được với mọi bảng màu.

## Chưa kiểm thử

- Bản sửa RDP được thử với Windows Server 2022 chỉ dùng các bộ mã hóa của 2012 R2, chưa thử với máy 2012 R2 hay 2008 R2 thật.
- Việc thay chứng chỉ đã được thử bằng tay với FTPS và Remote Desktop, chưa thử với RD Gateway hay S3.
- Chiều cao danh sách truyền tệp, danh sách thu gọn, sao chép từ thông báo và câu hỏi trước khi đóng mới được thử bằng tay trên Windows 11.

## Trong khi chờ phiên bản tiếp theo

Nếu hôm nay máy chủ Windows cũ ngắt kết nối, hãy nhấn “Open in system client” trong tab Remote Desktop: chương trình của hệ thống sẽ kết nối. Nếu chứng chỉ đã đổi, trước hết hãy so sánh dấu vân tay. Thông báo cho biết dòng cần xóa khỏi `cert_pins.txt`.

Bạn mới dùng Remote Desktop trong MyXterm? Hãy đọc về [RDP trên Mac](/articles/free-rdp-client-mac) hoặc [qua RD Gateway](/articles/rd-gateway-client-mac-windows-linux). Về tệp, xem [SFTP bên cạnh terminal](/articles/sftp-side-panel-ssh-terminal).

Bạn vẫn đang chạy Windows Server 2012 R2 thật? Hãy cho chúng tôi biết kết quả trong [Thảo luận GitHub](https://github.com/adramelech/MyXterm/discussions) hoặc [mở issue](https://github.com/adramelech/MyXterm/issues). Chúng tôi thường sửa trong vài giờ đến vài ngày.
