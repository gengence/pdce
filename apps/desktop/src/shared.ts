export type Account = { token: string; bot: boolean };

export type Dates = {
  from: string | null;
  through: string | null;
  utc: boolean;
};

export type Entry = { id: string; label: string; messages: number };

export type Selection =
  { listed: string[] } | { manual: { account: Account; channels: string[] } };

export const U32_MAX = 4294967295;

export function tally(value: number, noun: string) {
  return value.toLocaleString() + " " + noun + (value === 1 ? "" : "s");
}

export function filter<T extends { id: string; label: string }>(
  items: T[],
  query: string,
) {
  const text = query.trim().toLowerCase();
  return items.filter(
    (item) => item.label.toLowerCase().includes(text) || item.id.includes(text),
  );
}
