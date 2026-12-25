<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { Button } from "$lib/components/ui/button";
  import * as Dialog from "$lib/components/ui/dialog";
  import { Input } from "$lib/components/ui/input";
  import { Spinner } from "$lib/components/ui/spinner";
  import type { Dates, Entry } from "./shared";

  let {
    entry,
    dates,
    close,
  }: { entry: Entry; dates: Dates; close: () => void } = $props();

  type Item = {
    id: string;
    time: number;
    author: string;
    content: string;
    files: string[];
  };
  type Page = { items: Item[]; more: boolean };
  let page = $state<Page | null>(null);
  let cursors = $state<string[]>([]);
  let query = $state("");
  let search = $state("");
  let error = $state("");

  function find(value: string) {
    search = value.trim();
    query = search;
    cursors = [];
  }

  $effect(() => {
    let current = true;
    page = null;
    error = "";
    void invoke<Page>("history", {
      channel: entry.id,
      dates,
      search,
      before: cursors.at(-1) ?? null,
    })
      .then((result) => {
        if (current) page = result;
      })
      .catch((reason: unknown) => {
        if (current) error = String(reason);
      });
    return () => {
      current = false;
    };
  });
</script>

<Dialog.Root
  open
  onOpenChange={(open) => {
    if (!open) close();
  }}
>
  <Dialog.Content
    class="grid h-[85dvh] min-w-0 grid-rows-[auto_auto_minmax(0,1fr)_auto] sm:max-w-2xl"
  >
    <Dialog.Header class="min-w-0 pr-6">
      <Dialog.Title class="truncate">{entry.label}</Dialog.Title>
      <Dialog.Description>
        Offline archive · {dates.from || dates.through
          ? (dates.from || "Beginning") + " – " + (dates.through || "present")
          : "All dates"} · {dates.utc ? "UTC" : "Local time"}
      </Dialog.Description>
    </Dialog.Header>
    <form
      class="flex min-w-0 gap-2"
      onsubmit={(event) => {
        event.preventDefault();
        find(query);
      }}
    >
      <Input
        type="search"
        aria-label="Search message text"
        placeholder="Search message text"
        bind:value={query}
      />
      {#if search}
        <Button type="button" variant="ghost" onclick={() => find("")}>
          Clear
        </Button>
      {/if}
      <Button type="submit" disabled={!page && !error}>Search</Button>
    </form>
    {#if error}
      <p role="alert" class="text-sm text-destructive">{error}</p>
    {:else if page}
      <div class="min-w-0 divide-y overflow-auto border-y text-sm">
        {#each page.items as item (item.id)}
          <article class="py-3 pr-3 wrap-anywhere">
            <div class="flex flex-wrap items-baseline gap-x-2">
              <strong>{item.author}</strong>
              <span class="text-xs text-muted-foreground" title={item.id}>
                {new Date(item.time).toLocaleString(
                  undefined,
                  dates.utc ? { timeZone: "UTC" } : {},
                )}
              </span>
            </div>
            <p class="whitespace-pre-wrap">
              {item.content || (item.files.length ? "" : "No message text")}
            </p>
            {#each item.files as file, index (index)}
              <p class="text-xs text-muted-foreground">
                Attachment · {file || "Unnamed file"}
              </p>
            {/each}
          </article>
        {:else}
          <p class="py-6 text-center text-muted-foreground">
            No messages found.
          </p>
        {/each}
      </div>
    {:else}
      <div role="status" class="flex items-center justify-center gap-2 text-sm">
        <Spinner />Loading messages…
      </div>
    {/if}
    <div class="flex items-center justify-between">
      <Button
        variant="outline"
        disabled={!cursors.length || (!page && !error)}
        onclick={() => cursors.pop()}
      >
        Newer
      </Button>
      <span class="text-sm text-muted-foreground">
        Page {cursors.length + 1}
      </span>
      <Button
        variant="outline"
        disabled={!page?.more}
        onclick={() => {
          const last = page?.items.at(-1);
          if (last) cursors.push(last.id);
        }}
      >
        Older
      </Button>
    </div>
  </Dialog.Content>
</Dialog.Root>
