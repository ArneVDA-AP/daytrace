# Privacy and data

Screenshots, the timeline database and logs stay in `%APPDATA%\dev.daytrace.app`. Screenshots are deleted after the retention period (7 days by default), and the logged model requests and responses lose their text then; timeline cards, the text descriptions of the screen (observations) and token counts are kept, and app and window names for a year.

## What is sent to the model

In the Detailed mode, a cloud provider gets up to 15 screenshots per batch with their times, at most 720 pixels high. A text request follows with screen descriptions and cards of the last 45 minutes (up to 2 hours around a long card), your categories and their descriptions, the output language and your prompt edits. The Lightweight mode sends screenshots one by one (up to 29), then similar text.

The Claude Code and Codex CLIs get up to 15 screenshots (at most 1080 pixels high) as temporary files, with earlier cards, your categories and the output language. When that request fails, Daytrace can use the two steps above with the same CLI, so it then also gets screen descriptions and your prompt edits.

Ollama and LM Studio get the same kind of content on your own PC; none of it leaves unless you set another server address or a cloud fallback provider.

No screenshot is taken while a private app is in front, and its window is painted over when visible behind another. For that time the model gets only the times and "private app (hidden by privacy settings; not captured)". The app's name stays in the local database, for Daytrace's own views. Time away is sent as time without input; a batch spent entirely away is not sent.

Recaps send cards; chat answers also send screen notes and app and window names (private apps only as minutes); neither sends screenshots. [AI tools](ai-tools.md) you connect can read activities, time per category, recaps and screen notes.

Daytrace does not add your name to analysis requests, but screenshots can show it and file paths sent to Claude Code usually contain your Windows user name. A screenshot of another app can show anything on screen. Cards and screen descriptions made by earlier versions can name a private app, as those versions told the model the name. Daytrace still sends that text: with analysis requests (up to 2 hours back), in chat answers and recaps, and to AI tools you connect. When you mark an app as private, what was recorded before keeps its name and window titles, and chat can send those.

The Agents section downloads AgentPlayback from npm on its first start and lets it fetch a price list from GitHub; its dashboard is served on 127.0.0.1 only and its data stays in the `agents` folder of the data folder. Daytrace serves the dashboard through a small proxy that answers only requests for 127.0.0.1 and refuses requests from other sites; while it runs, other accounts on the same PC can open it too. Links in it open in your browser.

App icons next to app names are read from the programs on your PC. Sites get a letter; with Settings → Appearance → "Look up site icons" on (off by default), Daytrace asks each website named on the timeline for its `https://<site>/favicon.ico` directly, without a third-party favicon service.

Every request is checked against a ceiling of 90k input tokens (Haiku bills 5× above 100k) and is not sent if it would exceed it. The Claude Code and Codex CLIs get the same check: when a batch's screenshots would not fit, fewer of them are sent, and when Daytrace asks the CLI to fix an answer it could not use, that request is not sent if it would go over the ceiling.

Once a day Daytrace asks GitHub whether a new version exists (Settings → Updates and about turns the check off); with "Install updates automatically" on, it also downloads the installer from GitHub. No timeline data is sent in either request.

Disk use of backups: Daytrace copies the database once a day and keeps the last 7 copies in the `backups` folder of the data folder. Each copy is as large as the database, so the 7 copies take about seven times the size of the database, next to the database itself. The database grows with the days recorded, and the backups grow with it. Settings → Storage shows the size of the database, the backups and the logs. One kind of copy is not in that count and is never deleted by Daytrace: `scripts/cleanup-duplicate-cards.py --apply` first writes a full copy of the database next to it, named `<database>.before-cleanup-<date>-<time>`. It holds the same timeline data (titles and summaries) as the database, so delete it yourself once you have checked the result.

The log, `daytrace.log`, is limited to three files of about 1 MB (`daytrace.log`, `daytrace.log.1` and `daytrace.log.2`); the oldest lines are dropped. It holds events and errors. Daytrace no longer writes a card title in a normal log line, but an error line can quote part of a model's answer or a card the model proposed (for example when a card is rejected), so look through the log before you send it to someone.

Known limit: Microsoft Store apps are reported under a shared host process, so they cannot be matched by the private-app list.

[← Back to the README](../README.md)
