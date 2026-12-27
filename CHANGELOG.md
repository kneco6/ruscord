# 📋 Changelog

What changed in each version of Ruscord. The files of each one are on the [releases page](https://github.com/kneco6/ruscord/releases).

## 1.1.0 (2026-12-27)

### ✨ New plugins

- **MusicControls:** a player above your user panel with cover, title, seek bar and buttons. It works with YouTube Music, Spotify and other players that show up in Windows' own media controls. No login needed.
- **GameActivityToggle:** a controller next to the microphone turns sharing your game activity on and off. A right click offers the same for Spotify.
- **ImageDetails:** a small line below pictures, GIFs and videos with name, dimensions and size. Click it to save a picture.

### 🧩 Your own plugins

- You can write plugins in Rust and put them into the plugins folder. [How to do that](docs/custom-plugins.md)
- Each one stays off until you turn it on and agree to its warning. If its file changes, it is paused until you turn it on again.

### 🎨 New Plugins page

- Cards in two equal columns.
- Search, and filters for enabled or disabled plugins and for tags.
- Buttons for Enable All, Disable All, Plugins Folder and Reload.

### 🔄 Updates

- **Settings → Ruscord → About** looks for new versions, shows what changed, and installs them without the installer.
- The installer says **Update** if it brings a newer version, and **Repair** if you have the same one. It also shows both versions.

### 🔧 Improved

- **ViewIcons** opens banners of people too: right-click a person and choose View Banner, or click the banner in their profile.

### 🐛 Known limits

- MusicControls has no volume slider, and shows shuffle and repeat only if the player allows them.
- ImageDetails can't show a size for GIFs from Tenor and Giphy.

## 0.1.0 (2026-12-23)

The first public version: 25 plugins for Discord Phoenix on Windows.
