#!/bin/bash
# check-binary.sh <server.map> <server exe>: what must not be in the program (gate R1). Ends with 1 when something is.
bad=0; M=$1; X=$2; imp=$(x86_64-w64-mingw32ucrt-objdump -p $X | awk '/^\t[0-9a-f]+ +<none> +[0-9a-f]+ /{print $4} /^\t[0-9a-f]+ +[0-9]+ +[A-Za-z_]/{print $3}')
[ "$(echo "$imp" | wc -w)" -gt 100 ] || { echo "FAIL the import list can't be read"; exit 1; }
for o in decompress.c.o decompress.o bdfread.o winclipboard winkeyhook; do
  if grep -E "^LOAD|^\S+\(.*\)|^ \.text" $M | grep -q "$o"; then hit=$(grep -E "^ \.text" $M | grep "$o" | awk '$2 ~ /^0x/ && $3 != "0x0"' | head -1); [ -n "$hit" ] && { echo "FAIL object linked: $o"; bad=1; }; fi; done
for f in OpenClipboard SetClipboardData GetClipboardData AddClipboardFormatListener SetWindowsHookExA SetWindowsHookExW RegisterRawInputDevices; do echo "$imp" | grep -qx "$f" && { echo "FAIL import: $f"; bad=1; }; done
# Windows moves the program around in memory and lets no data run as code only when the file says so.
head=$(x86_64-w64-mingw32ucrt-objdump -p $X); for f in HIGH_ENTROPY_VA DYNAMIC_BASE NX_COMPAT; do echo "$head" | grep -q "^\s*$f$" || { echo "FAIL the file doesn't say $f"; bad=1; }; done
x86_64-w64-mingw32ucrt-objdump -h $X | grep -q ' \.reloc ' || { echo "FAIL no .reloc section"; bad=1; }
[ $bad = 0 ] && echo "PASS no clipboard, no key hook, no decompress.c, no BDF reader in the program"
echo "still imported, unused or harmless as shown elsewhere: $(echo "$imp" | grep -xE 'CreateProcess[AW]|ShellExecute[AW]|MessageBox[AW]|listen|accept|bind|connect|GetAsyncKeyState|GetKeyState|BitBlt' | sort -u | tr '\n' ' ')"; exit $bad
