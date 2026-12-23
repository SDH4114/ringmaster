# Projects, worktrees and Files

## Create a worktree

Open **Spaces + → New Worktree…**, or right-click a project's space.

- **Folder:** the existing Git checkout to start from.
- **Name:** the workspace's display name.
- **Branch:** a new branch or an existing local branch; blank uses Name. With both blank and an agent that opens as a chat, the branch starts as `task-1` and is named after your first message (see below).
- **Start from:** HEAD, a local/remote ref, tag or commit. The arrows cycle through known branches. No network fetch happens automatically. Existing local branches use their existing history; leave Start from at HEAD for those. A new branch doesn't follow the one it starts from, so `git push` never offers to push into `main`; it follows only the remote's branch of the same name.
- **Repositories:** in a folder with several repositories, those that take part (see below).
- **Only folders:** check out only these folders of a large repository, `web, docs/api`, and leave the rest out (see below). Blank checks out everything.
- Choose the agent, panels and tabs, then **Create**.

Creation runs in the background. New worktrees appear under their source project's space when it is open. The worktree location still follows `worktree_dir` in Ringmaster's config.

### Only some folders

A worktree with **Only folders** is a Git sparse checkout: it has the folders you name, and the files right in the folders above them. The other files are still in Git, they just aren't on the disk; Git doesn't see them as deleted, commits and merges work as always. A folder that isn't in the commit it starts from is refused. **Files** says above the list which folders are there.

A project can offer sets of folders in its `ringmaster.toml`; the arrows go through them:

```toml
[workspace]
folder_sets = [["web", "docs/api"], ["server"]]
```

`git sparse-checkout add shared` in the worktree brings in one more folder, `git sparse-checkout disable` everything. Git keeps these settings for each worktree by itself, for which it turns on `extensions.worktreeConfig` in the repository. A worktree made from a sparse one with the field blank gets the same folders.

### A task over several repositories

When the folder is no repository itself but has some in it (`acme/api`, `acme/packages/web`), New Worktree lists them under **Repositories**. All of them take part until you click one away (or ← → and Space). Create makes one folder for the task, in `worktree_dir/acme/<branch>`:

- a worktree of each repository, at the same place as in the original and on the same branch;
- links to the other files of the original folder, such as a shared `AGENTS.md`. Big folders, `node_modules` and the like are left out. An edit to a linked file changes the original.

The agent starts in that folder and sees the repositories side by side. If one of them can't take part, nothing stays behind. Repositories are found up to three folders down.

**Start from** counts for all of them. Left at HEAD, each starts from what it has checked out, or from what the `ringmaster.toml` of the original folder says:

```toml
[workspace.start_from]
"packages/web" = "origin/develop"
```

Each repository's own `ringmaster.toml` prepares its worktree, the one of the folder the task's folder; you are asked once for all of them. Variables of the folder's file are set in the terminals, those of a repository only while its setup runs.

**Changes** shows each repository with its branch, or how its pull request stands, and its files below. The buttons at the top are for all of them:

- **Commit** takes what is staged, in every repository that has something staged. When nothing is staged anywhere it takes everything that changed, and says so before.
- **Draft** reads the same changes.
- **Push** and **Pull** name each repository and what will happen in it. Those with nothing to push are left out.

A click on a repository narrows the list and the buttons to it, and its pull request and conflicts get their row; a second click shows all again. Review and the pull request screen need one repository: the one you clicked, or the only one with changes. The original folder opened as a space works the same way, with up to 12 repositories.

**Delete Worktree Checkout…** looks at every worktree in the folder and at files that are only there, and deletes all or nothing. What would be lost goes to the Trash in one piece.

In a chat, the files a turn changed can be undone across the repositories. Forking an agent, helper agents and New Worktree From… work in one repository, not in a task's folder.

### A branch named after its task

Leave Name and Branch blank and pick an agent. The worktree starts on a stand-in branch, `task-1`. When you send the first message in the chat, Claude Code (Haiku) or else Codex is asked once for a short name, without tools and without a session, and the branch and the space get it: `fix-login-redirect`, "Fix login redirect". Without either of them the name is made of the message's own words, if they are in Latin letters.

The folder keeps its name, since the agent works in it. A branch that was pushed, renamed or made by hand is left alone, and so is a space you named yourself. If no name is found, the next two turns try again; after that `task-1` stays, and `git branch -m` renames it.

### A prefix for branches

**Settings > Worktrees > Branch prefix** (`branch_prefix` in `config.toml`), `haos/` for example, goes before the names of branches Ringmaster makes itself: a worktree with Branch left blank (also `haos/task-1` and the name it gets later), one for an issue, a fork, a run of a schedule, a task over several repositories. The empty Branch field of the New Worktree window shows the name the branch will get.

