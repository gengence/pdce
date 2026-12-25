<script lang="ts">
  import Delete from "./Delete.svelte";
  import Sync from "./Sync.svelte";
  import Import from "./Import.svelte";
  import Messages from "./Messages.svelte";
  import BookOpen from "@lucide/svelte/icons/book-open";
  import { U32_MAX, filter, tally, type Entry, type Selection } from "./shared";
  import { onMount } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { Channel, invoke } from "@tauri-apps/api/core";
  import { ModeWatcher } from "mode-watcher";
  import RefreshCw from "@lucide/svelte/icons/refresh-cw";
  import { Button } from "$lib/components/ui/button";
  import { Checkbox } from "$lib/components/ui/checkbox";
  import * as Empty from "$lib/components/ui/empty";
  import * as Field from "$lib/components/ui/field";
  import { Input } from "$lib/components/ui/input";
  import { ScrollArea } from "$lib/components/ui/scroll-area";
  import * as Select from "$lib/components/ui/select";
  import { Spinner } from "$lib/components/ui/spinner";
  import * as Tabs from "$lib/components/ui/tabs";

  type Report = {
    folder: string;
    messages: number;
    missing: number;
    warning: string | null;
  };
  const formats = [
    ["html", "HTML"],
    ["json", "JSON"],
    ["text", "TXT"],
    ["csv", "CSV"],
  ] as const;
  const choices = [
    ["links", "Keep links"],
    ["saved", "Include saved files"],
    ["download", "Download missing files"],
  ] as const;
  type Format = (typeof formats)[number][0];
  type Media = (typeof choices)[number][0];
  let entries = $state<Entry[]>([]);
  let reading = $state<Entry | null>(null);
  let visible = $state(100);
  let importing = $state(false);
  let stopping = $state(false);
  let owner = $state<string | null>(null);
  let selected = $state<string[]>([]);
  let search = $state("");
  let deleting = $state(false);
  let limit = $state("");
  let pending = $state(false);
  const badLimit = $derived(
    Boolean(limit) && (!/^[1-9]\d*$/.test(limit) || Number(limit) > U32_MAX),
  );
  let format = $state<Format>("json");
  let media = $state<Media>("links");
  let utc = $state(false);
  let token = $state("");
  let bot = $state(false);
  let from = $state("");
  let through = $state("");
  let matches = $state<number | null>(null);
  let dateError = $state("");
  let notice = $state("");
  let failures = $state<string[]>([]);
  let status = $state("Loading archive…");
  let error = $state("");
  let report = $state<Report | null>(null);
  const dates = $derived({ from: from || null, through: through || null, utc });
  const filtered = $derived(Boolean(from || through));
  const shown = $derived(filter(entries, search));
  const ids = $derived(new Set(selected));
  const hidden = $derived(
    selected.length -
      shown.slice(0, visible).filter((entry) => ids.has(entry.id)).length,
  );
  const all = $derived(shown.length > 0 && shown.every((e) => ids.has(e.id)));
  const count = $derived(
    entries.reduce((n, e) => n + (ids.has(e.id) ? e.messages : 0), 0),
  );
  const busy = $derived(Boolean(status));
  const downloading = $derived(format !== "json" && media === "download");

  const total = $derived(filtered ? matches : count);
  const invalid = $derived(Boolean(from && through && from > through));

  $effect(() => {
    const range = dates;
    const channels = [...selected];
    matches = null;
    dateError = "";
    if (!filtered || !channels.length || invalid) return;
    let current = true;
    const timer = setTimeout(() => {
      void invoke<number>("matching", { channels, dates: range })
        .then((value) => {
          if (current) matches = value;
        })
        .catch((reason: unknown) => {
          if (current) dateError = String(reason);
        });
    }, 120);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  });

  function toggle() {
    const next = new SvelteSet(selected);
    for (const entry of shown) {
      if (all) next.delete(entry.id);
      else next.add(entry.id);
    }
    selected = [...next];
  }

  let active: Channel<string> | null = null;

  function progress() {
    const updates = new Channel<string>();
    active = updates;
    updates.onmessage = (value) => {
      if (active === updates) status = value;
    };
    return updates;
  }

  async function run(label: string, action: () => Promise<void>) {
    status = label;
    notice = "";
    failures = [];
    error = "";
    report = null;
    try {
      await action();
    } catch (reason) {
      error = String(reason);
    } finally {
      active = null;
      status = "";
    }
  }

  async function load() {
    const library = await invoke<{ entries: Entry[]; owner: string | null }>(
      "library",
    );
    entries = library.entries;
    owner = library.owner;
    const available = new Set(entries.map((entry) => entry.id));
    selected = selected.filter((id) => available.has(id));
  }

  async function cancelImport() {
    stopping = true;
    try {
      await invoke("cancel_import");
    } catch (reason) {
      error = String(reason);
      stopping = false;
    }
  }

  function importPackage(folder: boolean, account: string | null) {
    void run("Choose a data package…", async () => {
      importing = true;
      stopping = false;
      const result = await invoke<{
        channels: string[];
        author: string;
        messages: number;
        existing: number;
      } | null>("import_package", {
        folder,
        owner: account,
        progress: progress(),
      }).finally(() => {
        importing = false;
      });
      if (!result) {
        if (stopping) notice = "Import cancelled. The archive is unchanged.";
        return;
      }
      await load();
      selected = result.channels;
      search = "";
      notice =
        "Imported " +
        tally(result.messages, "message") +
        " for account " +
        result.author +
        " · " +
        result.existing.toLocaleString() +
        " already archived";
    });
  }

  function sync(selection: Selection, full: boolean) {
    void run("Connecting to Discord…", async () => {
      const result = await invoke<{
        channels: string[];
        failed: string[];
        messages: number;
      }>("sync_channels", {
        selection,
        full,
        progress: progress(),
      }).finally(load);
      selected = [...new Set([...selected, ...result.channels])];
      search = "";
      notice =
        "Synced " +
        tally(result.messages, "message") +
        " in " +
        tally(result.channels.length, "channel");
      failures = result.failed;
    });
  }

  function mode(value: string) {
    if ((value === "delete") === deleting) return;
    deleting = value === "delete";
    error = "";
    notice = "";
    report = null;
  }

  function save() {
    void run("Choose a folder", async () => {
      report = await invoke<Report | null>("export_channels", {
        request: {
          channels: selected,
          format,
          dates,
          media: format === "json" ? "links" : media,
          account: { token: downloading ? token : "", bot },
        },
        progress: progress(),
      });
    });
  }

  onMount(() => {
    void run("Loading archive…", load);
  });
