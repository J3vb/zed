# Put a project on Git and GitHub

Git keeps the versions of a project. GitHub keeps them online too, so you do not lose them with your PC.

## How

1. Open **Projects** in the left menu and click **Put on Git** next to the project. The same button is in the Git panel of a project without Git.
2. Choose the name, and **Private** (only you) or **Public** (everyone). Turn off **Also put it on GitHub** if the project should stay on this PC.
3. Click **Put on GitHub**. Nothing in your folder changes before this click.

Zed makes the Git folder, saves the first version, makes the project on GitHub and sends the files. You can close the page while it works. If it stops halfway, **Try again** goes on from there.

The first time, your browser opens to sign in to GitHub. Git for Windows keeps that sign-in in Windows. It is never saved in the project.

## What stays on your PC

- Files that are made for passwords and keys, such as `.env`.
- Folders that tools make again, such as `node_modules`, `.vs`, `x64` and `Debug`. Click **Change** if one does belong in Git.
- Files over 100 MB, because GitHub refuses them.
- Files that another program keeps locked.
- Folders that already have their own Git.

Zed writes these in the file `.gitignore`.

## Passwords and keys in other files

Zed also looks inside the files. When a line looks like a password or key, you choose: **Leave out** the file, take the key out and click **Check again**, or **Not a key**. The check is good but not perfect, so keep real keys out of your code.

For a project that already has Git, Zed looks at all earlier versions too, because all of them go to GitHub. A real key in there has to be replaced by a new one first.

## When the name is already on GitHub

- Empty project: Zed can put your files in it.
- With files in it: Zed never writes over them. Choose another name.

## After that

New work does not go to GitHub by itself. Commit and push in the Git panel.
