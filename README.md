<div align="center">

<a href="https://github.com/kneco6/ruscord/releases/latest"><img src=".github/assets/banner.svg" alt="Ruscord: a sloppy, vibe-coded Vencord port for Discord's new Rust client. Temporary, on purpose." width="100%"></a>

<h1>Ruscord: Vencord plugins for Discord Phoenix</h1>

<a href="https://github.com/kneco6/ruscord/releases/latest"><img src="https://img.shields.io/github/v/release/kneco6/ruscord?style=for-the-badge&label=release&labelColor=555&color=e4571b" alt="release"></a> <a href="https://github.com/kneco6/ruscord/releases"><img src="https://img.shields.io/github/downloads/kneco6/ruscord/total?style=for-the-badge&label=downloads&labelColor=555&color=2ea44f" alt="downloads"></a> <a href="https://github.com/kneco6/ruscord/stargazers"><img src="https://img.shields.io/github/stars/kneco6/ruscord?style=for-the-badge&label=stars&labelColor=555&color=d4a017" alt="stars"></a> <a href="https://github.com/kneco6/ruscord/issues"><img src="https://img.shields.io/github/issues/kneco6/ruscord?style=for-the-badge&label=issues&labelColor=555&color=0969da" alt="issues"></a> <a href="#-open-source-and-free"><img src="https://img.shields.io/badge/open%20source-GPL--3.0-8250df?style=for-the-badge&labelColor=555" alt="Open source: GPL-3.0"></a>

Discord Phoenix is Discord's new desktop app, rebuilt in Rust.<br>
Ruscord is an unofficial mod that brings 28 plugins from Vencord and BetterDiscord to it, written anew in Rust.

<a href="https://github.com/kneco6/ruscord/releases/latest"><img src=".github/assets/button-download.svg" alt="Download for Windows" height="36"></a> <a href="PLUGINS.md"><img src=".github/assets/button-plugins.svg" alt="28 plugins" height="36"></a> <a href="https://github.com/kneco6/ruscord/issues/new/choose"><img src=".github/assets/button-bug.svg" alt="Report a bug" height="36"></a> <a href="CREDITS.md"><img src=".github/assets/button-credits.svg" alt="Credits" height="36"></a>

</div>

> [!IMPORTANT]
> **This is not a permanent solution.** It only fills the gap while Discord's new client is being built and until a proper mod for it comes along. When one does, use that instead.
>
> 🤖 **Everything here was made with AI:** the code, the installer and this page.

