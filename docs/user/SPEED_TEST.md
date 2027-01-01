# Speed test: how fast is the line between two computers

MyXterm speaks the protocol of iperf3, version 3. One computer waits, the other one starts the test. Each side can be MyXterm or
iperf3 itself.

**This computer waits:** Network tools > **Servers** > **Speed test (iperf3)**, choose the address, press **Start**. On the other
computer run `iperf3 -c` with this address, or the speed test of its MyXterm. One test runs at a time, and **Longest test** limits it.

**This computer starts:** Network tools > **Speed test**. Type the name or the address of the other computer, where `iperf3 -s` or
MyXterm's server runs. Choose:

- **Direction**: from this computer to the server, or the other way.
- **Protocol**: TCP shows what the line carries. UDP sends at a fixed **rate** and shows lost packets and jitter.
- **Streams**: several at once, for lines with a long delay.

The result can be copied as text or as JSON.

## What to keep in mind

- **A test fills the line.** Don't run it over a line that others work on. A host whose name you marked as PROD asks once more.
- The server has no sign-in and nothing is encrypted. It hands out no files; what goes over the line is filling.
- No connection? Look at the firewall of the computer that waits. The port is 5201, for UDP tests over UDP as well.

Tested automatically between two copies of MyXterm's own code on one computer. **Not yet tried against the original iperf3**: if the
two don't understand each other, please report it.
