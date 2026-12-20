# pdce

Performance Discord Chat Exporter: a replacement for DiscordChatExporter that also deletes your own Discord messages.

pdce is in early development. Both the CLI and desktop app can browse servers and direct messages, sync channels into a local archive, export messages as JSON, HTML, plain text, or CSV, and delete your own messages from Discord.

## Usage

```sh
export PDCE_TOKEN=...
pdce guilds
pdce channels <server id>
pdce dms
```

Pass `--bot` when the token belongs to a bot. Automating a user account is against Discord's terms of service and can get the account restricted.

### Desktop

Run `moon run desktop:dev` to open the app during development. It shares the CLI archive and honors `PDCE_DB`. You can enter a token for the current session or start the app with `PDCE_TOKEN` set.

1. Open **Sync** and choose **Servers**, **Direct messages**, or **Channel IDs**. Bot accounts can browse servers or enter IDs. Separate multiple IDs with spaces or commas.
2. When browsing servers, enable **Include threads and forum posts** before choosing a server to discover those conversations too. This option starts off to keep browsing fast. Search by name or ID and select the channels to sync. Filtering preserves earlier selections.
3. Sync fetches new messages by default. Choose **Fetch all history again** to refresh edits. The app lists any failed channels and selects successful ones for export.
4. In the archive, select channels, a format, and an attachment option. **Keep links** and **Include saved files** work offline. **Download missing files** contacts Discord for attachments in the export.
5. Optionally set **From** or **Through**. Both dates are inclusive, in local time or UTC. The message count updates before you export. Dates filter messages and attachment downloads during export. Sync still saves the full channel history.
6. Choose **Export** and pick a destination. Each export gets a new subfolder.

### Deleting from the desktop app

1. Select archived channels and choose **Delete**. Set the date range and an optional message limit. The limit applies across channels in selection order, oldest messages first within each channel. The archive count includes everyone's messages.
2. Choose **Review**. Check the account, message count, text and attachment names. This step leaves the deletion queue unchanged. Previews use the archived version, so sync with **Fetch all history again** first if you need recent edits. Download any attachments you want to keep before deleting.
3. Type the exact count and choose **Delete permanently**. pdce rechecks the account and queues only the reviewed messages. If the archive changed during review, start a fresh review. Deletion is permanent on Discord. The archive keeps its copies.

**Stop** lets requests already in progress finish. To resume, select the same channels and dates, enable **Only pending deletions**, and review again. This includes matching pending messages from the shared CLI queue. Completed deletions are skipped. Clear the checkbox to include failed messages and new matches. Messages available only in a Discord data package require the CLI.

### Choosing what to export or sync

`export` and `sync` take the same selectors, and they combine:

| Selector | Meaning |
| --- | --- |
| `<channel id>...` | These channels |
| `--guild <id>` | Every channel in a server; repeatable |
| `--dms` | Every direct message channel |
| `--all` | Every server and every direct message channel |

Server selections include threads and forum posts, archived ones too; pass `--no-threads` to leave them out. Giving a forum's ID selects its posts.

Channels the account has no permission to read are left out up front, with a count. Channels are fetched in parallel, 8 at a time by default; change it with `--parallel`. A channel that fails partway is reported and the rest continue.

### Export

```sh
pdce export <channel id> -o channel.json
pdce export <channel id> --after 2024-01-01 --before 2024-07-01T12:00:00Z > channel.json
pdce export --guild <server id> -o exports/
pdce export --all -o exports/
pdce export <channel id> --format html -o channel.html
pdce export <channel id> --format text -o channel.txt
pdce export --guild <server id> --format csv --utc -o exports/
```

One channel goes to standard output, or to the file given with `-o`. Several channels go to the directory given with `-o` (the current directory by default), one file each, named `<server> - <channel> [<id>].<extension>`. Threads and forum posts include the parent channel before the thread name.

Choose `json` (the default), `html`, `text`, or `csv` with `--format`. HTML, text, and CSV show times in the local time zone, or in UTC with `--utc`.

Times given to `--after` and `--before` without an offset are read in the local time zone. pdce writes each file to a unique temporary file in the destination directory and renames it when complete. If the export fails, pdce removes the partial file and preserves the previous export.

