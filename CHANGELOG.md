# Changelog

Each release has a `## <version>` section. When a version is tagged, rename "Unreleased" to its
number: the release workflow uses that section as the GitHub release notes, and Daytrace shows it
in "What's new" after an update (from GitHub, or from this file when GitHub can't be reached).

## Unreleased

### Fixed
- "Add to Claude Desktop" (Settings → AI tools) writes the settings file that the installed Claude Desktop reads. The Microsoft Store build of Claude Desktop now keeps its data in `%LOCALAPPDATA%\Claude-Data`; Daytrace 1.0.0 still wrote the file in the folder that build had left, and reported success while Claude Desktop never loaded the entry. Daytrace now skips a folder Claude Desktop has moved away from, names every file it wrote, and shows the first one under the Claude Desktop row. The row offers Add again while one of these files has no Daytrace entry. When it finds no Claude Desktop folder it says where it looked. The row says "Connected" only when every file Claude Desktop can read has the entry. A file that Daytrace can't read stays as it is, and Daytrace says so; 1.0.0 replaced it without a backup. The page also says when the Daytrace plugin is installed in Claude Code, where the plugin or the Claude Code button is enough, not both.
- "Add to Claude Desktop" no longer replaces a Claude Desktop settings file that it can't read, for example one saved as UTF-16 by Windows PowerShell. Daytrace 1.0.0 took such a file for a missing one and overwrote it without a backup.

## 1.0.0

Daytrace is an automatic timeline of your workday, for Windows. It takes a screenshot every few seconds, lets a vision model describe what you did every 15 minutes, and builds a timeline you can review, search and ask questions about. This is the first published release; the entries below are the changes since 0.3.0, which was not published as a release.

### New
- Claude Code session cards (Settings → AI tools, off by default): with the start-card plugin for Claude Code, each finished session card (the outcome a session worked toward, its check and its grade) shows on the timeline card that covers the time the session finished, in the day's summary, and in `get_timeline` and `get_activity_detail`. When the plugin saved a drawing of a card, the timeline shows the card as the session showed it. Sessions that ran in a temporary folder are counted, not shown. Daytrace only reads the plugin's folder; `docs/ai-tools.md` has the details.
- `get_time_breakdown`, `get_weekly`, `list_days` and the CLI's JSON output report `active_minutes` next to `tracked_minutes`: tracked time without the Idle category.

### Fixed
- Running a newer setup by hand while Claude Code or Claude Desktop is open also replaces `daytrace-mcp.exe`. Before, the setup could not write that file while an AI tool kept it running, and the new Daytrace could be left with the old `daytrace-mcp`. Updates that Daytrace installs by itself already did this.
- A `settings.json` that is not saved as UTF-8 (Windows PowerShell can do that) is no longer replaced by the default settings at a start, which lost your categories, private apps and provider. Daytrace keeps a copy as `settings.json.bad` and opens the setup.
- When `settings.json` can't be read at a start (a typo in a hand edit, a file damaged by a power cut), Daytrace no longer deletes the screenshots older than 7 days. It opens the setup as before, with "keep screenshots" at 365 days until you choose a number again. A `settings.json` saved with a byte order mark (by Notepad or PowerShell) now loads as it is.
- Analyzing a long card again while the provider can't be reached no longer replaces the whole card with a 15-minute "Processing failed" card. Only the last 15 minutes, the part that was analyzed again, show the failure; the time before it stays.
- Leaving the PC, or an analysis that fails, no longer removes the timeline card before it. A card often reaches a few seconds into the next 15 minutes; when those became "Idle" or "Processing failed", the whole card before them, up to an hour or more, disappeared from the timeline. Now only the shared seconds go to the new card.
- Chat with a Claude 5.5 model: a long question no longer fails with HTTP 400 after Daytrace removed older tool results or messages to keep the request small. It now also removes the model's signed thinking blocks, which are only valid for the unchanged conversation.
- Claude Opus 5.5 and Sonnet 5.5 with "Model reasoning" set to Off: each request now has settings the model accepts. Before, Daytrace first sent a request that the model rejected; in the chat that happened in every round. Claude Haiku 4.5 and Sonnet 4.5 no longer get the effort setting they do not know.
- When Claude declines a request, the error says so and the request is not repeated right away. Before, the timeline reported unreadable JSON and tried up to three times in a row, and the chat could show a half-written answer as if it was complete. The timeline can still try a failed part of the day again later, as it does after other failures.
- "Test connection" leaves room for the model's thinking, so a working model that thinks first is not reported as cut off.
- `daytrace.log` has a size limit: it rotates at 1 MB and keeps three files (`daytrace.log`, `.1`, `.2`) instead of growing without end. One log line no longer writes a card title.
- Time totals in the AI tools (`get_time_breakdown`, `get_weekly`, `list_days`, the CLI) count only the part of a card inside the range asked for and count overlapping time once. Before, a card that began the day before was counted in full, so a day could add up to more than 24 hours.
- The timeline no longer stores a card twice, or over its neighbour, when the model repeats a card from before the 45-minute window: a day could add up to more than 24 hours, with the same Idle range on two or three cards. `scripts/cleanup-duplicate-cards.py` cleans up cards stored before this fix (dry run by default).
- The name of a private app is no longer sent to the model. The model gets only the times and "private app (hidden by privacy settings; not captured)".
- `delete_activity` in the AI tools takes two calls: the first shows the activity and deletes nothing, the second deletes it with the confirmation token.

### Documented
- `docs/privacy.md` says how much disk the 7 daily backups use (about seven times the size of the database) and how the log is limited.
- `docs/privacy.md` says what is sent to the model, per kind of provider.

### Known limits
- Daytrace runs on 64-bit Windows 10 and 11 only.
- The installer is not code-signed, so Windows shows "Windows protected your PC". Choose **More info**, then **Run anyway**.
- This release has no signed update file. An earlier build does not install it by itself: it shows a notification that opens the release page, and you download and run the installer yourself.
- Microsoft Store apps can't be matched by the private-app list, because they are reported under a shared host process.

## 0.3.0

### New in the window
- A Daytrace app icon (the trace mark from the rail) instead of the default Tauri icon, on the window, taskbar, tray and installer.
- A new design: a rail with the sections and the recorder status, Pause and Resume in the rail, light, dark and Windows Contrast themes, and Ctrl+K to jump to a section, a setting or a day ("monday", "12 oct").
- Timeline: a strip of the whole day with the time you were idle or not recording, a Week view with the seven days side by side, and a review mode that plays each unrated card so you can rate it with 1, 2 or 3.
- Edit a card's title and category or delete it, rate it as focused, neutral or distracted, and leave feedback on how it was written. Your edits stay when Daytrace rewrites the cards around them.
- Reprocess a card or a whole day. These requests go out directly, also with the Batch API on, so they finish in minutes (at the regular price).
- A timelapse of each card's screenshots, and a month calendar to pick a day.
- App and site icons next to the names on cards, in Daily and in Weekly. Site icons are only looked up when you turn that on.
- Daily: a standup recap of the day (done, next, blockers), with a model of its own if you want, time per category, an activity grid and distractions. The recap can be written by itself each morning and saved as Markdown to a folder you pick, for example to read it on your phone.
- Weekly: charts of the week, a focus heat map by hour, and "Save as PNG…" on the charts and heat maps.
- Goals: a focus target and a distraction limit per day, and a checklist that Daytrace checks against what you did. Once a day, the first time you use the window on a new day, Daytrace shows how yesterday went and asks for today's targets; it starts after 3 days with recording, and Settings → Notifications turns it off.
- Each category can count as focus, as distraction or as neither; Daily, Weekly and Goals follow that choice. Their percentages of the day are shares of active time (recorded time without idle time); Idle shows its time without a share.
- Chat: ask about your days. Answers cite the cards they come from and can show a chart; a memory of your preferences, which you can edit, carries over between conversations. Chat also runs through the Claude Code CLI and the Codex CLI (Codex 0.122 or newer), with Daytrace's read tools only.
- Agents: start AgentPlayback to see your Claude Code and Codex sessions of the day, with their cost at API prices. It needs Node.js 20 or newer, runs on this PC and stays loaded while you switch sections; its links open in your browser.
- First-run setup, "What's new" after an update, a dot on Daily (and on the taskbar button) when a new recap is ready.

### Models
- Claude Code CLI and Codex CLI as providers: they use your Claude or ChatGPT subscription.
- A fallback provider takes over when the main one fails, and cards say which model wrote them.
- The title and summary instructions of the prompts can be edited in Settings.
- When analysis fails, the rail and a banner say why in plain words (a refused key, no credits, a usage limit, a signed-out CLI, a busy server) with the fix as a button.

### AI tools
- `daytrace-mcp` gives Claude Code, Claude Desktop and other MCP clients read access to your timeline, and works as a command line (`daytrace-mcp cli today`). The installer puts it on your PATH.
- One-click setup for Claude Code, Claude Desktop, Codex, Cursor and VS Code in Settings → AI tools, and a Claude Code plugin with skills for a standup, a weekly review and questions about your day.
- "Allow edits" (off by default) lets these tools rename, recategorize and delete activities, add, change and remove categories, and set day goals, through the running app; every change is logged.

### Recording and the PC
- Pause for 15, 30 or 60 minutes, until tomorrow or until you resume, also from the tray, from a script (`daytrace.exe --pause 30`, `--resume`) or with `daytrace://pause?minutes=30` links. Links can only pause.
- Pick private apps from the ones you used. The tray icon shows whether Daytrace is recording, paused or failing.
- After 15 idle minutes the window goes back to today (days start at 4 AM, as before).
- Notifications when the daily recap is ready, once when the first cards after setup are ready, and for problems that need you; each kind can be turned off.
- Updates install by themselves while the PC is idle or locked, and Daytrace starts again in the tray. Turn this off in Settings → Updates and about to get a notification instead.
- Daily database backups with recovery, a storage panel with a size limit, and "Copy debug info" (API keys, your user folder and window titles left out).
- Screenshots are still deleted after the retention period, but the text descriptions of the screen and the token counts are kept, so chat and recaps can use older days.

### Fixed
- `daytrace-mcp cli` says "1 activity" and "1 match".
- Keyboard shortcuts work on every keyboard layout (Ctrl+1 on Belgian AZERTY).
- Menus no longer hide the rest of the window from screen readers while they are open.
- Requests through the Claude Code and Codex CLIs stay under the 90k input-token ceiling too, with fewer screenshots when needed.

### Security
- A `daytrace://pause` link can't end a longer pause that is on, and it no longer starts Daytrace: when Daytrace is not running, it quits at once.
- The AgentPlayback dashboard sits behind a proxy that checks the Host and Origin of each request, and npm can't read folders above Daytrace's data folder.
- An AI tool that reads its reply slowly no longer misses it.
- Updates move `daytrace-mcp.exe` aside under a new name each time, and the uninstaller removes the leftovers.
- Category names and descriptions from AI tools have a length limit, and the AI tools' edit log is trimmed.
- A settings change made outside the window (by an AI tool, for example) is no longer overwritten by a save from the window.

## 0.2.1

- Low reasoning effort by default for Claude models (fewer billed output tokens).
- Capture follows the monitor of the active window.
- Each card's log is built from all observations in its own span; the model sees the full span of the cards it rewrites (up to 2 hours).
- A card in the Idle category is titled Idle.

## 0.2.0

- Idle guard: after 2 minutes without keyboard or mouse input, and with no video or call keeping the display on, no screenshots are stored.
- Optional Message Batches API for Claude (50% cheaper; cards arrive minutes later).
- Every request is checked against a ceiling of 90k input tokens.
- Cheaper card prompts, and batches wait for an API key instead of failing.
- Faster frame scaling and a lighter window that is closed to the tray.
