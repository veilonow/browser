import { describe, expect, it } from "vitest";
import { headersToText, prettyBody, textToHeaders, toCurl } from "./traffic-format";

describe("traffic-format", () => {
  it("header editor text round-trips and keeps colons inside values", () => {
    const h: [string, string][] = [["Host", "a.test:8443"], ["Referer", "https://b.test/x"]];
    expect(textToHeaders(headersToText(h))).toEqual(h);
    expect(textToHeaders("junk line\n: pseudo\nX-A:  1 ")).toEqual([["X-A", "1"]]);
  });

  it("curl repeats method, headers and body, quoting single quotes and skipping HTTP/2 pseudo headers", () => {
    expect(toCurl("POST", "https://a.test/p", [[":authority", "a.test"], ["X-N", "it's"]], "a=1")).toBe(
      `curl 'https://a.test/p' -X POST -H 'X-N: it'\\''s' --data-raw 'a=1'`,
    );
    expect(toCurl("GET", "https://a.test/", [], null)).toBe("curl 'https://a.test/'");
  });

  it("indents JSON bodies and leaves broken JSON and HTML alone", () => {
    expect(prettyBody('{"a":1}', "application/json")).toBe('{\n  "a": 1\n}');
    expect(prettyBody("{broken", "application/json")).toBe("{broken");
    expect(prettyBody("<p>x</p>", "text/html")).toBe("<p>x</p>");
  });
});
