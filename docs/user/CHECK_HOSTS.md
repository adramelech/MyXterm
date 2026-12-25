# Which hosts answer

Right-click a folder, a session or a selection of them and choose **Check which hosts answer** (**Check whether it answers**,
**Check selected hosts**). "Check selected hosts" is in the command box too.

MyXterm opens one connection to each host's port, sends nothing and closes it. Nobody signs in. Then:

- every checked session has a sign in the tree: a tick, or a warning sign. Point at it to read what was found and when, for
  example "nothing listens on port 22, checked 10:42";
- a message counts the hosts that answer and names the first ones that don't.

The signs go after 10 minutes, or as soon as you change the session's address. Nothing is checked by itself.

**Not checked:** sessions that something else connects for (a jump host, a tunnel, a proxy), local shells and serial ports.
They are counted in the message; this computer can't tell whether they answer.

"No answer" means that nothing came back within 3 seconds: the host is off, or a firewall drops the connection. A host that
refuses is on, but nothing listens on that port. At most 1,000 hosts are checked at once. A busy network's monitoring may
notice many short connections: check a folder you are responsible for.
