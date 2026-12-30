# My PCs

Connects the laptop (server) and the desktop on the home network.

## Set up once

1. On the laptop: Settings, Network, My PCs. Turn on "Use this PC as the server".
2. If Windows asks whether Zed may use the network, allow it for private networks.
3. On the desktop: Settings, Network, My PCs. Click Connect.
4. Check that both PCs show the same six digits. Click Allow on the laptop.

After that they connect by themselves, also after a restart or with a new IP address.
The icon at the right of the title bar shows the other PC.

## Projects and threads

Projects and threads are the same on both PCs. With the other PC off, a changed thread says
"not synced yet" and goes over the next time that the PCs connect.

- Only messages, titles and archiving go over. Unsent text, approvals and settings stay on their PC.
- Threads of the Zed Agent, Claude and Codex sync. Threads of other agents and projects on a remote
  host do not.
- A thread that goes on while both PCs are apart is kept twice. The second one gets "(desktop)" in
  its name.
- A deleted thread also goes away on the other PC, unless it was changed there.
- Code goes through Git. A project that is only on one PC is cloned on the other one, into the
  folder under "Your projects". Zed never commits, pushes or pulls unless you click for it.
- A project without a Git address gets an empty folder on the other PC, for its threads.

## Where a thread runs

A thread runs on the PC where it was started. "Runs on" below the message box moves it. The other
PC shows it live: you can send messages, choose the model, answer questions and stop it there too.

- With the laptop, a thread goes on when the desktop is off.
- When the other PC is off, a thread of that PC goes on here. If it was still working there, this PC
  waits until the other one is back.
- A thread that is working moves when it is done, or right away when you choose "Stop and move now".
- Files go through Git. If some are not in Git yet, Zed asks first. "Commit, push and move" makes one
  commit on the current branch; the other PC then pulls it. The other PC keeps its own changes: with
  changes there, nothing is pulled.
- Zed refuses to push something that looks like a password or key. Commit and push yourself when it
  is not one.
- The project list shows how many files are not in Git, and Zed asks about them before it closes.
- On the PC that only shows the thread you can not edit earlier messages or choose Write or Ask.

## Keep the laptop reachable

These choices are on the My PCs page of the laptop.

- "Stay awake" says when the laptop may not go to sleep, apart for plugged in and on battery.
  "During tasks" also counts a Zed Agent thread that works on the desktop, because it may use the
  model of the laptop. With 15% battery left the laptop may always sleep. Closing the lid still does
  what Windows is set to do.
- Some laptops with Windows let no program keep them awake for long on battery. Then "Always" only
  works while plugged in.
- "Open Zed when Windows starts" goes on together with "Use this PC as the server".

## The model of the laptop

The desktop uses it through Settings, LLM Providers, llama.cpp, like before.

- When the laptop gets a new IP address, Zed puts it in the llama.cpp settings, with the same port
  and key. It does not change the Windows firewall: a rule on the laptop that lets in one address
  has to be changed when the desktop gets another one.
- When the laptop is off, a thread with that model asks before it goes on with another model. That
  choice is only for that thread.

## Second Brain

The notes go directly between both PCs, and no longer through GitHub. The laptop has the main copy.
The desktop has a full copy, so it works on when the laptop is off.

Set up once, after pairing:

1. On the laptop: open Second Brain and click Start. Zed makes a backup and gets the last notes from
   GitHub first. A folder without Git needs no click.
2. On the desktop: open Second Brain, check the folder and click Get my notes.

- Changes to different parts of a note are combined. When the same part was changed on both PCs, the
  note shows both versions and asks what to use. That works on both PCs, also when the other one is off.
- A note that was deleted on one PC and changed on the other stays.
- A note with a possible password stays on its PC until you say what to do with that line.
- Deleted notes and versions that you did not choose are kept for 30 days.
- Nothing on GitHub is deleted, but it gets no new notes. Settings are not synced anymore.

## Backups

Settings > Network > My PCs > Open backups. Every day the laptop makes a backup of the notes, chats and
project list. The desktop gets a copy, and so does a folder on your NAS once you choose one. Backups
are kept for 30 days.

- Choose the NAS folder once, for example `\\NAS\Backup\Zed`. Zed uses the sign-in that Windows has on
  the laptop, and never asks for or keeps the password. Everyone who can open that folder can read the
  backups.
- NAS off: the backups on both PCs go on, and Zed tries the NAS again every hour.
- When a backup does not work, for example because the disk is full, My PCs says so.
- Restore puts the old text of a note back on both PCs. A chat comes back as a new chat.
- Not in the backup: project code, settings, the keys that Zed keeps, and notes with a possible password.
- A new laptop gets the old backups back when you choose the same NAS folder.

## How it works

- `crates/pc_link` holds the connection, `crates/my_pcs_ui` the page and the icon.
- The desktop asks on UDP port 47815 which laptop is there and connects to TCP port 47815.
- Everything after that goes through TLS 1.3. Each PC has its own key, kept in the Windows
  keychain. After pairing, a PC only talks to the key it knows.
- Only private IPv4 addresses are let in, so it does not work from outside the house.
- PCs with different versions of Zed connect, but send nothing until both are the same.
- A PC with a battery counts as the laptop. Debug builds can set `ZED_PC_KIND` to `laptop` or
  `desktop`.
- `crates/pc_sync` compares and copies the projects and threads. Only the desktop decides, the
  laptop answers and tells when something changed. `PcSync::backup_items`, `export` and
  `restore_as_copy` are for backups.

- `crates/pc_sync/src/live_chat.rs` shows a thread of the other PC: the PC where it runs sends what
  changed, `acp_thread::mirror` puts that in a normal thread. `git_files.rs` does the Git part.
- `crates/second_brain/src/note_sync.rs` compares and combines the notes. Here too the desktop decides.
  What both PCs last agreed on, the backup from before moving over and the kept versions are in
  `second_brain/second_brain_sync` in the data folder of Zed. The file `.second-brain-folder` tells a
  folder that was emptied or swapped from one where the notes were deleted.

- `crates/pc_backup` makes the backups. They are in `backups` in the data folder of Zed, and look the
  same on the NAS: `days` has one list per day, `items` has every version once, named after its SHA-256.
  Notes are plain text there. Chats are JSON, compressed with zstd.

Other features send data with `PcLink::request` and answer with `PcLink::handle`.