> [!CAUTION]
> **Your antivirus may flag Ruscord.** It has no paid certificate, and it loads itself into Discord while Discord starts. Some malware does that too, so a warning can be a false alarm, but nobody can promise that for a file from somewhere else.
>
> - **Download it only from [this page](https://github.com/kneco6/ruscord/releases/latest).** Copies from other sites, Discord servers or videos can be real malware.
> - **Check the file before you run it.** Its SHA-256 must match the one on the release page. If it doesn't, delete it.
> - **Never turn your antivirus off for it.** Allow only Ruscord's own files. [How to do that](#-questions)
> - **You use it at your own risk.** There is no warranty. If you are not sure, don't install it.

## ✨ Customize your Discord to your liking

Enhance your Discord experience, like you know it from Vencord, now in Discord Phoenix.

- 🧩 **28 plugins**, all rebuilt after the originals. [See the full list](PLUGINS.md)
- 🧼 **A clean start.** Nothing is on until you turn it on
- 🛠️ **Your own plugins.** [Write one in Rust](docs/custom-plugins.md) and put it into the plugins folder
- 🔓 **Completely open source and free.** Do whatever you want with it
- 🔒 **No servers of ours.** Downloads and updates come from GitHub
- 📁 **Discord's programs stay as they are.** Uninstalling puts its shortcuts back

## 📦 Install on Discord Phoenix

1. In Discord's settings, turn on the new client (Discord Phoenix) and restart Discord.
2. Download `RuscordInstaller.exe` from the [latest release](https://github.com/kneco6/ruscord/releases/latest), run it and click **Install**. It needs no admin rights.
3. In Discord, open **Settings → Ruscord → Plugins** and turn on what you like.

Once installed, Ruscord stays in Discord however you open it, until you uninstall it. You only need the installer to put it in, update it, repair it or take it out.

To update, repair or remove Ruscord, run the installer again. It shows **Update** if it is newer than your Ruscord, and **Repair** if it is the same version. Your settings stay when you install, update or repair, and when you uninstall you are asked whether to keep them.

> [!WARNING]
> **Client mods are against Discord's rules.** Accounts can be banned for it, and nobody can promise that yours won't be. Don't use Ruscord on an account you can't afford to lose.

## 🐛 Something broken?

Everything should work. If something doesn't, report it in the [issues tab](https://github.com/kneco6/ruscord/issues). So far Ruscord has only been used on one PC, so every report helps.

🤖 Fixes are made with AI too, just like the rest of Ruscord. A clear report helps it find the bug, but there is no promise when or whether something gets fixed.

<a href="https://github.com/kneco6/ruscord/issues/new/choose"><img src=".github/assets/button-issues.svg" alt="Open an issue" height="32"></a>

## 💬 Questions

<details><summary><b>My antivirus blocks it. What now?</b></summary>

Don't turn your antivirus off. First check that you have the real file, then allow only Ruscord.

1. **Check the file.** Open PowerShell in your download folder and run the command below. The result must be the same as the SHA-256 on the [release page](https://github.com/kneco6/ruscord/releases/latest). If it isn't, delete the file.

   ```powershell
   Get-FileHash .\RuscordInstaller.exe
   ```

2. **"Windows protected your PC":** click **More info**, then **Run anyway**.
3. **Windows Security removed a file:** open **Virus & threat protection → Protection history**, choose the entry for Ruscord, and under **Actions** click **Restore** or **Allow**. Then run the installer again and click **Repair**, or **Install** if there is no Repair.
4. **Another antivirus:** restore the file from its quarantine and add an exception for `%LOCALAPPDATA%\Programs\Ruscord`.

**If Microsoft Defender keeps blocking it,** there is an optional script, `allow-in-defender.ps1`, on the release page. It makes Defender skip Ruscord's two files and nothing else, so only use it if the check in step 1 was right. It asks first and needs administrator rights. Open PowerShell in your download folder:

```powershell
powershell -ExecutionPolicy Bypass -File .\allow-in-defender.ps1
```

Add `-Undo` to take it back, also before you uninstall Ruscord.

Not sure? Then don't install it. All the code is here to read. If it was flagged, please tell us in the [issues tab](https://github.com/kneco6/ruscord/issues), with the name of the antivirus and of the warning.

</details>
<details><summary><b>Does it change Discord's files?</b></summary>

Not its programs. It starts Discord and loads itself into the running app. Discord's shortcuts lead to Ruscord while it is installed, and uninstalling puts them back.

There is one exception, a small file in which Discord counts starts that ended quickly. If you quit Discord normally after its window was there, or click Restart, Ruscord takes that start off the count, so Discord doesn't take it for a crash. In doubt it stays counted.

</details>
<details><summary><b>Discord opens the old app. Where is Ruscord?</b></summary>

Either Phoenix was turned off in Discord's settings, or Discord went back by itself after a few starts that ended quickly. Ruscord works only in the new app (Phoenix). To get it back, turn on Phoenix in Discord's settings and restart Discord.

</details>
<details><summary><b>What runs in the background?</b></summary>

One small program, `ruscord.exe`, from the moment you sign in to Windows. While Discord runs, it looks for updates. If something opens Discord past Ruscord, it closes that Discord in its first seconds and opens it again with Ruscord. It never closes a Discord that was already running. Windows lists it as "Ruscord" under startup apps, so leave it on there. Uninstalling removes it.

</details>
<details><summary><b>Can I open Discord without it for once?</b></summary>

Yes. Quit Discord and open "Discord (without Ruscord)" in the Start menu.

</details>
<details><summary><b>Does it send my data anywhere?</b></summary>

There is no Ruscord server. To look for updates, Ruscord asks GitHub, which sees your IP address, as with any website. It sends nothing about you or your plugins. A plugin that needs another website says so when you turn it on. It only starts with the next start of Discord, so you can still turn it off.

</details>
<details><summary><b>How does it update?</b></summary>

While Discord runs, Ruscord asks GitHub every few hours whether there is a newer version. If so, a small window says so, also when Discord itself is too new for the Ruscord you have. Nothing is downloaded until you click **Update**. After that, restart Discord to use it. Your settings stay, and new plugins come with it, turned off.

You can also look yourself: **Settings > Ruscord > About > Check for updates**. It shows the new version with a link to what changed, downloads it when you click **Update**, and restarts Discord for you.

It only accepts files that are signed with the keys of this project. If you click **Later**, it asks again after a later start of Discord.

The installer is not needed for that. If something is broken, you can still use it: download the new `RuscordInstaller.exe` from the [releases](https://github.com/kneco6/ruscord/releases), run it and click **Update** or **Repair**, whichever it shows.

</details>
<details><summary><b>Discord updated and a plugin is gone?</b></summary>

The new client changes often. If Ruscord doesn't recognise something in a new version, that part stays off until an update.

</details>
<details><summary><b>How do I build it myself?</b></summary>

You need Rust on Windows (the version is pinned in `rust-toolchain.toml`).

```powershell
cargo build --release -p ruscord-dll
cargo test --workspace
.\tools\package.ps1 -Out "$env:TEMP\ruscord" -Symbols "$env:TEMP\ruscord-symbols"
```

The finished installer is in the first folder.

</details>

## 💛 Thank you

Every idea here belongs to someone else. Without the years of work by the people behind [Vencord](https://github.com/Vendicated/Vencord) and [BetterDiscord](https://github.com/BetterDiscord/BetterDiscord), Ruscord would not exist. Go and give them a star.

<a href="https://github.com/Vendicated/Vencord"><img src=".github/assets/button-vencord.svg" alt="Vencord" height="32"></a> <a href="https://github.com/BetterDiscord/BetterDiscord"><img src=".github/assets/button-betterdiscord.svg" alt="BetterDiscord" height="32"></a>

<table align="center"><tr>
<td align="center"><a href="https://github.com/Vendicated"><img src="https://github.com/Vendicated.png?size=128" width="64" height="64" alt="V"><br><sub><b>V</b></sub></a></td>
<td align="center"><a href="https://github.com/zerebos"><img src="https://github.com/zerebos.png?size=128" width="64" height="64" alt="Zerebos"><br><sub><b>Zerebos</b></sub></a></td>
<td align="center"><a href="https://github.com/mwittrien"><img src="https://github.com/mwittrien.png?size=128" width="64" height="64" alt="DevilBro"><br><sub><b>DevilBro</b></sub></a></td>
<td align="center"><a href="https://github.com/programmer2514"><img src="https://github.com/programmer2514.png?size=128" width="64" height="64" alt="programmer2514"><br><sub><b>programmer2514</b></sub></a></td>
<td align="center"><a href="https://github.com/Strencher"><img src="https://github.com/Strencher.png?size=128" width="64" height="64" alt="Strencher"><br><sub><b>Strencher</b></sub></a></td>
<td align="center"><a href="https://github.com/iyu46"><img src="https://github.com/iyu46.png?size=128" width="64" height="64" alt="iris!"><br><sub><b>iris!</b></sub></a></td>
<td align="center"><a href="https://github.com/Knewest"><img src="https://github.com/Knewest.png?size=128" width="64" height="64" alt="Knew"><br><sub><b>Knew</b></sub></a></td>
</tr></table>

Everyone who made an original plugin is named in the [credits](CREDITS.md). They didn't make or approve Ruscord, so please don't ask them for help with it.

## 🔓 Open source and free

Ruscord is **completely open source and free to use**. No paid version, no locked features. **You can do whatever you want with it:** use it, take it apart, change it, copy parts of it, share it, or build your own mod from it. You don't have to ask.

There is one rule, and it comes from the license, [GPL-3.0-or-later](LICENSE), which Vencord uses too: if you pass on Ruscord or something built from it, it has to stay open source under the same license, with the credits kept.

Not affiliated with Discord, Vencord or BetterDiscord. Their names belong to their owners and are only used to say what Ruscord is for and what it builds on.
