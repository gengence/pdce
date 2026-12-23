<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import type { Snippet } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { filter, tally, type Account, type Selection } from "./shared";
  import { Button } from "$lib/components/ui/button";
  import { Checkbox } from "$lib/components/ui/checkbox";
  import * as Dialog from "$lib/components/ui/dialog";
  import * as Field from "$lib/components/ui/field";
  import { Input } from "$lib/components/ui/input";
  import { ScrollArea } from "$lib/components/ui/scroll-area";
  import * as Select from "$lib/components/ui/select";
  import { Spinner } from "$lib/components/ui/spinner";

  type Item = { id: string; label: string };
  type Listing = { channels: Item[]; hidden: number };
  let {
    busy,
    credentials,
    account,
    sync,
  }: {
    busy: boolean;
    credentials: Snippet;
    account: Account;
    sync: (selection: Selection, full: boolean) => void;
  } = $props();

  const sources = [
    ["servers", "Servers"],
    ["dms", "Direct messages"],
    ["manual", "Channel IDs"],
  ] as const;
  let open = $state(false);
  let mode = $state("servers");
  let manual = $state("");
  let servers = $state<Item[] | null>(null);
  let listing = $state<Listing | null>(null);
  let title = $state("");
  let search = $state("");
  let threads = $state(false);
  let full = $state(false);
  let loading = $state("");
  let error = $state("");
  const checked = new SvelteSet<string>();
  const rows = $derived(listing?.channels ?? servers ?? []);
  const filtered = $derived(filter(rows, search));
  const all = $derived(
    filtered.length > 0 && filtered.every((row) => checked.has(row.id)),
  );

  function reset() {
    search = "";
    full = false;
    error = "";
    checked.clear();
  }

  async function back() {
    reset();
    if (listing) {
      listing = null;
      await invoke("forget");
    } else {
      servers = null;
    }
  }

  function close() {
    open = false;
    servers = null;
    void back();
  }

  async function browse(server?: Item) {
    reset();
    loading =
      server || mode === "dms" ? "Loading channels…" : "Loading servers…";
    try {
      if (!server && mode === "servers") {
        const items = await invoke<Item[]>("servers", { account });
        if (open) servers = items;
      } else {
        const result = await invoke<Listing>("discover", {
          account,
          guild: server?.id ?? null,
          threads: Boolean(server && threads),
        });
        if (!open) {
          await invoke("forget");
          return;
        }
        title = server?.label ?? "Direct messages";
        listing = result;
      }
    } catch (reason) {
      error = String(reason);
    } finally {
      loading = "";
    }
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (loading) return;
    let selection: Selection;
    if (listing) {
      if (!checked.size) return;
      selection = { listed: [...checked] };
    } else if (mode === "manual") {
      const channels = [...new Set(manual.trim().split(/[\s,]+/))];
      if (
        channels.some(
          (id) =>
            !/^\d{1,20}$/.test(id) ||
            BigInt(id) <= 0n ||
            BigInt(id) > 9223372036854775807n,
        )
      ) {
        error = "Enter numeric channel IDs separated by commas or spaces.";
        return;
      }
      selection = { manual: { account: { ...account }, channels } };
    } else {
      if (!servers) void browse();
      return;
    }
    open = false;
    sync(selection, full);
    servers = null;
    listing = null;
    manual = "";
    reset();
  }

  function toggle() {
    const clear = all;
    for (const row of filtered) {
      if (clear) checked.delete(row.id);
      else checked.add(row.id);
    }
  }
</script>

<Button
  variant="outline"
  size="sm"
  disabled={busy || Boolean(loading)}
  onclick={() => (open = true)}
>
  Sync
</Button>
<Dialog.Root
  bind:open={
    () => open,
    (value) => {
      if (value) open = true;
      else close();
    }
  }
