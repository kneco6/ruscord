# Releasing Ruscord

For the person who holds the release keys. All commands are for PowerShell.

Installed copies of Ruscord only accept files that were signed with one of two keys. Nobody else can make updates for them, not even somebody who gets into the GitHub account. That is why the keys matter more than anything else here.

There are two kinds of releases, with separate version numbers:

| Kind | Tag on GitHub | What people see |
|---|---|---|
| Ruscord itself | `v1.2.3` | A pop-up, or the About page in the settings. It installs only after a click on Update |
| The plugin pack | `plugins-v1.2.3` | Nothing yet. See below |

**The plugin pack is not in use yet.** All plugins are inside `ruscord.dll`, so new and changed ones come with a new version of Ruscord. The release tool can sign a pack already, but no version of Ruscord looks for one. Don't release one before that is built.

Source and releases are in the same public repository, `kneco6/ruscord`. Only make a GitHub release from a tag of the two kinds above. Ruscord would ignore any other, but people would see it on the releases page and think it is a version.

## Once: make the two keys

You need `openssl`. It comes with Git for Windows. There are two ways to keep the keys:

- **Locked files.** Each key is a file that opens only with its passphrase. This is the way described here.
- **USB sticks.** Each key is an ordinary file on a stick of its own. See "The other way: USB sticks" below.

1. Think of two long passphrases, a different one for each key. Five or more random words with dashes between them are good. Use only the letters a to z, digits and dashes. Nobody can open a key without its passphrase, and nobody can help if you forget it.
2. Build the release tool, once, in the folder of this repository:

   ```powershell
   cargo build --release -p ruscord-update
   ```

3. Make the two keys. Each command asks for the new passphrase twice. Nothing is shown while you type:

   <!-- make -->
   ```powershell
   mkdir "$HOME\ruscord-keys" -Force | Out-Null
   .\target\release\ruscord-release.exe new --key "$HOME\ruscord-keys\ruscord-key.pem"
   .\target\release\ruscord-release.exe new --key "$HOME\ruscord-keys\ruscord-spare.pem"
   ```

   The tool lets `openssl` do the work (AES-256, and scrypt against guessing). An unlocked key is never written to the disk. A key that is there already is never replaced.

4. Show the public half of each key. It asks for the passphrase again. The public halves are not secret:

   <!-- show -->
   ```powershell
   .\target\release\ruscord-release.exe public --key "$HOME\ruscord-keys\ruscord-key.pem"
   .\target\release\ruscord-release.exe public --key "$HOME\ruscord-keys\ruscord-spare.pem"
   ```

5. Put the two lines into `RELEASE_KEYS` in `crates\ruscord-update\src\keys.rs` and build again. The real keys of Ruscord are in there already, so this step is for a new key or for a fork.

A Ruscord built with zeros in place of the keys works, but never looks for updates. The test builds before 0.1.0 were like that: whoever has one runs the installer of a release once and clicks Repair.

### Where to keep them

- Copy the two locked files to two separate places. A locked file may lie in a cloud folder or on a server. An unlocked one never.
- Never keep a passphrase beside its file: not in the same folder, cloud account or server. A password manager with another sign-in, or paper, is good. Best keep the two passphrases apart as well, so that nobody finds both keys at once.
- Test a copy before you rely on it: download it again and show its public half, as in step 4. It must be the same as before.
- **Never** put a key, also not a locked one, in a repository, a chat, an e-mail or a screenshot.
- The spare is only for the day when something happens to the first key.

The release tool refuses a key that is in the release folder or in a git repository. It never shows or copies a key.

If the computer goes off while a key is made, a file with the ending `.first` or `.new` can be left beside it. Both are locked too, and you may delete them.

If you ever have a key but not this tool, `openssl` alone opens it. This asks for the passphrase and shows the public half in another form:

<!-- plain openssl -->
```powershell
$openssl = "C:\Program Files\Git\mingw64\bin\openssl.exe"
& $openssl pkey -in "$HOME\ruscord-keys\ruscord-key.pem" -pubout
```

### From a script

