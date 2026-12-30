<p align="center">
  <img src="logo/kit/png/horizontal-1200.png" alt="NotyBot logo" width="420">
</p>

<p align="center"><b>English</b> · <a href="README.es.md">Español</a></p>

# NotyBot: folder watcher with Telegram notifications for Windows

NotyBot watches local or network (UNC) folders and sends you a Telegram message when a new folder or file appears.
It is a single `notybot.exe` written in Rust. It runs hidden in the background and only messages you during the hours you set.

> The program's messages, logs and `config.toml` comments are in **Spanish**. Setup steps below are in English.

[Download the latest release](https://github.com/userlg/NotyBot/releases/latest) · [Project page](https://userlg.github.io/NotyBot/)

![Demo with sample data: a new folder appears and a Telegram message arrives](docs/demo.gif)

## Features

- Several watched folders, each with its own exclusions (folder or file, by name, relative path or full path).
- A new folder is **one** notification with its name, total size and file count, not one per file.
- Waits until the size stops changing, so you are not notified in the middle of a copy.
- Folders-only mode (`files = false`) and top-level-only mode (`recursive = false`).
- Schedule with fixed UTC offset and weekdays. Outside those hours, news is queued or dropped, your choice.
- Network shares: if the share goes down, it waits and retries without false alerts.
- `/screen`: the bot replies with screenshots of the watched folders in File Explorer.
- Single instance, rotating log, temporary files ignored.

What the message looks like:

```
🔔 Novedad en tus carpetas

📁 Sample case
📦 2,4 MB  ·  📄 3 archivos
📍 Inbox  ·  🕘 30/12/2026 09:00 AM
```

## Quick start

1. **Create a bot** with [@BotFather](https://t.me/BotFather) and copy the token. Send your bot any message.
2. **Get your chat id** in PowerShell (the number in the `id` field):
   ```powershell
   $t = Read-Host "Token"
   (Invoke-RestMethod "https://api.telegram.org/bot$t/getUpdates").result | ForEach-Object { $_.message.chat }
   ```
3. **Download** the zip from [Releases](https://github.com/userlg/NotyBot/releases/latest), extract it, copy `config.example.toml` to `config.toml` and set the token, chat id and folders.
4. **Test** it. You should receive "NotyBot conectado":
   ```powershell
   .\notybot.exe --test
   ```
5. **Install** it to start hidden at logon:
   ```powershell
   powershell -ExecutionPolicy Bypass -File .\instalar_tarea.ps1
   Start-ScheduledTask NotyBot
   ```

The `.exe` is not code-signed, so Windows SmartScreen may warn about it. You can check the SHA-256 published with each release, or build it yourself.

## Configuration

```toml
[telegram]
token = ""            # or use the TELEGRAM_TOKEN environment variable
chat_id = 123456789

[schedule]
timezone_offset = "-04:00"
start = "09:00"
end = "18:00"
days = ["mon", "tue", "wed", "thu", "fri"]
queue_outside_hours = true

[[watch]]
folder = '\\SERVER\share\Inbox'   # UNC path, not a mapped drive letter
recursive = true
files = true                      # false = notify new folders only
exclude = ["Temp", "Backup", 'Archive\Old']
```

Every option is commented in [`config.example.toml`](config.example.toml).

## What it sends, and what to watch out for

- Messages go only to Telegram's Bot API, to the `chat_id` you configure. Commands from any other chat are ignored.
- `/screen` captures the **whole Explorer window**, including the side panel and address bar. Disable it with `[screen] enabled = false`.
- `/screen` needs a logged-in, unlocked Windows session. A missing window is opened for a few seconds and then closed.
- One bot token should be used by one running program only, otherwise Telegram returns error 409 when reading messages.
- Keep `config.toml` private. If the token leaks, revoke it with `/revoke` in @BotFather.

To uninstall: `Unregister-ScheduledTask NotyBot -Confirm:$false`, then delete the folder.

## Build and test

Requires stable Rust and, to embed the icon, the Windows SDK (included in Visual Studio Build Tools).

```powershell
cargo build --release
cargo test
cargo llvm-cov --ignore-filename-regex testserver   # coverage
```

CI runs formatting, Clippy, tests and a minimum line coverage of 70 % on Windows. Screen capture and the Explorer
automation need a real desktop session and are not covered by automated tests.

## License

[MIT](LICENSE)