## Archive

The archive is an optional local SQLite database. By default `export` streams straight from Discord. Both `--archive` and `--download-media` sync messages to the local database first.

```sh
pdce sync --all
pdce export --guild <server id> --archive -o exports/
pdce export --all --offline -o exports/
```

- `sync` fetches only the messages newer than the last sync, and resumes where it stopped if interrupted. `--full` fetches whole channels again and refreshes stored messages.
- `export --archive` syncs first, then exports from the archive.
- `export --offline` exports what the archive already holds and needs no token.

Messages that are later edited or deleted on Discord keep their archived version until a `--full` sync, which refreshes edits but never removes anything.

### Attachments

Discord attachment URLs expire. Choose whether to save copies when you sync, later from the archive, or as part of an export. By default pdce keeps links and downloads no files.

| Command | Behavior |
| --- | --- |
| `pdce export <channel id> -f html --download-media -o chat.html` | Sync the channel, download missing attachments, and include local copies in the export. |
| `pdce sync <channel id> --media` | Sync and save attachments without exporting. |
| `pdce media <channel id>` | Download missing attachments from already archived messages without syncing. |
| `pdce export <channel id> --offline -f html --media -o chat.html` | Include saved files without making any requests. |
| `pdce export --all --archive -f html --media -o exports/` | Sync messages and include only previously saved files. |

`media` and `export --download-media` honor channel selectors, `--after`, and `--before` for attachment downloads. An archive sync still fetches all new messages in the selected channels. Both `--media` and `--download-media` on exports require `-o` and HTML, text, or CSV. JSON preserves the original Discord objects.

Downloads include attachments in forwarded messages. pdce uses a separate client without credentials for files from Discord's CDN. With a token, pdce can request an updated URL for an expired link by fetching just the affected message. Without a token, `pdce media` can still download valid links. Deleted files and inaccessible messages may be unrecoverable. Exports keep original links for missing files and report the count. Rerun the download to retry.

Files are stored by content in `archive.media` beside the database. Exports copy them into a separate `media/` directory beside the output, checking BLAKE3 hashes as they go. Move that directory with the exported files. Unrecognized file types use `.bin`. CLI exports in the same directory share the folder, so use a fresh directory before sharing a filtered export. There is no download size cap.

The database lives in the platform data directory (`~/Library/Application Support/pdce/archive.db` on macOS, `~/.local/share/pdce/archive.db` on Linux). Override it with `--db` or `PDCE_DB`.

## Deleting your messages

CLI deletion works from the archive in three steps. Nothing is deleted until the last one.

```sh
pdce sync --dms
pdce delete plan --dms --before 2023-01-01
pdce delete show --list
pdce delete apply --limit 5
pdce delete apply
```

- `plan` queues your own messages from the archived channels you select. It takes the same selectors as `export`, plus `--after` and `--before`. Only messages that have been synced can be found, unless you plan from a data package (below).
- `show` prints one line per channel: channel ID, then pending, deleted, already gone, and failed counts, then the name. `--list` prints every queued message with its time and text.
- `apply` asks you to type the message count, then deletes. `--limit` caps how many it deletes in one run; `--yes` skips the prompt.
- `clear` empties the queue without deleting anything.

### From a Discord data package

Syncing a channel fetches everyone's messages to find yours, which is slow for busy servers. Discord's data package lists your own messages directly, so planning from it is immediate and needs no sync. Request it in Discord under User Settings, Data & Privacy, Request all of my data; it arrives by email as `package.zip`.

```sh
pdce delete plan --package package.zip --all
pdce delete plan --package package.zip --dms --before 2023-01-01
pdce delete plan --package package.zip --guild <server id>
```

The zip file and an extracted folder both work, as do older packages that store messages as CSV. Planning from a package needs no token when the package includes your account details. Messages in servers you have left cannot be deleted; those channels stop at the first attempt and stay queued.

Each deletion is recorded as it happens, so an interrupted `apply` continues where it stopped. The archive keeps its copy of every deleted message. Deleted messages cannot be restored to Discord.

