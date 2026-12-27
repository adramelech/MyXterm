---
title: 面向网络设备的串口控制台和 Telnet
slug: serial-and-telnet
publish: 2027-02-08
summary: 串口会话支持端口发现、厂商预设和“发送 BREAK”；Telnet 客户端的身份栏始终注明连接未加密。
source: 1bc9142df50c
---

并不是所有设备都使用 SSH。带外控制台、刚拆封的交换机和实验室设备，仍然需要串口线或 Telnet。这两种会话类型都在 2026年11月27日 加入了 MyXterm（[0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)）。

## 串口

创建一个会话，选择“串口”图块，编辑器就会列出它发现的端口。对于 USB 适配器，它会显示厂商 ID、产品 ID 和产品名称。“刷新”会重新扫描。在 macOS 上只列出 `/dev/cu.*` 设备，它们正是用于主动发起连接的那些。

线路设置包括：

- 波特率 9600 到 115200，或自定义值；
- 数据位、校验位和停止位；
- 流控：无、RTS/CTS 或 XON/XOFF。

另有适用于 Cisco、Juniper、Arista 和 FortiGate 控制台的预设（9600 8N1），每个预设都附有厂商文档的链接，还有 BREAK 时长（默认 250 毫秒）。“发送 BREAK”位于身份栏中，快捷键为 ⌘⌥B（Windows 和 Linux 上为 Ctrl+Shift+Alt+B），用于需要进入 ROMMON 或引导加载程序的时刻。

出错时会进入明确的“已断开”（DISCONNECTED）状态，而不是卡住不动：端口被占用、你没有权限（在 Linux 上，提示信息会指向 `dialout` 组），或者适配器被拔掉。在 Unix 上，读取线程在 `poll(2)` 中等待，没有定时器，因此空闲的控制台不会按固定时间唤醒 CPU。

## Telnet

Telnet 会话需要主机和端口（默认 23），并协商常用选项：抑制 go-ahead、回显、终端类型、窗口大小和二进制。引擎的编写方式保证协商不会陷入循环。每个 Telnet 窗格的身份栏都显示 TELNET · 未加密，而会话树的工具提示则用文字写明“Telnet · 未加密”。

这两种类型与其他会话运行在同一个终端引擎上（[Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)）：一个带固定缓冲区的读取线程、一个有界的写入队列，并且在 UI 线程之外建立连接。线路断开时，它们会出现窗格内的重连栏（[bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)），会话日志对它们同样有效。

## 拿什么测试的？

串口代码是在一对伪终端上测试的：输入和输出、关闭、拔出以及 BREAK。它**尚未**在真实的 USB 硬件上验证过，读回线路设置、接收 BREAK 以及在 Windows 和 Linux 上运行，也都没有验证。此外，Windows 上的读取线程每 500 毫秒会被唤醒一次，而不是无定时器地等待。

Telnet 客户端在 11月28日 针对六个公共 Telnet 服务做了测试，发现并修复了一个协商方面的 bug。这会在下一篇文章中专门介绍。以上都是 2026年11月28日的状态，当时尚未在真实的 Cisco 或 Juniper 设备或控制台服务器上试过；现在的状态见[功能页面](/features)。状态：[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) 中的 SER-001 和 PROTO-001。
