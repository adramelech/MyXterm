---
title: "Linux 上的 MobaXterm？MyXterm 0.1.0 在 Linux 上"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm 只支持 Windows。MyXterm 0.1.0 是适用于 Linux 的免费 SSH 客户端，带有 SFTP：提供 .deb、.rpm 或 AppImage，支持 Wayland 和 X11、密钥环、串口。
image: assets/os/linux-hosts-dark.png
image_alt: Linux 上的“主机”页面，已保存的会话带有 PROD、STG 和 LAB 标签，深色主题。
image_caption: Linux，2026 年 12 月 6 日。演示主机使用文档专用地址。
source: ea9e70f42dea
---

MobaXterm 是一款 Windows 程序，所以并没有适用于 Linux 的 MobaXterm。MyXterm 是一个免费开源的替代品：一款带有 SFTP 浏览器的 SSH 客户端，0.1.0 可以在装有 Vulkan 驱动的 x64 Linux 桌面上运行，Wayland 和 X11 均可。下面介绍哪些功能可用、如何安装，以及哪些内容尚未测试。从窗口规则到 `dialout` 组的全部细节，都在新的指南 [Linux 上的 MyXterm](/articles/myxterm-on-linux) 中。

## 安装

- **Debian、Ubuntu、Mint、Pop!_OS：** `sudo apt install ./myxterm_<ver>_amd64.deb`。请保留 `./`，这样 apt 才会使用本地文件。
- **Fedora、RHEL 及兼容发行版、openSUSE：** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`，或者对同一个文件使用 `sudo zypper install`。
- **其他发行版：** 使用 AppImage（需要 FUSE，或者加上 `--appimage-extract-and-run`），也可以使用便携版 `.tar.gz`，它的数据保存在程序旁边的文件夹中。

这些安装包尚未经过 GPG 签名；请用 `sha256sum -c SHA256SUMS --ignore-missing` 校验。所有文件都在[下载页面](/download-linux)上。

CI 每天夜里都会在全新的容器中对这些安装包执行安装、启动、升级和卸载：`.deb` 在 Ubuntu 22.04、24.04 和 26.04 以及 Debian 12 上，`.rpm` 在 Rocky Linux 9、AlmaLinux 9 和 Fedora 上，AppImage 在 Ubuntu 24.04 上。手动测试方面，MyXterm 在 Ubuntu 26.04 的 GNOME 桌面上运行过，Wayland 和 X11 都试过。

## 可用的功能

- **SSH** 默认通过系统的 OpenSSH 进行，所以 `~/.ssh/config`、你的代理和密钥与在终端里一样可用。`~/.ssh/config` 中的主机会列在侧边栏里。也可以按会话选择内置引擎。
- **“文件”面板和 Commander：** 在同一条连接上使用 SFTP，还有在你的电脑与服务器之间进行双面板复制的功能。
- **密码**保存在 Secret Service 中：GNOME Keyring、KWallet 或 KeePassXC。如果没有这些，MyXterm 会明确告诉你，并且绝不会退回到文件存储。
- **串口控制台：** 把自己加入 `dialout` 组（Arch 上是 `uucp`），然后重新登录一次即可。
- **远程桌面**可以在标签页中使用（仍属实验性功能），支持 xrdp 和 Windows 服务器；如果你愿意，也可以用 Remmina 或 FreeRDP。VNC 会在 vncviewer 或 Remmina 中打开；内置的 VNC 标签页在[路线图](/roadmap)上。
- **快捷键**使用 Ctrl+Shift，与 GNOME Terminal 一致。

以下截图来自 12 月 6 日的一台 Linux 桌面，SSH 连接的是同一台计算机：

![一个标签页拆分成两个终端窗格](/assets/os/linux-terminal-split-dark.png)

## 已知限制

- 仅支持 x64，尚无 GPG 签名，也还没有 apt 或 dnf 软件源。
- Wayland 的检查不如 X11 充分，GNOME 以外的桌面环境则没有手动测试过。
- 远程桌面标签页目前还无法连接到 GNOME Remote Desktop；X11 转发为部分支持。
- 使用真实适配器的串口，以及 IBus 和 fcitx5 等输入法，在 Linux 上尚未测试。

## 告诉我们

在用其他发行版或桌面环境吗？请告诉我们使用情况。发起 [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions)，或者提交 [issue](https://github.com/adramelech/MyXterm/issues)；大多数修复会在几小时到几天内发布。
