# Chats, reviews and pull requests

## One interface, or the terminal

**Settings → General → Interface** (`interface`) decides how everything of Ringmaster's looks:

- **app** (default): agents open as chats, and the review, conflicts, pull requests, schedules, helpers, worktrees, resources, spending, extensions and the editor are drawn like the rest of the window, with buttons, cards and switches.
- **terminal**: agents open in their own interface, and those screens are text, as in any other terminal. Over SSH and in other terminals they always are.

Screens that are open change at once; a chat that is open stays one (**…** → *Show as Terminal*). Settings → Agents → *Agents open as* can differ from it: `auto` follows Interface.

**Text size in chats and screens** (`view_text_size`, in percent of the interface's text) and **Width of chats** (`chat_width`: `full` or `column`) are beside it.

## Chats with agents

Claude Code, Codex, OpenCode, Antigravity and other agents that speak the Agent Client Protocol open as a chat that Ringmaster draws, instead of their own terminal interface. The agent is the same program with the same account, settings and permissions; Ringmaster runs it in its structured mode and shows what it reports.

- **Start one:** the **+** menu. The small button at the end of an agent's row opens its other view (terminal or chat). Settings → General → *Interface* picks the usual one.
- **Switch:** the pane's **…** menu → *Show as Terminal* / *Show as Chat* (`toggle_chat`). The conversation goes on in the other view. A turn that is running ends; Ringmaster asks first.
- **Continue:** **+** → *Continue a Session…* (`chat_history`) lists the saved sessions of every installed agent in this folder.
- **Relaunch, presets, archives:** chats come back with their conversation. Presets start a new one.
- Chats run on this computer only. In spaces on SSH machines agents open in their terminal.

### Writing

| Key | |
|---|---|
| Enter | send; while the agent works the message waits in the queue |
| ⌘Enter | send into the running turn |
| ⇧Enter | new line |
| Esc | stop the turn, or close the open menu |
| @ | mention a file |
| / | commands and skills of the agent |
| ↑ in an empty message | your last messages |
| ⇧Tab | the next permission mode |

Paste or drop pictures and files. A long paste (more than 20 lines or 2,000 characters) goes beside the message under its size instead of filling the field: click it to put the text into the message, × to leave it out. In the conversation such texts, and your own long messages, are folded; click to open them.

A queued message can be edited, moved, sent at once or removed. The bar under the message has the model, the effort and the permissions the agent offers. `/clear`, `/compact`, `/model`, `/effort`, `/plan`, `/rename` and `/exit` work in every chat; other commands go to the agent.

Questions (permissions, plans, choices) show as cards above the message with the answers the agent offers. A refusal may carry words for the agent. Notifications and `ring approve` / `ring deny` answer the same card.

Codex can ask something and work on meanwhile; the card then says so. Your answer goes into the running turn as a message that quotes the question. Esc puts the card away without telling the agent, and your next message does the same. What you were already writing when the question came stays a message of its own.

### Dictation (macOS)

Speak instead of typing: the microphone in a chat's composer. In a terminal: *Dictate* in the pane's **…** menu or the right-click menu. *Start or Stop Dictation* in the palette does both (`toggle_dictation`; it has no key until you give it one in Settings → Shortcuts).

- In a chat the words appear at the caret (or in place of the selection). Paler ones may still change. ⌘Z takes the whole dictation back.
- In a terminal a bar at the bottom shows what is heard. Each phrase is pasted when it is final, without Enter. While an agent there asks for a permission, the text waits.
- Nothing is sent by itself. Dictation ends with the button, any key, a click elsewhere, or when the window loses the focus, and after 5 seconds without a word (`dictation_silence`; 0 = never). Esc only ends it; it doesn't stop the agent.
- The arrow beside the microphone (or a right-click on it) lists the languages that work on this Mac. *Add a Language…* opens System Settings → Keyboard, where macOS downloads them. Settings → Dictation has the same (`dictation_language`: `system`, or a code like `ru-RU`).
- Speech becomes text on this Mac, by Apple's recognizer. Nothing is recorded, and nothing goes to a server: a language without a model on this Mac isn't dictated at all.
- macOS asks for the microphone and for speech recognition the first time. It works only in Ringmaster.app opened from the Dock or the Finder, not with `cargo run`. An app you build yourself (`scripts/bundle.sh`) is asked again after each build, because it is signed without a certificate.

### Sending text to an agent

⌘L (Linux: Ctrl+Shift+L), *Send to Agent…* in a terminal's right-click and … menus, or `send_to_agent` takes what you most likely mean and asks who gets it:

- **in a terminal:** the selection, else the last command with everything it printed (also while it still runs), else the screen. The last command needs shell integration.
- **in a chat:** the selection, else the last answer. So one agent can look at what another said.
- **in the editor:** ⌘> takes the selection with its file and lines.

The menu has the agents that run, those of this space first, and new ones. A new one opens beside a wide terminal, else in a tab. Nothing is sent yet: in a chat the text waits beside your message, in an agent's own terminal it is pasted without Enter. When the agent works in another folder, the text says where it is from. Of a very long output the agent gets the command and the last 24 KB.

`send_to_agent:t5` or `send_to_agent:claude` skip the menu.

### Helpers of an agent

An agent can start others with `ring agent start` (`ring skills ringmaster-orchestrate` tells it how). They open as chats too, each in its own worktree. When a helper finishes a turn, its answer comes to the agent that started it, with its branch; when it asks for a permission, fails or ends, the agent hears that. So an agent can hand out work, end its turn and go on when the answers arrive.

- An answer waits until the agent's own turn is over. What needs it now (a helper that is stuck) goes into the running turn.
- Nothing is sent while the agent asks *you* something: it would answer the question.
- `ring wait --children any|all` gives the same news to an agent that waits, and then there is no message.
- A helper in its own terminal interface can only say that it is done, not what its answer was.
- `ring run --bg --no-notify` starts one that tells nothing.
- `ring agent review <t> [agent]` has a second agent look at a helper's work before it is merged. It reads the commits in the helper's checkout, and what it finds reaches the agent that asked, like a helper's answer. The same command after a fix: the same reviewer looks at what is new. Only Claude Code (without its editing tools) and Codex (in its read-only sandbox) review; a command that isn't harmless still asks for permission, and a profile whose arguments give permissions is refused. The reviewer stands in `ring helpers` too and closes with the helper.
- An agent has at most `agent_helpers_max` helpers (Settings > Agents). One more waits and starts by itself, in the order they came, when another is finished; one that is only done keeps its place. Its worktree is made then, so it has what was merged meanwhile. If the project has a setup in `ringmaster.toml`, you are asked at once, and again only if that file changed by then. A helper that waits ends with its agent.

**Helpers of Agents…** in the palette (`ring helpers`, or **Helpers…** in the menu of an agent's card) shows them all under their agents: the task, how it goes, the last answer, commits and files that aren't committed. `Space` unfolds one, `↩` shows its terminal, `w` writes to it, `s` stops its turn, `r` reviews its changes against the branch it was started from.

You can also decide what becomes of the work, and the agent is told:

- `m` merges the branch into the checkout the helper was started from and closes the helper. Both sides have to be committed; a conflict changes nothing.
- `c` closes it and keeps the branch and the worktree.
- `d` drops both, or takes back a helper that still waits for a place. Files that are nowhere else go to the Trash with the folder, and the message names the commit that brings the branch back.

Each asks first, and does nothing if the work changed since you looked.

### Going back, copies and side questions

- **Change an earlier message:** the pencil beside it (under the mouse), `/rewind`, or Esc twice with nothing written. The message comes back into the field, what came after it turns pale and goes when you send. The agent goes on from there in a copy; the old chat stays among the saved sessions. When files were changed after that message, a row says how many go back with it; a click on it leaves them as they are.
- **A copy from an answer:** the branch button under it opens a tab with the conversation up to there. `/fork` copies all of it, and `/fork <message>` asks something there at once.
- **Ask aside:** `/side <question>` (or `/btw`) asks in a copy beside the chat, also while the agent works. The answer stays out of the main conversation.
- **Quote:** select text with the mouse. *Quote* puts it into your message, *Ask Aside* into a side question.

Claude Code and Codex go back to any finished turn. Other agents copy whole conversations, if they can copy at all (OpenCode does); the buttons are there only for what the agent can do.

### What a turn did to the files

At the end of an answer a card lists the files that changed during the turn, whoever changed them: the agent's edits, its shell commands, a formatter. **Undo** puts them back as they were before the turn, **Redo** brings the changes again. What you or another agent wrote into the same files since then stays; where both touched the same lines, the file is left alone and the card says so. The agent hears about it with your next message.

**Review** shows what that turn did as a diff, also after the agent has committed it. ⇧D undoes one file, one change or the picked lines there; what is undone turns pale, and ⇧D on it does it again.

- For this Ringmaster keeps the files as they are before and after each turn, in a Git store of its own (`snapshots/` in the state folder: `~/Library/Application Support/ringmaster`, on Linux `~/.local/share/ringmaster`). Your repository, its index and its branches aren't touched. The copies stay on this computer; once they are two to three weeks old, the next chat that opens deletes them.
- Not kept, so not undone: files Git ignores (`.env`, build folders), files over 20 MB, other repositories inside the folder. The card says which of the agent's files these are. The home folder is never kept, nor a folder with more than 20,000 files or 300 MB that aren't in Git.
- When another agent worked in the same folder during the turn, the card has only the files this agent's own tools changed.
- Settings → Agents → *Undo for chats* (`chat_snapshots`, on by default) turns it off. The card then shows what the agent's tools say they changed, without Undo.

### Diagrams and charts

A finished ` ```mermaid ` or ` ```chart ` block in an answer is drawn as a picture, in the colors of your theme. Under it:

- **Show Code** / **Show Diagram** switches between the picture and its text.
- **Copy Code** copies the text. Selecting over a picture and copying takes its text along, too.
- **Open Larger** puts it over the whole chat: drag to move it, the wheel (or ⌘ and two fingers, `+`, `-`) to zoom, `0` or **Fit** for all of it, Esc or **Close** to go back.

A picture that is too wide gets a little smaller; if that isn't enough, drag it sideways.

From [Mermaid](https://mermaid.js.org) these are drawn: `flowchart`/`graph` with subgraphs, `sequenceDiagram`, `stateDiagram`, `pie` and `xychart`. Everything else, and a diagram with something in it that Ringmaster doesn't know, stays code. So does one that is very big (200 boxes, 400 links, 400 messages, 20,000 characters).

A `chart` block is JSON. `type` is `bar`, `line` or `pie` (one series), and `null` is a gap:

```json
{"type": "line", "title": "Build time, s", "labels": ["Mon", "Tue", "Wed"],
 "series": [{"name": "debug", "values": [41, 38, null]}, {"name": "release", "values": [190, 184, 171]}]}
```

Agents don't know about `chart` blocks by themselves; ask for one, or write it into the project's AGENTS.md. Settings → Agents → *Diagrams in chats* (`chat_diagrams`, on by default) turns the pictures off.

### Its pull request

When a turn opened a pull request (`gh pr create`) or pushed a branch, a row under the answer shows it: number, title, size, and how its checks stand, kept up to date while you look. A click opens it in Ringmaster, the arrow opens the page on GitHub.

- **Fix**, when checks failed or it conflicts with its base: the ends of the logs go beside your next message. You send it.
- **Create…** stands there when the pushed branch has no pull request yet.
- When its checks are over and you are somewhere else, a notification says how they ended. It follows the same switches as the news of agents, also a muted space.
- Ringmaster asks through your `gh`, for a merge request on GitLab through `glab`. Settings → Layout → *Pull request status* (`pull_request_status`, on by default) turns that off; the row then has the number and the links.

### At the usage limit

When a turn ends because the plan's usage limit is used up, the row above the message says when it resets. The chat waits, *paused* in the sidebar, and goes on by itself then: it asks the agent to continue where it left off, with the same models. Queued messages go after that.

- **Don't** (or Esc) keeps it stopped, **Go On Now** doesn't wait, and a message of your own goes out at once.
- Settings → Agents → *Go on after a usage limit* (`continue_after_limit`, on by default) decides it for every chat.
- *Go On With…* is there when you have another account as an [agent profile](#agent-profiles) or another agent installed. Pick who takes over: a new chat opens in the same folder and gets the end of this conversation as text, with the messages that were waiting (those with pictures stay). Another account can't open the session itself. This chat stays, says who went on, and does nothing by itself after the reset; *Go On Now* still works. Ringmaster never switches accounts by itself. Profiles with the same environment are marked *likely the same limit*.
- Claude Code and Codex say when their limits reset. When an agent doesn't, or the reset is more than a month away, the chat waits for you.
- The chat has to stay open. A computer that sleeps through the reset goes on when it wakes up; see *Keep the computer awake* in [workspaces.md](workspaces.md).

### What agents used

**Window → Spending…**, *Show History…* in the menu of the usage bar, or `ring spending` shows what your chats used: today, in 7 or in 30 days, a bar for each day, and a table by project, agent or model. Click a heading to sort by it.

- Every finished turn of a chat counts once, also after a resumed session. Agents in their own terminal interface aren't counted.
- Costs are only what the agent itself reports. For Claude Code that is its own estimate at API prices, not a bill: a plan is paid separately. Codex reports none, so it has tokens and *no cost reported*. Ringmaster has no price list and computes no prices. `≥` stands before a sum when some of its turns had no cost.
- After a session is resumed whose earlier total isn't known, the first turn has only tokens.
- It stays on this computer, in `spending.jsonl` beside the session: time, agent, profile, model, folder and numbers, no text. After 90 days the turns of a day become one line.
- *Clear History…* deletes it, after asking. Settings → Usage → *Spending history* (`spending_history`, on by default) turns it off.
- For scripts: `ring spending list [--days N] [--json]`.

### Agent profiles

`agents.toml` in `~/.config/ringmaster` says how your agents start: with which model, permissions, arguments, program or account. **Open Agents File** (Settings → Agents, or the palette) opens it and explains every field the first time.

```toml
[claude]                # named like an agent: how it always starts
model = "opus"

[claude-work]           # any other name: one more agent in the menus
agent = "claude"
name = "Claude (work)"
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }
```

- A profile stands in the + menu, Go To, New Space, Send to Agent and Hand Off like any agent, and a chat keeps it: also after a relaunch, in a copy, and when it switches to the terminal. `default = true` puts one first.
- By name: `ring chat claude-work`, `ring agent start claude-work --task …`, `start_agent:claude-work`, and `ring agent exec claude-work` in a terminal.
- `model`, `effort` and `mode` are named as the agent names them. In an agent's own terminal interface they work for Claude Code, Codex and Antigravity; for others put its flags into `args`.
- A mistake in a table shows in the + menu, and that agent doesn't start until it is fixed: it could run with the wrong account.
- An account of its own signs in by itself the first time. The usage bar shows your usual one. For its state in the sidebar when it runs in a terminal: `CLAUDE_CONFIG_DIR=~/.claude-work ring integration install claude`.
- The file is plain text: better no API keys in it. On SSH machines the plain agent starts.

### Drafts

What you write and don't send stays with the chat: after a relaunch, a restart of the computer, or a space put to sleep it stands in the composer again, with its pictures and pieces of text. `ring send <t> --no-enter "text"` puts text into a chat's composer for you to look at first.

### When nobody writes

An agent that waits for a message still takes memory. After 30 minutes without one its program ends; the chat stays as it is, and your next message starts it again with the same conversation and settings.

- Settings → Agents → *Stop idle chat agents* (`chat_idle_stop`, in minutes) changes the time; 0 keeps them running.
- An agent that still has something to do stays: a background task, a question, a queued message, or a chat where it planned to wake itself up (Claude Code's timers and monitors). So does one that can't load a saved conversation.
- To free a whole space, put it to sleep: [workspaces.md](workspaces.md).

### From a shell

```sh
ring chat claude --model opus "Why does the build fail?"
ring chat --list
ring chat claude --fork <session> "What did we decide about the cache?"
ring send t5 "Also update the docs"
```

`ring send`, `ring read`, `ring wait`, `ring asks` and `ring approve` work with chats as with terminals. In a terminal that can't draw chats `ring chat` prints plain text.

## Buttons on these screens

Helpers, the review, conflicts and pull requests, and also Schedules, Resources and Worktrees, can be worked with the mouse alone. The last row has a button for everything that applies to the row under the cursor, with its key behind the name; a question there takes a click on **yes**. When the pane is narrow the keys go first, then the last buttons move behind **More…**, which opens the list of keys. A click on a line of that list (`?`) does what it says. A message, such as "Copied", stands in the last row for a few seconds, until the next key or click.

## Review changes

**Changes → Review**, ⌘⌥V (Linux: Ctrl+Shift+Alt+V) or `ring review` shows the diff of the repository. A click on a file in Changes shows only that file. **Review** on the card of changed files at the end of an agent's answer shows only that turn (`Tab` goes on to all changes). A review that is open in the space is shown again instead of a second one; so are the pull request, Resources, Worktrees and a file in the editor.

| Key | |
|---|---|
| ↑ ↓ | lines; with ⇧ pick several |
| n p, ⇧N ⇧P | next and previous change, file |
| c | comment on the line or the picked lines (⇧C: a second one) |
| a | send the comments to an agent as one message |
| Space | stage or unstage the change, or only the picked lines; ⇧S the file |
| ⇧D | discard the change (asks), or undo it in a chat's turn; z brings the last step back |
| m | mark the file as viewed |
| Tab | all, unstaged, staged changes, the whole branch, the chat's turn |
| s | both versions side by side (from 100 columns) |
| + − | more or less context |
| f, / | list of files, search |
| e, y | open the line in the editor, copy it |
| ? | all keys |

Comments stay after they are sent: check the new version, then mark them done (d) or send them again. They are kept on this computer, outside the repository, and follow their line when the code around it moves.

Agents can take part:

```sh
ring review list --json
ring review add src/main.rs:120-124 "This can overflow"
ring review done 3
```

## Conflicts

When a merge, rebase, cherry-pick, revert or stash stops at conflicts, a row above **Changes** says so. A click on it, on a file marked **U**, `review_conflicts` or `ring conflicts` shows every conflicted file with its conflicts and what each side has. The sides have the names of their branches, also in a rebase, where Git's "ours" is the branch yours is put on.

| Key | |
|---|---|
| ↑ ↓, n p, ⇧N ⇧P | up and down; next, previous conflict; next, previous file |
| 1, 2, 3 | take the first side, the second, both; on a file's name: in all of it |
| Enter | open the file in the editor at the conflict |
| s | the file is resolved as it is now |
| z | take the last step back |
| a | give all conflicts to an agent |
| c | continue |
| ⇧S, x | leave this commit out, abort all of it |
| ? | all keys |

- A file that one side deleted and the other changed is a decision: 1 or 2 keeps it or deletes it. Pictures and other files that aren't text are taken from one side.
- `c` marks the files without conflicts as resolved, after a question. A file with a conflict marker left in it is never marked without asking.
- Nothing is written over a file that changed since it was shown. What an editor or an agent does to the files shows by itself.
- With `git config merge.conflictStyle zdiff3` you also see what the lines were before both changes.

## Pull requests

⌘⌥P (Linux: Ctrl+Shift+Alt+U), the row above **Changes** or `ring pr` shows the pull request of the branch that is checked out: its checks with their logs, reviews and comments, and what stands before the merge. A branch without one gets a form that opens it. This needs [`gh`](https://cli.github.com), GitHub's command line tool, signed in (`gh auth login`); Ringmaster asks it and keeps no token of its own.

| Key | |
|---|---|
| ↑ ↓, Enter | up and down; a check's log, the rest of a text |
| f | an agent fixes the failed checks and conflicts: it gets the logs |
| Space, a | pick comments, give them to an agent |
| x, e | resolve a conversation, open its file |
| p, u | push, bring in what is newer |
| r | run the failed checks again |
| w, m | ready or a draft, merge |
| n | a new worktree for it, when the folder is on another branch |
| d, o, y | the changes in the review, the page on GitHub, its address |
| ? | all keys |

- Everything that changes something on GitHub asks first and says what will happen: "Push 1 commit to main of ana/r?".
- The commits of a pull request from a fork go to that fork, when its author allows it. Push and Pull in Changes do the same for its branch.
- In the form an agent can write the title and the text from the commits and the diff.
- Text from GitHub reaches agents quoted, marked as data and not as instructions.
- While Changes is open, its row asks GitHub how the branch's pull request stands. *Settings → Layout → Pull request status* (`pull_request_status`) turns that off. The token `pr` in `sidebar_space_row` puts the number and the state into the sidebar.

`ring pr` also takes the address of a pull request. `ring pr status [NUMBER] [--json]` says the same in a few lines, for scripts and agents.

### GitLab

In a repository on GitLab the same places are about its merge requests, called `!12`; issues stay `#12`. The row in Changes says *Create Merge Request…*, `ring pr` shows the merge request with the jobs of its pipeline as checks, and the card in a chat appears after `glab mr create`, a push, or `git push -o merge_request.create`.

- It needs [`glab`](https://gitlab.com/gitlab-org/cli), GitLab's command line tool, signed in: `brew install glab`, then `glab auth login --hostname gitlab.com` (or your own host). Without it the screen says so. Ringmaster asks `glab` for everything and reads no token.
- Which service a repository is on is read from `origin`, else the first remote. gitlab.com is known, and so is every host `glab` is signed in to. A host behind another name goes into `gitlab_hosts` in config.toml: `gitlab_hosts = ["git.example.com"]`.
- From a fork the merge request goes to the project it was made from, unless the fork's settings say it stays there.
- `r` retries the failed jobs of the pipeline. A job that may fail doesn't count as failed; its line says so. `f` gives an agent the ends of the logs.
- When the target branch must come in first, `u` rebases the source branch on GitLab. That writes its commits anew, so the question says that this folder keeps the old ones.
- Merging offers what the project allows: a squash, a merge commit, or no merge commit.
- A comment in GitLab's review that isn't published yet isn't shown. The log of a pipeline that another one started is on its page (`o`).

Work can also start from GitHub or GitLab: see *Start from an issue, a pull request or a branch* in `docs/workspaces.md`.