</script>

{#snippet credentials()}
  <Field.Field>
    <Field.Label for="token">Token</Field.Label>
    <Input
      id="token"
      type="password"
      bind:value={token}
      autocomplete="off"
      disabled={busy}
    />
  </Field.Field>
  <Field.Field orientation="horizontal">
    <Checkbox id="bot" bind:checked={bot} disabled={busy} />
    <Field.Label for="bot">Bot</Field.Label>
  </Field.Field>
{/snippet}

<ModeWatcher />

{#if reading}
  <Messages entry={reading} {dates} close={() => (reading = null)} />
{/if}

<div class="grid h-dvh grid-cols-[clamp(220px,28vw,320px)_minmax(0,1fr)]">
  <aside
    class="flex min-h-0 flex-col border-r bg-sidebar text-sidebar-foreground"
  >
    <header class="flex h-14 shrink-0 items-center gap-2 border-b px-3">
      <span class="font-semibold">pdce</span>
      <Button
        variant="ghost"
        size="icon-sm"
        class="ml-auto"
        aria-label="Reload archive"
        title="Reload archive"
        disabled={busy}
        onclick={() => run("Loading archive…", load)}
      >
        <RefreshCw />
      </Button>
      <Sync {busy} {credentials} account={{ token, bot }} {sync} />
    </header>
    <div class="flex flex-col gap-2 p-3 pb-1">
      <Import {busy} {importPackage} />
      {#if owner}
        <p class="truncate text-xs text-muted-foreground" title={owner}>
          Account {owner}
        </p>
      {/if}
      <Input
        type="search"
        placeholder="Filter channels"
        aria-label="Filter channels"
        bind:value={search}
        oninput={() => (visible = 100)}
      />
      <div class="flex items-center justify-between text-sm">
        <span class="text-muted-foreground">
          {shown.length}
          {search ? "matches" : "archived"}
        </span>
        <Button
          variant="ghost"
          size="xs"
          disabled={busy || !shown.length}
          onclick={toggle}
        >
          {all ? "Clear" : "Select"}
          {search ? "results" : "all"}
        </Button>
      </div>
      {#if hidden > 0}
        <div
          class="flex flex-wrap items-center justify-between gap-1 text-xs text-muted-foreground"
        >
          <span>{hidden.toLocaleString()} selected outside this list</span>
          <Button
            variant="ghost"
            size="xs"
            disabled={busy}
            onclick={() => (selected = [])}
          >
            Clear all
          </Button>
        </div>
      {/if}
    </div>
    <ScrollArea class="min-h-0 flex-1">
      <div class="flex flex-col px-1.5 pb-3">
        {#each shown.slice(0, visible) as entry (entry.id)}
          <div class="flex items-center">
            <label
              class="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 rounded-md px-1.5 py-1.5 text-sm hover:bg-sidebar-accent has-data-checked:bg-sidebar-accent has-disabled:cursor-default"
              title={entry.label + " · " + entry.id}
            >
              <Checkbox
                checked={ids.has(entry.id)}
                onCheckedChange={(value) => {
                  selected = value
                    ? [...selected, entry.id]
                    : selected.filter((id) => id !== entry.id);
                }}
                disabled={busy}
              />
              <span class="min-w-0 flex-1 truncate">{entry.label}</span>
              <span class="text-xs text-muted-foreground tabular-nums">
                {entry.messages.toLocaleString()}
              </span>
            </label>
            <Button
              variant="ghost"
              size="icon-sm"
              title="Browse archived messages"
              aria-label={"Browse messages in " + entry.label}
              disabled={busy || invalid || !entry.messages}
              onclick={() => (reading = entry)}
            >
              <BookOpen />
            </Button>
          </div>
        {:else}
          {#if !busy}
            <Empty.Root class="p-4">
              <Empty.Header>
                <Empty.Title class="text-sm">
                  {entries.length ? "No matches" : "No channels"}
                </Empty.Title>
                {#if !entries.length}
                  <Empty.Description>
                    Import a package or sync channels to add them.
                  </Empty.Description>
                {/if}
              </Empty.Header>
            </Empty.Root>
          {/if}
        {/each}
        {#if shown.length > visible}
          <Button variant="ghost" size="sm" onclick={() => (visible += 100)}>
            Show more ({shown.length - visible} left)
          </Button>
        {/if}
      </div>
    </ScrollArea>
  </aside>

  <main class="flex min-h-0 flex-col">
    <header class="flex h-14 shrink-0 items-center gap-4 border-b px-6">
      <Tabs.Root value={deleting ? "delete" : "export"} onValueChange={mode}>
        <Tabs.List>
          <Tabs.Trigger value="export" disabled={busy}>Export</Tabs.Trigger>
          <Tabs.Trigger value="delete" disabled={busy}>Delete</Tabs.Trigger>
        </Tabs.List>
      </Tabs.Root>
      <p class="ml-auto truncate text-sm text-muted-foreground">
        {selected.length
          ? tally(selected.length, "channel") +
            " · " +
            (total === null
              ? invalid || dateError
                ? "invalid dates"
                : "counting…"
              : tally(total, "message"))
          : "No channels selected"}
      </p>
    </header>
    <fieldset class="min-h-0 min-w-0 flex-1 overflow-auto p-6" disabled={busy}>
      <div class="max-w-md">
        <Field.Group>
          {#if deleting}
            {@render credentials()}
          {:else}
            <Field.Field>
              <Field.Label for="format">Format</Field.Label>
              <Select.Root
                type="single"
                value={format}
                onValueChange={(value) => (format = value as Format)}
              >
                <Select.Trigger id="format" class="w-full">
                  {formats.find(([value]) => value === format)?.[1]}
                </Select.Trigger>
                <Select.Content>
                  {#each formats as [value, title] (value)}
                    <Select.Item {value} label={title} />
                  {/each}
                </Select.Content>
              </Select.Root>
            </Field.Field>
            {#if format !== "json"}
              <Field.Field>
                <Field.Label for="media">Attachments</Field.Label>
                <Select.Root
                  type="single"
                  value={media}
                  onValueChange={(value) => (media = value as Media)}
                >
                  <Select.Trigger id="media" class="w-full">
                    {choices.find(([value]) => value === media)?.[1]}
                  </Select.Trigger>
                  <Select.Content>
                    {#each choices as [value, title] (value)}
                      <Select.Item {value} label={title} />
                    {/each}
                  </Select.Content>
                </Select.Root>
              </Field.Field>
              {#if downloading}{@render credentials()}{/if}
            {/if}
          {/if}
          <Field.Field data-invalid={invalid || Boolean(dateError)}>
            <div class="grid grid-cols-2 gap-3">
              <div class="grid gap-2">
                <Field.Label for="from">From</Field.Label>
                <Input
                  id="from"
                  type="date"
                  bind:value={from}
                  aria-invalid={invalid}
                />
              </div>
              <div class="grid gap-2">
                <Field.Label for="through">Through</Field.Label>
                <Input
                  id="through"
                  type="date"
                  bind:value={through}
                  aria-invalid={invalid}
                />
              </div>
            </div>
            {#if invalid || dateError}
              <Field.Error>
                {invalid ? "From is after Through" : dateError}
              </Field.Error>
            {/if}
          </Field.Field>
          <div class="flex items-center justify-between">
            <Field.Field orientation="horizontal" class="w-auto">
              <Checkbox id="utc" bind:checked={utc} />
              <Field.Label for="utc">UTC</Field.Label>
            </Field.Field>
            <Button
              variant="ghost"
              size="sm"
              disabled={!filtered}
              onclick={() => {
                from = "";
                through = "";
              }}
            >
              Clear dates
            </Button>
          </div>
          {#if deleting}
            <Field.Field orientation="horizontal">
              <Checkbox id="pending" bind:checked={pending} />
              <Field.Label for="pending">Only pending deletions</Field.Label>
            </Field.Field>
            <Field.Field data-invalid={badLimit}>
              <Field.Label for="limit">Limit</Field.Label>
              <Input
                id="limit"
                inputmode="numeric"
                placeholder="None"
                aria-invalid={badLimit}
                bind:value={limit}
              />
              {#if badLimit}
                <Field.Error>
                  Whole number from 1 to {U32_MAX.toLocaleString()}
                </Field.Error>
              {/if}
            </Field.Field>
          {/if}
        </Field.Group>
      </div>
    </fieldset>
    <footer
      class="flex min-h-14 shrink-0 items-center justify-between gap-4 border-t px-6 py-2"
    >
      <div
        role="status"
        class="max-h-32 min-w-0 overflow-auto text-sm break-words"
      >
        {#if error}<span class="text-destructive">{error}</span>
        {:else if busy}
          <span class="flex items-center gap-2 text-muted-foreground">
            <Spinner />{status}
          </span>
        {:else if notice}
          {notice}
          {#if failures.length}
            <details class="mt-1">
              <summary class="cursor-pointer text-destructive">
                {tally(failures.length, "channel")} failed
              </summary>
              {#each failures as failure (failure)}<p
                  class="text-muted-foreground"
                >
                  {failure}
                </p>{/each}
            </details>
          {/if}
        {:else if report}
          <p>Exported {tally(report.messages, "message")}</p>
          <p class="text-muted-foreground">{report.folder}</p>
          {#if report.missing}<p class="text-destructive">
              {tally(report.missing, "attachment")} unavailable, links kept
            </p>{/if}
          {#if report.warning}<p class="text-destructive">
              {report.warning}
            </p>{/if}
        {/if}
      </div>
      {#if importing}
        <Button variant="outline" disabled={stopping} onclick={cancelImport}>
          {stopping ? "Stopping…" : "Cancel import"}
        </Button>
      {:else if deleting}
        <Delete
          disabled={busy ||
            !selected.length ||
            !total ||
            invalid ||
            Boolean(dateError) ||
            badLimit}
          channels={selected}
          {owner}
          {entries}
          {dates}
          account={{ token, bot }}
          limit={limit ? Number(limit) : null}
          bind:pending
        />
      {:else}
        <Button
          disabled={busy ||
            !selected.length ||
            total === null ||
            invalid ||
            Boolean(dateError)}
          onclick={save}
        >
          Export
        </Button>
      {/if}
    </footer>
  </main>
</div>
