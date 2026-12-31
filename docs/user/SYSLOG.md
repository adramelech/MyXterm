# Syslog: watch what devices report

Network tools > **Servers** > **Syslog** receives the messages of switches, firewalls and servers, and shows them while you
change something on the device. It is no log server: the messages are kept in memory until you close the tab. It is off until
you press **Start**, and after a restart of MyXterm nothing listens.

1. **Address**: "This computer only" at first. Choose the address the device can reach.
2. **Port**: 514, over UDP, TCP or both. If the system keeps port 514 for administrators (Linux), the page offers 1514; the
   device must be told that port, too.
3. Press **Start**, and set the address as the syslog server of the device. On a Cisco switch:

       logging host 192.0.2.17
       logging trap informational

   From a Linux host, to try it: `logger -n 192.0.2.17 -P 514 -d "hello"`.

The newest message is at the end, and the list follows it as long as you are at the end. Scroll up and it stays where you are.
A click on a message shows all of it, with **Copy** and **Only from this sender**. **Warnings and errors** and **Errors** go by
the severity in the message; a message without one is always shown.

**Save...** writes the messages that are shown, as text or, with a name that ends in `.csv`, as a table. **Also write them to a new
file**, before Start, writes each message as it comes, up to 1 GB. If the disk is too slow, a line in the file says how many
are missing there. Such a file is only for your account on macOS and Linux.

It stops with **Stop**, when the chosen time is over, when you close the tab, and with MyXterm. After Stop the messages are still
there. Closing the tab with messages that you didn't save asks first.

## Limits

- 50,000 messages or 32 MB are kept. When it is full, the oldest messages of the device that sent most go first, so one loud device
  doesn't push out the message of another one. The page says how many are gone.
- A message can have 8 KB; the rest is cut off. Of one sender 1,000 messages a second are kept, of all together
  5,000; the rest is only counted.

## What to keep in mind

- Nothing is encrypted and there is no sign-in: whoever reaches the address can send messages, also under a false address. The
  address in the list is what the packet says. Programs and web pages on this computer can send some, too.
- Messages may hold names and passwords. AI agents that you connect to MyXterm can't read them.
- Characters that would act in a terminal or hide text are shown as `�`, and a line break as `↵`.
- There is no syslog over TLS.

## When nothing comes

Look at this computer's firewall first: Windows asks at the first start, and without a yes no device gets in. On macOS allow MyXterm
in System Settings > Privacy & Security > Local Network. By default only private addresses and the network of the chosen address
are heard; write other senders into **Allowed clients**.

Tested automatically over the network interfaces of one computer. Not yet tried with a real switch or firewall.
