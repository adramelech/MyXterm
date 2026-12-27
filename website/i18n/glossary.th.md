# Thai (th) glossary

Status: machine draft, not reviewed by a native Thai reader. Vocabulary follows what Thai sysadmins know from Microsoft, Windows and VS Code in Thai; words that admins say in English stay in English.

## Conventions

- **Tone:** neutral and polite. No ครับ/ค่ะ. Address the reader as คุณ only where a subject is needed. Instructions are short imperatives ("เลือก…", "กด…"); no โปรด on ordinary labels.
- **Buttons and menus:** short verbs (บันทึก, ยกเลิก, เชื่อมต่อ).
- **Punctuation:** no full stop at the end of a sentence; a space separates sentences. Keep "?" in questions, ":" before a value, "…" for ongoing actions and for commands that open a dialog. Curly quotes “ ” around names and UI labels.
- **Ongoing actions:** "กำลัง…" (กำลังเชื่อมต่อ…).
- **Numbers:** Arabic digits. One space between Thai text and a Latin word, a number or a `{placeholder}`.
- **Plurals:** Thai has one form (`tgt_other`); use a classifier where it reads naturally (ไฟล์, แท็บ, รายการ, เซสชัน).
- **Stays in English:** plates (`PROD`, `STG`, `LAB`, `ADMIN`, `LOCAL`, `LEGACY`, `LAN`, `TELNET`), product and protocol names, key names (Enter, Esc, Tab, Ctrl, Shift, Alt), commands, options and file names.
- **Safety text:** say exactly what the English says, including "cannot be undone", counts and host names.

## Terms

| English | Thai |
|---|---|
| session | เซสชัน |
| saved session | เซสชันที่บันทึกไว้ |
| host | โฮสต์ |
| server | เซิร์ฟเวอร์ |
| remote | ระยะไกล |
| local | ในเครื่อง |
| this computer | คอมพิวเตอร์เครื่องนี้ |
| device | อุปกรณ์ |
| connection | การเชื่อมต่อ |
| connect | เชื่อมต่อ |
| disconnect | ตัดการเชื่อมต่อ |
| reconnect | เชื่อมต่อใหม่ |
| terminal | เทอร์มินัล |
| shell | shell |
| tab | แท็บ |
| pane | บานหน้าต่าง |
| window | หน้าต่าง |
| split | แยก |
| sidebar | แถบด้านข้าง |
| panel | แผง |
| command palette | แผงคำสั่ง |
| identity strip | แถบระบุตัวตน |
| workspace | พื้นที่ทำงาน |
| folder | โฟลเดอร์ |
| file | ไฟล์ |
| path | พาธ |
| directory | ไดเรกทอรี |
| symbolic link | ลิงก์สัญลักษณ์ |
| permissions | สิทธิ์ |
| owner | เจ้าของ |
| transfer | การถ่ายโอน |
| transfer queue | คิวการถ่ายโอน |
| upload | อัปโหลด |
| download | ดาวน์โหลด |
| overwrite | เขียนทับ |
| skip | ข้าม |
| resume | ทำต่อ |
| retry | ลองอีกครั้ง |
| sync | ซิงค์ |
| port | พอร์ต |
| port forwarding | port forwarding |
| forward (noun) | forward |
| tunnel | tunnel |
| jump host | jump host |
| gateway | เกตเวย์ |
| proxy | พร็อกซี |
| listen | รอรับการเชื่อมต่อ |
| firewall | ไฟร์วอลล์ |
| SSH key | SSH key |
| key (authentication) | คีย์ |
| private / public key | private key / public key |
| host key | host key |
| fingerprint | fingerprint |
| trust | เชื่อถือ |
| certificate | ใบรับรอง |
| password | รหัสผ่าน |
| passphrase | passphrase |
| one-time code | รหัสใช้ครั้งเดียว |
| user name | ชื่อผู้ใช้ |
| login | การเข้าสู่ระบบ |
| sign in | ลงชื่อเข้าใช้ |
| credential | ข้อมูลประจำตัว |
| vault | ห้องนิรภัย |
| master password | รหัสผ่านหลัก |
| keychain | พวงกุญแจ (Keychain) |
| encrypt | เข้ารหัส |
| secret | ข้อมูลลับ |
| lock / unlock | ล็อก / ปลดล็อก |
| snippet | สนิปเพ็ต |
| command | คำสั่ง |
| script | สคริปต์ |
| run | เรียกใช้ |
| output | เอาต์พุต |
| input | อินพุต |
| keyboard | แป้นพิมพ์ |
| keyboard shortcut | แป้นพิมพ์ลัด |
| clipboard | คลิปบอร์ด |
| copy | คัดลอก |
| paste | วาง |
| delete | ลบ |
| remove | เอาออก |
| save | บันทึก |
| cancel | ยกเลิก |
| close | ปิด |
| open | เปิด |
| rename | เปลี่ยนชื่อ |
| duplicate | ทำซ้ำ |
| OK | ตกลง |
| browse | เรียกดู |
| search | ค้นหา |
| settings | การตั้งค่า |
| appearance | ลักษณะที่ปรากฏ |
| theme | ธีม |
| font | ฟอนต์ |
| language | ภาษา |
| import | นำเข้า |
| export | ส่งออก |
| update | อัปเดต |
| restart | เริ่มใหม่ |
| install | ติดตั้ง |
| log | log |
| record / recording | บันทึกเซสชัน / การบันทึกเซสชัน |
| scrollback | ประวัติหน้าจอ (scrollback) |
| broadcast | กระจายอินพุต |
| monitor (display) | จอภาพ |
| host monitoring | การตรวจสอบโฮสต์ |
| process | โปรเซส |
| service | บริการ |
| container | คอนเทนเนอร์ |
| agent (AI) | เอเจนต์ |
| SSH agent | SSH agent |
| plugin | ปลั๊กอิน |
| policy | นโยบาย |
| production | production (PROD) |
| warning | คำเตือน |
| error | ข้อผิดพลาด |
| network | เครือข่าย |
| packet capture | การดักจับแพ็กเก็ต |
| serial port | พอร์ตอนุกรม |
| baud rate | baud rate |
