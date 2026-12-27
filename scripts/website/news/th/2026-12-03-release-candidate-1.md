---
title: MyXterm 0.1.0 release candidate 1 ออกแล้ว
slug: release-candidate-1
publish: 2026-12-03
kind: announcement
summary: release candidate แรก v0.1.0-rc.1: แอป Mac ที่มีลายเซ็นและผ่านการรับรอง แพ็กเกจ Windows และ Linux และทุกอย่างที่เพิ่มมาตั้งแต่ 1 ธันวาคม
source: c9dbda3c0002
---

[MyXterm v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1) เผยแพร่บน GitHub เมื่อ 3 ธันวาคม 2026 release candidate คือรุ่นที่เราจะเผยแพร่เป็น 0.1.0 หากการทดสอบไม่พบปัญหาร้ายแรง ยังเป็นรุ่นก่อนเผยแพร่: ยังไม่มีรุ่นเสถียร

## ดาวน์โหลด

| ระบบ | ไฟล์ |
|---|---|
| macOS (Apple silicon) | `.dmg`, `.zip` หรือ `brew install --cask adramelech/tap/myxterm@rc` |
| Windows (x64) | `.msi`, `.zip` แบบ portable |
| Linux (x64) | `.deb`, `.rpm`, AppImage, `.tar.gz` |

แอป Mac มีลายเซ็นด้วย Developer ID ของเราและผ่านการรับรองโดย Apple ([ข่าว](/news/mac-signed-and-notarized)) ไฟล์ Windows และ Linux ยังไม่ได้ลงลายเซ็นโค้ด Windows SmartScreen จึงเตือน: **More info (ข้อมูลเพิ่มเติม)** แล้ว **Run anyway (เรียกใช้ต่อไป)** ตรวจสอบทุกไฟล์เทียบกับ `SHA256SUMS` รุ่นนี้ยังมีแพ็กเกจ Microsoft Store (`.msix`) สำหรับส่งเข้า Store แต่ MyXterm ยังไม่อยู่ใน Store เซสชันที่บันทึกไว้ การตั้งค่า และรายการในพวงกุญแจจะถูกส่งต่อจากรุ่นทดลองก่อนหน้า

## เพิ่มตั้งแต่บทความล่าสุดของเรา

