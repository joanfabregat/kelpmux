# ADR 0007: Sections, tabs and split views

- Status: Proposed.
- Date: 2026-12-01 (America/Los_Angeles).
- Related: [ADR 0003](0003-web-client-in-kelpmux.md), [web client guide](../web.md) (Layout, Navigation, Projects, Files), [configuration reference](../config.md).
- Scope: the desktop and tablet layout. Phones keep today's single view until a later decision adapts this one.

## Context

The web client grew one tool at a time: terminals, the grid, Files, Repos, History, Environments, the project home page. Today the sidebar lists every terminal, grouped by project with Scratch last, and the tools sit at the bottom of the sidebar or in each project's menu. The main area shows one place at a time (a terminal, the grid, the file browser, an open file, a Repos view), with a side panel that can hold one file next to a terminal.

Three problems follow:

- **Nothing nests.** A project's terminals are grouped, but its files, Repos, History and Environments are reached through a menu, and the global tools (Grid, Files, History) show everything unless a `project` parameter scopes them. The same tool exists at two levels with no visible place for either.
- **One thing at a time.** An agent and the file it is editing, or two agents side by side, need the grid (read-only, every terminal) or the side panel (one file, one terminal).
- **Projects are required to organize.** A terminal that belongs to no project falls into Scratch, which is a project with a folder of its own. Work at the root of the machine has no place.

Projects stay optional: they are a way to organize, not a requirement.

## Decision

1. **Sections.** The sidebar is a list of sections, from top to bottom:
   - **The machine**, named by its host name (for example `jbox`). Its folder is the file root (`files.root`, the home folder by default) and its files cover `files.extra_roots` too. It holds every terminal that belongs to no project.
   - **Each project**, by name, as today (`[[project]]` in `config.toml`).
   - **Scratch**, only when `scratch.folder` is set in `config.toml`. Without it there is no Scratch section. Its default (`~/scratch`) goes away: a configuration that never set it loses the section, and its terminals move to the machine section (decision 9).

   Every section has its own terminals, Parked list, grid, file browser, Repos view, History and, for a project, Environments and Overview (the home page). A section's file browser starts at its folder and stops there; the machine's starts at the file root.

2. **Membership.** A terminal belongs to exactly one section, decided when it is created and changed only by a move, as project membership is today. Its repository is the checkout containing the folder it started in, fixed at creation; a section with more than one repository shows its terminals nested under each repository's name, and the others directly under the section. Dragging a terminal (its sidebar row or its tab) onto another section's header moves it there; the shell stays where it is.

3. **Sidebar.** From top to bottom:
   - KelpMux, the state counts, and **All terminals**: the global grid of every live terminal of every section (parked ones excluded), one read-only page for monitoring as the grid is today.
   - The sections. Each has a header (colour, name, terminal count, a **+** for a new terminal in its folder, a menu) and can be folded. The **active section** (decision 4) shows, under its terminals, its Parked list and a row of tool icons: Overview (projects), Grid, Files, Repos, History, Environments (projects). Other sections show their header and terminal rows only.
   - At the bottom, as today: the vitals, Search, Help, the account and Settings.

4. **Active section and tab strip.** One section is active at a time: the one whose header, terminal or tool was used last. The main area belongs to it: a **tab strip** across the top, and under it the active section's **layout** (decision 5). Switching section shows that section's tabs and layout exactly as they were left. The title bar names the section.

   A tab is one of: a terminal, a file (the editor), a file browser at a folder, the Repos view, the section's grid, Overview, Environments. Clicking a terminal or a tool in the sidebar opens it as a tab, or focuses its tab if it is open. Closing a tab never stops anything: a terminal keeps running in the sidebar and reopens in one click. A terminal that closes or is parked loses its tab. Tabs can be reordered by dragging. History, Search, Settings, Help and the notifications stay panels over the main area.

   A section's tabs show only its own things: its terminals and files under its folder. The machine section is the exception: its tabs can show any terminal of any section and any file under the file roots, so it is where work from different projects is mixed. A terminal from another section keeps its section's colour on its tab.

