export type Header = [string, string];

/** "Name: value" lines, as the paused-request editor shows them. */
export function headersToText(h: Header[]): string {
  return h.map(([k, v]) => `${k}: ${v}`).join("\n");
}

/** Back from the editor; lines without a colon are ignored, a value may contain colons. */
export function textToHeaders(text: string): Header[] {
  return text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.includes(":") && !l.startsWith(":"))
    .map((l) => {
      const i = l.indexOf(":");
      return [l.slice(0, i).trim(), l.slice(i + 1).trim()] as Header;
    });
}

const shellQuote = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;

/** A curl command that repeats the request, for pasting into a terminal or Burp. */
export function toCurl(method: string, url: string, headers: Header[], body: string | null): string {
  const parts = ["curl", shellQuote(url)];
  if (method !== "GET") parts.push("-X", method);
  for (const [k, v] of headers) {
    if (k.startsWith(":")) continue;
    parts.push("-H", shellQuote(`${k}: ${v}`));
  }
  if (body) parts.push("--data-raw", shellQuote(body));
  return parts.join(" ");
}

export function formatBytes(n: number | null | undefined): string {
  if (n == null) return "—";
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} kB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** JSON shown indented; anything else unchanged. */
export function prettyBody(body: string, mime: string): string {
  if (!/json/i.test(mime) && !/^\s*[[{]/.test(body)) return body;
  try {
    return JSON.stringify(JSON.parse(body), null, 2);
  } catch {
    return body;
  }
}
