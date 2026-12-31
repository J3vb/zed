# Skills that Zed makes itself

A skill is a short list of steps that tells an agent how you want a kind of work to be done. Zed makes skills by itself and makes them better when you correct an agent. You find them under **Skills** in the left menu.

## When Zed makes or changes a skill

- **New:** after 2 chats with the same kind of work, or when you say "remember how to do this".
- **Better:** when you corrected an agent that used the skill, or when a step failed and another way worked.

Zed saves it right away and shows it at the end of the chat, with **Undo**. After Undo it does not make the same thing again by itself. All versions stay on the page of the skill, and you can go back to an older one.

## When Zed asks you first

- For skills that you wrote, for skills that are part of a project, and for skills of Zed that you changed yourself.
- When the chat read text from others: a web page, a pull request, a tool of another service or a file outside the project. Such text can try to make agents do something you do not want. Zed points at the steps to look at.

These wait under **Needs your input** on the page.

## What it never does

- Save a skill in which it finds a password or key. The check is good but not perfect, so do not put secrets in chats.
- Save scripts. A skill is only text.
- Give an agent more rights. The Tool Permissions still count.
- Put a skill in your repository. Skills of Zed stay on your PCs.

## The model

Your local model looks back at a chat, about a minute after the last answer. When a chat needs that model, the chat goes first. While the laptop with the model is off, the chats wait (at most 20).

You can pick another model in the settings of the page. Only then it can use your plan.

## Who gets the skills

- The Zed Agent gets them right away.
- Claude and ChatGPT get them in new chats in Zed, from a small server inside Zed that only this PC can reach. You can turn this off in the settings of the page. They also get your own skills from `~/.agents/skills`, but not the ones that are part of a project.
- A skill is for the project where it was learned. When the same work came back in different projects, it is for all projects.
- Not in projects on a server (SSH).

Laptop and desktop have the same skills, versions and settings. Skills that you wrote are files, and those stay on the PC where they are.

## In the code

- `crates/learned_skills`: `store.rs` keeps the skills and merges both PCs, `chat.rs` reads a chat, `learn.rs` has the question for the model and checks the answer, `skills.rs` does the work, `agent_link.rs` gives the skills to Claude and ChatGPT.
- The Zed Agent asks for them through `agent_skills::LearnedSkills`.
- The files in `learned_skills` in the data folder of Zed are a copy. Zed writes them again when they change.
