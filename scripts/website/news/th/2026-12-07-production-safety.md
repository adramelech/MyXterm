---
title: ความปลอดภัยของ production: รู้ว่าคุณอยู่บนโฮสต์ใด
slug: production-safety
publish: 2026-12-07
summary: วิธีที่ MyXterm ทำเครื่องหมาย production: แถบระบุตัวตนทุกบานหน้าต่าง ข้อความ PROD คำแนะนำเชื่อมต่อกับ PROD และการยืนยันที่กด Enter อย่างเดียวไม่ได้
image: assets/crops/hosts-detail.png
image_alt: หน้าโฮสต์ MyXterm แสดงเซสชันที่บันทึกเป็นการ์ด แต่ละการ์ดมีผู้ใช้ ที่อยู่ และป้าย PROD หรือ STG
image_full: assets/shots1120/hosts-dark.png
image_caption: การ์ดโฮสต์ที่ทำเครื่องหมาย PROD และ STG ข้อมูลสาธิตที่สร้างขึ้น
source: 877ee61b6e49
---

อุบัติเหตุในเทอร์มินัลส่วนใหญ่ไม่ได้แปลกอะไร แค่มีคนพิมพ์คำสั่งที่ถูกต้องในหน้าต่างที่ผิด MyXterm ถือว่า “นี่คือโฮสต์ไหน และเป็น production หรือไม่?” เป็นคำถามที่ส่วนติดต่อผู้ใช้ต้องตอบได้ทุกที่โดยไม่อาศัยสีอย่างเดียว สิ่งที่อธิบายต่อไปส่วนใหญ่มาเมื่อ 27 และ 28 พฤศจิกายน 2026

## แถบระบุตัวตน

ทุกบานหน้าต่างเทอร์มินัลมีแถบระบุตัวตนที่ไม่สามารถซ่อนได้ ตั้งแต่ 28 พฤศจิกายน จะขึ้นต้นด้วยป้ายสภาพแวดล้อมแบบระบายสี (PROD, STG, LAB หรือป้ายของคุณเอง) และแถบสีของสภาพแวดล้อมนั้น ตามด้วยโฮสต์และ hop ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)) ตั้งแต่ 3 ธันวาคม คุณกำหนดป้ายพร้อมสีของตัวเองได้ และป้ายที่ทำเครื่องหมายว่าเสมือน production จะใช้มาตรการป้องกัน PROD ทุกอย่าง ([#105](https://github.com/adramelech/MyXterm/pull/105)) ในแท็บแบบแยก แต่ละบานหน้าต่างมีแถบของตัวเอง แท็บจะแสดงสภาพแวดล้อมที่เข้มงวดที่สุดในบรรดาบานหน้าต่าง ดังนั้นแท็บที่มีบานหน้าต่าง production เพียงบานเดียวจะแสดงเป็น production

เซสชัน Telnet มีป้ายคำเตือนว่าการเชื่อมต่อไม่ได้เข้ารหัส

## การเลือกไม่ใช่การเชื่อมต่อ

- บนหน้าโฮสต์ คลิกครั้งเดียวเพื่อเลือกการ์ด ดับเบิลคลิกหรือ Enter เพื่อเชื่อมต่อ ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13))
- การเลือกโฮสต์ production จะแสดงตัวตนในแถบสถานะพร้อมคำแนะนำสีแดงเป็นข้อความ **↩ เชื่อมต่อกับ PROD** ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239))
- แผงคำสั่งเลือกโฮสต์ที่บันทึกไว้ล่วงหน้าเฉพาะเมื่อตัวกรองเหลือเพียง 1 รายการ และไม่เลือกโฮสต์ production เด็ดขาด ส่วนท้ายแสดง “เชื่อมต่อกับ PROD” เมื่อ Enter จะทำเช่นนั้น ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106))

## การยืนยันที่ Enter อย่างเดียวผ่านไม่ได้

บน production การ์ดยืนยันไม่มีค่าเริ่มต้นสำหรับ Enter ดังนั้นการกด Enter ตามความเคยชินจะไม่เกิดอะไรขึ้น Tab เข้าถึงทุกปุ่ม และ Enter กดเฉพาะปุ่มที่มีโฟกัส ([#104](https://github.com/adramelech/MyXterm/pull/104)) การ์ดส่วนใหญ่ยังต้องกดปุ่มที่มีความเสี่ยงเป็นครั้งที่ 2 กฎนี้ครอบคลุม:

- การปิดแท็บหรือบานหน้าต่างที่มีเซสชันทำงานอยู่ ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5))
- เขียนทับ ลบ และเปลี่ยนสิทธิ์ในแผงไฟล์ ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b))
- คัดลอก ย้าย และลบใน Commander แบบ 2 แผง ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2))
- เชื่อมต่อบานหน้าต่าง production ที่การเชื่อมต่อหลุดใหม่: Enter ไม่มีผล และต้องกด R หรือเชื่อมต่อใหม่ 2 ครั้ง ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124))
- เชื่อถือ host key ใหม่บนเซสชัน production ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5))
- เปิดเซสชัน RDP หรือ VNC ที่ทำเครื่องหมาย PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9))
- วางลงในบานหน้าต่าง production: การวางที่มีตัวแบ่งบรรทัดจะถามก่อนเสมอ เพราะตัวแบ่งบรรทัดจะเรียกใช้คำสั่ง ([#102](https://github.com/adramelech/MyXterm/pull/102))

บางการดำเนินการไม่รวม production โดยค่าเริ่มต้น multi-input (พิมพ์ในทุกบานหน้าต่างของแท็บพร้อมกัน) ข้ามบานหน้าต่าง PROD จนกว่าคุณจะรวมไว้ด้วยการคลิกครั้งที่ 2 โดยตั้งใจ ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)) tunnel ไม่เลือกโฮสต์ที่ใช้เป็นทางผ่านให้คุณเอง และไม่เริ่มอัตโนมัติผ่านโฮสต์ PROD ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)) “เปิดทั้งหมด” บนโฟลเดอร์จะถามก่อนเมื่อโฟลเดอร์มีเซสชัน production ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b))

การแก้ไขบางอย่างของเซสชัน production จะแสดงการเปลี่ยนแปลงอย่างแม่นยำและต้องกดบันทึกครั้งที่ 2 ได้แก่ เปลี่ยนตำแหน่งที่เชื่อมต่อ (โฮสต์ ผู้ใช้ พอร์ต jump host คีย์ หรือข้อมูลประจำตัว) เปิด agent forwarding หรือลดระดับสภาพแวดล้อม ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b))

## ข้อกำหนดอยู่ที่ไหน

กฎมาจากส่วนความปลอดภัย production ในข้อกำหนด UI ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)) ที่ทุกคุณสมบัติต้องปฏิบัติตาม ณ 28 พฤศจิกายน 2026 ยังไม่มีไฟล์นโยบายที่สามารถบังคับ เช่น การบันทึก log บนบานหน้าต่าง production เรื่องนี้อยู่ในแผน
