<script lang="ts">
  import { Button } from "$lib/components/ui/button";
  import * as Dialog from "$lib/components/ui/dialog";
  import * as Field from "$lib/components/ui/field";
  import { Input } from "$lib/components/ui/input";
  import FileArchive from "@lucide/svelte/icons/file-archive";
  import FolderOpen from "@lucide/svelte/icons/folder-open";

  let {
    busy,
    importPackage,
  }: {
    busy: boolean;
    importPackage: (folder: boolean, account: string | null) => void;
  } = $props();

  let open = $state(false);
  let account = $state("");
  const id = $derived(account.trim());
  const invalid = $derived(
    Boolean(id) &&
      (!/^[1-9]\d{0,18}$/.test(id) || BigInt(id) >= 9223372036854775807n),
  );

  function choose(folder: boolean) {
    if (busy || invalid) return;
    open = false;
    importPackage(folder, id || null);
    account = "";
  }
</script>

<Button
  variant="outline"
  size="sm"
  disabled={busy}
  onclick={() => (open = true)}
>
  <FileArchive />Import data package
</Button>

<Dialog.Root bind:open>
  <Dialog.Content class="sm:max-w-md">
    <Dialog.Header>
      <Dialog.Title>Import Discord data package</Dialog.Title>
      <Dialog.Description>
        Add your own messages and attachment links to this archive. Import works
        offline and keeps existing messages. You can export or review the
        imported channels afterward.
      </Dialog.Description>
    </Dialog.Header>
    <Field.Field data-invalid={invalid}>
      <Field.Label for="import-owner">Account ID (optional)</Field.Label>
      <Input
        id="import-owner"
        bind:value={account}
        inputmode="numeric"
        autocomplete="off"
        aria-invalid={invalid}
        placeholder="Detect from package"
      />
      {#if invalid}
        <Field.Error>Enter a valid numeric Discord account ID.</Field.Error>
      {:else}
        <Field.Description>
          Only needed if the package omits account details.
        </Field.Description>
      {/if}
    </Field.Field>
    <Dialog.Footer>
      <Button variant="outline" disabled={invalid} onclick={() => choose(true)}>
        <FolderOpen />Choose folder
      </Button>
      <Button disabled={invalid} onclick={() => choose(false)}>
        <FileArchive />Choose ZIP
      </Button>
    </Dialog.Footer>
  </Dialog.Content>
</Dialog.Root>
