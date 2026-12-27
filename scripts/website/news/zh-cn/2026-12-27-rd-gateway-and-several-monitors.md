---
title: MyXterm 1.0 的远程桌面网关和多显示器支持
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 通过远程桌面网关访问 Windows 桌面，并可把其中一个铺满你的全部显示器，免费开源。
source: 27aa0b5e426b
---

经常使用 Windows 桌面的人最先问起的两项功能，现在都在 [MyXterm 1.0.0](/docs/changelog#v1.0.0) 中了：通过**远程桌面网关**使用 RDP，以及**一个远程桌面铺在多台显示器上**。和 MyXterm 的其他功能一样，两者都免费。

## 经网关连接，无需 VPN

许多公司只允许你通过 443 端口上的网关访问其内网中的计算机。编辑 RDP 会话，勾选**通过远程桌面网关**并输入网关地址。桌面会在 SSH 会话旁的标签页中打开，支持 macOS、Windows 和 Linux。

- 网关和计算机可以共用一次登录，也可以各登录一次。密码只有在对应目标的证书通过检查后才会发送。
- 桌面上方的身份栏标明路径（网关 › 计算机），并说明网关禁止哪些操作。
- 如果出错，你能看到问题出在网关还是计算机，以及原因。
- 从 `.rdp` 文件、Remote Desktop Connection Manager、mRemoteNG 和 Remmina 导入时，网关信息会自动填入。

![MyXterm 标签页中的 Windows Server 2022 桌面；上方的身份栏显示 gateway.example.net › anna@app-01.example.net，并带有“使用多显示器”按钮。](/assets/remote/rdp-gateway-strip-1-0.png)

[分步说明，包括该向管理员要什么信息和常见错误](/articles/rd-gateway-client-mac-windows-linux)。

## 一个桌面铺满全部显示器

在 Mac 或 Windows 电脑上，点击已连接桌面上方的**使用多显示器**。每台显示器各得到一个全屏窗口。远程 Windows 看到的是真实的显示器，每台有自己的缩放比例，所以最大化的窗口只填满其中一台，而不是全部。

![两台显示器上的同一个 Windows Server 2022 桌面：左边是记事本，右边是文件资源管理器，每台顶部都有 MyXterm 身份栏标明网关和计算机。](/assets/remote/rdp-two-monitors-1-0.png)

你可以只选择某几台显示器，把其余的留给自己的程序。**回到单个窗口**、关闭某个窗口或拔掉显示器，都绝不会断开连接。

[使用方法，包括缩放和限制](/articles/rdp-multiple-monitors-mac-windows)。

## 还有哪些程序两项都有

2026 年 12 月 26 日，我们查阅了 16 款程序以及一些较小的开源程序的页面。MobaXterm 两项都有，在 Windows 上。Royal TS 和 Remote Desktop Manager 两项都有，但不开源。Remmina 在 Linux 上两项都有。MyXterm 是我们找到的唯一一个免费开源、在 macOS 和 Windows 上都能在自己的窗口中自行实现这两项功能，并同时支持 SSH、SFTP 和 VNC 的程序。[每一行都附来源的对照表](/articles/rd-gateway-client-mac-windows-linux#compare)列出了各程序支持哪些功能。如果我们漏掉了某个程序，请告诉我们，我们会补上。

## 目前还不能用的

- 网关必须接受用户名和密码。Microsoft Entra ID、第二因素、智能卡和 Kerberos 在网关上无法使用；这些情况请使用 Microsoft 自家的应用。
- 我们在 Mac 和 Windows 11 上试过一台真实网关（Windows Server 2022）。域账户和其他网关未测试。
- 多显示器支持 macOS 和 Windows，不支持 Linux。我们在 Windows 11 上通过该网关用两台显示器试过；在 macOS 上只有自动化测试。远程计算机须为 Windows 8.1、Windows Server 2012 R2 或更高版本。

MyXterm 1.0.0 可在[下载页面](/download)获取。你的网关表现不一样？请在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 中留言，或[提交 issue](https://github.com/adramelech/MyXterm/issues)，附上“详细信息”中的文字，去掉名称和地址。我们通常在几小时到几天内修复。
