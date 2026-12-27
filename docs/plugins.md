# Ruscord plugin list

What each plugin does, and what it can't do yet. The plugins are rebuilt after those of Vencord and BetterDiscord; see [CREDITS.md](../CREDITS.md).

**Rules**
- Every plugin is **off** until the person turns it on, also after an update that adds plugins.
- The Plugins page lists only plugins that work in Ruscord. A planned one is not shown.
- New and changed plugins come with a new version of Ruscord. There is no separate download for plugins yet.
- People can add plugins that others wrote, see [custom-plugins.md](custom-plugins.md). Ruscord does not check them, and says so before one is turned on.
- BetterDiscord and Vencord plugins are JavaScript for the old client. Phoenix has no JavaScript engine, so each one is written again in Rust. Their files are used only to see what a plugin does; no code is copied.

## State for Phoenix 2.0.101989 (2026-12-22)

"Built" means: on the Plugins page, and it starts in the real exe in the tests.

After most crashes of Discord the plugins stay off for the next start, and the log (`logs\ruscord.log`) says where it crashed: addresses and numbers only, no messages or names. If Discord ends itself after an error of its own, that is noticed only in the first minute, and not logged.

| Result | Plugins |
|---|---|
| **Built (28)** | NoTrack, BetterFormattingRedux, BetterFriendList, BiggerStreamPreview, CallTimer, CollapsibleUI, Experiments, GameActivityToggle, ImageDetails, ImageZoom, JumpToTop, MessageClickActions, MessageLogger, MusicControls, PermissionsViewer, PinDMs, PlatformIndicators, QuickMention, QuickReply, ReadAllNotificationsButton, RemovedConnectionAlerts, ReverseImageSearch, ServerInfo, SplitLargeMessages, UncompressedImages, ViewIcons, VolumeBooster, XSOverlay |
| **Already in Phoenix** | DirectFileDownload, VoiceDownload, CallAlert, IgnoreActivities (per game), BetterSearch, ExpressionManager (mostly), stepping through images; VoiceMessages exist but Discord hasn't enabled them for everyone |
| **Not possible now** | ShowHiddenChannels (the server no longer sends the names; Ruscord doesn't work around that), AddAttachments, GifProviderSwitcher, GifCaptioner, BetterYouTubeEmbeds (does not apply) |
| **Not built** | UnlockedAvatarZoom (how far the tool that cuts out your own new profile picture zooms: only its slider was found, not what cuts the picture); Translator (not needed); EmbedMoreImages (dropped for good, 2026-12-22: it loads pictures from other websites, which then see the person's IP address, and it was never proven that Discord's login stays out of those requests) |

### What the built plugins do

All are off at first.

| Plugin | What it does | Limits |
|---|---|---|
| BetterFormattingRedux | An arrow above the message box opens a toolbar that makes the selected text bold, a spoiler, superscript, small caps and more; the letter styles are also in the right-click menu | A few letters have no such form |
| BetterFriendList | Columns to sort friends by name, status or date, a clock at each friend whose tooltip has the date of the friendship, favorites and hidden friends (right-click) | Favorites and Hidden stand in the title line behind the columns, not among the tabs; no icons of shared servers, because Discord loads those one friend at a time |
| BiggerStreamPreview | "View stream preview" in the menu of a person who streams opens the preview large | Only after Discord has shown the small one, at most 10 minutes ago; a still picture that can be out of date |
| CallTimer | How long you have been in the call, on its own line below the channel's name at the bottom left | Starts at zero after switching channels or a restart |
| CollapsibleUI | Buttons at the top of a channel, Alt+S and Alt+C hide the server list and the channel list; at the edge of the window the pointer opens a hidden one for a moment; the user panel keeps its width and floats over the page at the bottom left, and the message box starts to the right of it | While a list is hidden, the buttons of a call and other notices above your name show only while the pointer is on the panel; on pages without a message box the panel covers the corner; the buttons are only in channels; for members and profiles Discord has its own buttons |
| Experiments | Shows Discord's hidden Experiments page | Only to look at, and only while NoTrack is on |
| GameActivityToggle | A controller before the microphone at the bottom left turns "Share my activity" of Discord's settings off and on for all your devices; while it is off, the controller is red and crossed out. A right click offers "Share Spotify Activity", with exactly one connection to Spotify. Option: the older icon | The menu opens at the mouse, not above the button; long names in the panel are cut off earlier, as in the original |
| ImageDetails | A small grey line below every picture, GIF and video with its name, dimensions and size; a click saves a picture, and opens another file in the browser | The size only for uploaded files; nothing is loaded to find out more; pictures on other websites can't be clicked; a hidden picture has no name; other files have no line, as their card shows name and size |
| ImageZoom | Hold the left button on an opened picture for a round lens; the wheel zooms, Shift and the wheel change its size. Discord's own zoom goes up to 10 times | No lens in videos, no "Nearest Neighbour"; at the picture's edge the lens stays full instead of empty, and it is never larger than the enlarged picture; the picture's menu has "Square Lens" as a checkbox and values to choose from, the sliders are in the plugin's window. A click beside the picture closes it, also for icons and banners. Small pictures get bigger, not sharper |
| JumpToTop | A button with an arrow at the top of a channel goes to its first message | |
| MessageClickActions | A double-click on a message edits your own, or replies to someone else's | Not on links or pictures. No Backspace+click to delete |
| MessageLogger | Deleted messages stay, in red; edited ones show their earlier texts above; the message menu shows all versions in a window; that or a button in the message bar clears them | Only messages that were already loaded; nothing is saved; bots are left out by default |
| MusicControls | A player above the user panel: cover, title, artist, a bar to seek, and buttons, for YouTube Music, Spotify and others | Vencord's SpotifyControls, but for all that Windows' own media controls know; so no links, no menu and no volume. A button is only there if the player allows it. Browsers are off by default |
| NoTrack | Stops most of the usage events Discord sends by itself | |
| PermissionsViewer | "View Permissions" in the menu of a server, a channel, or a person in a server: a window with what each role allows, or what a channel's own rules allow and deny | A person's rights are those of the server, without the rules of single channels |
| PinDMs | Own categories with names and colours in the DM list; there are none until you make one. New one: "Add Category" in the right-click menu of a conversation (Pin DMs), of a category, or behind the three dots that show with the mouse on "Direct Messages"; the last two make an empty one. Pin DMs is in every right-click menu of a person, also in a server or the list of friends, and behind the three dots of a profile, and moves a conversation from one category to another; without a conversation yet, it says to send a message first. A click anywhere on a category's line opens or closes it; right-click it to change it. Options: the order of the pinned ones, and whether "Direct Messages" itself can be closed | An own colour is typed as a hex value. Saved only on this PC (`dm-categories.json`) |
| PlatformIndicators | Devices someone is online with, in the colour of the status there: next to names in the member list, the chat, the friends list and direct messages, and before the badges of a profile; with tooltips. Options: each of the places, colour of the phone | Not for bots; no icon in place of the status dot (BetterDiscord's version has that) |
| QuickMention | An @ button in the bar at a message writes a mention of its author in the text box | Sends nothing by itself |
| QuickReply | Ctrl+Up and Ctrl+Down choose the message to reply to, with Shift your own message to edit; the chat scrolls to it | Only messages that are already loaded |
| ReadAllNotificationsButton | "Read All" below the Discord button in the server list marks all servers as read, with one click | Direct messages stay unread; can't be undone |
| RemovedConnectionAlerts | Friends and servers that are gone, and when, in a window: with a button in the title bar, and by itself when it happens | Can't tell who ended it |
| ReverseImageSearch | "Search Image" in the menu of a picture, opened or in the chat: Google, Yandex, SauceNAO, IQDB, Bing, TinEye, ImgOps, or all of them | The sites' icons come from DuckDuckGo, as in the original, the first time the list opens after Discord starts; until they are there, their places stay empty. The site has to be able to open the picture's address; Discord's addresses run out after a while |
| ServerInfo | "Server Info" in a server's menu: a window with its owner, age, boosts and more, and which friends, blocked and ignored people are in it | Not when you joined; only people Discord has already loaded |
| SplitLargeMessages | Sends a message that is too long as up to five; the character counter's tooltip says how many | Stops if a part is not accepted; the rest stays in the text box |
| UncompressedImages | Pictures in the chat in full size | Not very large ones or GIFs; needs more memory and data |
| ViewIcons | Opens profile pictures, server icons and banners in full size, from the menu of a person or server. A click on the picture in a small profile opens the full one, and there the next click the picture; both are Discord's own. A click on the banner in a profile opens that. In the large view a right click gives Discord's menu with Copy, Save and the links | In a server the menu shows the picture the person has there. Discord has a person's banner only in a loaded profile: if it was not open yet, "View Banner" opens the profile first, and it is missing only once the profile showed that there is none. A banner that somebody has only in one server is offered after their profile was opened there |
| VolumeBooster | The volume of people and streams goes up to 500 % | Stays at 200 % while Spatial Audio is on; the part above 200 % is saved only on this PC (`volume-boost.json`) |
| XSOverlay | Discord's Windows notifications in VR | Only while XSOverlay runs on this PC |

## The suggested plugins

19 plugins, plus `0BDFDB`, which is only a helper library.

### Already on my list (6)

| Suggested | On my list as |
|---|---|
| APlatformIndicators | PlatformIndicators |
| DoubleClickToEdit | MessageClickActions |
| GameActivityToggle | GameActivityToggle |
| MessageLoggerV2 | MessageLogger |
| PinDMs | PinDMs |
| ReadAllNotificationsButton | ReadAllNotificationsButton |

### Partly on my list (3)

| Suggested | Already covered by | What it adds |
|---|---|---|
| BetterVolume | VolumeBooster | Type an exact volume number |
| ImageUtilities | ImageZoom, ReverseImageSearch, ViewIcons, DirectFileDownload | Gallery (step through images), image details, resizing, blur in NSFW channels |
| MessageUtilities | MessageClickActions, QuickReply | Own click and key combinations for delete, edit, pin and more |

### New (10)

| Plugin | What it does | Effort | Note |
|---|---|---|---|
| QuickMention | Mention button in the message menu | small | |
| SplitLargeMessages | Sends a long message as several | small | Limit the number of parts, so it can't look like spam |
| BetterFormattingRedux | More text formatting, with a toolbar | medium | Formatting first, toolbar later |
| RemovedConnectionAlerts | Shows which friends and servers are gone | medium | Keeps a local list only |
| EmbedMoreImages | Shows images from links Discord doesn't preview | medium | Not built, see above |
| UncompressedImages | Shows the original instead of the compressed image | medium | Check first whether Phoenix compresses previews the same way |
| BetterFriendList | Sorting, counts and extra tabs on the Friends page | large | |
| Translator | Translates messages, incoming and outgoing | large | Sends message text to a translation service |
| GifCaptioner | Adds a caption to a GIF | large | Needs its own editor and GIF encoder |
| CollapsibleUI | Collapse and resize parts of Discord | very large | Touches nearly every screen; likely to break often |

**Internet access (decided 2026-12-21):** plugins may use the internet, as Discord itself does, but only while they are switched on. There is no permanent warning on the page. A plugin that contacts anyone other than Discord says so at the moment the person turns it on. It only starts with the next start of Discord, so there is time to turn it off again:
- ReverseImageSearch: "When you open "Search Image", the icons of the sites are loaded from DuckDuckGo (icons.duckduckgo.com). It sees your IP address, but nothing about the picture. When you click a site (Google, Yandex, SauceNAO, IQDB, Bing, TinEye or ImgOps), it gets the address of the picture and can open it. "All" gives it to all of them."

### Only settings, no plugin file

The folder also has settings for plugins whose code isn't there: BetterAnimations, CallTimeCounter (= CallTimer), ChannelsPreview, ChannelTabs, DoNotTrack (= NoTrack), FavoriteMedia, HideDisabledEmojis, InAppNotifications, NotificationSounds, PingNotification, ShowBadgesInChat, StickerSnatcher, Timezones. They are not on the list unless asked for.

## The original order (39 left)

- [ ] **First (needs no new screens):** MessageClickActions, ReadAllNotificationsButton, ViewIcons, NoTrack, ShowHiddenChannels, QuickReply, JumpToTop, VolumeBooster (+ exact number), DirectFileDownload, VoiceDownload, IgnoreActivities, UnlockedAvatarZoom, Experiments, XSOverlay, SplitLargeMessages
- [ ] **Then (small additions to a screen):** GameActivityToggle, CallTimer, PlatformIndicators, PermissionsViewer, ServerInfo, ReverseImageSearch, ExpressionManager, MessageLogger, BetterSearch, GifProviderSwitcher, ImageZoom (+ gallery and details), BiggerStreamPreview, QuickMention, BetterFormattingRedux, RemovedConnectionAlerts, UncompressedImages, call alert
- [ ] **Last (large, break easily):** PinDMs, AddAttachments, VoiceMessages, BetterYouTubeEmbeds, BetterFriendList, GifCaptioner, CollapsibleUI

MessageUtilities' extra combinations become options of MessageClickActions. ShowHiddenChannels may not be possible any more, if Discord's servers no longer send hidden channels.
