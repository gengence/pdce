# pdce

Performance Discord Chat Exporter: a replacement for DiscordChatExporter that also deletes your own Discord messages.

pdce is in early development. Both the CLI and desktop app can browse servers and direct messages, sync channels, import Discord data packages into a local archive, export messages as JSON, HTML, plain text, or CSV, and delete your own messages from Discord.

## Homebrew on Apple silicon

The CLI uses the [`gengence/tap` Homebrew tap](https://github.com/gengence/homebrew-tap). Once the first formula is published, install it on an Apple silicon Mac with

```sh
brew install gengence/tap/pdce
pdce --version
```

To run the CLI from this checkout, use `cargo run --locked -p pdce-cli -- --help`.

## Usage

```sh
export PDCE_TOKEN=...
pdce guilds
pdce channels <server id>
pdce dms
```

Pass `--bot` when the token belongs to a bot. For live bot operations, `--all` selects servers only.

### Desktop

Run `moon run desktop:dev` to open the app during development. It shares the CLI archive and honors `PDCE_DB`. You can enter a token for the current session or start the app with `PDCE_TOKEN` set.

1. Open **Sync** and choose **Servers**, **Direct messages**, or **Channel IDs**. Bot accounts can browse servers or enter IDs. Separate multiple IDs with spaces or commas.
2. When browsing servers, enable **Include threads and forum posts** before choosing a server to discover those conversations too. This option starts off to keep browsing fast. Search by name or ID and select the channels to sync. Filtering preserves earlier selections.
3. Sync fetches new messages by default. Choose **Fetch all history again** to refresh edits. The app lists any failed channels and selects successful ones for export.
4. In the archive, select channels, a format, and an attachment option. **Keep links** and **Include saved files** work offline. **Download missing files** contacts Discord for attachments in the export.
5. Optionally set **From** or **Through**. Both dates are inclusive, in local time or UTC. The message count updates before you export. Dates filter messages and attachment downloads during export. Sync still saves the full channel history.
6. Choose **Export** and pick a destination. Each export gets a new subfolder.

### Import your messages offline

Choose **Import data package** in the sidebar, then **Choose ZIP** or **Choose folder**. Leave the account ID blank if the package includes your account details. Import shows the number of messages checked. **Cancel import** rolls back the current import. Once import finishes, the app selects the imported channels.

Use the book button beside a channel to browse archived messages offline. Search text or page through the history, newest first, 50 messages at a time. The date range and UTC setting apply to the browser. Channel filtering keeps earlier selections. **Select results** includes all matching channels, even those behind **Show more**.

Export works offline with **Keep links** or **Include saved files**. To inspect your own messages without contacting Discord, choose **Delete** and then **Preview offline**.

In the CLI, use the same archive for import and export.

```sh
pdce import package.zip
pdce export --offline --all -f html -o exports/
```

Use `pdce import <folder> --account <id>` for a package missing its account details. A supplied ID must match any ID in the package. Import accepts JSON and older CSV transcripts. Individual uncompressed package files are limited to 256 MiB.

A package contains your own messages and attachment links. Import keeps existing records, including richer copies from live sync, and leaves the sync cursor untouched. If reading a transcript fails, the entire import rolls back. Import never queues deletions. A later sync can add other people's messages. For channels synced in the past, use a full sync to refresh older records.

### Deleting from the desktop app

1. Select archived channels and choose **Delete**. Set the date range and an optional message limit. The limit applies across channels in selection order, oldest messages first within each channel. The archive count includes everyone's messages.
2. Enter your token or set `PDCE_TOKEN`, then choose **Review**. Check the account, message count, text and attachment names. This step leaves the deletion queue unchanged. Previews use the archived version, so sync with **Fetch all history again** first if you need recent edits. Download any attachments you want to keep before deleting.
3. Type the exact count and choose **Delete**. pdce rechecks the account and queues only the reviewed messages. If the archive changed during review, start a fresh review. Deletion is permanent on Discord. The archive keeps its copies.

**Stop** lets requests already in progress finish. To resume, select the same channels and dates, enable **Only pending deletions**, and review again. This includes matching pending messages from the shared CLI queue. Completed deletions are skipped. Clear the checkbox to include failed messages and new matches.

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

Times given to `--after` and `--before` without an offset are read in the local time zone. pdce writes each file to a unique temporary file in the destination directory and renames it when complete. If writing a file fails, pdce removes its partial file and preserves the previous version. The CLI rejects output paths that conflict with the selected archive, its SQLite support files, or its media directory. A missing channel in a multi-channel offline export returns a nonzero exit status. Files for successful channels remain available.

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

Downloads include attachments in forwarded messages. pdce uses a separate client without credentials for files from Discord's CDN. With a token, pdce can request an updated URL for an expired link by fetching just the affected message. Without a token, `pdce media` can still download valid links. Deleted files and inaccessible messages may be unrecoverable. Exports keep original links for missing files and report the count. Rerun the download to retry. pdce checks the contents of saved files and attempts to replace corrupt copies when the source is still available.

Files are stored by content in `archive.media` beside the database. Exports copy them into a separate `media/` directory beside the output, checking BLAKE3 hashes as they go. Move that directory with the exported files. Unrecognized file types use `.bin`. CLI exports in the same directory share the folder, so use a fresh directory before sharing a filtered export. There is no download size cap.

The database lives in the platform data directory (`~/Library/Application Support/pdce/archive.db` on macOS, `~/.local/share/pdce/archive.db` on Linux). Override it with `--db` or `PDCE_DB`.

Use a separate database for each account. An archive becomes bound to an account on its first sync, import, or saved deletion plan. Older archives retain existing contents, including any previously mixed accounts. Back them up before upgrading. Choose a new database for a clean start. The desktop sidebar shows the bound account ID. Offline exports can still read the entire selected archive without a token.

## Deleting your messages

CLI deletion works from the archive in three steps. Nothing is deleted until the last one.

```sh
pdce sync --dms
pdce delete plan --dms --before 2023-01-01
pdce delete show
pdce delete show --plan 1 --list
pdce delete apply --plan 1 --limit 5
pdce delete apply --plan 1
```

Replace `1` with the ID printed by `plan`. Each new plan contains only newly queued messages and matching retries. Messages already pending stay in their previous plans. If planning fails, no part of the new plan is saved.

- `plan` uses the channel and date selectors from `export`. Planning from an archive with a known owner works offline.
- `show` prints the plan ID, channel ID, pending, deleted, already gone and failed counts, then the channel name. Add `--list` for pending message IDs, times and previews. Plan `0` contains entries from older versions.
- `apply --plan <id>` asks you to type the count. `--limit` caps the run and `--yes` skips the prompt. Before each deletion pdce checks the live message ID, channel and author against the signed-in account. An ownership mismatch stops that channel.
- `clear --plan <id>` removes pending and failed entries from that plan without deleting messages from Discord.

### From a Discord data package

Syncing a channel fetches everyone's messages to find yours, which is slow for busy servers. Discord's data package lists your own messages directly, so planning from it is immediate and needs no sync. See [Discord's data package guide](https://support.discord.com/hc/en-us/articles/360004957991-Your-Discord-Data-Package) to request a copy. Direct package planning only saves deletion entries. Use `import` first if you also want an archive.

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

JSON passes live Discord objects through unmodified. Imported package messages are converted to the same structure and marked with `pdce_source` set to `package`. Fields absent from the package may be unavailable.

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

CSV prefixes formula-like text with an apostrophe to reduce spreadsheet formula interpretation. Use JSON for unchanged content.

### Mentions

In HTML, text, and CSV, user, role, and channel mentions are replaced by names (`@grace`, `@mods`, `#general`), custom emoji by `:name:`, and timestamps by the time they stand for. A mention that cannot be resolved is left as Discord stores it, such as `<#123>`; exports made from the archive only know the channels that have been synced. Text and CSV keep Markdown as written.

## Layout

| Path | Contents |
| --- | --- |
| `crates/core` | Core library shared by every interface |
| `crates/cli` | The `pdce` command-line binary |
| `apps/desktop` | Desktop frontend (Svelte 5, TypeScript) |
| `apps/desktop/src-tauri` | Desktop backend (Tauri 2) |
| `packaging/homebrew/pdce.rb.in` | CLI formula template for `gengence/tap` |
| `scripts` | Native packaging, smoke tests and release candidate assembly |

## Development

Tasks run through [moon](https://moonrepo.dev). Install [proto](https://moonrepo.dev/proto), then run `proto install` from the repository root to install the moon, Node.js and pnpm versions pinned in `.prototools`. Rust is pinned in `rust-toolchain.toml` and installed through rustup. The desktop app also needs the [native prerequisites for Tauri 2](https://v2.tauri.app/start/prerequisites/). Windows package verification uses 7-Zip on PATH.

The moon projects are `core`, `cli`, `tauri` (the desktop backend), `desktop` (the Svelte frontend) and `root` (repository scripts and packaging). Tests use temporary archives and need no Discord credentials.

| From the repository root | Purpose |
| --- | --- |
| `pnpm install --frozen-lockfile` | Install frontend and script dependencies from the lockfile |
| `moon run desktop:dev` | Start the desktop app with live reload |
| `moon run :lint :test :typecheck desktop:build` | Run the Rust, frontend and script checks |
| `moon run :lint` | Check formatting and run Clippy or ESLint and Prettier |
| `moon run :test` | Test the Rust crates and packaging scripts |
| `moon run desktop:typecheck` | Type-check the Svelte frontend |
| `moon run root:lint` | Lint and check formatting for repository scripts |
| `moon run root:format` | Format repository scripts |
| `moon run root:test` | Check version alignment, download verification and candidate assembly in a Git checkout |
| `moon run root:package` | Build and test the native CLI and desktop packages on the current platform |
| `pnpm run dist cli` | Build, package and smoke-test only the native CLI |
| `pnpm run dist desktop` | Build and verify only the native desktop bundle |
| `moon run :format` | Format Rust, frontend and script sources |
| `cargo run --locked -p pdce-cli -- --help` | Run the CLI |

moon skips cached tasks whose inputs are unchanged. Packaging and its tests always run when selected because they produce fresh artifacts or inspect the current Git revision. Add `--affected` to run only projects touched by uncommitted changes. To verify a native desktop build without installing or launching it, run `pnpm --dir apps/desktop tauri build --debug --no-bundle -- --locked`.

For manual testing, set `PDCE_DB` to a disposable database outside the build directories. The CLI and desktop app otherwise use your regular archive. Leave `PDCE_TOKEN` unset for offline tests. The optional live CDN test runs separately with `cargo test --locked -p pdce-core media::tests::live -- --ignored --exact`.

### Testing release builds

The CLI and desktop app share one workspace version. Choose which packages to distribute for each version. A component can skip versions. For example, a desktop fix can ship as 0.2.1 while CLI users stay on 0.2.0. Use a new version for the next release from a different commit. Choose `both` for changes to shared behavior or the archive schema, and test compatibility with the previous release of each app.

| CD selection | Example tag | Local build | Candidate downloads |
| --- | --- | --- | --- |
| `both` (default) | `v0.2.1` | `pnpm run dist` | Three CLI archives and three desktop bundles |
| `cli` | `cli-v0.2.1` | `pnpm run dist cli` | Three CLI archives |
| `desktop` | `desktop-v0.2.1` | `pnpm run dist desktop` | Three desktop bundles |

The [CI workflow](.github/workflows/CI.yml) packages both applications on branch pushes, pull requests, merge queue checks and other tag pushes. The [CD workflow](.github/workflows/CD.yml) handles tags starting with `v`, `cli-v` or `desktop-v` and [manual runs](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow). It calls CI at the same commit. A release tag must match the workspace version exactly. A manual run against a release tag must select the same component as the tag.

Both workflows use read-only repository access and run without signing credentials or Discord tokens. Neither publishes a GitHub Release.

Validation checks the version pins, formatting, frontend, packaging tests and dependency policies. Run `pnpm audit --audit-level high` and [`cargo deny --locked check`](https://embarkstudios.github.io/cargo-deny/) locally to reproduce the dependency checks. Update the pnpm pin in both `.prototools` and `package.json` together, then refresh `pnpm-lock.yaml`. CI reads the Node.js pin from `.prototools` and rustup reads `rust-toolchain.toml`.

Every selection runs the same workspace checks. After validation, each native job runs Clippy and the Rust tests, builds only the selected release binaries with the lockfiles, verifies the packages and writes `SHA256SUMS` for those files.

When the selection includes the CLI, the smoke test runs the extracted executable against a disposable archive. It checks that the CSV import adds 5,000 messages and that reimporting them from JSON recognizes all 5,000 as already archived. It also verifies an offline export and checks deletion plans from the archive and package. It never applies a plan. Test an existing CLI directly with `node scripts/smoke.mjs target/release/pdce 1000000`.

| Runner | CLI | Desktop |
| --- | --- | --- |
| Ubuntu 24.04 x64 | tar.gz | Debian package |
| Ubuntu 26.04 x64 | Tested, not uploaded | Tested, not uploaded |
| macOS 15 arm64 | Tested, not uploaded | Tested, not uploaded |
| macOS 26 arm64 | tar.gz | zipped app |
| macOS 27 arm64 | Tested, not uploaded | Tested, not uploaded |
| Windows Server 2025 x64 | ZIP | NSIS installer |

CI pins runner versions so we can test OS upgrades before using them for release builds. The Ubuntu 26.04, macOS 15 and macOS 27 jobs run the same checks and packaging, but release candidates use the Ubuntu 24.04 and macOS 26 builds. GitHub's runner label for macOS 27 is `xcode-27`. We build the Debian package on Ubuntu 24.04 because [building on a newer distribution can raise the minimum glibc version](https://v2.tauri.app/distribute/debian/#limitations). Test the package on Ubuntu 24.04 before assuming compatibility with other Linux distributions.

Local builds print a fresh directory under `target/dist/`. CI retains each platform artifact for seven days. The `unsigned` label means there is no verified publisher. The macOS test app has an ad hoc signature so its bundle integrity can be checked on Apple silicon. It has no Developer ID or notarization.

For a cross-compiled CLI archive, build the release binary for `x86_64-unknown-linux-musl` or `x86_64-pc-windows-gnu` first, then run `node scripts/package.mjs <target>`. Packaging the Windows target on Linux requires `zip` and `unzip`. This checks the executable format, architecture and archive contents. It cannot confirm the CLI version or behavior without running the binary on its target platform. CD only accepts the native CI packages.

### Checking a release candidate

1. Keep the workspace version in `Cargo.toml` and the version in `apps/desktop/package.json` aligned. Tauri inherits the Cargo version. Refresh the lockfiles after version changes.
2. Once the workflow is on the default branch, open **Actions → CD → Run workflow** and select the revision and component. Enable the million-message test when including the CLI. The optional public check contacts only the Discord gateway discovery endpoint and CDN without authentication. Account operations use a local simulation. Pushing one of the release tags above also starts CD with the default test options.
3. Download `pdce-<component>-<version>-<commit>-candidate` from the CD run. CD verifies the selected packages and their checksums on all three platforms before assembly. The candidate includes the downloads listed above, the source archive from the same commit, `REVISION` and `SHA256SUMS`. It expires after 14 days.
4. Compare `REVISION` with the intended commit in the workflow run. In the extracted directory run `shasum -a 256 -c SHA256SUMS` on macOS or `sha256sum -c SHA256SUMS` on Linux. On Windows compare `Get-FileHash -Algorithm SHA256` results with the manifest. A checksum detects changed files but cannot authenticate their publisher.
5. Test launch, import, search, export and offline deletion preview on each target OS with a disposable archive. If a check fails, discard the candidate and run the workflow again from the corrected revision.

### Releasing the CLI on Homebrew

CD renders the [formula template](packaging/homebrew/pdce.rb.in) for stable `cli-vX.Y.Z` and `vX.Y.Z` tags. Branch builds, prerelease tags and desktop-only releases omit the formula. The separate [`gengence/tap` repository](https://github.com/gengence/homebrew-tap) tests the formula and publishes Apple silicon bottles. This repository needs no write access to the tap.

1. [Verify the candidate](#checking-a-release-candidate), including `Formula/pdce.rb` and `pdce-X.Y.Z-source.tar.gz` in `SHA256SUMS`.
2. Attach that exact source archive to a draft GitHub Release for the same tag in `gengence/pdce`. GitHub's automatic source archives have different checksums. Add any other final downloads, publish the release and verify that the formula URL is public and its download matches the formula's SHA-256.
3. Open a pull request against `main` in [`gengence/tap`](https://github.com/gengence/homebrew-tap) with the candidate's `Formula/pdce.rb` at the same path. Review the diff and wait for **brew test-bot** to pass.
4. Leave the pull request open and follow the [tap's publication instructions](https://github.com/gengence/homebrew-tap#maintaining-the-formula). Run **brew pr-pull** in the tap with the pull request number and reviewed head SHA to publish the bottles and update the formula.
5. On a clean Apple silicon Mac, run `brew install gengence/tap/pdce`, confirm Homebrew pours a compatible bottle, then run `brew test gengence/tap/pdce` and `pdce --version`.

When a compatible bottle is unavailable, Homebrew builds the CLI from source using locked Rust dependencies. The Apple silicon linker supplies an ad hoc signature. This distribution path needs no Apple Developer ID or notarization.

See Homebrew's [tap maintenance guide](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap) and [Rust formula conventions](https://docs.brew.sh/Language-Specific-Formulae#rust).

### Preparing signed public downloads

Keep signing credentials in a protected release environment or the signing machine's credential store. Never add them to a pull request workflow, a data package or the repository. Build from the reviewed commit in a clean checkout. The test packaging command disables publisher signing and labels every download unsigned.

1. **macOS** — Enroll in the Apple Developer Program and create a Developer ID Application certificate with its private key. Set up notarization with an App Store Connect API key or an Apple ID, team ID and app-specific password. Sign and notarize each selected binary. For desktop releases, staple the app ticket. Verify on a clean Mac. See [Tauri's macOS signing guide](https://v2.tauri.app/distribute/sign/macos/) and [Apple's notarization tools](https://developer.apple.com/documentation/technotes/tn3147-migrating-to-the-latest-notarization-tool).
2. **Windows** — Choose a trusted code-signing certificate or [Azure Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart) if eligible. Complete identity verification. Sign and timestamp each selected executable before bundling. For desktop releases, also sign and verify the installer. See [Tauri's Windows signing guide](https://v2.tauri.app/distribute/sign/windows/).
3. **Linux** — For direct downloads, distribute the selected CLI tarball or tested Debian package, or both. If you offer an APT repository, configure its signing key separately.

Generate fresh checksums from the final signed downloads, verify them and provide the matching source code with the release. Keep the previous signed downloads and checksums available. If a release fails after distribution, withdraw the affected downloads and point users to the last verified version. Back up the database and media before reverting. Use a compatible backup if the archive format changed.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
