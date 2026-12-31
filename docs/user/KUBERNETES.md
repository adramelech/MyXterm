# Kubernetes pods

Open the command palette and choose **Kubernetes pods…**. MyXterm asks `kubectl`, which must be installed and set up
already: either on the host of the SSH tab in front, over that tab's own connection, or on this computer. The buttons **Use
kubectl on …** switch between the two.

With a tab of another computer in front that can't be asked, the list says why and stays empty: MyXterm doesn't ask this
computer instead by itself, because its clusters may be other ones. Press **Use kubectl on this computer** if that is what you want. An
SSH tab can't be asked before the sign-in, after the connection ended, or when it uses the system's `ssh` (on Linux that is the
default): choose MyXterm's own SSH engine under **Edit session > Advanced SSH**. In Telnet, serial and Mosh tabs it is the same,
and in tabs without a terminal: files, remote desktops, web pages. MyXterm reads no cluster passwords and changes nothing in kubectl's settings.

On this computer it takes the first `kubectl` in the `PATH` that MyXterm itself was started with, then one in the usual places
(`/usr/local/bin`, Homebrew, Docker Desktop, `~/.local/bin` and so on). If everybody can write to a folder of `PATH`, only the
usual places count. On Windows the usual places come first and then `PATH`.

**Started from the Dock or a menu, MyXterm doesn't see what only your shell's profile sets**: neither its `PATH` nor a
`KUBECONFIG`. The list of clusters can then differ from the one in your terminal. Put the clusters into `~/.kube/config`, or start
MyXterm from a terminal.

A question ends after 20 seconds, and with it everything kubectl started. So a **sign-in in the browser can't be finished from this
list**: run any `kubectl` command for that cluster once in a terminal, sign in there, then press Refresh. On an SSH host kubectl is
ended after 20 seconds too when the host has the program `timeout` (nearly every Linux has it).

First you choose a **cluster** (kubectl calls it a context). MyXterm never takes one by itself; the one kubectl would take is
only marked. The clusters you used last are at the top (**used recently**); **Settings > Hosts > Recent hosts > Clear** forgets
them. Then you see the pods, with one row for each container: namespace and pod, container, state, node, age. Type to
search. **Namespace…** shows one namespace only; type its name if your account may not list them.

It asks when you open the list, when you press Refresh and after a change. It never asks by a timer.

## What you can do

| | |
|---|---|
| Open a shell | A new tab inside the container: bash, or sh if there is no bash. Some containers have no shell; the tab then says so. |
| Show logs | A new tab with the last 500 lines, which goes on as new ones come. Ctrl+C ends it. |
| Restart… | For a pod that a controller (a Deployment, for example) keeps running: the pod is deleted and the controller starts a new one. Asks first. |
| Delete… | For other pods: it is gone for good. Asks first and says so. |

Keyboard: ↑ ↓ choose a row, Tab goes to the buttons, Enter opens a shell (or the log, when the container doesn't run), Esc
goes back to the clusters and then closes.

## Where am I?

The title of its tab begins with the pod: `pod › container › namespace › cluster › host`. The bar over the terminal has a K8S mark and
says the whole way from the host on: `host › cluster › namespace/pod › container`.

- A cluster whose name contains `prod` or `production` as a word is PROD, also when the SSH host isn't. For another one press
  **Mark as PROD** in the list of clusters; taking the mark off asks first. In a PROD cluster the pod's name is typed before it is deleted.
- If the pod was replaced by a new one with the same name, MyXterm says so and opens or deletes nothing.
- A pod tab doesn't reconnect by itself, isn't split or duplicated, and isn't kept in workspaces. Open it again from the list.
- What your account may do is decided by the cluster. If kubectl's settings start a sign-in program, it runs too, within the time
  limit above.

Not in this version: port forwarding, files of a pod, init and debug containers, deployments and other objects, metrics.

Tried by hand from Windows and Linux with k3s 1.37 through an SSH host: the list, a shell, logs, restart, a cluster that doesn't
answer. Clusters of cloud providers, sign-in programs of real clusters and
kubectl on Windows have not been tried.
