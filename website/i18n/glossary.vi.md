# Vietnamese (vi) glossary

Status: machine draft for the app catalog (`l10n/app/vi.toml`). Not reviewed by a native reader. Word choice follows the Vietnamese used by Microsoft, Windows and VS Code as far as the translator knows it; it was not checked against their live term bases.

## Conventions

- **Register:** neutral and short. "bạn" only where the English needs "you". No "quý khách", no "vui lòng" except where the English says "please".
- **Buttons and menu items:** a short verb or verb phrase ("Lưu", "Đóng", "Kết nối"), no subject.
- **Capitals:** sentence case. Only the first letter is capital, except product names, protocol names, keys (Enter, Esc, Tab, Space, Shift, Ctrl) and the plates (PROD, STG, LAB, ADMIN, LOCAL, LEGACY, LAN, TELNET).
- **Spelling:** full diacritics, Unicode NFC. Modern tone placement as in Windows ("hòa", "hủy", "xóa", "khóa", "tùy").
- **Quotes:** keep the curly “ ” of the English.
- **Ellipsis:** one character "…". Ongoing actions start with "Đang" ("Đang kết nối…").
- **Plurals:** one form (`tgt_other`). Units after the number ("{n} tệp", "{n} phiên", "{n} máy chủ").
- **Keyword lists** (ctx "setting search words"): Vietnamese words with diacritics, the same without diacritics, and useful English words, comma separated.
- **Safety text** says exactly what the English says: nothing softened, nothing added.
- **Buttons with one English word keep one Vietnamese word:** Save = Lưu, Cancel = Hủy, Delete = Xóa, Close = Đóng, Connect = Kết nối, Disconnect = Ngắt kết nối, Overwrite = Ghi đè, Skip = Bỏ qua, Rename = Đổi tên, Copy = Sao chép, Paste = Dán, OK = OK, Open = Mở.

## Kept in English

SSH, SFTP, RDP, VNC, Telnet, mosh, X11, WSL, PowerShell, OpenSSH, SOCKS, Commander, Bitwarden, 1Password, KeePassXC, shell, terminal, tab, proxy, plugin, container, pod, cluster, namespace, tunnel (đường hầm is not used), token, script, macro, log (when it means a log file: "nhật ký" for the app's own logs), prompt, host key → "khóa máy chủ" (translated), agent (SSH agent; "tác nhân AI" for AI agents), sudo, root, tmux, Kubernetes, Docker, Podman, Proxmox, Tailscale.

## Terms

| English | Vietnamese |
|---------|-----------|
| session | phiên |
| saved session | phiên đã lưu |
| session tree | cây phiên |
| folder (of sessions, files) | thư mục |
| file | tệp |
| host | máy chủ |
| server | máy chủ |
| client | máy khách |
| computer / machine | máy tính / máy |
| device | thiết bị |
| user / user name | người dùng / tên người dùng |
| password | mật khẩu |
| passphrase | cụm mật khẩu |
| master password | mật khẩu chính |
| one-time code (OTP) | mã dùng một lần |
| sign in | đăng nhập |
| sign out | đăng xuất |
| authentication | xác thực |
| credential | thông tin đăng nhập |
| secret | bí mật |
| vault | kho bảo mật |
| key (SSH) | khóa |
| private key / public key | khóa riêng / khóa công khai |
| host key | khóa máy chủ |
| fingerprint | dấu vân tay |
| certificate | chứng chỉ |
| trust | tin cậy |
| jump host | máy chủ trung gian (jump host) |
| gateway | cổng kết nối (gateway) |
| tunnel | tunnel |
| port | cổng |
| port forwarding / forward | chuyển tiếp cổng / chuyển tiếp |
| listen | lắng nghe |
| bind address | địa chỉ lắng nghe |
| loopback | loopback |
| connection | kết nối |
| reconnect | kết nối lại |
| tab | tab |
| pane | khung |
| split | chia (khung) |
| window | cửa sổ |
| sidebar | thanh bên |
| toolbar | thanh công cụ |
| status bar | thanh trạng thái |
| title bar | thanh tiêu đề |
| identity strip | dải nhận diện |
| command palette | bảng lệnh |
| settings | cài đặt |
| option | tùy chọn |
| theme | chủ đề |
| appearance | giao diện |
| font | phông chữ |
| scrollback | lịch sử cuộn |
| clipboard | bảng nhớ tạm |
| shortcut | phím tắt |
| command | lệnh |
| command history | lịch sử lệnh |
| snippet | đoạn lệnh |
| run | chạy |
| output | đầu ra |
| input | đầu vào |
| transfer | truyền tệp / lượt truyền |
| transfer queue | hàng đợi truyền |
| upload | tải lên |
| download | tải xuống |
| overwrite | ghi đè |
| skip | bỏ qua |
| resume | tiếp tục |
| pause | tạm dừng |
| retry | thử lại |
| cancel | hủy |
| delete | xóa |
| remove | gỡ / bỏ |
| rename | đổi tên |
| import / export | nhập / xuất |
| backup | bản sao lưu |
| sync | đồng bộ |
| update | cập nhật |
| release notes | ghi chú phát hành |
| install | cài đặt (context: "cài" + object) |
| permission | quyền |
| owner | chủ sở hữu |
| read-only | chỉ đọc |
| recording | bản ghi |
| capture (packets) | bắt gói |
| monitoring | giám sát |
| process | tiến trình |
| service | dịch vụ |
| image (container) | image |
| virtual machine | máy ảo |
| console | console |
| environment (PROD…) | môi trường |
| team | nhóm |
| group | nhóm |
| member | thành viên |
| invite | mời / lời mời |
| sign (a file) | ký |
| signature | chữ ký |
| grant | cấp quyền / quyền đã cấp |
| approve / deny | chấp thuận / từ chối |
| AI agent | tác nhân AI |
| policy | chính sách |
| profile | hồ sơ |
| preview | xem trước |
| search / find | tìm kiếm / tìm |
| filter | lọc / bộ lọc |
| error | lỗi |
| warning | cảnh báo |
| failed | thất bại / không … được |
| timeout | hết thời gian chờ |
| offline | ngoại tuyến |
| web session | phiên web |
| remote / local | từ xa / cục bộ |
| serial port | cổng nối tiếp |
| baud rate | tốc độ baud |
| drive (mapped) | ổ đĩa |
| display / monitor (screen) | màn hình |
