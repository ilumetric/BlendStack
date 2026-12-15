/** Creating an `Intl` formatter is slow; lists format hundreds of values. */
function cached<T>(create: (lang: string) => T): (lang: string) => T {
  const byLang = new Map<string, T>();
  return (lang) => {
    let formatter = byLang.get(lang);
    if (!formatter) byLang.set(lang, (formatter = create(lang)));
    return formatter;
  };
}

const whole = cached((lang) => new Intl.NumberFormat(lang, { maximumFractionDigits: 0 }));
const decimal = cached((lang) => new Intl.NumberFormat(lang, { maximumFractionDigits: 1 }));
const relative = cached((lang) => new Intl.RelativeTimeFormat(lang, { numeric: "auto", style: "short" }));
const date = cached((lang) => new Intl.DateTimeFormat(lang, { day: "numeric", month: "short", year: "numeric" }));
const inSeconds = cached((lang) => new Intl.NumberFormat(lang, { style: "unit", unit: "second" }));
const inMinutes = cached((lang) => new Intl.NumberFormat(lang, { style: "unit", unit: "minute" }));

export function formatBytes(bytes: number, lang: string): string {
  if (!bytes || bytes < 0) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let v = bytes;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  const number = v >= 100 || i === 0 ? whole(lang) : decimal(lang);
  return `${number.format(v)} ${units[i]}`;
}

const DIVISIONS: { amount: number; unit: Intl.RelativeTimeFormatUnit }[] = [
  { amount: 60, unit: "second" },
  { amount: 60, unit: "minute" },
  { amount: 24, unit: "hour" },
  { amount: 7, unit: "day" },
  { amount: 4.34524, unit: "week" },
  { amount: 12, unit: "month" },
  { amount: Number.POSITIVE_INFINITY, unit: "year" },
];

/** "5 minutes ago", localized. `unixSeconds` may be 0 for unknown. */
export function relativeTime(unixSeconds: number, lang: string): string {
  if (!unixSeconds) return "";
  const rtf = relative(lang);
  let duration = unixSeconds - Date.now() / 1000;
  if (Math.abs(duration) < 45) return rtf.format(0, "second");
  for (const d of DIVISIONS) {
    if (Math.abs(duration) < d.amount) return rtf.format(Math.round(duration), d.unit);
    duration /= d.amount;
  }
  return "";
}

export function formatDate(unixSeconds: number, lang: string): string {
  if (!unixSeconds) return "";
  return date(lang).format(unixSeconds * 1000);
}

export function formatDuration(seconds: number, lang: string): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "";
  if (seconds < 60) return inSeconds(lang).format(Math.ceil(seconds));
  return inMinutes(lang).format(Math.ceil(seconds / 60));
}