It never goes before a branch you typed, one that exists, or a pull request's, and helper agents keep `ring/<name>`. A prefix Git doesn't allow in a branch name is refused with the reason.

### Start from an issue, a pull request or a branch

**Spaces + → New Worktree From…**, ⌘⌥B (Linux: Ctrl+Shift+Alt+B) or `workspace_from` lists the open pull requests and issues of the repository on GitHub, the last touched first, and its branches. Search in it, or type a number or paste an address to get one that isn't listed. GitHub is asked through `gh`, GitLab through `glab`; without them the list has the branches.

- **Enter** fills in the New Worktree window. ⌘Enter makes the worktree at once with the first installed agent.
- **An issue** gets a branch like `12-fold-the-sidebar` from the default branch. Its title, address and text wait in the agent's message field, quoted, for you to finish and send. A pull request opened from that branch gets "Closes #12".
- **A pull request** is checked out with `gh pr checkout` as its own branch, or `pr-12` when it comes from a fork. Push and Pull go where it came from.
- **A merge request** (`!12`, on GitLab) is checked out with `glab mr checkout`, as `mr-12` when it comes from a fork. A number alone is the issue with it, else the merge request.
- **A branch** that is only on the remote gets a local one that follows it.
- One that is checked out already opens its folder instead.

The branch it starts from is fetched first, so the work begins with what is on the remote now. The other ways to make a worktree fetch nothing.

`workspace_from:issue/12`, `:pull/3`, `:merge/3`, `:branch/feat/x`, a number or an address go straight to that one; a command after it (`workspace_from:12 claude`, or `none` for a plain shell) skips the window.

The project's saved root stays fixed when a terminal changes directory. Terminal cwd is still used to restore each shell and for commands that inherit its cwd.

## Prepare a new worktree

An optional `ringmaster.toml` at the checkout root configures preparation:

```toml
[workspace]
copy_files = [".env"]
shared_dirs = ["node_modules"]
setup = "npm run build"

[workspace.env]
APP_MODE = "development"
```

Ringmaster asks you to trust these settings before applying them; the question lists every environment variable name, the copied and shared paths and the setup command. Copied/shared paths must be relative and not already exist in the new checkout. Copied paths must exist in the source; a shared directory the source doesn't have yet (say `node_modules` before the first install) is skipped with a notice. Copying rejects symlinks. If copying fails part way, the entries this attempt created are removed, so a retry starts clean. Shared directories are live symlinks: edits inside them affect the source directory. Preparation and setup run only for newly created worktrees; opening an ordinary folder applies its trusted environment without rerunning setup.

