# Containers of a host

With an SSH tab in front, open the command palette and choose **Containers of this host…**. MyXterm asks
the host over the tab's own connection, without a second sign-in, and lists its containers: name, image, state, ports. The
running ones come first. Type to search.

It asks when you open the list, when you press Refresh and after a start, stop or restart. It never asks by a timer.

## What you can do

| | |
|---|---|
| Open a shell | A new tab inside a running container: bash, or sh if there is no bash. Some containers have no shell; the tab then says so. |
| Show logs | A new tab with the last 500 lines, which goes on as new ones come. Ctrl+C ends it. |
| Start…, Restart…, Stop… | Asks first and names the container and the host. |

Keyboard: ↑ ↓ choose a container, Tab goes to the buttons, Enter opens a shell in a running container, Esc closes. On a
container that isn't running, Enter only goes to "Show logs"; it never starts anything.

If you close the list while a container starts or stops, the result is said in the window.

## Where am I?

A container tab says `host › container` in its title and in the bar over the terminal, with a DOCKER or PODMAN mark in
front. Commands there run as the container's own user, which is often root.

- A container of a PROD host is PROD. Stop and Restart on such a host want the container's name typed.
- Files beside a container tab shows the files of the **host**, and doesn't follow the folder of the terminal.
- In multi-input a container tab receives nothing until you include it.
- If the connection drops, the tab doesn't reconnect by itself. Reconnect opens the same container again. If it was replaced
  by a new one, the tab says so: open the list again.
- Container tabs aren't kept in workspaces or in the last session.
- What an AI agent may do on a host doesn't cover its container tabs.

## When there is no list

- **no permission for its socket**: this account may not use docker. An administrator can change that on the host; members of
  the `docker` group are as powerful as root. MyXterm doesn't use sudo.
- **podman lists only the containers of the account that signed in**: containers that root started aren't shown to others.
- **is set to manage another machine**: `DOCKER_HOST`, a docker context or `CONTAINER_HOST` on that host points elsewhere.
  Those containers aren't on this host, so MyXterm doesn't ask.
- **this host doesn't run commands beside the terminal**: a restricted shell, or a network device.

The tab needs MyXterm's own SSH engine and a host with OpenSSH or Dropbear. A switch or router is never asked.

Pods of a Kubernetes cluster have a list of their own: [Kubernetes pods](KUBERNETES.md).

## Images, volumes, networks and Compose projects

**Images and volumes…** under the list of containers, or "Images, volumes and projects of this host…" in the command palette.

- **Details** shows what docker or podman says about the one you chose. It may contain secrets, such as passwords in a container's
  settings: it is shown, never saved.
- **Remove…** says what is lost and asks first; on a PROD host you type the name. Nothing is removed by force: what a container
  uses stays, and the list says so. If the image, volume or network was replaced by another of the same name, nothing is done.
- A Compose project can be started, stopped and restarted. Removing one takes its containers and networks away; its volumes stay.
  The question lists them. If the project has others by the time you answer, nothing is done.
- Two projects of one name in different folders stand in two rows. Compose can't tell them apart when it removes one, so MyXterm
  doesn't offer that. Nor does it remove one while a compose file or `.env` lies in the root folder `/` of the host.
  With docker that needs the compose plugin on the host.

Not in this version: the containers of your own computer, deleting single containers.

The commands were tried against podman 5.8 on Linux. In the app, the list, a shell, logs, Stop and Start were
tried on Windows 11. Restart and docker have not been tried.
