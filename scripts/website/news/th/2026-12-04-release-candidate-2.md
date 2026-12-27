---
title: MyXterm 0.1.0-rc.2: ป้ายสภาพแวดล้อมของคุณเองและเปลี่ยนรหัสผ่าน
slug: release-candidate-2
publish: 2026-12-04
kind: announcement
summary: RC2 เพิ่มป้ายสภาพแวดล้อมที่กำหนดเอง เปลี่ยนและลืมรหัสผ่านที่เก็บไว้ การป้องกันการวางบน PROD ที่เข้มขึ้น และแก้ RDP พร้อมลายเซ็นและการรับรองบน macOS
source: 83979e32926c
---

[MyXterm v0.1.0-rc.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) เผยแพร่บน GitHub เมื่อ 4 ธันวาคม 2026 ไม่กี่วินาทีก่อน RC3 เป็น RC1 ([ข่าว](/news/release-candidate-1)) รวมทุกอย่างที่รวมเข้าเมื่อ 3 ธันวาคม ซึ่งบทความ[ตั้งแต่ RC1](/news/since-rc1-labels-and-password-changes) อธิบายโดยละเอียด ยังเป็นรุ่นก่อนเผยแพร่: ยังไม่มีรุ่นเสถียร หากจะติดตั้งวันนี้ ให้ใช้ [RC3](/news/release-candidate-3) ซึ่งแก้ปัญหาที่ทราบด้านล่าง

## ดาวน์โหลดและตรวจสอบ

[หน้ารุ่นเผยแพร่](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) มี `.dmg` และ `.zip` สำหรับ Mac Apple silicon, `.msi` และ `.zip` แบบ portable สำหรับ Windows x64 และ `.deb`, `.rpm`, AppImage และ `.tar.gz` สำหรับ Linux x64 แอป Mac มีลายเซ็นด้วย Developer ID ของเราและผ่านการรับรองโดย Apple ไฟล์ Windows และ Linux ยังไม่ได้ลงลายเซ็นโค้ด Windows SmartScreen จึงเตือนก่อนเริ่มครั้งแรก ตรวจสอบทุกไฟล์เทียบกับ `SHA256SUMS` เช่น ด้วย `shasum -a 256 -c SHA256SUMS --ignore-missing`; [วิธีตรวจสอบไฟล์ดาวน์โหลด](/articles/is-myxterm-safe-to-install)

## เพิ่ม

### ป้ายสภาพแวดล้อมของคุณเอง

แต่ละทีมตั้งชื่อสภาพแวดล้อมต่างกัน: DEV, QA, UAT หรือชื่อลูกค้า **การตั้งค่า → โฮสต์ → ป้ายสภาพแวดล้อม** รับป้ายที่กำหนดเองได้แล้ว แต่ละป้ายมีสีและสวิตช์ **เหมือน production** ป้ายที่เหมือน production ใช้การป้องกัน PROD ทุกอย่าง: การป้องกันการวาง ไม่เชื่อมต่อใหม่อัตโนมัติ และแถบ PROD เพื่อให้เครือข่ายใช้งานจริงของลูกค้าได้รับการป้องกันเหมือน production ของคุณเอง ([#105](https://github.com/adramelech/MyXterm/pull/105)) วิธีทำงานของเครื่องหมาย PROD อยู่ใน[แบบจำลองความปลอดภัย](/docs/security)

### เปลี่ยนและลืมรหัสผ่านที่เก็บไว้

รหัสผ่านมีการหมุนเปลี่ยน **เปลี่ยนรหัสผ่าน…** และ **ลืมรหัสผ่าน** ในตัวแก้ไขเซสชัน อัปเดตหรือเอารหัสผ่านออกจากพวงกุญแจ (Keychain) ของระบบปฏิบัติการโดยไม่ลบเซสชัน ([#101](https://github.com/adramelech/MyXterm/pull/101))

### Option เป็น Meta และ Alt เป็น Meta

สำหรับ Emacs และการเลื่อนคำใน shell: แป้น Option ซ้าย ขวา หรือทั้งสองข้างบน macOS และ Alt บน Windows และ Linux ปิดโดยค่าเริ่มต้น ([#106](https://github.com/adramelech/MyXterm/pull/106))

## แก้ไขแล้ว

- **การป้องกันการวางบน PROD:** คำสั่งหนึ่งที่ลงท้ายด้วยตัวแบ่งบรรทัดเคยเรียกใช้ทันทีบน PROD ขณะนี้การวางที่มีตัวแบ่งบรรทัดจะถามก่อนเสมอ ([#102](https://github.com/adramelech/MyXterm/pull/102))
- **จำรหัสผ่านนี้** ทำงานหลังพิมพ์ผิด ([#101](https://github.com/adramelech/MyXterm/pull/101))
- **RDP:** ไม่มีเดสก์ท็อปดำหลังปรับขนาด ([#97](https://github.com/adramelech/MyXterm/pull/97)) ไฟล์คลิปบอร์ดขนาดใหญ่มาถึงพร้อมแสดงความคืบหน้า ([#103](https://github.com/adramelech/MyXterm/pull/103)) และรองรับชื่อผู้ใช้ที่มีช่องว่าง ([#117](https://github.com/adramelech/MyXterm/pull/117))
- **Shift+F10** ส่งถึงโปรแกรมเทอร์มินัล ([#106](https://github.com/adramelech/MyXterm/pull/106))

## ปรับปรุงแล้ว

- **Cmd+คลิก** บนที่อยู่เว็บแบบธรรมดาจะถามก่อนเปิด **Enter** เปิดโฮสต์เดียวที่เหลือในตัวกรอง เว้นแต่เป็น PROD มี **ย้ายแท็บไปทางซ้าย** และ **ย้ายแท็บไปทางขวา** ในเมนูหน้าต่างบน macOS ([#106](https://github.com/adramelech/MyXterm/pull/106))
- หน้าต่างเกี่ยวกับ MyXterm แสดงไอคอนใหม่ ([#110](https://github.com/adramelech/MyXterm/pull/110))

## ปัญหาที่ทราบ แก้ใน RC3 แล้ว

- ปิดแท็บ shell ในเครื่องอาจข้ามคำถามขณะที่โปรแกรมกำลังทำงานใน shell บางตัว ([#122](https://github.com/adramelech/MyXterm/pull/122))
- บน PROD การกดเชื่อมต่อใหม่ครั้งเดียวจะเชื่อมต่ออีกครั้งหลังการเชื่อมต่อหลุด ([#124](https://github.com/adramelech/MyXterm/pull/124))
- ในเซสชันใหม่ Tab ข้ามช่องชื่อผู้ใช้และพอร์ต ([#128](https://github.com/adramelech/MyXterm/pull/128))

## ยังไม่ได้ทดสอบ

- RC1 และ RC2 ทดสอบด้วยตนเองบน macOS แล้ว การทดสอบเหล่านั้นพบปัญหาด้านบน บน Windows มี CI ติดตั้งและเริ่มทำงานไฟล์ ยังไม่มีใครทดสอบ RC2 ด้วยตนเอง
- แพ็กเกจ Linux ของ RC2 ด้วยตนเองบนเดสก์ท็อป
- ไฟล์คลิปบอร์ด RDP ขนาดใหญ่กับเซิร์ฟเวอร์ Windows
- การแจ้งเตือนอัปเดตจาก RC1 ไป RC2

คำถามหรือปัญหา? แจ้งให้เราทราบใน [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions)
