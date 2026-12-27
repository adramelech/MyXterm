---
title: สิ่งที่ผู้ใช้ขอตั้งแต่ 0.1.2 และสิ่งที่เราทำ
slug: user-requests-after-0-1-2
publish: 2026-12-13
kind: announcement
summary: หลัง 0.1.2 คุณขอฟอนต์ ข้อความคมชัด การซูม และ VNC สถานะสิ่งที่อยู่ใน main สำหรับ 0.1.3 สิ่งที่กำลังทำ วางแผนไว้ และยังไม่ได้ทดสอบ
source: 1c1e1c1ff400
---

[0.1.2](/news/myxterm-0-1-2-mouse-and-jump-hosts) ออกเมื่อ 12 ธันวาคม ตั้งแต่นั้นมาคุณเขียนถึงเราต่อเนื่องบน GitHub และ Habr ขอบคุณ นี่คือสถานะของแต่ละคำขอ ณ 13 ธันวาคม 2026 **0.1.3 ยังไม่ได้เผยแพร่** ทุกอย่างในส่วน “เพิ่ม” อยู่ใน `main` เท่านั้น

## เพิ่ม

- **ฟอนต์ ขนาด และสีเทอร์มินัล** ([#225](https://github.com/adramelech/MyXterm/issues/225) ส่วนฟอนต์ของ [#212](https://github.com/adramelech/MyXterm/issues/212), [PR #276](https://github.com/adramelech/MyXterm/pull/276)) การตั้งค่า > เทอร์มินัล มีตัวเลือกฟอนต์ ขนาดฟอนต์ค่าเริ่มต้น และชุดสีที่ไม่ขึ้นกับธีมแอปอีกต่อไป: อัตโนมัติ, Night, Day, Night HC และชุดสีใหม่ 2 แบบ คือ Slate และ Sand
- **ซูมด้วย Ctrl และล้อเมาส์** ([#278](https://github.com/adramelech/MyXterm/issues/278), [PR #283](https://github.com/adramelech/MyXterm/pull/283)) บนทุกระบบปฏิบัติการ
- **เปิดการตรวจหาอัปเดตโดยค่าเริ่มต้น** ([PR #274](https://github.com/adramelech/MyXterm/pull/274)) ข้อมูลกำกับมีลายเซ็น ไม่มีสิ่งใดระบุตัวตนของคุณ และปิดได้ การอัปเดตไม่เคยเริ่มแอปใหม่ขณะที่มีเซสชันทำงานอยู่
- **VNC ในแท็บ MyXterm รวมถึงผ่าน SSH tunnel** ([PR #268](https://github.com/adramelech/MyXterm/pull/268)) คลิปบอร์ดและรหัสผ่านที่บันทึกไว้สำหรับ VNC จะตามมาในภายหลัง

## แก้ไขแล้ว

- **ข้อความคมชัดขึ้นบน Windows** ([#277](https://github.com/adramelech/MyXterm/issues/277), [PR #283](https://github.com/adramelech/MyXterm/pull/283)) เมื่อปิดการปรับฟอนต์ให้เรียบ ข้อความเคยเบลอ ขณะนี้วาดแบบไม่เบลอ และเซลล์เทอร์มินัลวางบนพิกเซลเต็มบนทุกระบบปฏิบัติการ อยู่ใน `main` เท่านั้นเช่นกัน

## กำลังดำเนินการ

เขียนการแก้ไขแล้ว pull request ยังเปิดอยู่และกำลังทดสอบ

- หน้าต่างไม่สามารถย้ายได้เมื่อซ่อนแถบคำสั่ง ([PR #284](https://github.com/adramelech/MyXterm/pull/284) รายงานบน Habr)
- บน Windows 10 1809 หน้าต่างลากไม่ได้และสูญเสียโฟกัส ([#287](https://github.com/adramelech/MyXterm/issues/287), [PR #290](https://github.com/adramelech/MyXterm/pull/290))
- เลือกข้อความยาวกว่า 1 หน้าจอ และ Shift+คลิกเพื่อขยายส่วนที่เลือก ([#275](https://github.com/adramelech/MyXterm/issues/275), [PR #291](https://github.com/adramelech/MyXterm/pull/291))
- ชื่อผู้ใช้ SSH ที่มีเครื่องหมาย @ เช่น `a@b.com` ([#261](https://github.com/adramelech/MyXterm/issues/261))
- จำมุมมองรายการหรือตารางของไฟล์ และแผง SFTP ไม่เปิดซ้ำทุกครั้ง ([#212](https://github.com/adramelech/MyXterm/issues/212))
- การตั้งค่าให้ Ctrl+PgUp และ Ctrl+PgDn ส่งถึง vim แทนที่จะสลับแท็บ ([#201](https://github.com/adramelech/MyXterm/issues/201))

## แผน

ยังไม่มีวันที่ ดู[แผนพัฒนา](/roadmap)

- ขั้นตอนหลังลงชื่อเข้าใช้ SSH: เป็น root ด้วย `su -` หรือ `sudo -i` โดยใช้รหัสผ่านจากพวงกุญแจ (Keychain) ของระบบปฏิบัติการและไม่เก็บในไฟล์เซสชันเด็ดขาด ([#292](https://github.com/adramelech/MyXterm/issues/292))
- RDP keep-alive เพื่อให้เครื่องระยะไกลไม่ล็อกเมื่อไม่มีการใช้งาน ([#288](https://github.com/adramelech/MyXterm/issues/288))
- แก้ไขไฟล์ระยะไกลจากแผงไฟล์ในตัวแก้ไขภายนอก ([#270](https://github.com/adramelech/MyXterm/issues/270))
- เปิดการเชื่อมต่อในแท็บใหม่ด้วยคลิกกลาง ([#259](https://github.com/adramelech/MyXterm/issues/259))
- จานสี ANSI ([#238](https://github.com/adramelech/MyXterm/issues/238))
- จัดลำดับเซสชันด้วยตนเอง ([#228](https://github.com/adramelech/MyXterm/issues/228))
- ตัวเลือกข้ามการยืนยันการปิด ([#227](https://github.com/adramelech/MyXterm/issues/227))
- แสดงข้อความในคลิปบอร์ดก่อนวางหลายบรรทัด ([#226](https://github.com/adramelech/MyXterm/issues/226))
- ลากแท็บเข้าสู่แท็บปัจจุบันเพื่อดูทั้งสองอย่างข้างกันแบบ Termius ([#213](https://github.com/adramelech/MyXterm/issues/213))
- บันทึก log ทุกคำสั่ง ([#202](https://github.com/adramelech/MyXterm/issues/202))
- กำหนดแป้นใหม่ทั้งหมดในการตั้งค่า ([#201](https://github.com/adramelech/MyXterm/issues/201))

แอปมือถือสำหรับ iOS และ Android จะมาหลังจากแอปเดสก์ท็อปเสถียรและครบถ้วนแล้ว

## รอคำตอบจากคุณ

การแก้ไข 3 รายการใน 0.1.2 ต้องการคำตอบจากผู้รายงาน: ลงชื่อเข้าใช้ SSH ด้วยรหัสผ่าน ([#208](https://github.com/adramelech/MyXterm/issues/208)) พอร์ต COM ค้าง ([#217](https://github.com/adramelech/MyXterm/issues/217)) และหน้าต่างบนหน้าจอขนาดเล็ก ([#221](https://github.com/adramelech/MyXterm/issues/221)) 0.1.2 ใช้งานได้สำหรับคุณแล้วหรือยัง? แสดงความคิดเห็นสั้น ๆ ที่ issue ก็เพียงพอ

## ยังไม่ได้ทดสอบ

รายการส่วนใหญ่ของ 0.1.3 มีเพียงการทดสอบอัตโนมัติ เราทดสอบด้วยตนเองบน Windows และ Linux ก่อนเผยแพร่ จนกว่าจะถึงตอนนั้น ให้ถือว่ายังไม่ได้ทดสอบ

## แจ้งให้เราทราบ

มีอะไรผิดหรือขาดหายไปไหม? [เปิด issue](https://github.com/adramelech/MyXterm/issues) หรือเริ่ม [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) โดยปกติเราแก้ไขภายในไม่กี่ชั่วโมงถึงไม่กี่วัน
