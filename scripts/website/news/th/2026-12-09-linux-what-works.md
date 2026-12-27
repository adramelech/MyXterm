---
title: "MobaXterm สำหรับ Linux? MyXterm 0.1.0 บน Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm มีเฉพาะ Windows ส่วน MyXterm 0.1.0 คือโปรแกรม SSH ฟรีพร้อม SFTP สำหรับ Linux: .deb, .rpm หรือ AppImage, Wayland, X11, keyring, serial
image: assets/os/linux-hosts-dark.png
image_alt: หน้าโฮสต์บน Linux พร้อมเซสชันที่บันทึกไว้และป้าย PROD, STG และ LAB ในธีมมืด
image_caption: Linux, 6 ธันวาคม 2026 โฮสต์สาธิตบนที่อยู่สำหรับเอกสาร
source: ea9e70f42dea
---

MobaXterm เป็นโปรแกรม Windows จึงไม่มี MobaXterm สำหรับ Linux MyXterm เป็นทางเลือกฟรีและโอเพนซอร์ส: โปรแกรม SSH พร้อมเบราว์เซอร์ SFTP และ 0.1.0 ทำงานบนเดสก์ท็อป Linux x64 ภายใต้ Wayland หรือ X11 พร้อมไดรเวอร์ Vulkan นี่คือสิ่งที่ใช้งานได้ วิธีติดตั้ง และสิ่งที่ยังไม่ได้ทดสอบ รายละเอียดตั้งแต่กฎหน้าต่างไปจนถึงกลุ่ม `dialout` อยู่ในคู่มือใหม่ [MyXterm บน Linux](/articles/myxterm-on-linux)

## ติดตั้ง

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb` เก็บ `./` ไว้เพื่อให้ apt ใช้ไฟล์ในเครื่อง
- **Fedora, RHEL และระบบที่เข้ากันได้, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm` หรือ `sudo zypper install` ด้วยไฟล์เดียวกัน
- **ระบบอื่น:** ใช้ AppImage (ต้องมี FUSE หรือ `--appimage-extract-and-run`) หรือ `.tar.gz` แบบ portable ที่เก็บข้อมูลในโฟลเดอร์ข้างโปรแกรม

แพ็กเกจยังไม่มีลายเซ็น GPG ให้ตรวจสอบด้วย `sha256sum -c SHA256SUMS --ignore-missing` ไฟล์ทั้งหมดอยู่ใน[หน้าดาวน์โหลด](/download-linux)

ทุกคืน CI ติดตั้ง เริ่มทำงาน อัปเกรด และเอาแพ็กเกจออกในคอนเทนเนอร์ใหม่: `.deb` บน Ubuntu 22.04, 24.04 และ 26.04 รวมถึง Debian 12, `.rpm` บน Rocky Linux 9, AlmaLinux 9 และ Fedora และ AppImage บน Ubuntu 24.04 ในการทดสอบด้วยตนเอง MyXterm ทำงานบนเดสก์ท็อป Ubuntu 26.04 GNOME ภายใต้ Wayland และ X11

## สิ่งที่ใช้ได้

- **SSH** ผ่าน OpenSSH ของระบบโดยค่าเริ่มต้น ดังนั้น `~/.ssh/config`, agent และคีย์ของคุณทำงานเหมือนในเทอร์มินัล โฮสต์ใน `~/.ssh/config` แสดงในแถบด้านข้าง เลือกเอนจินในตัวได้ต่อเซสชัน
- **ไฟล์และ Commander:** SFTP ผ่านการเชื่อมต่อเดียวกัน และการคัดลอกแบบ 2 แผงระหว่างคอมพิวเตอร์ของคุณกับเซิร์ฟเวอร์
- **รหัสผ่าน** ใน Secret Service: GNOME Keyring, KWallet หรือ KeePassXC ถ้าไม่มี MyXterm จะแจ้งและไม่ใช้ไฟล์แทนเด็ดขาด
- **คอนโซล serial:** เพิ่มตัวเองในกลุ่ม `dialout` (`uucp` บน Arch) หนึ่งครั้งแล้วเข้าสู่ระบบอีกครั้ง
- **Remote Desktop** ในแท็บ (ยังเป็นคุณสมบัติทดลอง) ด้วย xrdp และเซิร์ฟเวอร์ Windows หรือ Remmina หรือ FreeRDP หากคุณต้องการ VNC เปิดใน vncviewer หรือ Remmina; แท็บ VNC ในตัวอยู่ใน[แผนพัฒนา](/roadmap)
- **แป้นพิมพ์ลัด** ด้วย Ctrl+Shift เหมือนใน GNOME Terminal

ภาพหน้าจอเหล่านี้มาจากเดสก์ท็อป Linux เมื่อ 6 ธันวาคม โดยเชื่อมต่อ SSH กับคอมพิวเตอร์เครื่องเดียวกัน:

![แท็บที่แยกเป็นสองบานหน้าต่างเทอร์มินัล](/assets/os/linux-terminal-split-dark.png)

## ข้อจำกัดที่ทราบ

- เฉพาะ x64 ยังไม่มีลายเซ็น GPG และไม่มี repository ของ apt หรือ dnf
- Wayland ตรวจสอบน้อยกว่า X11 และเดสก์ท็อปอื่นนอกจาก GNOME ยังไม่ได้ตรวจสอบด้วยตนเอง
- แท็บ Remote Desktop ยังเชื่อมต่อกับ GNOME Remote Desktop ไม่ได้ ส่วน X11 forwarding ใช้งานได้บางส่วน
- ยังไม่ได้ทดสอบ serial กับอะแดปเตอร์จริงและวิธีป้อนข้อความ เช่น IBus และ fcitx5 บน Linux

## แจ้งให้เราทราบ

ใช้ดิสทริบิวชันหรือเดสก์ท็อปอื่นอยู่ไหม? แจ้งผลให้เราทราบ เริ่ม [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) หรือเปิด [issue](https://github.com/adramelech/MyXterm/issues) การแก้ไขส่วนใหญ่มาถึงภายในไม่กี่ชั่วโมงถึงไม่กี่วัน
