---
title: X11 forwarding แท็บ SSH key และไฟล์ดาวน์โหลดที่เริ่มได้บนระบบที่สะอาด
slug: x11-forwarding-and-ssh-keys
publish: 2026-11-30
kind: announcement
summary: X11 forwarding บนเอนจิน SSH ทั้งคู่ แท็บ SSH key ที่สร้างและติดตั้งคีย์ รุ่นทดลองหลังทุก merge และแก้ปัญหาไฟล์ดาวน์โหลด Windows กับ macOS
source: a97b0713b782
---

ทั้งหมดนี้รวมเข้า main เมื่อ 30 พฤศจิกายน 2026 คุณสมบัติใหม่เป็นขั้นแรกและทำเครื่องหมายว่าเสร็จบางส่วน X11 forwarding แท็บ SSH key และการแก้ไข SFTP จะมาในรุ่นทดลองถัดไป การแก้ไขอื่นอยู่ใน[รุ่นทดลอง](/download) วันที่ 30 พฤศจิกายน แล้ว

## เพิ่ม

### X11 forwarding

การตั้งค่าขั้นสูงของเซสชันมี **X11 forwarding** และ **X11 แบบเชื่อถือ** อยู่ด้านล่าง ([#50](https://github.com/adramelech/MyXterm/pull/50))

- ไม่เชื่อถือเป็นค่าเริ่มต้น: โปรแกรม X ระยะไกลถูกจำกัดด้วยส่วนขยาย X SECURITY และไม่ถูกทำให้เชื่อถืออย่างเงียบ ๆ เด็ดขาด
- เอนจิน SSH ทั้งสองรองรับ เอนจินในตัวตรวจสอบ cookie แบบสุ่มบนทุกการเชื่อมต่อ X ก่อนมีอะไรไปถึง X server ของคุณ
- MyXterm ค้นหา X server ของคุณ (XQuartz, Xorg, XWayland, WSLg, VcXsrv, X410) หากไม่มี บานหน้าต่างจะอธิบายเหตุผล
- การทำให้เซสชัน PROD เชื่อถือต้องกดบันทึกครั้งที่ 2

ตรวจสอบด้วยตนเองจาก macOS ด้วย XQuartz ไปยังเซิร์ฟเวอร์ Ubuntu และใน CI ด้วยเอนจินทั้งสองกับเซิร์ฟเวอร์ OpenSSH จริงและ Xvfb [รายละเอียด](https://github.com/adramelech/MyXterm/blob/main/docs/user/X11_FORWARDING.md)

### SSH key และ known hosts

**เครื่องมือ → SSH key และ known hosts** ([#51](https://github.com/adramelech/MyXterm/pull/51)):

- **คีย์** ใน `~/.ssh` พร้อมชนิด fingerprint วันหมดอายุใบรับรองและปัญหา เช่น `.pub` ที่ไม่ตรงกับ private key ไม่เคยแสดงหรือคัดลอก private key
- **สร้าง** คีย์ Ed25519, ECDSA หรือ RSA ไม่เคยเขียนทับไฟล์เดิม
- **Agent**: คีย์ที่ ssh-agent หรือ Pageant ของคุณถืออยู่
- **known hosts**: กรองและเอารายการออก ยืนยันด้วยการพิมพ์ส่วนท้ายของ fingerprint ทุกบรรทัดอื่นจะยังเหมือนเดิม
- **ติดตั้ง…** เพิ่ม public key ไปยัง `authorized_keys` ของโฮสต์ผ่านแท็บ SSH ที่เปิดอยู่ โดยไม่ต้องลงชื่อเข้าใช้ครั้งที่ 2 ([#52](https://github.com/adramelech/MyXterm/pull/52)) การ์ดแสดงบัญชีและ host key ก่อน ไม่เคยเขียนไฟล์ใหม่ทั้งไฟล์ เฉพาะแท็บที่ใช้เอนจินในตัว

### รุ่นและโครงการ

- ทุก merge เข้า main ขณะนี้เผยแพร่รุ่นทดลองที่ไม่มีลายเซ็นเฉพาะเมื่อแพ็กเกจทั้ง 8 ผ่านการตรวจสอบ ([#56](https://github.com/adramelech/MyXterm/pull/56)) ตัวอัปเดตของแอปไม่เสนอรุ่นทดลองเด็ดขาด
- ชื่อ MyXterm ถูกจองใน Microsoft Store แล้ว และสร้างแพ็กเกจ Store แล้ว ([#44](https://github.com/adramelech/MyXterm/pull/44), [#45](https://github.com/adramelech/MyXterm/pull/45)) ยังไม่ได้ส่ง
- การศึกษาผู้ใช้เพิ่ม 10 รายการในรายการคุณสมบัติ ([#47](https://github.com/adramelech/MyXterm/pull/47)) และปรับปรุงหน้าเอกสาร ([#49](https://github.com/adramelech/MyXterm/pull/49))

## แก้ไขแล้ว

- **ไฟล์ดาวน์โหลด Windows ไม่เริ่มทำงานบน Windows ที่สะอาด** (“VCRUNTIME140.dll was not found”) ขณะนี้ C runtime กลับมาเป็นแบบ static และการสร้างจะตรวจสอบ ([#48](https://github.com/adramelech/MyXterm/pull/48)) ตรวจสอบบน Windows Server 2022 ด้วย `--self-check`
- **ไฟล์ดาวน์โหลด macOS ถูกแจ้งว่า “damaged”** ขณะนี้ทั้งแอปลงลายเซ็นแบบ ad hoc ดังนั้น macOS จะแสดงพรอมต์ปกติ “can't be verified” แทน ([#54](https://github.com/adramelech/MyXterm/pull/54))
- **การป้อนคำพูดและการพิมพ์จำลองในแท็บ RDP** ส่งถึงคอนโซล Windows เป็นอักษรกระจัดกระจายไม่กี่ตัว ตรวจสอบจริงกับ Windows Server 2022 ([#46](https://github.com/adramelech/MyXterm/pull/46))
- **SFTP บนลิงก์ช้า** ไม่ล้มเหลวด้วย “Timeout” ระหว่างถ่ายโอนอีก และยกเลิกได้บนลิงก์ที่ชะงัก การอัปโหลดที่จำลองหน่วง 50 ms เร็วขึ้นจาก 6.4 เป็น 22.3 MiB/s ([#55](https://github.com/adramelech/MyXterm/pull/55))
- เอนจิน SSH ในตัวปฏิเสธช่องทางที่เซิร์ฟเวอร์เปิด เว้นแต่ MyXterm จะขอไว้ ([#50](https://github.com/adramelech/MyXterm/pull/50))
- แถว “..” ของแผงไฟล์ คอลัมน์ที่จัดแนว และข้อความหน้าเริ่มต้นที่ตัดบรรทัด เข้าสู่ไฟล์ดาวน์โหลดเฉพาะในรุ่นทดลองวันที่ 30 พฤศจิกายน ([80e4ddb](https://github.com/adramelech/MyXterm/commit/80e4ddb), [ef9d779](https://github.com/adramelech/MyXterm/commit/ef9d779))
- การทดสอบ CI ที่ผลไม่แน่นอน ([#59](https://github.com/adramelech/MyXterm/pull/59))

**อยู่ระหว่างทบทวน:** ลิงก์เทอร์มินัล เมนูแท็บ การตั้งค่าการบันทึก log, ZMODEM และรหัสผ่านที่จำไว้

## ยังไม่ได้ทดสอบ

เดสก์ท็อป Windows 10 และ 11 (ทดสอบเฉพาะ Windows Server) และแพ็กเกจ Linux ด้วยตนเอง SFTP ผ่านลิงก์ WAN จริงหรือจาก Windows, X11 จากไคลเอนต์ Windows หรือ Linux แท็บ SSH key บน Windows และบนหน้าจอ การติดตั้งคีย์กับอุปกรณ์เครือข่าย พรอมต์ macOS บนหน้าจอ การรับรอง Store ของ Microsoft

ลองแล้วหรือยัง? แจ้งให้เราทราบว่าสิ่งใดใช้ได้ใน [issue](https://github.com/adramelech/MyXterm/issues)
