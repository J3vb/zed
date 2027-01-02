# Coordinator and tasks

Every project has a **Coordinator** in the project list. It is a chat that splits your request into tasks. Each task is a normal chat of an agent, in its own copy of the project (a Git worktree with a branch `orchestrator/…`), so tasks do not get in each other's way or in yours.

## How it works

1. Click **Coordinator** under a project and say what you want. Or click **New task** to make one task yourself.
2. The list at the right shows all tasks: Needs your input, Ready for review, Working, Waiting and Done.
3. Click a task to read its chat or its changes.
4. **Approve** merges the changes into the branch where the task started. **Ask for changes** lets the task go on. **Discard** throws the changes away.
5. Nothing goes to GitHub until you click **Push**, or say so in the Coordinator.

The Coordinator can only read the project and start tasks. It can not change files, run commands or use the internet, so that work always goes to a task. That is why it has no Write or Ask button.

Tasks need a project in Git with at least one commit. When yours has none, the Coordinator says so and starts nothing.

Both PCs show the same tasks and the same Coordinator, also after you put the project on GitHub. When both PCs already had a Coordinator with messages, Zed keeps one and calls the other "Earlier Coordinator" in the chat list.

A task starts from the last commit of your branch. Files that you did not commit are not in it, unless you choose them in Task setup.

## Task setup and the check

Click **Task setup** in the header of the Coordinator. Every project has its own:

- **Files to copy**: files that Git ignores, such as `.env`, that every copy needs. They stay on this PC and never get into a commit.
- **First command**: runs once in every new copy, for example `npm ci`.
- **Check**: a command that has to pass, for example `npm test`. Zed runs it when an agent says it is done. If it fails, the agent gets the output and tries again, as often as you choose. If it still fails, the task asks you what to do. **Review anyway** skips the check.

Agents can change the files that the check uses. That is why the check runs with the same limits as the commands of the agent itself. The first command has no such limits, because it runs before an agent changed anything.

An agent can copy what is in a copied file into its own code. Only copy files that an agent may read.

## Start fresh

A long chat makes a model slow and forgetful. **Start fresh** in the header of the Coordinator opens a new chat. It can begin with a short summary of the old one. Your tasks stay, and the old chat stays in the chat list.

## Models

- Tasks use the local model unless Settings, AI, Agent Configuration, Coordinator says something else for that type of task.
- "Local slots" is how many tasks use the local model at once. The rest waits.
- A model that is not local always asks first, once per task, unless you allow it in the settings.
- The coordinator itself needs a model of the Zed Agent, because it has to start tasks. Tasks can also use Claude or ChatGPT.
- Models of ChatGPT and GitHub Copilot show up once you sign in, see [Cloud models](cloud-models.md).

## Two PCs

- Both PCs show the same tasks, and you can answer, stop, approve and discard on both.
- A task runs on the PC where you start it. Change that per task, or for all new tasks in the settings.
- When you close Zed while tasks work, they can go on on the other PC. Zed commits their work, pushes their own branches, and deletes those branches from GitHub once the other PC has them. This needs a project on GitHub or another Git server.
- Otherwise the tasks go on when you open Zed again. If a command was running, Zed asks first.

## Usage

**Usage** in the left menu shows what is left of the Claude and ChatGPT plans, and what the local model did. The value in money is an estimate with the API prices that you fill in. Your subscription costs the same.

## Limits

- Plan limits are only known while Claude or ChatGPT runs in Zed. Antigravity does not share its limits.
- Claude and ChatGPT chats give one total number of tokens, not split in input and output.
- A Claude or ChatGPT task that moves to the other PC goes on in a new chat there. The files come along, the old messages stay behind.
- Zed's own Tool Permissions come first: what is always allowed there is not asked again for a task.

## In the code

- `crates/orchestrator`: the queue, the worktrees and the numbers. No screens.
- `crates/orchestrator_ui`: the coordinator, the screens, and the agreement between both PCs.
- `crates/personal_quota`: the plan limits.
- `crates/task_chats`: starts and follows a chat. Also used by scheduled tasks.
