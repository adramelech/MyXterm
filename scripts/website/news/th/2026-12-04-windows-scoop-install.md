---
title: ติดตั้ง MyXterm บน Windows ด้วย Scoop
slug: windows-scoop-install
publish: 2026-12-04
kind: announcement
summary: MyXterm มี Scoop bucket ของตัวเอง: 2 คำสั่งติดตั้ง release candidate บน Windows ตรวจสอบไฟล์ดาวน์โหลด และข้อมูลยังอยู่หลังอัปเดต
source: e53cd93dee50
---

ตั้งแต่ 4 ธันวาคม 2026 MyXterm มี bucket ของ [Scoop](https://scoop.sh/) เป็นของตัวเอง คือ [adramelech/scoop-bucket](https://github.com/adramelech/scoop-bucket) หากคุณใช้ Scoop บน Windows อยู่แล้ว ใช้ 2 คำสั่งใน PowerShell เพื่อติดตั้ง release candidate ปัจจุบัน:

```
scoop bucket add myxterm https://github.com/adramelech/scoop-bucket
scoop install myxterm/myxterm-rc
```

## เพิ่ม

- **แพ็กเกจ `myxterm-rc`** เป็น `.zip` แบบ portable จาก [GitHub Releases](https://github.com/adramelech/MyXterm/releases) แตกไฟล์โดย Scoop พร้อมแป้นพิมพ์ลัดในเมนู Start ไม่ต้องใช้สิทธิ์ผู้ดูแลระบบ release candidate ยังไม่ได้ลงลายเซ็นโค้ด
- **ตรวจสอบไฟล์ดาวน์โหลด** Scoop เปรียบเทียบไฟล์กับ SHA-256 ที่เผยแพร่พร้อมรุ่นและปฏิเสธหากไม่ตรงกัน
- **ข้อมูลยังคงอยู่หลังการอัปเดต** การตั้งค่า เซสชัน log และโฮสต์ SSH ที่เชื่อถืออยู่ในโฟลเดอร์ persist ของ Scoop คือ `~\scoop\persist\myxterm-rc\data` จึงคงอยู่ทั้งหลังอัปเดตและติดตั้งใหม่ `scoop uninstall --purge myxterm-rc` จะลบข้อมูลเหล่านี้ด้วย รหัสผ่านที่บันทึกไว้อยู่ใน Windows Credential Manager เช่นเดิม
- **มีรุ่นใหม่โดยอัตโนมัติ** bucket ตรวจสอบ GitHub Releases ทุก 4 ชั่วโมง และรับ release candidate ใหม่โดยไม่ต้องมีใครลงมือ
- **MyXterm รู้ว่าติดตั้งจาก Scoop** ตั้งแต่ release candidate ถัดไป สำเนาที่ติดตั้งด้วยวิธีนี้จะไม่แทนที่ไฟล์ของตัวเองเมื่อการตรวจหาอัปเดตพบเวอร์ชันใหม่ หน้าอัปเดตจะแสดงคำสั่งแทน: `scoop update myxterm-rc` เพื่อให้เวอร์ชันที่ Scoop บันทึกไว้ถูกต้อง ในระหว่างนี้ สำหรับ 0.1.0-rc.5 ให้อัปเดตด้วยคำสั่งดังกล่าว ไม่ใช่จากในแอป

ดูรายละเอียดใน[หน้าดาวน์โหลด Windows](/download-windows) และ[ตำแหน่งที่ MyXterm เก็บข้อมูลของคุณ](https://github.com/adramelech/MyXterm/blob/main/docs/user/DATA_LOCATIONS.md)

## แก้ไข

ไม่มีในบทความนี้

## ยังไม่ได้ทดสอบ

- การติดตั้งผ่านบน runner `windows-latest` ของ GitHub Actions ใน[การตรวจสอบ](https://github.com/adramelech/scoop-bucket/actions) ของ bucket เอง ยังไม่มีใครทดลองด้วยตนเองบนเดสก์ท็อป Windows 10 หรือ 11
- วิธีที่ MyXterm รู้ว่าเป็นการติดตั้งจาก Scoop มีการทดสอบอัตโนมัติของเค้าโครงโฟลเดอร์ แต่ยังไม่ได้ทดสอบด้วยการเรียกใช้จากการติดตั้ง Scoop จริง

ถ้าคุณได้ลองใช้ บอกเราว่าผลเป็นอย่างไรที่ [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions)
