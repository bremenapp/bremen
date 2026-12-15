import { click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { waitFor } from "./support/shell";
import { native } from "../src/native/host";
import { FilePreview } from "../src/ui/FilePreview";

test("retry registers a recovered folder and checks page size without reading the body", async t => {
  let calls = 0;
  t.mock.method(native, "allowPreview", async () => {
    if (++calls === 1) throw new Error("missing");
    return "token";
  });
  const reads = t.mock.method(globalThis, "fetch", async () => new Response(null, { status: 413 }));
  const screen = await draw(<FilePreview root="/preview-test" path="large.html" />);
  await waitFor(() => text(screen).includes("workspace folder"));
  await click(screen.querySelector("button")!);
  await waitFor(() => text(screen).includes("64 MiB"));
  assert.equal(reads.mock.calls[0]?.arguments[1]?.method, "HEAD");
  assert.match(text(screen), /Open in editor/);
  assert.equal(screen.querySelector("iframe"), null);
});

test("a missing Markdown file can be read again after it returns", async t => {
  t.mock.method(native, "allowPreview", async () => "token");
  let gone = true;
  t.mock.method(globalThis, "fetch", async () => gone ? new Response(null, { status: 404 }) : new Response("Back again"));
  const screen = await draw(<FilePreview root="/restored" path="file.md" />);
  await waitFor(() => text(screen).includes("not found"));
  gone = false;
  await click(screen.querySelector("button")!);
  await waitFor(() => text(screen).includes("Back again"));
});
