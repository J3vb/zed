# Scheduled tasks

An agent does a task at a set time, such as a summary each morning. Open it with **Scheduled tasks** in the left menu.

## How it works

- Tasks run while Zed is open. Nothing runs outside of Zed.
- With two PCs both have the same list, and each task runs on one of them. The server is the default.
- A task that was missed runs once when that PC is back. That one run covers everything since the last run that worked, up to 7 days back. **Skip it** waits for the next normal time instead.
- Missed tasks run one after another.
- When Zed is closed in the middle of a run, that run starts again once.
- A task can only read files. It cannot change them, run commands or use the internet.
- The result is a normal chat in the first project of the task, on both PCs.

## What the agent gets

The agent cannot run Git, so Zed collects this before each run and sends it with the task:

- new commits since the last run that worked,
- files that are not committed yet on the PC where the task runs,
- branches with work that is not in the current branch.

With **Get before each run**, Zed first runs `git fetch`. That gets new commits and does not change your files.

The agent can open files of the first project only. For the other projects it has the list above.

Files on the other PC that are not in Git cannot be included. The chat then says how many there are.

## When a PC is off

- The desktop shows a notice when the laptop missed a task. You can wait, or run it on the desktop with a model of a subscription. Zed never does that without asking.
- If you run it on the desktop and the laptop comes back while the desktop is off, the laptop does not know that and can run it again.

## In the code

- `crates/scheduled_tasks`: the list, the schedule, the page and the notes in the chat.
- `crates/task_chats`: starts a chat in the background and follows it. The orchestrator uses it too.
- The profile `scheduled` in `assets/settings/default.json` has the tools that a task can use. It is not in the list of profiles.