`--passphrase-stdin` takes the passphrase from another program instead of asking. Never write a passphrase into a command: the command would stay in the history, and other programs can see it. Here it is in `$p`:

```powershell
$p | .\target\release\ruscord-release.exe public --key "$HOME\ruscord-keys\ruscord-key.pem" --passphrase-stdin
```

It is the same for `sign`, and for making a key at `$key`:

<!-- make from a script -->
```powershell
$p | .\target\release\ruscord-release.exe new --key $key --passphrase-stdin
```

The tool leaves out line ends and the invisible sign that PowerShell may put before the text, so it is the same passphrase as the one typed by hand. When you call `openssl` yourself, that sign can become part of the passphrase. The tool takes no `?` this way, because PowerShell writes one in place of a letter that it can't pass on.

### The other way: USB sticks

1. Plug in two USB sticks, one for each key. In this example they are `E:` and `F:`.
2. Make the keys. They are not locked: whoever has the stick has the key.

   ```powershell
   $openssl = "C:\Program Files\Git\mingw64\bin\openssl.exe"
   & $openssl genpkey -algorithm ed25519 -out E:\ruscord-key.pem
   & $openssl genpkey -algorithm ed25519 -out F:\ruscord-spare.pem
   ```

3. Go on with step 4 above, with these two files. The tool then asks for no passphrase.

Keep them like this:

- The first key: on its stick, unplugged except while you sign.
- The spare: on its stick, in another place, best in another building. You only need it if something happens to the first one.
- **Never** in a repository, a chat, an e-mail, a screenshot, or a cloud folder such as OneDrive or Google Drive. Windows often syncs Desktop and Documents to OneDrive, so don't put a key there either.
- Sticks break. A second copy of each key on another stick, kept with the same care, is a good idea.
- Never open a key file while you share your screen.

## If a key is lost or stolen

**First key lost (no copy left, or the passphrase forgotten):** nothing is in danger. Sign the next release with the spare. That release should also bring a new key: make one, and put the spare and the new one into `keys.rs`.

**First key stolen, or you are not sure:** be quick. A locked file that somebody copied is stolen too: the passphrase only gives you more time. Whoever has the key and also gets into the GitHub account can run programs on the PC of everybody who uses Ruscord.

1. Secure the GitHub account (below), and look for releases that you did not make. Delete those.
2. Make a new key. Put the spare and the new one into `keys.rs`, so that the stolen one is gone.
3. Release Ruscord at once, signed with the spare.
4. Tell people to update. Until they do, their copy still trusts the stolen key.
5. Once there are plugin packs: sign the newest again with the spare too, under a new version. After the update, a pack signed with the stolen key is no longer used.

**Spare lost or stolen:** the same, but sign with the first key.

**Both lost:** installed copies can never be updated again. Everybody has to download the installer anew, with new keys in it.

If neither new key is one the old copies know, but you sign with an old one, the tool asks for `--new-keys`. If you keep one of the two each time, as above, you don't need it.

## A release, step by step

This example is Ruscord 1.3.0, after 1.2.0.

1. Raise the version in the `Cargo.toml` of each program that is part of it. It must be the same as in step 4, or people are offered the same update again and again.
2. In the folder of this repository, run the tests and build the signing tool:

   ```powershell
   cargo build --release -p ruscord-dll
   cargo test --workspace
   cargo build --release -p ruscord-update
   ```

3. Build the files into a new folder. They get no debug info and no paths of this PC, and the script stops if it still finds your user or computer name in one. `LICENSE`, `CREDITS.md` and the optional `allow-in-defender.ps1` go with them. Everything in it becomes part of the release:

   ```powershell
   $out = "$env:TEMP\ruscord-1.3.0"
   .\tools\package.ps1 -Out $out -Symbols "$env:USERPROFILE\ruscord-symbols\1.3.0"
   ```

   The debug info goes to the other folder. Keep it: with it, an address from a crash of exactly this build can be turned into a line of code. Never upload it, because it holds paths of this PC.

   `RuscordInstaller.exe` holds copies of the other two, exactly those in the folder. If you change one of them, build all of them again.

   Install from this folder on your own PC and try it before you go on.

