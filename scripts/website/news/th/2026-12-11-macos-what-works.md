---
title: "MobaXterm สำหรับ Mac? MyXterm 0.1.0 บน macOS"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm มีเฉพาะ Windows ส่วน MyXterm 0.1.0 คือโปรแกรม SSH ฟรีพร้อม SFTP สำหรับ Mac: .dmg ที่รับรองหรือ Homebrew, ~/.ssh/config, Keychain, RDP ในแท็บ
image: assets/shots1120/hosts-dark.png
image_alt: หน้าโฮสต์บน Mac พร้อมเซสชันที่บันทึกไว้และป้าย PROD, STG และ LAB ในธีมมืด
image_caption: macOS, 6 ธันวาคม 2026 โฮสต์สาธิตบนที่อยู่สำหรับเอกสาร
source: 66bd67618f6b
---

MobaXterm เป็นโปรแกรม Windows จึงไม่มี MobaXterm สำหรับ Mac MyXterm เป็นทางเลือกฟรีและโอเพนซอร์ส: โปรแกรม SSH พร้อมเบราว์เซอร์ SFTP ที่พัฒนาบน Mac 0.1.0 ทำงานบน Mac ที่ใช้ Apple silicon และ Intel Mac ด้วยแพ็กเกจแยก นี่คือสิ่งที่ใช้งานได้ วิธีติดตั้ง และสิ่งที่ยังไม่ได้ทดสอบ รายละเอียดตั้งแต่ Gatekeeper ไปจนถึงชื่ออุปกรณ์ serial อยู่ในคู่มือใหม่ [MyXterm บน macOS](/articles/myxterm-on-macos)

## ติดตั้ง

- **Homebrew:** `brew install --cask adramelech/tap/myxterm` และ `brew upgrade --cask myxterm` เพื่ออัปเดต
- **ดิสก์อิมเมจ:** `.dmg` จาก[หน้าดาวน์โหลด](/download-macos) ลาก MyXterm ไปที่ Applications มี `.zip` ของแอปเดียวกันอยู่ที่นั่นด้วย

แอปมีลายเซ็น Developer ID และผ่านการรับรองโดย Apple ดังนั้น macOS จึงถามเพียงครั้งเดียวว่าจะเปิดแอปที่ดาวน์โหลดจากอินเทอร์เน็ตหรือไม่ คุณยังสามารถตรวจสอบไฟล์ด้วย `shasum -a 256` เทียบกับ `SHA256SUMS`

## สิ่งที่ใช้ได้

- **SSH** ผ่าน OpenSSH ของระบบโดยค่าเริ่มต้น ดังนั้น `~/.ssh/config`, agent และคีย์ของคุณทำงานเหมือนใน Terminal โฮสต์ใน `~/.ssh/config` แสดงในแถบด้านข้าง เลือกเอนจินในตัวได้ต่อเซสชัน
- **ไฟล์และ Commander:** SFTP ข้างเทอร์มินัลผ่านการเชื่อมต่อเดียวกัน และการคัดลอกแบบ 2 แผงระหว่าง Mac ของคุณกับเซิร์ฟเวอร์
- **รหัสผ่าน** ในพวงกุญแจ (Keychain) สำหรับลงชื่อเข้าใช้ ไม่ซิงค์กับ iCloud และไม่อยู่ในไฟล์เด็ดขาด Secure Keyboard Entry เปิดอยู่ขณะที่ช่องรหัสผ่านรับอินพุตแป้นพิมพ์
- **แป้นพิมพ์ลัด** ด้วย ⌘ แถบเมนูแบบเนทีฟ และ Option เป็น Meta เมื่อคุณต้องการ
- **Remote Desktop** ในแท็บ (ยังเป็นคุณสมบัติทดลอง) เดสก์ท็อปของเซิร์ฟเวอร์ Windows จึงอยู่ข้างเซสชัน SSH ของคุณ VNC เปิดใน Screen Sharing ส่วนแท็บ VNC ในตัวอยู่ใน[แผนพัฒนา](/roadmap)
- **คอนโซล serial** บนอุปกรณ์ `/dev/cu.*` และ X11 forwarding ด้วย XQuartz

ภาพหน้าจอเหล่านี้มาจาก macOS เมื่อ 6 ธันวาคม ที่เชื่อมต่อกับเครื่องในแล็บของโครงการ:

![เดสก์ท็อป Windows 11 ผ่าน Remote Desktop ในแท็บ MyXterm](/assets/remote/rdp-windows-1-0.png)

## ข้อจำกัดที่ทราบ

- แพ็กเกจ Intel เคยเริ่มทำงานใน CI เท่านั้น ยังไม่ได้ทดลองด้วยตนเอง และไม่มีการทดสอบบน macOS ก่อน 26
- X11 forwarding ใช้งานได้บางส่วน และแท็บ Remote Desktop ยังเชื่อมต่อกับ GNOME Remote Desktop ไม่ได้
- การซูมเทอร์มินัลจะไม่ถูกจดจำหลังเริ่มโปรแกรมใหม่
- Serial ผ่านการทดสอบกับคู่พอร์ตเสมือน ไม่ใช่อะแดปเตอร์ USB จริง

## แจ้งให้เราทราบ

มีอะไรผิดปกติบน Mac ของคุณไหม? เริ่ม [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) หรือเปิด [issue](https://github.com/adramelech/MyXterm/issues) การแก้ไขส่วนใหญ่มาถึงภายในไม่กี่ชั่วโมงถึงไม่กี่วัน