`apply` only acts on messages queued for the account the token belongs to. If a channel can no longer be reached, that channel stops and its messages stay queued.

## Formats

### JSON

An export is one compact JSON object:

| Field | Contents |
| --- | --- |
| `version` | Format version, currently `1` |
| `exported` | When the export started, RFC 3339 in UTC |
| `guild` | The server object as Discord returned it, or `null` for direct messages |
| `channel` | The channel object as Discord returned it |
| `messages` | Message objects as Discord returned them, oldest first |
| `count` | Number of messages |

JSON is the only format that preserves every field. It passes Discord's objects through unmodified.

### HTML

Each channel becomes a standalone page with light and dark themes, day headings, linked timestamps, and same-channel reply links. Reply links only work if the original message is also in the export. The page includes reactions, embeds, forwarded content, and system notices.

Common Discord formatting includes emphasis, underline, strikethrough, code, quotes, lists, headings, subtext, links, and spoilers. Hover over or focus a spoiler to reveal it. Parsing uses Comrak with Discord-specific handling. Some Markdown edge cases can differ from the Discord client.

The page contains no scripts. Remote attachments, stickers, and embed media appear as links. With `--media`, supported local images, audio, and video have inline previews.

### Text

A header naming the server, channel, topic, and export time, then one block per message:

```
[2024-01-02 15:04] Ada (edited)
see #general, @grace
[attachment] cat.png https://cdn.discordapp.com/...
[reactions] 👍 2
```

Attachments, embeds, stickers, forwarded messages, and reactions each get their own lines. Joins, pins, calls, and other system messages are written as a sentence.

### CSV

One row per message, with the columns `id`, `time`, `author_id`, `author`, `content`, `attachments`, and `reactions`. Times are RFC 3339 with an offset, `author` is the username, attachment links are separated by spaces, and reactions read `👍 2, :name: 1`.

### Mentions

In HTML, text, and CSV, user, role, and channel mentions are replaced by names (`@grace`, `@mods`, `#general`), custom emoji by `:name:`, and timestamps by the time they stand for. A mention that cannot be resolved is left as Discord stores it, such as `<#123>`; exports made from the archive only know the channels that have been synced. Text and CSV keep Markdown as written.

## Layout

| Path | Contents |
| --- | --- |
| `crates/core` | Core library shared by every interface |
| `crates/cli` | The `pdce` command-line binary |
| `apps/desktop` | Desktop frontend (Svelte 5, TypeScript) |
| `apps/desktop/src-tauri` | Desktop backend (Tauri 2) |

## Development

Tasks run through [moon](https://moonrepo.dev). Install [proto](https://moonrepo.dev/proto), then run `proto install` from the repository root to install the moon, Node.js and pnpm versions pinned in `.prototools`. Rust is pinned in `rust-toolchain.toml` and installed through rustup. The desktop app also needs the native build tools for Tauri 2.

The moon projects are `core`, `cli`, `tauri` (the desktop backend) and `desktop` (the Svelte frontend). Tests use temporary archives and need no Discord credentials.

| From the repository root | Purpose |
| --- | --- |
| `pnpm install` | Install frontend dependencies from the lockfile |
| `moon run desktop:dev` | Start the desktop app with live reload |
| `moon run :lint :test :typecheck desktop:build` | Run every check |
| `moon run :lint` | Check formatting and run Clippy or ESLint and Prettier |
| `moon run :test` | Test the Rust crates |
| `moon run desktop:typecheck` | Type-check the Svelte frontend |
| `moon run :format` | Format Rust and frontend sources |
| `cargo run --locked -p pdce-cli -- --help` | Run the CLI |

moon caches task results and skips tasks whose inputs are unchanged. Add `--affected` to run only projects touched by uncommitted changes. To verify a native desktop build without installing or launching it, run `pnpm --dir apps/desktop tauri build --debug --no-bundle -- --locked`.

For manual testing, set `PDCE_DB` to a disposable database outside the build directories. The CLI and desktop app otherwise use your regular archive. Leave `PDCE_TOKEN` unset for offline tests. The optional live CDN test runs separately with `cargo test --locked -p pdce-core media::tests::live -- --ignored --exact`.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
