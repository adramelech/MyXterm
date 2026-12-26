# The signal lines of a serial port

**Serial port lines…** in the search box, while a serial tab is in front, shows the wires beside the data:

- **DTR** and **RTS** are yours: press one to switch it. Boards such as Arduino or ESP32 restart or enter their loader
  this way, and some consoles answer only while DTR is on.
- **CTS**, **DSR**, **DCD** and **RI** belong to the other side: MyXterm shows what it reads.

In a session marked as PROD a switch needs a second press, and a terminal that is watch only switches nothing. With
RTS/CTS flow control the system drives RTS itself. The lines are read only while the sheet is open.

Some adapters don't wire all of them: a line that never changes may simply not be connected.
