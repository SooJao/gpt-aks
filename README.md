# GPT AKS عکس

A small native Windows app (Rust, one 2 MB file) that lets you choose which account answers each chat in the ChatGPT (Codex) desktop app: another ChatGPT plan, an OpenAI API key, or a model running on your own PC. You stay in the same ChatGPT window and the same chat.

> Unofficial. Not made or endorsed by OpenAI. Using several accounts may be limited by OpenAI's terms: check them before you use this.

| Day | Night |
|---|---|
| ![Main window, day theme](docs/window-day.png) | ![Main window, night theme](docs/window-night.png) |

*All pictures use made-up accounts and numbers.*

**[Download the app (.exe)](https://github.com/SooJao/gpt-aks/releases/latest)**

**Contents:** [Features](#features) · [How light it is](#how-light-it-is) · [Download](#download-and-run) · [Build it yourself](#build-it-yourself) · [Guide](#guide) · [How it works](#how-it-works) · [Privacy and security](#privacy-and-security) · [Problems](#if-something-goes-wrong) · [Uninstall](#uninstall)

## Features

| Feature | What it does |
|---|---|
| **Switch account inside a chat** | A small chip in the chat's button row shows who answers. Click it to pick another account for the next message. |
| **Four kinds of account** | Default (ChatGPT's own login), more ChatGPT plans, OpenAI API keys, local model servers. |
| **Model and reasoning level** | Pick them per chat on a small card with a slider. |
| **+ for a new chat** | Starts a new chat on the account you choose. Text you had already typed goes with it. |
| **Remembers your last pick** | A new chat on an account starts with the model and level you last used there, so an API chat does not open on an expensive model by surprise. |
| **Helpers follow the chat** | Sub-agents and next-message suggestions use the chat's account, not Default. |
| **Limits at a glance** | Bars for each plan's 5-hour and weekly limit, with the time to reset and the plan's renewal or expiry date. |
| **Aks copies** | Extra ChatGPT windows, each with its own sign-in, chats and limits, and its own desktop shortcut. |
| **Memory saver** | Gives back the idle memory of a ChatGPT whose window is closed or minimized. |
| **Day and night themes** | For the window. The chip and card follow ChatGPT's own theme. |
| **Works in the background** | With the optional hook, closing the window leaves a tray icon and your chats keep working. |

## How light it is

It is written in Rust and draws its own window with Windows' built-in tools. There is no browser engine inside and nothing else to install.

| Measured on one Windows 11 PC | GPT AKS | ChatGPT desktop app, same moment |
|---|---|---|
| Private memory | **about 7 MB** | about 1,480 MB |
| Working set | about 32 MB | not measured |
| CPU while idle | about 0% | not measured |
| Size on disk | one 2 MB EXE | not measured |

While its own window is in front, the small moving figures use about 2-4% of one CPU core. They stop when you switch to another window. Your numbers will differ a little.

**Memory saver:** a hidden ChatGPT can keep hundreds of MB it is not using. When its window is closed or minimized, it is doing no work and no answer is running, GPT AKS asks Windows to take that idle memory back. Nothing is closed.

## Requirements

- Windows 10 or 11, 64-bit, with the ChatGPT (Codex) app from the Microsoft Store

## Download and run

Get it from [Releases](https://github.com/SooJao/gpt-aks/releases/latest):

| File | What it is |
|---|---|
| `GPT.AKS.exe` | The app alone. Nothing to install. |
| `GPT-AKS-v1.1.0-windows.zip` | The app plus the optional background hook and `Restore Default.cmd`. Best if you want chats to keep working after you close the window. |

1. Put the file in a folder of your own where it can stay, such as one inside your user folder. For the ZIP, extract all of it.
2. Close ChatGPT, open the app, then open ChatGPT again (first time only).
3. Press **+** and add an account.
4. Pick the account from the chip in a chat.

The app is not code-signed, so Windows may show a blue "Windows protected your PC" box. Compare the file's SHA-256 with the one on the release page before you choose to run it: `Get-FileHash "GPT.AKS.exe"` in PowerShell.

### Optional: keep chats working after you close the window

In the extracted ZIP folder (or the source folder after a build), run:

```powershell
powershell -ExecutionPolicy Bypass -File setup-plugin.ps1
```

It installs a small Codex hook. Then trust it in Codex Settings > Hooks, and again after any change to the plugin files. Until then Codex skips it, and ChatGPT works only while GPT AKS is open. If you work on the source: the script writes your own path into `codex-plugin/plugins/gpt-aks/hooks/hooks.json`, so do not commit that change.

## Build it yourself

You need Rust (MSVC toolchain) and the Windows SDK.

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

This makes `GPT AKS.exe` in this folder, without your folder names inside it.

## Guide

### 1. Add an account

Press **+** at the top right and choose one:

![Add account menu](docs/add-account.png)

- **Sign in with Codex:** your browser opens the official sign-in. The app never sees your password.
- **OpenAI API key:** paid per use on your API account. Saving it checks the model list and sends no paid prompt.
- **Local model:** a server on this PC. Enter its port; leave the model list blank to read it from the server.

![The three ways to add an account](docs/sign-in-ways.png)

In the list you can rename an account (pencil), drag it to another place (dots), search, change the theme, or remove it (**X**). Removing waits three seconds: press **X** again to keep the account.

### 2. Choose who answers a chat

The chip sits beside the message box in ChatGPT:

![The chip: Default, a ChatGPT plan, an API key](docs/chip.png)

Click it, then the person icon, to open the account wheel:

![The account wheel in dark and light](docs/account-wheel.png)

The choice counts from the next message, and only for that chat. After GPT AKS restarts, chats start on Default again.

### 3. Choose the model and reasoning level

![The reasoning card at different levels](docs/reasoning-card.png)

Drag the surfer to set how long the model thinks. Click the model's name to pick another model. The round arrow goes back to the model's normal level. Only levels that the model offers are shown.

### 4. Start a new chat on an account

Press **+** on the chip and pick an account. ChatGPT opens an empty chat, and that account answers its messages.

### 5. Open a second ChatGPT (Aks copies)

![The Aks tab](docs/copies.png)

Open the second tab, press **New Aks** and give it a name. You get another ChatGPT window with its own sign-in, chats and limits. Each open copy uses about as much memory as ChatGPT itself, so prefer switching inside a chat when you can.

### Commands in a chat

These work with the optional hook. In a chat made on the app's own provider, `!aks` opens the account choice. `!aks new` starts an empty chat.

## How it works

The app sets `openai_base_url` in Codex's `config.toml` to a relay on `127.0.0.1`. Default chats go on to OpenAI with Codex's own login. Chats you moved go to the account you chose. The first change to the file is backed up beside it as `config.before-gpt-aks.toml`.

## Privacy and security

- No telemetry. The app contacts OpenAI (`auth.openai.com`, `chatgpt.com`, `api.openai.com`) and your own local model server.
- Accounts and keys are kept in `%APPDATA%\GPT AKS\accounts.dpapi`, encrypted by Windows for your user. Other programs running as you could still decrypt them.
- The relay listens on `127.0.0.1` only, needs a random secret, and accepts Codex's own requests only from Codex's own program.
- Messages, keys and tokens are never logged.
- Keep the app in a folder only you can change, such as one inside your user folder. On other drives Windows often lets every account on the PC change files.
- While GPT AKS is closed, another program on the PC could take its port and receive what Codex sends there, Codex's login included. Uninstall it if you stop using the app.
- A program on the same PC can keep the relay busy with many open connections. It gets no data that way.
- Moving a chat to another account sends that chat's history, files and tool results to it. API keys are billed by OpenAI.
- Each "Aks" copy keeps its sign-in in `%USERPROFILE%\.gpt-aks`, as Codex itself does.

## If something goes wrong

| What you see | What to do |
|---|---|
| Messages fail after you close GPT AKS | Open it again. To avoid this, install the hook and trust it (see Download and run). |
| Messages fail right after an install or update | Quit ChatGPT fully from its tray icon, then open it again. |
| The chip does not appear | Check that GPT AKS is open and that you are in a chat, then restart ChatGPT. |
| The app was moved to another folder | Run `setup-plugin.ps1` again, trust the hook again and restart ChatGPT. |
| You want everything as it was | Close ChatGPT and GPT AKS, then run `Restore Default.cmd`. |

## Uninstall

1. Quit ChatGPT (and any Aks copy) from its icon next to the clock.
2. Open Windows **Settings → Apps → Installed apps**, find **GPT AKS**, and choose **Uninstall**.

This puts ChatGPT's own settings back, removes the plugin and the shortcuts, and sends `GPT AKS.exe` to the Recycle Bin. Your ChatGPT chats stay. It asks before it touches your saved accounts and the Aks copies: choose **No** to keep them for later. The folder you put the app in stays; delete it yourself if you no longer need it.

GPT AKS adds itself to that list when you open it. Do not just delete the EXE: ChatGPT would still look for it, and its messages would fail.

## Tests

```powershell
cargo build; cargo test
```

They need the ChatGPT app installed, but no account, and spend nothing. Tests marked `ignored` use real accounts.

## Known limits

- Windows only. A ChatGPT update can change what the app relies on.
- `Local models` can also list presets from a config file named in `basalt.path`; without that file, use **Custom server**.

## Credits

Made by [SooJao](https://github.com/SooJao). The code was written with help from Claude (Anthropic).

## License

**Free to use.** Anyone may download, run and build GPT AKS for free, at home or at work, and share the link to this page.

Everything else stays with the owner: ask first if you want to publish a changed version, put the code in another project, or sell it.

The app comes as it is, without any warranty. You use it at your own risk.