>
  <Dialog.Content class="sm:max-w-md">
    <form onsubmit={submit} class="grid gap-4">
      <Dialog.Header>
        <Dialog.Title class="break-words">
          {listing ? title : servers ? "Choose a server" : "Sync channels"}
        </Dialog.Title>
      </Dialog.Header>
      {#if loading}
        <p
          role="status"
          class="flex items-center gap-2 py-6 text-muted-foreground"
        >
          <Spinner />{loading}
        </p>
      {:else if !servers && !listing}
        <Field.Group>
          <Field.Field>
            <Field.Label for="source">Source</Field.Label>
            <Select.Root
              type="single"
              bind:value={mode}
              onValueChange={() => (error = "")}
            >
              <Select.Trigger id="source" class="w-full">
                {sources.find(([value]) => value === mode)?.[1]}
              </Select.Trigger>
              <Select.Content>
                {#each sources as [value, label] (value)}
                  <Select.Item
                    {value}
                    {label}
                    disabled={value === "dms" && account.bot}
                  />
                {/each}
              </Select.Content>
            </Select.Root>
          </Field.Field>
          {#if mode === "manual"}
            <Field.Field>
              <Field.Label for="manual">Channel IDs</Field.Label>
              <Input
                id="manual"
                required
                placeholder="Comma or space separated"
                bind:value={manual}
              />
            </Field.Field>
          {/if}
          {@render credentials()}
        </Field.Group>
        {#if account.bot && mode === "dms"}
          <p class="text-sm text-destructive">
            Bots cannot read direct messages.
          </p>
        {/if}
      {:else}
        {#if !listing}
          <Field.Field orientation="horizontal">
            <Checkbox id="threads" bind:checked={threads} />
            <Field.Label for="threads">
              Include threads and forum posts
            </Field.Label>
          </Field.Field>
        {/if}
        <div class="grid gap-2">
          <Input
            type="search"
            placeholder={listing ? "Filter channels" : "Filter servers"}
            aria-label={listing ? "Filter channels" : "Filter servers"}
            bind:value={search}
          />
          {#if listing}
            <div class="flex items-center justify-between">
              <span class="text-muted-foreground">
                {checked.size} selected{listing.hidden
                  ? " · " + listing.hidden + " inaccessible"
                  : ""}
              </span>
              <Button
                variant="ghost"
                size="xs"
                disabled={!filtered.length}
                onclick={toggle}
              >
                {all ? "Clear" : "Select"}
                {search ? "results" : "all"}
              </Button>
            </div>
          {/if}
          <ScrollArea class="h-72 rounded-lg border">
            <div class="flex flex-col p-1">
              {#each filtered as row (row.id)}
                {#if listing}
                  <label
                    class="flex cursor-pointer items-center gap-2.5 rounded-md px-2 py-1.5 hover:bg-muted has-data-checked:bg-muted"
                  >
                    <Checkbox
                      checked={checked.has(row.id)}
                      onCheckedChange={(value) => {
                        if (value) checked.add(row.id);
                        else checked.delete(row.id);
                      }}
                    />
                    <span class="min-w-0 flex-1 truncate">{row.label}</span>
                    <span class="text-xs text-muted-foreground tabular-nums">
                      {row.id}
                    </span>
                  </label>
                {:else}
                  <button
                    type="button"
                    class="flex items-center gap-2.5 rounded-md px-2 py-1.5 text-left outline-none hover:bg-muted focus-visible:bg-muted"
                    onclick={() => browse(row)}
                  >
                    <span class="min-w-0 flex-1 truncate">{row.label}</span>
                    <span class="text-xs text-muted-foreground tabular-nums">
                      {row.id}
                    </span>
                  </button>
                {/if}
              {:else}
                <p class="p-4 text-center text-muted-foreground">
                  {search
                    ? "No matches"
                    : listing
                      ? "No readable channels"
                      : "No servers"}
                </p>
              {/each}
            </div>
          </ScrollArea>
        </div>
      {/if}
      {#if !loading && (listing || mode === "manual")}
        <Field.Field orientation="horizontal">
          <Checkbox id="full" bind:checked={full} />
          <Field.Label for="full">Fetch all history again</Field.Label>
        </Field.Field>
      {/if}
      {#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
      {#if servers || listing || !loading}
        <Dialog.Footer>
          {#if servers || listing}
            <Button
              variant="outline"
              disabled={Boolean(loading)}
              onclick={back}
            >
              Back
            </Button>
          {/if}
          {#if !loading && (listing || !servers)}
            <Button
              type="submit"
              disabled={listing ? !checked.size : mode === "dms" && account.bot}
            >
              {listing
                ? "Sync " + tally(checked.size, "channel")
                : mode === "manual"
                  ? "Sync"
                  : "Browse"}
            </Button>
          {/if}
        </Dialog.Footer>
      {/if}
    </form>
  </Dialog.Content>
</Dialog.Root>