- **พื้นที่ทำงาน:** บันทึกแท็บ การแยกบาน และชื่อไว้ตามชื่อพื้นที่ทำงาน แล้วเปิดอีกครั้งเป็นแท็บที่ยังไม่ได้เชื่อมต่อ ซึ่งจะเชื่อมต่อเมื่อคุณขอเท่านั้น ตัวเลือก: คืนค่าเซสชันสุดท้ายเมื่อเริ่ม และเปิดทั้งโฟลเดอร์หรือรายการที่เลือกพร้อมกัน ([#70](https://github.com/adramelech/MyXterm/pull/70))
- **RDP ในแท็บ:** ใช้ในตัวโดยค่าเริ่มต้น Mac จึงไม่ต้องใช้แอป Microsoft ([#93](https://github.com/adramelech/MyXterm/pull/93)) รองรับเซิร์ฟเวอร์ที่ไม่มี NLA เช่น xrdp และไปป์ไลน์กราฟิกของ GNOME ([#28](https://github.com/adramelech/MyXterm/pull/28)) รวมถึงคัดลอกและวางข้อความกับไฟล์ ([#74](https://github.com/adramelech/MyXterm/pull/74))
- **คัดลอกเมื่อเลือก** และวางด้วยปุ่มเมาส์ ทั้งสองปิดโดยค่าเริ่มต้น ([#95](https://github.com/adramelech/MyXterm/pull/95))
- **รายงานการขัดข้อง** เก็บอยู่บนคอมพิวเตอร์ของคุณและแสดงหมายเหตุเมื่อเริ่มครั้งถัดไป ไม่มีการส่งอะไรไปที่ใด ([#83](https://github.com/adramelech/MyXterm/pull/83))
- **การแจ้งเตือนอัปเดตที่มีลายเซ็น:** มีคีย์ลงลายเซ็นอัปเดตในตัว และข้อมูลกำกับการอัปเดต RC1 มีลายเซ็น จึงสามารถแจ้ง RC1 เมื่อมีรุ่นถัดไป ([#94](https://github.com/adramelech/MyXterm/pull/94))
- ไอคอน **Trail** ใน Dock, Finder, เมนู Start และ launcher บน Linux ([#96](https://github.com/adramelech/MyXterm/pull/96), [#108](https://github.com/adramelech/MyXterm/pull/108))
- **เบื้องหลัง:** แบบจำลองภัยคุกคามทั่วทั้งแอป ([#92](https://github.com/adramelech/MyXterm/pull/92)) และ fuzzing ของตัวแยกวิเคราะห์เทอร์มินัลและ ZMODEM ในทุกการเรียกใช้ CI ซึ่งพบบั๊กชื่อไฟล์ 1 จุด ([#85](https://github.com/adramelech/MyXterm/pull/85), [#91](https://github.com/adramelech/MyXterm/pull/91))

## แก้ไขแล้ว

- **การควบคุมการไหลของ SSH** เอนจินในตัวเคยปิดช่องทางเมื่อเซิร์ฟเวอร์ที่เร็วส่งข้อมูลเกินกว่าที่แท็บที่ไม่ว่างจะรับทัน ขณะนี้เซิร์ฟเวอร์จะรอแทน ([#80](https://github.com/adramelech/MyXterm/pull/80)) การตรวจสอบ passphrase ไม่ทำให้แท็บอื่นชะงักอีก ([#75](https://github.com/adramelech/MyXterm/pull/75))
- **ไฟล์ที่บันทึกไว้ยังอยู่เมื่อขัดข้องระหว่างการบันทึก** และไฟล์การตั้งค่าที่เสียหายจะถูกเก็บแยกไว้แทนที่จะสูญหาย ([#73](https://github.com/adramelech/MyXterm/pull/73))
- การบันทึกข้อมูลประจำตัวอาจทำให้หน้าต่างค้างบน macOS ([#99](https://github.com/adramelech/MyXterm/pull/99))
- กล่องโต้ตอบ PROD ใช้ด้วยแป้นพิมพ์ได้ทั้งหมด ([#104](https://github.com/adramelech/MyXterm/pull/104))
- แพ็กเกจ Linux แบบ portable เคยขัดข้องตอนเริ่ม ([#107](https://github.com/adramelech/MyXterm/pull/107))
- เซสชัน RDP สองเซสชันไปโฮสต์เดียวกันบนพอร์ตต่างกัน ขณะนี้เปิดแท็บแยกกัน ([#100](https://github.com/adramelech/MyXterm/pull/100))

## ปัญหาที่ทราบใน RC1

ป้ายสภาพแวดล้อมที่กำหนดเอง การเปลี่ยนหรือลืมรหัสผ่านที่เก็บไว้ และการแก้การป้องกันการวางบน PROD การปรับขนาด RDP ไฟล์คลิปบอร์ด RDP ขนาดใหญ่ และชื่อผู้ใช้ RDP ที่มีช่องว่าง มาหลัง RC1 อยู่ในรุ่นทดลองล่าสุดและจะมาใน RC2 ดูได้ใน[บทความถัดไป](/news/since-rc1-labels-and-password-changes)

## ยังไม่ได้ทดสอบ

- ไฟล์ RC1 บน Windows และ Linux ด้วยตนเอง: ขณะนี้ CI ติดตั้งและเริ่มโปรแกรม ส่วนการทดสอบจริงทำบนรุ่นก่อน RC1
- คำสั่ง `brew install` บน Mac ที่สะอาด
- การแจ้งเตือนอัปเดตจาก RC1 ไปยังรุ่นใหม่กว่า: ต้องรอ RC2

พบปัญหาหรือไม่? แจ้งให้เราทราบใน [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions)
