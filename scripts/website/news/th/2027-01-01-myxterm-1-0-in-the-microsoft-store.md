---
title: MyXterm 1.0 อยู่ใน Microsoft Store แล้ว
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft อนุมัติ MyXterm 1.0.0 แล้ว: รุ่นเสถียรสำหรับ Windows 11 ใช้ฟรี ลงนามโดย Microsoft และไม่มีคำเตือนจาก SmartScreen
source: 7f12c5a7d45d
---

Microsoft อนุมัติ **MyXterm 1.0.0** แล้ว และมีให้ใช้ใน Microsoft Store ตั้งแต่วันที่ 1 มกราคม 2027: [รับ MyXterm จาก Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) นี่คือรุ่นเสถียร ใช้ฟรีเหมือนช่องทางอื่นทุกช่องทาง รุ่นนี้ลงนามโดย Microsoft ดังนั้น SmartScreen จะไม่เตือนตอนติดตั้ง ต้องใช้ Windows 11

![MyXterm: รายการเซสชันทางซ้าย เทอร์มินัล SSH ตรงกลาง และแผงไฟล์ (SFTP) ทางขวา](/assets/shots1120/v1-workstation-dark.png)

## ถ้าคุณติดตั้ง MyXterm จาก Store อยู่แล้ว

ก่อนหน้านี้ Store มีรุ่น 0.1.5 รุ่นใหม่จะมาถึงเองโดยที่คุณไม่ต้องทำอะไร หากไม่อยากรอ ให้ตรวจหาการอัปเดตในแอป Store เซสชัน การตั้งค่า และรหัสผ่านที่บันทึกไว้จะยังอยู่ที่เดิม

## มีอะไรใหม่เมื่อเทียบกับ 0.1.5

- **เดสก์ท็อประยะไกล** ผ่าน [Remote Desktop Gateway](/articles/rd-gateway-client-mac-windows-linux) และบน[หลายจอภาพ](/articles/rdp-multiple-monitors-mac-windows) พร้อมเสียงและโฟลเดอร์ที่ใช้ร่วมกันหากคุณอนุญาต
- **FTP, FTPS และที่เก็บข้อมูล S3** ใน Commander แบบสองแผง ใช้คู่กับ SFTP
- **ตัวเฝ้าดูโฮสต์**: ดูโหลด หน่วยความจำ ดิสก์ และเครือข่ายของเซิร์ฟเวอร์ Linux ระหว่างทำงาน โดยไม่ต้องติดตั้งอะไรบนเซิร์ฟเวอร์
- **เชลล์ของผู้ดูแลระบบ**: Command Prompt และ PowerShell ในหน้าต่างของตัวเอง ตอนนี้ใช้ได้ในรุ่นจาก Store ด้วย
- **X server สำหรับ Windows** ยังเป็นฟีเจอร์ทดลอง และปิดอยู่จนกว่าคุณจะเปิดใช้กับเซสชัน

ดูส่วนที่เหลือพร้อมภาพได้ใน[ข่าวเกี่ยวกับ 1.0](/news/myxterm-1-0-0) และดูการเปลี่ยนแปลงทั้งหมดใน[บันทึกประจำรุ่น](/docs/changelog#v1.0.0)

## Store หรือดาวน์โหลดเอง

- **Microsoft Store**: สำหรับ Windows 11 ลงนามโดย Microsoft และอัปเดตผ่าน Store ไม่มีโหมดพกพาและไม่มีรายการสำหรับโฟลเดอร์ในเมนูของ Explorer
- **.zip, .msi, Scoop และ Chocolatey**: สำหรับ Windows 10 และ 11 ไฟล์เหล่านี้ยังไม่ได้ลงนามโค้ด SmartScreen จึงเตือนก่อนเปิดครั้งแรก ดูขั้นตอนได้ที่[หน้าดาวน์โหลดสำหรับ Windows](/download-windows)

ไฟล์ดาวน์โหลดเป็นรุ่น 1.0.1 แล้ว รุ่นนี้แก้การอัปเดตของ .zip แบบพกพาเป็นหลัก ซึ่งรุ่นจาก Store ไม่ได้ใช้ Microsoft ตรวจทุกรุ่นก่อนเผยแพร่ Store จึงอาจช้ากว่าไม่กี่วัน

## บอกเรา

มีอะไรในรุ่นจาก Store ที่ทำงานไม่ตรงกับที่คุณคาดไว้ไหม เริ่ม[การสนทนาบน GitHub](https://github.com/adramelech/MyXterm/discussions) หรือ[เปิด issue](https://github.com/adramelech/MyXterm/issues) ได้เลย โดยปกติเราแก้ไขภายในไม่กี่ชั่วโมงถึงไม่กี่วัน
