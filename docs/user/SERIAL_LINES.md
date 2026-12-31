# Serial ports: virtual machines and signal lines

## The serial port of a virtual machine

Hyper-V, VMware, QEMU, libvirt and others can lead the serial port of a virtual machine to a place on your computer. Make a
new session of the type **Serial** and type that place into **Serial port**:

| Where | What to type |
|---|---|
| Windows: Hyper-V, VMware, QEMU | The name of the pipe: `\\.\pipe\vm1` |
| macOS and Linux: a socket (QEMU `-serial unix:/run/vm1.sock,server,nowait`, libvirt, VMware) | Its path: `/run/vm1.sock` |
| macOS and Linux: a terminal (QEMU `-serial pty`, socat) | Its path, as the program names it: `/dev/pts/3`, `/dev/ttys003` |

- Speed, data bits, parity and flow control don't matter there, and there is no BREAK and no signal lines.
- **Hyper-V:** set the pipe with `Set-VMComPort -VMName vm1 -Number 1 -Path \\.\pipe\vm1`. Windows gives such a pipe to
  administrators only, so MyXterm has to be started as administrator for it.
- "Nothing answers" means that the machine is off, or that its port has another name. When the machine is turned off, the tab
  ends; **Reconnect** opens it again.
- Most machines let one program at a time use the port.
- Pipes of other computers (`\\server\pipe\…`) are refused: Windows would send your sign-in there.
- The guest must use its serial port, for example with `console=ttyS0` on Linux.

Tried with pipes, sockets and terminals made by the tests, not yet with a real virtual machine.

## The signal lines of a serial port

**Serial port lines…** in the search box, while a serial tab is in front, shows the wires beside the data:

- **DTR** and **RTS** are yours: press one to switch it. Boards such as Arduino or ESP32 restart or enter their loader
  this way, and some consoles answer only while DTR is on.
- **CTS**, **DSR**, **DCD** and **RI** belong to the other side: MyXterm shows what it reads.

In a session marked as PROD a switch needs a second press, and a terminal that is watch only switches nothing. With
RTS/CTS flow control the system drives RTS itself. The lines are read only while the sheet is open.

Some adapters don't wire all of them: a line that never changes may simply not be connected.
