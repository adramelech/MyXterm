---
title: MyXterm 1.0 已上架 Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft 已批准 MyXterm 1.0.0：面向 Windows 11 的稳定版，免费，由 Microsoft 签名，安装时没有 SmartScreen 警告。
source: 7f12c5a7d45d
---

Microsoft 已批准 **MyXterm 1.0.0**，自 2027 年 1 月 1 日起可在 Microsoft Store 获取：[从 Microsoft Store 获取 MyXterm](https://apps.microsoft.com/detail/9P17PJMVCL8P)。这是稳定版，与其他安装方式一样免费。该版本由 Microsoft 签名，因此安装时 SmartScreen 不会发出警告。需要 Windows 11。

![MyXterm：左侧是会话树，中间是 SSH 终端，右侧是文件面板（SFTP）。](/assets/shots1120/v1-workstation-dark.png)

## 如果你已经从 Store 安装了 MyXterm

此前 Store 提供的是 0.1.5。新版本会自动到达，你无需做任何操作。如果不想等待，可以在 Store 应用中检查更新。你的会话、设置和已保存的密码都会保留。

## 与 0.1.5 相比有哪些新内容

- **远程桌面**：可通过[远程桌面网关](/articles/rd-gateway-client-mac-windows-linux)连接，支持[多显示器](/articles/rdp-multiple-monitors-mac-windows)；经你允许后还可使用声音和共享文件夹。
- **FTP、FTPS 和 S3 存储**：在双面板 Commander 中使用，与 SFTP 并列。
- **主机监控**：工作时查看 Linux 服务器的负载、内存、磁盘和网络，服务器上无需安装任何东西。
- **管理员终端**：命令提示符和 PowerShell 在单独的窗口中打开，现在 Store 版本也支持。
- **Windows 版 X 服务器**：实验性功能，默认关闭，需要时可为某个会话开启。

其余内容请看带图片的 [1.0 新闻](/news/myxterm-1-0-0)，所有更改见[发行说明](/docs/changelog#v1.0.0)。

## 选择 Store 还是直接下载？

- **Microsoft Store**：需要 Windows 11，由 Microsoft 签名，由 Store 更新。没有便携模式，也没有资源管理器的文件夹菜单项。
- **.zip、.msi、Scoop 和 Chocolatey**：支持 Windows 10 和 11。这些文件尚未进行代码签名，因此首次启动前 SmartScreen 会发出警告。步骤见 [Windows 下载页面](/download-windows)。

直接下载的版本已经是 1.0.1，它主要修复便携版 .zip 的更新功能，而 Store 版本并不使用该功能。Microsoft 会在发布前检查每个版本，因此 Store 可能会晚几天。

## 告诉我们

Store 版本的表现与你的预期不同？欢迎在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 发起讨论，或[提交 issue](https://github.com/adramelech/MyXterm/issues)。我们通常在几小时到几天内修复。
