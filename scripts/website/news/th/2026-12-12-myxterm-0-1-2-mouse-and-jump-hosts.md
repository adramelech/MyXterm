---
title: MyXterm 0.1.2: เมาส์ใน mc และ vim และคง jump host ไว้
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: MyXterm 0.1.2 รองรับเมาส์ใน mc, htop, vim และ tmux คง jump host ของ ~/.ssh/config ไว้ และแก้สิ่งที่ผู้ใช้รายงานหลัง 0.1.0
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) เผยแพร่บน GitHub แล้ว แก้สิ่งที่ผู้ใช้รายงานหลัง [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar) ขอบคุณทุกคนที่เขียนมา และผู้ใช้ที่ส่งการแก้ไขสำหรับ [#196](https://github.com/adramelech/MyXterm/issues/196) พร้อมการทดสอบ

## เพิ่ม

- **เมาส์ในโปรแกรมเทอร์มินัล** Midnight Commander, htop, vim ที่ใช้ `mouse=a` และ tmux ได้รับการคลิก การลาก และล้อเมาส์เมื่อโปรแกรมขอใช้เมาส์แล้ว ([#220](https://github.com/adramelech/MyXterm/issues/220)) กด **Shift** ค้างเพื่อเลือกข้อความหรือเลื่อนย้อนกลับเหมือนเดิม ตรวจสอบด้วยตนเองบน Windows 11, Linux และ macOS
- **หน้าต่างจำขนาดและตำแหน่ง** และกลับมาแบบขยายเต็มหรือเต็มหน้าจอ ถ้าเดิมเป็นเช่นนั้น ([#212](https://github.com/adramelech/MyXterm/issues/212))
- **เซสชัน RDP และ VNC ในการนำเข้าจาก MobaXterm** พร้อมโฮสต์ พอร์ต ชื่อผู้ใช้ (RDP) โฟลเดอร์ และความคิดเห็น เซสชันที่อยู่หลัง SSH gateway หรือ RD Gateway จะถูกข้ามและแจ้งเหตุผล ยังไม่นำเข้ารหัสผ่านโดยเด็ดขาด

## แก้ไขแล้ว

- โฮสต์จาก `~/.ssh/config` ข้าม jump host เมื่อกำหนดด้วย `ProxyCommand` ในบล็อก wildcard เช่น `Host *.lab` หรือบล็อก `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)) ขณะนี้แก้ไขโฮสต์แต่ละรายการด้วยวิธีเดียวกับที่ `ssh` ใช้ โฮสต์ที่ MyXterm ไม่แน่ใจเส้นทางจะไม่ถูกนำเข้า และมีการแจ้งชื่อโฮสต์นั้น
- แผงไฟล์ไม่ตามโฟลเดอร์เทอร์มินัลเมื่อ shell ไม่รายงานด้วย OSC 7 เช่น bash แบบเดิม ([#207](https://github.com/adramelech/MyXterm/issues/207)) บนเซิร์ฟเวอร์ Linux แผงจะถามเซิร์ฟเวอร์ผ่านช่องทางของตัวเองเมื่อคุณกด Enter ไม่มีการพิมพ์ลงเทอร์มินัลของคุณ
- เซสชัน MobaXterm ที่เก็บข้อมูลประจำตัวถูกนำเข้าโดยมีชื่อผู้ใช้ `[admin]` ขณะนี้เป็น `admin`
- เมื่อถูกปฏิเสธการลงชื่อเข้าใช้ จะแสดงวิธีที่เซิร์ฟเวอร์เสนอ ([#208](https://github.com/adramelech/MyXterm/issues/208)) ยังอยู่ระหว่างตรวจสอบความล้มเหลวที่รายงานไว้ใน issue นั้น
- การตั้งค่าและหน้าเครื่องมืออื่นเลื่อนได้เมื่อสูงกว่าหน้าต่าง ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203))
- บนหน้าจอขนาดเล็กหรือที่ปรับมาตราส่วน แถบชื่อหน้าต่างแรกอยู่เหนือขอบหน้าจอ ([#221](https://github.com/adramelech/MyXterm/issues/221)) ขณะนี้หน้าต่างพอดีกับหน้าจอ
- ข้อความบางส่วนในหน้า tunnel เป็นสีดำในธีมมืดและคอนทราสต์สูง ([#219](https://github.com/adramelech/MyXterm/issues/219))
- แท็บ SSH ที่ใช้ OpenSSH ของระบบอาจสิ้นสุดพร้อมข้อความ “too long for Unix domain socket” ([#196](https://github.com/adramelech/MyXterm/issues/196))
- RDP ไปยัง Windows Server ที่ใช้ Remote Desktop licensing ล้มเหลวด้วย “invalid securityHeaderFlags” ([#199](https://github.com/adramelech/MyXterm/pull/199)) ตรวจสอบด้วยตนเองกับเซิร์ฟเวอร์ลักษณะนั้น
- แพ็กเกจ Microsoft Store ปฏิบัติตามนโยบาย virtualization ของ Store แล้ว ([#209](https://github.com/adramelech/MyXterm/pull/209)) จึงต้องใช้ Windows 11 บน Windows 10 ให้ใช้ .msi, zip หรือแพ็กเกจ winget
- การพิมพ์บนพอร์ต COM ของ Windows ชะงักขณะที่พอร์ตรอข้อมูล ([#217](https://github.com/adramelech/MyXterm/issues/217))
- การปิดหน้าต่างด้วยปุ่ม X จะจบการเขียน log เซสชันเหมือนการออกจากโปรแกรม

[บันทึกประจำรุ่น](/docs/changelog#v0.1.2) มีทุกรายการ รวมถึงการอัปเดตความปลอดภัยของโค้ดลงลายเซ็น P-521

## ยังไม่ได้ทดสอบ

- Serial บน Windows การแก้ไข socket และหน้าต่างพอดีกับหน้าจอเล็ก: มีเพียงการทดสอบอัตโนมัติ
- การเลือกด้วย Shift+ลาก เหนือ mc, htop, vim และ tmux: มีเพียงการทดสอบอัตโนมัติ
- ขนาดและตำแหน่งหน้าต่าง: ตรวจสอบด้วยตนเองบน macOS และขยายเต็มบน Linux ยังไม่ได้ทดสอบบน Windows
- การนำเข้าทั้ง 2 แบบ: ตรวจสอบด้วยตนเองกับไฟล์ทดสอบ ไม่ได้ผ่าน jump host จริง
- การติดตามโฟลเดอร์เทอร์มินัล: ยังไม่ได้ทดสอบบน Check Point
- สีหน้า tunnel: ยังไม่ได้ตรวจสอบครบถ้วนบน Linux
- แพ็กเกจ Store: ยังไม่ได้ติดตั้งจาก Store

## อัปเดต

ดาวน์โหลด 0.1.2 จาก[หน้าดาวน์โหลด](/download) ตรวจสอบไฟล์ที่ดาวน์โหลดแต่ละไฟล์เทียบกับ `SHA256SUMS` ([วิธีตรวจสอบ](/articles/is-myxterm-safe-to-install))

ยังมีอะไรผิดหรือขาดหายไปไหม? เริ่มการสนทนาใน [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) หรือ[เปิด issue](https://github.com/adramelech/MyXterm/issues) โดยปกติเราตอบภายในไม่กี่ชั่วโมง อย่างมากไม่กี่วัน
