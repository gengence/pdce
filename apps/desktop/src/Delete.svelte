<script lang="ts">
  import { Channel, invoke } from "@tauri-apps/api/core";
  import { tally, type Account, type Dates, type Entry } from "./shared";
  import ChevronLeft from "@lucide/svelte/icons/chevron-left";
  import ChevronRight from "@lucide/svelte/icons/chevron-right";
  import { Button } from "$lib/components/ui/button";
  import * as Dialog from "$lib/components/ui/dialog";
  import * as Field from "$lib/components/ui/field";
  import { Input } from "$lib/components/ui/input";
  import { Progress } from "$lib/components/ui/progress";
  import { ScrollArea } from "$lib/components/ui/scroll-area";
  import { Spinner } from "$lib/components/ui/spinner";

  type Item = {
    channel: string;
    id: string;
    time: number;
    content: string;
    files: string[];
  };
  type Plan = {
    serial: number;
    author: string;
    name: string | null;
    channels: number;
    total: number;
    size: number;
    items: Item[];
  };
  type Report = {
    deleted: number;
    gone: number;
    failed: number;
    pending: number;
    errors: string[];
  };
  let {
    disabled,
    channels,
    entries,
    account,
    owner,
    dates,
    limit,
    pending = $bindable(),
  }: {
    disabled: boolean;
    channels: string[];
    entries: Entry[];
    account: Account;
    owner: string | null;
    dates: Dates;
    limit: number | null;
    pending: boolean;
  } = $props();

  let open = $state(false);
  let plan = $state<Plan | null>(null);
  let offset = $state(0);
  let answer = $state("");
  let loading = $state(false);
  let running = $state(false);
  let stopping = $state(false);
  let done = $state<number | null>(null);
  let report = $state<Report | null>(null);
  let error = $state("");
  const labels = $derived(
    new Map(entries.map((entry) => [entry.id, entry.label])),
  );
  const time = $derived(
    new Intl.DateTimeFormat(undefined, {
      dateStyle: "medium",
      timeStyle: "medium",
      timeZone: dates.utc ? "UTC" : undefined,
    }),
  );

  async function review(offline: boolean) {
    if (disabled || open) return;
    plan = null;
    report = null;
    answer = "";
    error = "";
    offset = 0;
    done = null;
    stopping = false;
    loading = true;
    open = true;
    try {
      plan = await invoke<Plan>("review", {
        channels,
        account: offline ? null : account,
        dates,
        limit,
        pending,
      });
    } catch (reason) {
      error = String(reason);
    } finally {
      loading = false;
    }
  }

  async function page(next: number) {
    if (!plan || loading || running) return;
    loading = true;
    try {
      plan.items = await invoke<Item[]>("page", {
        serial: plan.serial,
        offset: next,
      });
      offset = next;
    } catch (reason) {
      error = String(reason);
    } finally {
      loading = false;
    }
  }

  async function cancel() {
    if (stopping && running) return;
    const wasRunning = running;
    if (plan && plan.total && !report) {
      stopping = running;
      try {
        await invoke("cancel_review", { serial: plan.serial });
      } catch (reason) {
        stopping = false;
        error = String(reason);
      }
    }
    if (!wasRunning) {
      open = false;
      plan = null;
      answer = "";
    }
  }

  async function apply() {
    if (
      !plan ||
      !plan.total ||
      answer !== String(plan.total) ||
      loading ||
      running ||
      error ||
      report
    )
      return;
    running = true;
    const progress = new Channel<number>();
    progress.onmessage = (value) => {
      done = value;
    };
    try {
      report = await invoke<Report>("delete_messages", {
        serial: plan.serial,
        account,
        answer,
        progress,
      });
      if (report.pending) pending = true;
    } catch (reason) {
      error = String(reason);
      if (done !== null) pending = true;
    } finally {
      running = false;
      answer = "";
    }
  }
</script>

