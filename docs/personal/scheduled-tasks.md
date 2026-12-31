# Scheduled tasks

An agent does a task at a set time, such as a summary each morning. Open it with **Scheduled tasks** in the left menu.

## How it works

- Tasks run while Zed is open. Nothing runs outside of Zed.
- With two PCs both have the same list, and each task runs on one of them. The server is the default.
- A task that was missed runs once when that PC is back. That one run covers everything since the last run that worked, up to 7 days back. **Skip it** waits for the next normal time instead.
- Missed tasks run one after another.
- When Zed is closed in the middle of a run, that run starts again once.
- A task can always read files. Everything else is off until you turn it on in the task.
- The result is a normal chat in the first project of the task, on both PCs.

## What a task may do

Turn these on per task, under **What may it do?**:

- **Change files**
- **Run commands**
- **Use the internet**

With files or commands on, the task has one project with one folder. Each run then works in its own copy of that project and becomes a task of the [Coordinator](./orchestrator.md). The run ends in **Ready for review**, with the same buttons: approve, ask for changes, or discard. Nothing gets into your project without your click. The next run waits until you did that, so changes never pile up.

Nobody is there during a run, so the agent never asks. What is off is refused, and the agent goes on without it. The edit tools cannot change settings of Git and Zed (`.git`, `.zed`), and those of Claude not `.claude` either, because such settings can start programs. A command can still change some of them in the copy, so look at that in the review.

The agent is a model of the Zed Agent or Claude. Zed cannot limit other agents, so they are not in the list.

Good to know:

- Commands of the Zed Agent run in Zed's sandbox: they write only in the copy, and reach the internet only if you turned that on. If the sandbox does not work on a PC, commands are refused there. On Windows it needs Windows 11 24H2 or newer, with the updates of August 2026.
- Commands of Claude have no sandbox. They can do what you can do on that PC, also use the internet.
- Rules and hooks in your own Claude settings still count. A command that you always allow there runs in a scheduled task too, if **Run commands** is on.
- With only **Change files** on, a language server can still run code from a changed file, such as rust-analyzer with `build.rs`.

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
- `crates/task_chats/src/permissions.rs`: the tools that Claude gets, and the answers when nobody is there.
- `crates/agent/src/sandboxing.rs`: the limits of a chat of the Zed Agent. They are saved with the chat and win from the settings.
- The profile `scheduled` in `assets/settings/default.json` has the tools that a task can use. It is not in the list of profiles.
