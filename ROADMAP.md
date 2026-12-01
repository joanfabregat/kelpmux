# Roadmap

KelpMux is an open-source tool to pilot a machine (a VM, a container or a pod) from the browser and run coding agents and anything else on it. A managed offering (VMs deployed with KelpMux preinstalled and configured) may come later. KelpHub is stopped; the parts worth keeping move here.

This file lists open work only. Done work is in the Git history and the changelog. Items within a section are roughly in order.

## In progress

- **Desktop layout: sections, tabs and split views** (design in review, ADR 0007): the sidebar becomes one section per place (the machine, each project, Scratch when configured), each with its own terminals, Parked list, grid, files and History; a tab strip per section mixes terminals, files, file browsers and Repos views; a layout picker shows one tab, two side by side or four in a 2×2 grid; tabs and layouts are shared by every browser. A global grid keeps every live terminal on one page.

## Next

- **Terminal server**: record when each terminal opens and detect Codex conversation ids reliably, so History never has to match by folder and time.
- **Phones and tablets**: adapt the sections and tabs to the mobile UI once the desktop layout ships.

## Terminal server

- Raise the crates' `rust-version` to 1.89 and fix the let-chain Clippy lints this enables.
- Forward every bridge notice through the shared browser worker, then remove the 5 s config and project polling.

## Imported from KelpHub

- **GitHub App with device-flow sign-in**: a GitHub App the user signs in to with the device flow (scoped, no keys on the machine) and a token broker for the managed offering, replacing the machine's own GitHub token.
- **GitHub pull requests**: read-only list of a repository's pull requests with checks and reviews, in the Repos view and the project page.
- **Worktrees**: discover a repository's worktrees and start an agent in a checkout or a new worktree, one per agent.
- **Agent marks**: a finished turn stays highlighted until seen in any browser; per-project roll-ups (check what KelpMux already has first).
- **Environments, what remains** ([ADR 0005](docs/adr/0005-environments.md) shipped `process` and `deploy` environments in panes): reclaiming ports, health history, dependencies between environments; containers and routing are under Runtime backends and Dev and staging deployments below.
- **Project instructions**: `.kelp/AGENTS.md` in a configuration repository, with `AGENTS.md` and a `CLAUDE.md` pointer generated at the project root.
- **Permanent web deployment**: channels, exact HTTPS origin, SSH host-key verification, pinned artifacts and supervision, as the base of a managed VM. On jbox this also replaces the dev relay's attached run, which stops every 8 hours.

## New features

- **S3-compatible archive backend**: project archives ([ADR 0006](docs/adr/0006-project-archive.md)) go to Google Cloud Storage only; add `archive.backend = "s3"` (AWS S3, Garage, MinIO) with multipart upload, checksums and credentials that never touch the browser.
- **Runtime backends** (KelpHub ADR 0006): one interface over the Docker Engine API (Docker, Podman's socket or any compatible engine) and Kubernetes, replacing the Podman-specific tooling on the host. KelpHub's workspaces are not imported: a project's folder and worktrees cover them today; revisit them here, where a workspace would be one container or pod with its own volume.
- **KelpMux in a container or a pod**: an image with sshd, the terminal server and the bridge, the home folder on a volume; SSH stays the way in. Explore a second way in through an API (token or passkey to the relay, bridge on a local socket) later.
- **Dev and staging deployments**: environments run in containers through the runtime backend, and a KelpMux reverse proxy routes `<slug>.<domain>` to each running instance, as the wildcard domain does on jbox today.
- **Scratch terminals**: optional fresh folder per terminal under the Scratch folder, never deleted automatically.

## Loose ends

- Prettier formatting across `web/` and a CI check for it.
- Cmd/Ctrl-click on paths that wrap across lines.
- A WebKit drag-and-drop test for uploads.
- An ADR for the Files view (browser, editor, tabs, columns).
- Device checks of the mobile UI on real phones (kelpmux#110).
- GitHub clones: a per-user clone cap and a size limit for hosts other than github.com.
- Release source maps: the upload to GlitchTip is refused (403) until its token has the release scope.
- The web client replaces the TUI pre-prod on jbox once it reaches parity; the TUI pre-prod stays untouched until then.