4. Sign. A locked key asks for its passphrase, for a key on a stick plug that in first. `--after` is the newest version released so far, or `0.0.0` for the very first one:

   ```powershell
   .\target\release\ruscord-release.exe sign $out --channel ruscord --version 1.3.0 --after 1.2.0 --key "$HOME\ruscord-keys\ruscord-key.pem"
   ```

   Unplug the stick, if you used one. If you change a file now, you have to sign again.

5. On GitHub, open the releases page of `kneco6/ruscord` and choose "Draft a new release". Use the tag that the tool named (`v1.3.0`), on the commit that you built from, write what's new, put the SHA-256 of the installer below it, and upload **all** files of the folder, also `manifest.json` and `manifest.json.sig`. Publish only when all uploads are done.

   This prints the line for the text. The README tells people to compare it, because an antivirus may warn about the installer:

   ```powershell
   "SHA-256 of RuscordInstaller.exe: " + (Get-FileHash "$out\RuscordInstaller.exe").Hash
   ```

6. Start Discord on your own PC, with the version before this one installed. The pop-up should offer the new version, but maybe not at once, see below.

Later, when Ruscord can use a plugin pack: the folder holds `ruscord-plugins.dll`, and the command gets the interface version it was built for:

```powershell
.\target\release\ruscord-release.exe sign $out --channel plugins --version 1.5.0 --after 1.4.0 --interface 1 --key "$HOME\ruscord-keys\ruscord-key.pem"
```

### When installed copies look

The program in the background (`ruscord.exe keep`) asks GitHub for the list of releases while a Discord runs, with Ruscord in it or without, but only if the last look was six hours ago, or one hour if that one failed. Without a running Discord it never looks. So people with a Discord that their Ruscord doesn't know yet, or for which it is off after a crash, are offered the version that helps. A look that fails, for example because the repository is private, there is no connection or GitHub has had too many requests, shows nothing. It is one line in `logs\ruscord.log`.

An offer that gets the answer "Later" comes again after the next start of Discord, six hours later at the earliest. The installed version is never offered, only a higher one, and none that is downloaded already and waits for the next start.

To see an offer at once on your own PC: quit Discord, open `%LOCALAPPDATA%\Ruscord\update\ruscord\state.json` in the Editor, set the number behind `next_look` to 0, and start Discord.

### Version numbers

- Three numbers, each below 10000, always higher than the last one.
- The first number may only grow by one: after 1.x comes 2.x, not 3.0. The tool says if a version would be refused.
- Keep the last release of every first number online. Somebody who still has 1.x goes to the newest 2.x first, and to 3.x after that.

### If a release is bad

Make a new one with a higher version. Deleting the bad one only stops new downloads: whoever has it keeps it until something newer comes. If a new version makes Discord crash in its first minute, Ruscord goes back to the one before by itself.

## What the signature does not protect

**The first download.** Somebody who downloads `RuscordInstaller.exe` for the first time has no Ruscord yet that could check it. If a stranger replaces that file on GitHub, new people get the stranger's program. Nothing in Ruscord can prevent that, only a well protected GitHub account can. It helps to link to the release page from one well-known place only, and to tell people never to take the installer from anywhere else.

**The text of a release.** "What's new" opens a page on GitHub. A stranger in the account could write there "please download this instead".

## Protect the GitHub account

1. Turn on two-factor sign-in: GitHub → Settings → Password and authentication. Use a passkey, a security key or an authenticator app rather than SMS. Keep the recovery codes on paper.
2. Use a password for GitHub that you use nowhere else.
3. In the repository, look at Settings → Collaborators. Everybody with write access can replace files of a release. Best is nobody but you.
4. Look at your access tokens (Settings → Developer settings) and delete what you don't need. A token for other work should not be able to write to this repository.
5. Turn off Actions in the repository (Settings → Actions). Nothing needs them, and they could change releases. A pull request from a stranger could otherwise bring some along.
6. If the repo settings offer immutable releases, turn that on: files of a published release can then no longer be replaced.
7. Now and then, look at the releases page. Every release there should be one of yours.