5. **Split views.** Icons at the right end of the tab strip choose the layout: **one** view, **two** side by side, or **four** in two columns and two rows. Each slot shows one tab; one slot is focused (outlined). Clicking a tab shows it in the focused slot, or focuses the slot already showing it: a tab is in at most one slot. Dragging a tab onto a slot puts it there. `Ctrl-B` and an arrow key move the focus between slots; dragging a divider resizes them. Going from four slots to one keeps the focused slot's tab. A terminal in a slot is sized to the slot, as a grid tile is today.

   The side panel (a file next to a terminal) is replaced by split views: a path clicked in a terminal opens the file in the next slot when the layout has more than one, otherwise in a new tab.

6. **Shared by every browser.** Each section's tabs, their order, the layout, the slot sizes and which tab each slot shows are kept by the bridge and shared by every browser signed in to the workspace; a change in one browser appears in the others. What stays in each browser: which section is active, which slot is focused, folded sections and the sidebar's width. A terminal shown in two browsers keeps today's rule for its size and input (the **Other browser** badge).

   The bridge stores the layout in the workspace's state folder (`layout.json`, written under a lock with an atomic replace, like `terminal-projects.json`) and adds `layout` (read) and `layout_set` (replace one section's layout, with the version it was based on; a stale version is refused and the browser re-reads), plus a `layout` notice sent to every connected browser after a change. A tab names what it shows (`{kind: "terminal", pane}`, `{kind: "file", path}`, `{kind: "folder", path}`, `{kind: "repos"}`, …), never a position. Entries naming a terminal that no longer exists are dropped on read.

7. **Navigation.** The URL names the active section and its focused tab: `?section=<id>&tab=<tab>` (`id` is the project id, `machine` or `scratch`), with the tab's own parameters as today (`terminal=`, `file=`, `dir=`, `repo=`, …). Back and Forward move between sections and tabs as they move between places today. Changing the layout, resizing or reordering tabs adds no entry. `?view=grid` without a section is the global grid. Today's links (`?view=terminal&terminal=…`, `?view=files&…&project=…`, `?view=repos&project=…`) still open: they resolve to the matching section and tab.

8. **Phones.** Unchanged for now: one view, the terminal list, no tabs. A phone ignores the shared layout. A later decision adapts sections to phones.

9. **Migration.** Terminals linked to no project today belong to Scratch. With `scratch.folder` set they stay in Scratch; without it they move to the machine section. Project links (`terminal-projects.json`) are kept as they are; the machine section is the absence of a link, and Scratch gets the id `scratch` (already reserved).

## Consequences

- Every tool has one place per section, and the global tools become the machine section's, so nothing is reached through a menu or a `project` parameter.
- Agents and files can be composed side by side, in up to four views, in any section.
- Organizing by project stays optional: without projects, everything lives in the machine section.
- Tabs and layouts follow the user from one browser to another, at the cost of a new bridge state file and a notice; two browsers editing the same section's layout at once can refuse one change, which the browser retries on the new version.
- The side panel and the `side=` URL parameter go away; links that use them open the file in a tab.
- `scratch.folder` loses its default: users who relied on it set it explicitly to keep the Scratch section.
- `docs/web.md` (Layout, Navigation, Projects, Files) is rewritten as each step ships.

## Implementation steps

Each step ships on its own, with tests, and keeps the client usable:

1. **Sections in the sidebar**: the machine section, projects, optional Scratch; per-section Parked and tool icons; **All terminals**; the `scratch.folder` default removed with the migration.
2. **Tab strip**: per-section tabs in the browser, the active section, the new URLs with the old ones redirected.
3. **Split views**: the layout picker, slots, focus, resizing and dragging; the side panel removed.
4. **Shared layout**: `layout.json`, `layout`, `layout_set` and the notice; the browser's tabs move from local storage to the bridge.

## Alternatives considered

- **Fixed sub-sections per section (Grid, Terminals, Files), each with its own tabs.** Rejected: it keeps terminals and files apart, so an agent cannot sit next to the file it edits.
- **One tab strip per slot, as an editor's groups.** Rejected: more to manage for at most four views; one strip with slots covers the need.
- **Tabs that can show anything in every section.** Rejected: sections would stop meaning anything; the machine section already covers mixing.
- **Tabs and layouts kept per browser.** Rejected by the user: the same layout should follow them between browsers.
- **Importing KelpHub's workspaces as a level under projects.** Rejected for now: a project's folder and, later, worktrees cover them; they come back with runtime backends, where a workspace would be one container or pod.
