---
title: "Mac 上的 MobaXterm？MyXterm 0.1.0 在 macOS 上"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm 只支持 Windows。MyXterm 0.1.0 是适用于 Mac 的免费 SSH 客户端，带有 SFTP：提供经过公证的 .dmg 或 Homebrew 安装，支持 ~/.ssh/config、钥匙串，以及标签页中的 RDP。
image: assets/shots1120/hosts-dark.png
image_alt: Mac 上的“主机”页面，已保存的会话带有 PROD、STG 和 LAB 标签，深色主题。
image_caption: macOS，2026 年 12 月 6 日。演示主机使用文档专用地址。
source: 66bd67618f6b
---

MobaXterm 是一款 Windows 程序，所以并没有适用于 Mac 的 MobaXterm。MyXterm 是一个免费开源的替代品：一款带有 SFTP 浏览器的 SSH 客户端，在 Mac 上开发。0.1.0 可以在 Apple 芯片的 Mac 上运行，使用单独的安装包时也可以在 Intel Mac 上运行。下面介绍哪些功能可用、如何安装，以及哪些内容尚未测试。从 Gatekeeper 到串口设备名称的全部细节，都在新的指南 [macOS 上的 MyXterm](/articles/myxterm-on-macos) 中。

## 安装

- **Homebrew：** `brew install --cask adramelech/tap/myxterm`，更新时使用 `brew upgrade --cask myxterm`。
- **磁盘映像：** [下载页面](/download-macos)上的 `.dmg`；把 MyXterm 拖到“应用程序”中。那里还有一个包含同一应用的 `.zip`。

应用使用 Developer ID 签名并经过 Apple 公证，所以 macOS 只会询问一次是否打开这个从互联网下载的应用。你仍然可以用 `shasum -a 256` 对照 `SHA256SUMS` 校验文件。

## 可用的功能

- **SSH** 默认通过系统的 OpenSSH 进行，所以 `~/.ssh/config`、你的代理和密钥与在“终端”（Terminal）里一样可用。`~/.ssh/config` 中的主机会列在侧边栏里。也可以按会话选择内置引擎。
- **“文件”面板和 Commander：** 终端旁边就是同一条连接上的 SFTP，还有在你的 Mac 与服务器之间进行双面板复制的功能。
- **密码**保存在你的“登录”钥匙串中，不会同步到 iCloud，也绝不写入文件。当密码字段获得键盘输入时，“安全键盘输入”（Secure Keyboard Entry）会保持开启。
- **快捷键**使用 ⌘，有原生菜单栏，需要时还可以把 Option 用作 Meta。
- **远程桌面**可以在标签页中使用（仍属实验性功能），所以 Windows 服务器的桌面可以和你的 SSH 会话并排放着。VNC 会在“屏幕共享”（Screen Sharing）中打开；内置的 VNC 标签页在[路线图](/roadmap)上。
- **串口控制台**使用 `/dev/cu.*` 设备，X11 转发则通过 XQuartz 实现。

以下截图来自 12 月 6 日的 macOS，连接的是项目的实验室机器：

![MyXterm 标签页中通过远程桌面显示的 Windows 11 桌面](/assets/remote/rdp-windows-1-0.png)

## 已知限制

- Intel 安装包只在 CI 中启动过，没有手动试用过，而且在 macOS 26 之前的版本上没有进行任何测试。
- X11 转发为部分支持，远程桌面标签页目前还无法连接到 GNOME Remote Desktop。
- 重启后不会记住终端缩放。
- 串口是在虚拟端口对上测试的，没有使用真实的 USB 适配器。

## 告诉我们

你的 Mac 上有什么异常吗？请发起 [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions)，或者提交 [issue](https://github.com/adramelech/MyXterm/issues)。大多数修复会在几小时到几天内发布。
