---
title: MyXterm สำหรับ Mac มีลายเซ็นและผ่านการรับรองจาก Apple แล้ว Microsoft Store มาพร้อม RC1
slug: mac-signed-and-notarized
publish: 2026-12-03
kind: announcement
summary: รุ่น Mac มีลายเซ็น Developer ID และผ่านการรับรองโดย Apple แล้ว macOS จึงเปิดได้โดยไม่มีคำเตือน Microsoft Store และ Homebrew มาพร้อม RC1
source: 52271690d222
---

ก่อนวันนี้ MyXterm สำหรับ Mac ทุกไฟล์ที่ดาวน์โหลดมายังไม่มีลายเซ็น และ macOS แจ้งเช่นนั้น: “unidentified developer” หรือแม้แต่ “damaged” ขณะนี้เปลี่ยนไปแล้ว ทุกอย่างด้านล่างคือสถานะ ณ 3 ธันวาคม 2026

## มีอะไรใหม่

### มีลายเซ็นและผ่านการรับรองบน macOS

รุ่น Mac จาก main branch ขณะนี้ลงลายเซ็นด้วย Apple Developer ID ของโครงการ คือ **Developer ID Application: Pavel Stegnii** และผ่านการรับรองโดย Apple ([#98](https://github.com/adramelech/MyXterm/pull/98)) เราตรวจสอบรุ่นแรก build 0bbbf8d ใน log การสร้าง: `spctl` รายงาน `source=Notarized Developer ID` สำหรับทั้งแอปและ .dmg และแนบตั๋วรับรองกับทั้งสองอย่าง การแนบตั๋วหมายความว่า Mac ตรวจสอบตั๋วได้โดยไม่ต้องถาม Apple ก่อน

สำหรับคุณ หมายความว่าดับเบิลคลิกเพื่อเปิด MyXterm ได้ ครั้งแรก macOS จะถามครั้งเดียวว่าจะเปิดแอปที่ดาวน์โหลดจากอินเทอร์เน็ตหรือไม่ เช่นเดียวกับแอปอื่นจากนอก App Store ไม่ต้องไป **Privacy & Security** เพื่อกด **Open Anyway** และไม่ต้องใช้คำสั่ง `xattr` บทความของเรา [MyXterm ติดตั้งได้อย่างปลอดภัยหรือไม่?](/articles/is-myxterm-safe-to-install) แสดงวิธีตรวจสอบลายเซ็นเองใน Terminal

ไอคอน **Trail** ใหม่อยู่ในแอปด้วย ขณะนี้ Dock และ Finder แสดงไอคอนนี้แล้ว ([#96](https://github.com/adramelech/MyXterm/pull/96), [#108](https://github.com/adramelech/MyXterm/pull/108)) หน้าต่างเกี่ยวกับ MyXterm ยังแสดงไทล์เก่า การแก้ไขนั้นอยู่ระหว่างทบทวน

### Homebrew พร้อม RC1

Homebrew tap พร้อมแล้ว เมื่อเผยแพร่ v0.1.0-rc.1 คำสั่งนี้จะติดตั้ง release candidate:

```
brew install --cask adramelech/tap/myxterm@rc
```

ยังใช้ไม่ได้ในขณะนี้: tap จะได้รับ cask แรกพร้อม RC1

### Microsoft Store พร้อม RC1

ตั้งค่าบัญชีนักพัฒนาและชื่อ Store แล้ว งานที่ส่งแต่ละรุ่นไปยัง Store จาก pipeline เผยแพร่อยู่ระหว่างทบทวน รุ่นแรกจะส่งไปยัง Microsoft พร้อม RC1 การตรวจสอบของ Microsoft โดยปกติใช้เวลา 1 ถึง 3 วันทำการ หลังอนุมัติ หน้า Store จะเป็น apps.microsoft.com/detail/9P17PJMVCL8P ยังไม่เปิดใช้งาน และวันนี้ MyXterm ยังไม่อยู่ใน Store

เหตุผลที่ Store สำคัญ: Microsoft ลงลายเซ็นสิ่งที่ส่งมอบ การติดตั้งจาก Store จึงไม่มีคำเตือน SmartScreen ส่วนไฟล์ .msi และ .zip บน GitHub ยังไม่มีลายเซ็นในขณะนี้ Windows จึงอาจเตือน

## แก้ไขแล้ว

- ข้อความ “damaged” และ “unidentified developer” บน macOS สำหรับรุ่นตั้งแต่ 0bbbf8d เป็นต้นไป
- ไอคอน Dock ว่างบน macOS รุ่นใหม่ล่าสุด ([#88](https://github.com/adramelech/MyXterm/discussions/88))

## ยังไม่ได้ทดสอบ

- ตรวจสอบลายเซ็นใน log การสร้างแล้ว ยังไม่ได้ดาวน์โหลดรุ่นทดลองบน Mac ที่สะอาดแล้วเปิดด้วยตนเอง
- รุ่น Mac สำหรับ Apple silicon เท่านั้น ยังไม่มีรุ่น Intel
- คำสั่ง Homebrew และรายการ Store ทดสอบได้เมื่อมี RC1 เท่านั้น

ทุกไฟล์ดาวน์โหลดยังมาพร้อมไฟล์ `SHA256SUMS` และ MyXterm ยังคงฟรี ไม่มีบัญชีและไม่มี telemetry มีคำถามหรือยังเห็นคำเตือนอยู่ไหม? แจ้งให้เราทราบใน [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions)