<div class="flex gap-2">
  {#if owner}
    <Button variant="outline" {disabled} onclick={() => review(true)}>
      Preview offline
    </Button>
  {/if}
  <Button {disabled} onclick={() => review(false)}>Review</Button>
</div>

<Dialog.Root
  bind:open={
    () => open,
    (value) => {
      if (!value && !running && !loading) void cancel();
    }
  }
>
  <Dialog.Content
    class="sm:max-w-2xl"
    showCloseButton={!running}
    interactOutsideBehavior="ignore"
  >
    <Dialog.Header>
      <Dialog.Title>
        {running
          ? "Deleting messages"
          : report
            ? "Deletion finished"
            : "Review deletion"}
      </Dialog.Title>
      {#if plan && plan.total && !running && !report && !error}
        <Dialog.Description>
          {plan.name ? "@" + plan.name : "Offline review"} ({plan.author}) · {tally(
            plan.total,
            "message",
          )} in {tally(plan.channels, "channel")}
        </Dialog.Description>
      {/if}
    </Dialog.Header>
    {#if running && plan}
      <div class="grid gap-2">
        <p role="status" class="text-muted-foreground">
          {stopping
            ? "Stopping after current requests…"
            : done === null
              ? "Verifying account…"
              : done.toLocaleString() + " of " + plan.total.toLocaleString()}
        </p>
        <Progress
          value={done ?? 0}
          max={plan.total}
          aria-label="Messages processed"
        />
        {#if error}<p class="text-destructive" role="alert">{error}</p>{/if}
      </div>
      <Dialog.Footer>
        <Button variant="outline" onclick={cancel} disabled={stopping}>
          Stop
        </Button>
      </Dialog.Footer>
    {:else if error}
      <p class="text-destructive" role="alert">{error}</p>
      <Dialog.Footer>
        <Button variant="outline" onclick={cancel}>Close</Button>
      </Dialog.Footer>
    {:else if report}
      <dl role="status" class="grid grid-cols-4 gap-2">
        {#each [["Deleted", report.deleted], ["Already gone", report.gone], ["Failed", report.failed], ["Pending", report.pending]] as const as [label, value] (label)}
          <div class="rounded-lg border p-3">
            <dt class="text-muted-foreground">{label}</dt>
            <dd class="text-lg font-medium tabular-nums">
              {value.toLocaleString()}
            </dd>
          </div>
        {/each}
      </dl>
      {#each report.errors as issue (issue)}<p class="text-destructive">
          {issue}
        </p>{/each}
      <Dialog.Footer>
        <Button onclick={cancel}>Done</Button>
      </Dialog.Footer>
    {:else if !plan}
      <p role="status" class="flex items-center gap-2 text-muted-foreground">
        <Spinner />Checking account and archive…
      </p>
    {:else if !plan.total}
      <p class="text-muted-foreground">
        No {pending ? "pending" : "matching"} messages from {plan.name
          ? "@" + plan.name
          : plan.author}.
      </p>
      <Dialog.Footer>
        <Button variant="outline" onclick={cancel}>Close</Button>
      </Dialog.Footer>
    {:else}
      <div class="grid gap-2">
        <div class="flex items-center justify-end gap-1">
          <span class="mr-1 text-muted-foreground tabular-nums">
            {offset + 1}–{offset + plan.items.length} of {plan.total}
          </span>
          <Button
            variant="outline"
            size="icon-sm"
            aria-label="Previous page"
            disabled={loading || !offset}
            onclick={() => plan && page(offset - plan.size)}
          >
            <ChevronLeft />
          </Button>
          <Button
            variant="outline"
            size="icon-sm"
            aria-label="Next page"
            disabled={loading || offset + plan.size >= plan.total}
            onclick={() => plan && page(offset + plan.size)}
          >
            <ChevronRight />
          </Button>
        </div>
        <ScrollArea class="h-[min(24rem,calc(100dvh-22rem))] rounded-lg border">
          {#key offset}
            <ol
              start={offset + 1}
              aria-label="Archived messages"
              class="divide-y"
            >
              {#each plan.items as item (item.id)}
                <li class="grid gap-1 px-3 py-2">
                  <span
                    class="text-xs text-muted-foreground"
                    title={item.channel + " / " + item.id}
                  >
                    <span class="font-medium text-foreground">
                      {labels.get(item.channel) || item.channel}
                    </span>
                    · {time.format(item.time)}{dates.utc ? " UTC" : ""}
                  </span>
                  {#if item.content}<p class="break-words whitespace-pre-wrap">
                      {item.content}
                    </p>{/if}
                  {#each item.files as file, index (index)}<p
                      class="text-xs text-muted-foreground"
                    >
                      {file || "Unnamed file"}
                    </p>{/each}
                </li>
              {/each}
            </ol>
          {/key}
        </ScrollArea>
      </div>
      {#if !plan.name}
        <p class="text-sm text-muted-foreground">
          This preview is offline. Close it and enter the account token to
          review and delete on Discord.
        </p>
        <Dialog.Footer><Button onclick={cancel}>Done</Button></Dialog.Footer>
      {:else}
        <Field.Field>
          <Field.Label for="confirm">
            Type {plan.total} to permanently delete these messages from Discord
          </Field.Label>
          <Input
            id="confirm"
            inputmode="numeric"
            autocomplete="off"
            bind:value={answer}
            disabled={loading}
          />
        </Field.Field>
        <Dialog.Footer>
          <Button variant="outline" onclick={cancel} disabled={loading}>
            Cancel
          </Button>
          <Button
            variant="destructive"
            disabled={loading || answer !== String(plan.total)}
            onclick={apply}
          >
            Delete
          </Button>
        </Dialog.Footer>
      {/if}
    {/if}
  </Dialog.Content>
</Dialog.Root>
