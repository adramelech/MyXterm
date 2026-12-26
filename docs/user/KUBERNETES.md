# Kubernetes pods

Open the command palette and choose **Kubernetes pods…**. MyXterm asks `kubectl`, which must be installed and set up
already: either on the host of the SSH tab in front, over that tab's own connection, or on this computer. The buttons **Use
kubectl on …** switch between the two. MyXterm reads no cluster passwords and changes nothing in kubectl's settings.

On this computer it takes the `kubectl` that a terminal would take: the first one in your `PATH`. If `PATH` has a folder that is
not a full path or that everybody can write to, MyXterm doesn't use it and looks only at the usual places (`/usr/local/bin`,
Homebrew, Docker Desktop, `~/.local/bin` and so on). On Windows it looks at the usual places first and then in `PATH`. A
question ends after a time limit, and with it everything kubectl started, such as a sign-in program that waits for a browser.

First you choose a **cluster** (kubectl calls it a context). MyXterm never takes one by itself; the one kubectl would take is
only marked. Then you see the pods, with one row for each container: namespace and pod, container, state, node, age. Type to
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

A tab says `cluster › namespace/pod › container` in its title, with a K8S mark in the bar over the terminal.

- A cluster whose name contains `prod` or `production` as a word is PROD, also when the SSH host isn't. For another one press
  **Mark as PROD** in the list of clusters. In a PROD cluster the pod's name is typed before it is deleted.
- If the pod was replaced by a new one with the same name, MyXterm says so and opens or deletes nothing.
- A pod tab doesn't reconnect by itself, isn't split or duplicated, and isn't kept in workspaces. Open it again from the list.
- What your account may do is decided by the cluster. If kubectl's settings start a sign-in program, it runs as when you type
  the command yourself.

Not in this version: port forwarding, files of a pod, deployments and other objects, metrics.

Tried against k3s 1.37 on Linux: the list, a shell, logs, restart, a cluster that doesn't answer. Clusters of cloud providers
and kubectl on Windows have not been tried.
