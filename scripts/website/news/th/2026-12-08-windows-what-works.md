---
title: "โปรแกรม SSH ฟรีสำหรับ Windows: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0 โปรแกรม SSH ฟรีพร้อม SFTP บน Windows 10 และ 11: MSI, zip หรือ Scoop, แท็บ PowerShell และ WSL, RDP และสิ่งที่ยังไม่ได้ทดสอบ
image: assets/os/windows-hosts-dark.png
image_alt: หน้าโฮสต์บน Windows 11 พร้อมเซสชันที่บันทึกไว้และป้าย PROD, STG และ LAB ในธีมมืด
image_caption: Windows 11, 6 ธันวาคม 2026 โฮสต์สาธิตบนที่อยู่สำหรับเอกสาร
source: c871430e8463
---

MyXterm 0.1.0 เป็นโปรแกรม SSH ฟรีและโอเพนซอร์สพร้อมเบราว์เซอร์ SFTP สำหรับ Windows 10 และ 11 บน PC x64 บทความนี้เป็นฉบับสั้น: สิ่งที่ใช้งานได้ วิธีติดตั้ง และสิ่งที่เรายังไม่ได้ทดสอบ รายละเอียดทั้งหมดตั้งแต่แท็บ WSL ไปจนถึงพอร์ต COM อยู่ในคู่มือใหม่ [MyXterm บน Windows](/articles/myxterm-on-windows)

## ติดตั้ง

- **ตัวติดตั้ง:** `.msi` ติดตั้งสำหรับผู้ใช้ทั้งหมดลงใน `C:\Program Files\MyXterm` และอัปเกรดในตำแหน่งเดิม สำหรับการติดตั้งแบบไม่แสดงผล: `msiexec /i <file>.msi /qn`
- **Portable:** `.zip` ไม่ต้องใช้ตัวติดตั้งและไม่ต้องใช้สิทธิ์ผู้ดูแลระบบ เซสชัน การตั้งค่า และโฮสต์ที่เชื่อถือเก็บในโฟลเดอร์ `data` ข้าง `myxterm.exe` จึงทำงานจากแฟลชไดรฟ์ USB ได้ด้วย
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket` จากนั้น `scoop install myxterm/myxterm`
- **Microsoft Store:** ส่งแล้วเมื่อ 4 ธันวาคม และยังอยู่ระหว่างการรับรอง

ไฟล์ Windows ยังไม่ได้ลงลายเซ็นโค้ด SmartScreen จึงแสดง “Windows protected your PC” ตรวจสอบไฟล์เทียบกับ `SHA256SUMS` แล้วเลือก **More info (ข้อมูลเพิ่มเติม)** และ **Run anyway (เรียกใช้ต่อไป)** ไฟล์ทั้งหมดอยู่ใน[หน้าดาวน์โหลด](/download-windows)

## สิ่งที่ใช้ได้

- **แท็บในเครื่อง:** PowerShell 7 หรือ Windows PowerShell โดยค่าเริ่มต้น รวมทั้ง cmd, Git Bash, MSYS2, Cygwin และทุกดิสทริบิวชัน WSL ในตัวเลือก shell
- **SSH:** เอนจินในตัวโดยค่าเริ่มต้น เพราะไคลเอนต์ OpenSSH ใน Windows ไม่สามารถแชร์การเชื่อมต่อเดียวระหว่างบานหน้าต่าง เลือก OpenSSH ของระบบได้ต่อเซสชัน ตรวจสอบ host key ในการเชื่อมต่อครั้งแรกและเก็บไว้ในไฟล์ `known_hosts` เดียวกับ OpenSSH
- **ไฟล์และ Commander:** SFTP ข้างเทอร์มินัลผ่านการเชื่อมต่อเดียวกัน และคัดลอกแบบ 2 แผงระหว่าง PC กับเซิร์ฟเวอร์
- **Remote Desktop** ในแท็บ (ยังเป็นคุณสมบัติทดลอง) หรือใน Remote Desktop Connection ตามที่คุณต้องการ ส่วน VNC เปิดในตัวดู VNC ของคุณ และแท็บ VNC ในตัวอยู่ใน[แผนพัฒนา](/roadmap) คอนโซล serial บนพอร์ต COM
- **รหัสผ่าน** ใน Windows Credential Manager ไม่อยู่ในไฟล์เด็ดขาด
- **แป้นพิมพ์ลัด** ด้วย Ctrl+Shift เหมือนใน Windows Terminal อักขระ AltGr เช่น @ และ { ใช้ได้ในเทอร์มินัล

ทุกรุ่นตั้งแต่ 0.1.0-rc.1 ผ่านการทดสอบด้วยตนเองบน Windows 11 และ Windows Server 2022 ก่อนเผยแพร่ รวมถึง SSH, SFTP และ Remote Desktop สำหรับ release candidate 5 ครอบคลุมตัวติดตั้ง แท็บ PowerShell และ cmd การแยกบาน SSH ด้วยคีย์ SFTP, port forward และพร็อกซี SOCKS ภาพหน้าจอเหล่านี้มาจาก Windows 11 เมื่อ 6 ธันวาคม โดยเชื่อมต่อ SSH กับ PC เครื่องเดียวกัน:

![บานหน้าต่าง PowerShell 2 บานในแท็บเดียว แต่ละบานมีเครื่องหมาย LOCAL](/assets/os/windows-terminal-split-dark.png)
![การ์ด host key ใหม่พร้อม fingerprint SHA256 และปุ่มเชื่อถือและบันทึก เชื่อถือครั้งเดียว และยกเลิก](/assets/os/windows-hostkey-dark.png)
![เทอร์มินัล SSH พร้อมแผงไฟล์ (SFTP) ข้าง ๆ](/assets/os/windows-files-dark.png)
![Commander: PC เครื่องนี้และเซิร์ฟเวอร์อยู่ข้างกัน พร้อมสำเนาที่ตรวจสอบแล้ว](/assets/os/windows-commander-dark.png)
![การปิดแท็บ PROD จะถามก่อน](/assets/os/windows-prod-strip-dark.png)

## ข้อจำกัดที่ทราบ

- ยังไม่มีลายเซ็นโค้ดและไม่มีรุ่น ARM64
- ยังไม่ได้ทดสอบด้วยตนเองบน Windows: serial กับอะแดปเตอร์จริง, X11 forwarding, การปรับมาตราส่วนการแสดงผล 125% และ 150% และการอัปเดตจากในแอป
- แป้นพิมพ์ลัดที่ใช้ Shift และแป้นเครื่องหมายวรรคตอนอิงเค้าโครง US ดังนั้นในเค้าโครงเยอรมัน Ctrl+Shift+, จะไม่เปิดการตั้งค่า

## แจ้งให้เราทราบ

พบปัญหาหรือสิ่งที่ทำงานต่างออกไปบน PC ของคุณไหม? เริ่ม [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) หรือเปิด [issue](https://github.com/adramelech/MyXterm/issues) การแก้ไขส่วนใหญ่มาถึงภายในไม่กี่ชั่วโมงถึงไม่กี่วัน