Setup runs on the local host using `sh -c`, with its working directory set to the new checkout and no input. When Ringmaster runs it from the window, PATH comes from your login shell (an app started from the Dock has only the system's short PATH), unless `[workspace.env]` sets PATH. Besides `[workspace.env]` it gets `RING_ROOT_PATH` (the checkout it was made from), `RING_WORKTREE_PATH` and `RING_WORKSPACE_NAME`; these three take precedence over the file. It is stopped, with everything it started in its process group, after 30 minutes; error messages keep the last 16 KiB of each output stream. If setup fails, the checkout is kept. Fix the problem, then use **Retry Workspace Setup** in the command palette. A setup failure does not start the agent. The retry uses the settings approved for that attempt; recreate the request to load edited configuration.

When an agent runs `ring agent start` in a project whose `ringmaster.toml` has workspace settings, the command waits while the Ringmaster window asks you (a sheet plus a notification listing the variables, paths and setup). Trust and Start continues; Cancel, no open window or no answer within 2 minutes refuses the helper. Only a connection registered as a window app can answer, so an agent's flag is not consent; the old `--trust-project` flag is still accepted and changes nothing. This is a guardrail for cooperating agents, not a sandbox: a process that registers itself as a window app could answer too. `ring agent finish <terminal> --merge` names its source and destination, checks that both are clean, and merges into the original coordinator checkout. `--keep` preserves the worktree.

### Before a worktree is deleted

`teardown` in the same `[workspace]` section stops what `setup` started:

```toml
teardown = "docker compose down --volumes"
```

It runs in the worktree before the worktree is deleted: by **Delete Worktree Checkout…**, by `ring worktrees` and by `ring agent finish --merge` or `--drop`. **Archive Space** keeps the files, so it doesn't run it. The script comes from the main checkout's `ringmaster.toml`, not from the worktree, where an agent may have changed it.

- `worktree_teardown = "ask"` (default) shows the command and lets you skip it, `"run"` runs it after the usual question, `"skip"` never does. `ring worktrees` names the command in its question. For a helper agent you agree to it when it starts; if the command changed since, finishing refuses.
- It gets `[workspace.env]`, `RING_ROOT_PATH` (the main checkout) and `RING_WORKTREE_PATH`. `RING_WORKSPACE_NAME` isn't set, since a space can be renamed: name things after the folder, `$(basename "$RING_WORKTREE_PATH")`, in both scripts.
- When it fails or takes longer than 5 minutes, the worktree and its terminals stay. The window then offers **Delete Anyway**.

## Clean up worktrees

**Spaces + → Clean Up Worktrees…**, a space's right-click menu, `clean_worktrees` or `ring worktrees` lists the worktrees of the repository with what stands in the way of removing each. Tab (or `--all`) shows those of every project.

- **Green: can go.** Its commits are in the main branch, also squashed or rebased; its pull request is merged or closed; its folder is gone; or everything is pushed and nobody touched it for 30 days.
- **Yellow: look first.** Uncommitted changes, ignored files that are nowhere else, commits of its own, an open pull request, a paused merge or rebase, or a worktree made in the last two days with nothing in it yet.
- **Grey: stays.** A program runs in it, it is locked, it holds another worktree or submodules, its commits are on no branch, its disk isn't connected, or you are in it.

Space picks, **a** picks everything that can go, **d** asks and removes. The question says for each one what happens to its folder and its branch. Enter shows what is in it, **l** keeps it (`git worktree lock`), **v** opens its changes in the review, **o** opens it as a space.

What is removed, and how:

- Everything is looked at once more right before. If something new is in the folder, or a program started there, it stays.
- With uncommitted changes or ignored files that are only there (`.env`, a data folder), the whole folder goes to the Trash. Files that are the same in the main checkout, links, and what a build or an install makes again (`node_modules`, `target` beside a `Cargo.toml`) don't count. `build`, `out`, `dist` or `target` without a build file beside them count as data.
- The branch goes only when its work is in the main branch or its pull request was merged at that very commit. The list then says how to bring it back (`git branch NAME COMMIT`). Branches on the remote are never touched.

**Delete Worktree Checkout…** in a space's menu does the same for that one worktree and closes its space first; the question names the programs that end with it. Recognizing squashed work needs Git 2.38 or newer, or `gh` for merged pull requests.

For scripts and agents: `ring worktrees list [--all] [--json]`.

### Clean up automatically

Off unless you turn it on: **Clean Up Automatically…** in `ring worktrees` (or **c**), or **Settings > Worktrees > Clean up automatically** (`worktree_cleanup` in `config.toml`).

- **ask:** once a day at most, a message says how many worktrees can go. **Show** opens the list with them picked; nothing is removed without your yes.
- **auto:** Ringmaster removes them and says so, with the command that brings the branch back. **Show Removed** (**h**) in `ring worktrees` lists what went, when, why and at which commit; a click copies `git branch NAME COMMIT`. Git keeps such a commit for some weeks, so don't wait for months.

One goes only when all of this is true:

- its work is in the main branch or its pull request is merged, or all of its commits are on the remote (its branch stays then) and it has been untouched for 30 days;
- nobody touched it for **Untouched for** days (`worktree_cleanup_days`, 14), builds count too;
- Ringmaster made it, in `worktree_dir`. Worktrees from versions before 1.7.0 and ones made by hand don't have its mark and are left to you.

It never takes one with changes, with new or ignored files that are only there, or with a file Git was told not to look at; one whose space is pinned, asleep, archived or in front of you; one that is locked or kept, that a program runs in, that belongs to a helper agent or a running schedule, or that is part of a task over several repositories. Nothing goes to the Trash and nothing is forced: what isn't certain stays. Everything is checked again right before.

A project's teardown script follows `worktree_teardown`: with `"run"` it runs first, with `"skip"` it doesn't, and with `"ask"` such worktrees are left alone. If a script fails or leaves files behind, the worktree stays, the list says so, and it isn't tried again until there is a new commit.

Ringmaster looks ten minutes after it starts and then every six hours, while its window is open.

## Tools in the sidebar

The first section of the sidebar opens Ringmaster's own screens with a click: Schedules, Helpers, Review Changes, Pull Request, Worktrees, Resources, Sessions, Browser (macOS), Spending, MCP & Skills. A row shows its key when it has one. They open in a tab of the current space, for its project; one that is open already is shown.

- A click on the heading **Tools** folds the section away. That is remembered.
- *Settings → Layout* has a switch for each tool; right-click a tool → **Hide This Tool**, or **Customize…** for the switches.
- `sidebar_tools` in `config.toml` lists them in the order you like: `sidebar_tools = "review pull_request schedules"`. The words are `schedules helpers review pull_request worktrees resources sessions browser spending extensions`; `""` hides the section.

When the sidebar has more rows than room, the wheel or the trackpad scrolls it, and a thin bar at its edge says that there is more. What you go to by key comes into view.

A button that is only a symbol says what it does, and its key, when the mouse rests on it for half a second.

## Resources and ports

**Window → Resources…**, ⌘⌥E (Linux: Ctrl+Shift+Alt+E), `resources` or `ring top` lists every terminal by space with the CPU and memory its programs take. CPU is in percent of one core, so a build on eight cores shows up to 800 %; memory on macOS is the footprint Activity Monitor shows. Space unfolds a terminal's programs, Enter goes to the terminal, **s** or a click on a column sorts, **x** stops the terminal or the program under the cursor after a question. A program that doesn't end can be forced the second time.

Tab (or **Listening Ports…**, `resources:ports`, `ring top --ports`) shows who listens on which port: servers from the terminals first, other programs of yours below. Enter opens the port in the browser at the address the server printed (`http://localhost:5173/app/`), **y** copies it, **t** goes to its terminal. "network" at the end of a row means that other computers can reach it.

- A server left over from a closed terminal is listed with the space whose folder it works in, as "not in a terminal", so it can be found and stopped.
- Ports the system hands out by itself (49152 and up on macOS, 32768 and up on Linux) are greyed at the end of the list and never shown elsewhere.
- The sidebar shows a space's servers behind its branch (`:5173`, the `ports` token of `sidebar_space_row`). They are looked for shortly after a terminal prints something; an idle window looks for nothing.
- A space's right-click menu and a pane's … menu open them: **Open localhost:5173** (`open_port:5173`).
- The word `resources` in `tab_bar_status` (Settings → Status Bar → Resources, off by default) shows what everything in the terminals takes; a click opens the list.

For scripts and agents: `ring top list [--json]`. It names programs without the arguments they were started with, which may hold secrets.

## Presets and archives

**Save as Preset** stores the space's nested layout, split sizes, floating panes, host, environment and known launch commands including their arguments. You can edit per-pane `launches` in the preset TOML. Commands launched through Ringmaster are recorded; arbitrary commands typed manually into a terminal are not reconstructed from the shell's process list. Old presets remain supported.

**Archive Space…** asks before stopping programs, saves the space and removes it from the open spaces. It never deletes the checkout or its files. A preset's auto-open is disabled when its space is archived. The **Archived** button on the Spaces heading (shown while anything is archived; also Spaces + → Archived Spaces…) lists them; picking one restores the layout and recorded launch commands. Agents and chats go on with their last conversation; the old processes are gone. An empty archived space restores without starting a terminal. Close an already-open space with the same folder and host before restoring its archive.

### Pin a space

**Pin Space** (a space's right-click menu, or `toggle_space_pin` in the palette) keeps a space at the top of the sidebar, with a pin. Pinned spaces stand in their own order: drag them among each other, drag another space above one of them to pin it, or a pinned one below the others to unpin it. A pinned worktree stands on its own, without its project's space above it. Pins are saved with the space. A pinned space's worktree is never cleaned up automatically, and `ring worktrees` says so.

### Put a space to sleep

**Put Space to Sleep** (a space's right-click menu, or `toggle_space_sleep` in the palette) ends everything that runs in it and frees its memory. The space stays where it is in the sidebar, with a moon.

- A click on it wakes it: its tabs, splits and folders open again, and agents and chats go on with their conversations. It also sleeps through a relaunch.
- Ringmaster asks first only when an agent works or a program runs there, and names them. Other programs aren't started again, except those Ringmaster itself started. The text that was in the terminals is gone.
- Closing a sleeping space forgets its tabs, so that asks too. Archiving one keeps them.

## Files

Files browses independently from both the project's root and terminal cwd. Its toolbar provides **Back**, **Forward**, **Up**, **Project root**, a name filter, hidden files, refresh, create file/folder, rename and copy path. Click the path to enter an absolute path, `~/…`, or a path relative to the current Files location.

Click a folder to expand it. While Files has keyboard focus, use arrows to select, **Enter/Right** to enter a folder, **Left/Backspace** to go up, and **Escape** to return input to the terminal. Files open in Ringmaster's editor/viewer. The magnifying glass searches relative paths recursively, even in collapsed folders. Press Enter to submit a query. Use the arrows and Enter to open a result. Escape clears a focused search. With Files focused, Cmd-F on macOS or Ctrl-F on Linux opens search. Results are a snapshot of up to 3,000 matches. Refresh to rescan after external edits. Search skips .git, .DS_Store, inaccessible subfolders and symlink traversal. The hidden-files switch also applies to searches. Create and rename refuse to replace existing entries.

Directory history is kept per space while the Files panel remains open. Files operations currently support local spaces; SSH spaces show an explicit unsupported message. Project settings and worktree preparation are also local operations.


## File and Git menus

Right-click a file in **Files** or **Changes** to open it, start a terminal in its folder, reveal it in Finder (open its parent on Linux), or copy a full or relative path. Relative paths start at the project folder when possible, otherwise at the panel root. Right-click a folder in **Files** for **Open Folder** or **Find in Folder…**. Rename is also available in Files.

In a local repository, **Stage File** puts the selected file's current changes into the Git index. **Unstage File** removes that path from the proposed commit and keeps the working file. These actions apply to the entire selected path, including any previously staged hunks. Neither action creates a commit. Changes appends ✓ to staged entries and ± to entries with both staged and unstaged edits.

## Search and jump

**Go To…** (Cmd-P, Linux Ctrl-Shift-G, or the button at the foot of the sidebar) is one list for whatever there is, in groups that say what is open and what a row will open:

- **Open**: terminals and agents of every window, those that need you first, and spaces without terminals.
- **Files in** the project, once something is typed: words in any order, names before folders, `view.rs:120` for a line. They open in the editor; a file that is open is shown.
- **New**: a terminal, the installed agents, a worktree from an issue, a pull request or a branch.
- **Continue a session**: saved sessions of the agents in this folder. One that is open is shown instead of being started twice.

Typed as they are: `#12`, `!12` (a merge request) or an address on GitHub or GitLab makes a worktree from it, a web address or `localhost:3000` opens in the browser, `~/folder` opens as a space and `~/notes.txt` in the editor. In an editor tab Cmd-P is the editor's own file finder.

- **Jump to Workspace…** in the command palette searches open spaces across windows by name, branch, host or path.
- **Find Files in Project…** matches words in any order and favors names over directories. **Search Text in Project…** opens the project root in Files and searches contents. Use the two magnifying glasses for the current folder, or right-click a folder to narrow the search.
- With Files focused, Cmd-Shift-F on macOS or Ctrl-Shift-F on Linux starts text search. Match text is literal and case insensitive. Click a result or press Enter to open the line. Text search reads UTF-8 files up to 2 MiB and skips binaries, links, build outputs and common dependency caches.
- In the editor, Cmd-P accepts path fragments in any order, favors recent buffers on ties, and accepts `file:line:column` or `:line`. Selecting an open buffer keeps its unsaved edits.

## Moving and copying

Right-click a folder to create a file or subfolder inside it. **Duplicate** makes a sibling with an available name. **Copy To…** and **Move To…** accept a destination directory or a full destination path with a new name. Relative paths start at the current Files directory. Drop files or folders from the desktop onto a folder to copy them inside, or onto a file to copy into its parent. Drops outside Files keep the terminal's path insertion behavior. **Move to Trash…** asks first and moves the selected file or folder to the system Trash (a link goes there itself, not its target), where it can be put back; Files never deletes permanently. The panel's folder, the space's project folder and folders holding them can't be trashed. On Linux this uses `gio trash`; without a confirmation dialog (zenity or kdialog) nothing is moved.

Existing entries are never replaced. Moves use a single filesystem rename and cannot cross volumes. Copies keep symbolic links as links with the same target text, never following them (as Finder and `cp -R` do); sockets and other special files anywhere in the source tree stop the copy. Copies preserve ordinary permission bits (a read-only folder gets its mode once the copy is in place), without extended attributes, ACLs or modification times.

## Git menu

Open **Changes → …** or search for Git in the command palette. Review the working tree, staged or unstaged diffs, commit graph, branches and stashes. Right-click a file for its diffs, history and blame. Git views use a terminal preview with `less`. Press **q** to close it. When Changes is open, Files also shows its Git marks.

**Commit Staged Changes…** asks for a message and confirmation, then commits the current index with normal Git hooks. Fetch, fast-forward-only pull and push each ask for confirmation and use `origin`. Pull and push use the current branch's name on both sides; the branch of a checked-out pull request goes back to the fork it came from. Push sends the reviewed commit without force. Configure authentication first. Linux requires Zenity or KDialog for these confirmations and for project trust, archive and worktree removal.

**Draft Commit Message With Agent…** sends the staged file list and staged diff (at most 200,000 characters, shared between files so one large generated file can't crowd out the rest) to the non-interactive mode of Claude Code, or Codex when Claude Code isn't installed, through your login shell. It runs with no tools, no hooks and no saved session (Codex: ephemeral, read-only sandbox), stops after 2 minutes, and opens the usual commit prompt with the drafted subject to edit or accept. Nothing is committed until you confirm.

**Resolve Conflicts With Agent…** works while a merge, rebase, cherry-pick or revert is paused. It opens an agent tab in the current space at the repository root and gives it the operation, the continue/skip commands and the unmerged files with how each conflicted. The agent is told to keep unrelated changes, avoid reset/checkout/stash/abort, not to push, and to report per file. With several agents installed, a menu asks which one to use.

The sidebar's `sync` token (on by default in `sidebar_space_row`) shows `↑ahead ↓behind` against the branch's upstream for local spaces. It is counted with `git rev-list` on a thread at most every 30 seconds per folder and never fetches, so it reflects the last fetch.

Reviewing a diff with comments for an agent (**Changes → Review**, `review_changes`) and the branch's pull request (`pull_request[:number]`) are described in `docs/chat-and-review.md`.

Bindable actions include `jump_space`, `find_project_files`, `search_project_text`, `git_history`, `git_staged`, `git_unstaged`, `git_commit`, `draft_commit`, `review_conflicts`, `resolve_conflicts[:agent]`, `git_fetch`, `git_pull` and `git_push`.

## Moving terminals and agents

Terminals keep running when they move; nothing restarts.

- **Move Tab to Space…** (tab right-click, palette, `move_to_space`) lists every space of every window with its folder or machine; **Move Tab to New Space** (`move_to_new_space`) makes a space named after the tab's folder. A split pane's right-click has **Move to Space…** and **Move to New Space**: the pane becomes a tab there. Dragging a tab or pane onto a sidebar space still works too.
- A shell that moves into a space with another folder goes there with `cd`, but only when it waits at an empty prompt, is local and isn't already inside that folder (`move_follows_folder`, Settings → General). Programs, agents and half-typed commands are left alone.
- **Move Space to Window…** (space right-click, palette, `move_space_to_window`; `move_space_to_new_window`) takes a whole space with its tabs, name, folder, machine and mute to another window or a new one. A window's only space doesn't move.
- **Fork Agent into New Worktree** (pane right-click, palette, `fork_agent`): the agent running in the pane continues in a new worktree on branch `<branch>-fork` made from the current branch (the usual trust and setup apply). The same agent starts there with the end of the old terminal (up to 30 KB) as its first message. Only committed work comes along; the old session keeps running. Local Git projects only.
- **Hand Off to Another Agent…** (`hand_off[:agent]`): another installed agent starts in a new tab of the same space, in its folder, with the end of the old terminal as its first message.
- **Copy Last Command Output** (pane right-click, palette, `copy_last_output`) copies what the last finished command printed. It needs shell integration (OSC 133 marks).

## Agent activity

Right-click a space → **Mute Notifications** (or the palette's Mute or Unmute This Space's Notifications, `toggle_space_mute`) stops notifications, toasts and sounds from that space's agents; the activity list, badges and Dock count still show them, and the sidebar row says “muted”. Settings → Agents → Alert when finished / Alert when it needs you (`notify_finished`, `notify_needs_you`; a failure counts as needing you) turn each kind off everywhere. Muting is saved with the session.

Click the **Agents** heading for a searchable list of recent questions, errors and completions. The **+** still opens the launch menu. Choose an event to focus its pane and mark that pane's history read. A dot marks unread activity. The app keeps the last 200 events in memory and shows entries for panes still open in a window. A working agent returning to idle also counts as a completion. The feed uses reported messages and titles, without recording terminal scrollback.

From the command palette, **Agents Needing You** lists blocked and failed agents. **Working Agents** lists active work. Both include background terminals reporting those states. **Unread Agent Activity** shows unread history. Reopen a picker to refresh it.

```sh
ring inbox
ring inbox --working --json
```

These commands query the core's live terminals. Screen-only notices detected in the GUI may appear only in the app.

## Schedules

**Schedules** under Tools in the sidebar, **Window → Schedules…**, `schedules` or `ring schedules` gives an agent a prompt at a time. **New Schedule** (**n**, or **+ → Schedule a Prompt…**, `ring schedules --new`) makes one: a name, when, which agent or profile, the folder and the prompt. A screen without schedules also offers examples that open the form filled in; nothing is saved before **Save**. In the form, **When** has the choices Every Day, Weekdays, Weekly, Hourly and Custom (the text can still be edited), ‹ › go through the agents, the switches are clicked, and **Save** and **Cancel** are buttons.

| When | |
|---|---|
| `daily 09:00`, `weekdays 09:00` | every day, Monday to Friday |
| `mon,thu 18:30`, `weekly fri 17:00` | on these days |
| `hourly`, `hourly :15` | every hour, at that minute |
| `0 9 * * 1-5` | the five fields of cron |

The line below the field says what was understood and when it is next. At that time the agent starts like one you start yourself, as a chat or in its terminal, in a tab of the folder's space behind the one you look at. It has the same permissions as always: when it asks for something, it waits for you.

- **Every run in a new worktree** keeps its work apart, on a branch named after the schedule and the time. **From** is what it starts at, say `origin/main` (fetched first). If the project's `ringmaster.toml` prepares worktrees, a sheet asks when you save; after a change of that file runs go without it until you turn the schedule off and on.
- **Only if** is a command in the folder: when it doesn't end with 0, the run is skipped (`test -n "$(git log --since=1.day --oneline)"`).
- **Late**: a run whose time passed while the computer slept or Ringmaster was closed still starts within that many minutes (60), else it is listed as missed. Several missed times make one run.
- A run doesn't start while the one before is at work.

Enter on a schedule shows its runs with how they ended and what the agent said last; Enter on a run opens its conversation, also when its terminal is closed (from the agent's saved session; agents without one say so). **r** runs it now, Space turns it on or off, **e** changes it, **d** deletes it. Each row has an **● On** / **○ Off** switch that can be clicked, and the schedule under the cursor has buttons for Run Now, Edit and Delete. The terminals of the last three runs stay open, and older ones you went on in. Worktrees stay until you remove them (`ring worktrees`).

Schedules run while Ringmaster's core runs, also when no window is open; they don't wake the computer. They are in `~/.config/ringmaster/schedules.toml`, which you can edit (**f** opens it); `ring schedules` or a reload takes the changes over. The runs are beside the session, at most 50 of each schedule.

For scripts: `ring schedules list|runs [--json]`, `add`, `set`, `on`, `off`, `run`, `rm` (`ring schedules --help`). An agent may write a schedule, but it is off until you turn it on; agents can't turn on, start or remove one. That keeps cooperating agents in order; it is not a sandbox.

## MCP, skills and plugins

**Window → MCP, Skills and Plugins…**, the button in **Settings → Agents**, `extensions` (`extensions:skills`, `extensions:plugins`) or `ring extensions` shows what your agents and Ringmaster are extended with. Everything is a button; **?** lists the keys. What changes a file asks first and names the file.

**MCP Servers** are read from the configuration files of Claude Code, Codex and OpenCode, for all projects and for the project of the space. Nothing is started for the list. A server that several agents have is one row; unfold it and choose one.

- Values of environment variables and headers are never shown, only their names. What looks like a key in a command or an address is hidden too, as far as it can be recognized.
- **Add Server…** takes a name, a command or an `https://` address, variables or headers, and who gets it. The agents' own commands write it down (`claude mcp add-json`, `codex mcp add`, `opencode mcp add`). Codex and OpenCode take values only as arguments, which other programs could see for a moment; the question says so.
- **Copy to Another Agent…** says when it can't be done: Codex's command takes no headers and knows only servers for all projects, and a server with a working folder or values the agent fills in itself (`${NAME}`) would be another one after the copy.
- **Check** asks the agent's command: Claude Code starts the server and tells whether it answers (in a folder you trust there), Codex only tells whether it is on. OpenCode has no check for one server.
- **Remove…** works for Claude Code and for Codex's servers for all projects. OpenCode has no command for it: **Open File** leads to the line.
- A file that can't be read is named with the line of the mistake and never changed.
- Not in the list: servers from Claude Code's own plugins, from claude.ai or from an organization, and those of agent profiles with a configuration folder of their own.

**Skills** are the folders with a `SKILL.md` that the agents read, yours and the project's. A folder and the links to it are one skill. **Copy to Another Agent…** makes a copy of its own; **Move to Trash…** takes a link or the folder, and says which links would lead nowhere. Ringmaster's own are marked.

**Plugins** are Ringmaster's. Each shows what it adds, every command it runs and what is wrong with it. One that is off adds nothing to the palette and runs no hooks. **New Plugin…** makes an example; **Add From Folder or Git…** shows what a plugin contains before anything is kept (a folder is linked, a repository cloned without its hooks and submodules). Both are off until you turn them on, and nothing of them runs before. Which ones are off stands in `~/.config/ringmaster/plugins-off.toml`; if that file can't be read, all are off. A plugin put into the folder by hand is on, as before.

For scripts: `ring extensions list [mcp|skills|plugins] [--json]`; for plugins `add`, `on`, `off`, `remove` (`ring extensions --help`). An agent may only list, and a plugin it makes or links with `ring plugin` is off. That keeps cooperating agents in order; it is not a sandbox.

## Keep the computer awake

**Settings → Agents → Keep the computer awake** (`keep_awake`, or *Keep Awake: …* in the palette) decides when the computer may not fall asleep by itself:

- `agents`: while an agent works, also in a terminal no window shows and after Ringmaster is closed. It may sleep again when every agent is done or waits for you. An agent that was interrupted without saying so counts for 15 minutes after its last output. A chat that goes on by itself when its usage limit resets counts too, in the last 6 hours before the reset.
- `on`: while Ringmaster is open.
- `off` (default).

The screen may still turn off and lock, and closing the lid still puts the computer to sleep. While it is held, the tab row says *awake* (the word `awake` in `tab_bar_status`). On Linux this needs systemd (`systemd-inhibit`). `pmset -g assertions` (macOS) and `systemd-inhibit --list` show it as "An agent is working" or "Ringmaster is open". `agents` needs terminals in the core (`core = true`, the default).

## Open a space elsewhere

*Open In* in the menu of a space, and in the menus of Files and Changes, opens the folder or the file in another app: the editors and Git tools found on this computer, and Finder. `open_in = ["My Editor"]` in `config.toml` adds others by name.

The menu of a space also opens its pages on the web: the issue its branch was made for, its pull request, and the links in its note.

The command *Open Space In Another App or on the Web…* (`open_in`, or `open_in:Zed` for one app) shows both in one menu; give it a key in Settings → Shortcuts.

## Workspace notes and repositories

Right-click a local workspace for **Workspace Note…**, **Workspace Status…** or **Find Nested Repositories…**. Notes and status are searchable with **Spaces + → Jump to Workspace…**. Each folder has one current note and one status, stored locally in the state directory. Changing a field leaves the other intact. Empty text clears a note. The status picker offers **No status**.

```sh
ring checkpoint --status in-progress --note "Working on the sidebar"
ring checkpoint --status in-review
ring checkpoint --json
ring checkpoint --dir ~/Projects/example --note ""
```

The CLI defaults to the Git checkout root or current folder outside Git. Use `--dir` to match a space rooted in a subfolder. Supported states are `todo`, `in-progress`, `in-review`, `blocked` and `completed`. These checkpoints describe work and do not snapshot source files.

Repository discovery scans child folders in the background, skips hidden directories, common build and dependency folders and links, and stops at each checkout. A scan exceeding 50,000 entries asks you to choose a smaller folder. Select a result to open its folder as a child workspace. Files also offers **Open as Workspace** for ordinary folders. Already open local folders in the same window are reused. Each workspace keeps independent Git actions.

## Markdown

Right-click a Markdown file in Files or Changes and choose **Preview Markdown**. The terminal preview supports headings, lists, checkboxes, tables, quotes, code blocks and inline formatting. Press **q** to close it. Links and HTML remain text. The preview accepts UTF-8 files up to 2 MiB. Use `ring markdown README.md` for the same preview in a terminal or pipe it for plain text.

Additional bindable actions include `agent_activity`, `unread_activity`, `needs_attention`, `working_agents`, `workspace_note`, `workspace_status` and `find_repositories`.

## Editor

In `ring edit`, **⌘K ⌘C** (or Copy with File and Lines in the command list) copies the selection, or the cursor's line, as `File: path` relative to the project, `Line: N` or `Lines: a-b`, and the code in a fenced block tagged with its language. The fence is one backtick longer than any run of backticks in the code, so pasting it into an agent keeps the block intact.

### Autosave

The status row at the bottom has buttons: **Save** while there is something to save, **Format** when a formatter fits the file, and **Autosave**, which a click takes from off to *Focus* (saved when you leave the file or the pane) to *1 s* (saved a second after you stop typing) and back. The same is in **Settings > Editor**, in the editor's commands (F1) and in `config.toml` (`editor_autosave = "off"`, `"focus"` or `"delay"`). In a narrow pane Autosave goes first, then Format; Save stays longest.

Autosave writes only over the file you opened. If that changed on disk, was moved to another folder or deleted, or is read-only, it leaves the file alone and says so once; ⌘S then asks as always. (A file renamed in its folder is followed, as with ⌘S.) A file without a name is never written. *Focus* trims spaces at line ends like ⌘S, but not in lines with a cursor; *1 s* writes the text exactly as it is. With autosave on, closing a file or quitting saves instead of asking.

### Formatters

**Format on save** in Settings > Editor (or a second click on **Format**) turns formatters on: ⌘S, Save and **Format** (⌘⇧I) then run the one that fits, if it is installed. Autosave never formats.

| Files | Formatter |
|---|---|
| Rust | `rustfmt`, with the edition of the file's `Cargo.toml` |
| Python | `ruff format` |
| Go | `gofmt` |
| C, C++, Objective-C | `clang-format` |
| Swift | `swift-format` |
| JavaScript, TypeScript, CSS, JSON, HTML, Vue, YAML, GraphQL | `prettier` |

Others, or other arguments, go into a table at the end of `config.toml`:

```toml
[formatters]
"*.md" = "prettier --stdin-filepath {path}"
"*.swift" = "swift format --assume-filename {path}"
"Makefile" = ""
```

A command gets the text on stdin and prints it formatted; `{path}` is the file's path. The most exact pattern counts, an extension alone (`md`) works too, and an empty command means no formatter. It runs in the file's folder with your login shell's `PATH`, but without a shell, so pipes and variables need `sh -c '…'`.

Only what differs is changed, as one step for undo, and the cursor stays with its text. If the formatter fails, prints nothing or takes longer than 5 seconds, the text stays, the file is saved without it and the first line of the error is shown.

A project can't choose what runs: formatters come only from the list above and your `config.toml`, and programs in folders relative to the project (`./node_modules/.bin`) are not used. Prettier's settings may contain code, so in a project that has some (`.prettierrc`, `prettier.config.js`, `"prettier"` in `package.json`) it runs only when you list it under `[formatters]` yourself; so does `rustfmt` where `rust-toolchain.toml` names a toolchain by its folder.
