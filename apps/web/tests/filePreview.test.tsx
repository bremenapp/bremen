import { click, draw, text, update } from "./support/dom";
import { render } from "preact";
import assert from "node:assert/strict";
import { test } from "node:test";
import { waitFor } from "./support/shell";
import { native } from "../src/native/host";
import { FilePreview } from "../src/ui/FilePreview";
import { FileView } from "../src/screens/panel/Changes";

test("line view requests a capped source and never reads an oversized reply", async t => {
  t.mock.method(native, "allowPreview", async () => "token");
  const response = new Response(null, { status: 413 });
  const body = t.mock.method(response, "text");
  const reads = t.mock.method(globalThis, "fetch", async () => response);
  const screen = await draw(<FileView root="/source-test" path="a?b.html" line={12} back={() => {}} />);
  await waitFor(() => text(screen).includes("2 MiB"));
  assert.equal(reads.mock.calls.length, 1);
  assert.equal(reads.mock.calls[0]?.arguments[0], "preview://localhost/token/a%3Fb.html?lines");
  assert.equal(body.mock.calls.length, 0);
});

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

test("switching files cancels the previous preview without showing a read error", async t => {
  t.mock.method(native, "allowPreview", async () => "token");
  const reads = t.mock.method(globalThis, "fetch", async (_url: unknown, options?: RequestInit) => {
    if (String(_url).endsWith("b.md")) return new Response("New file");
    return new Promise<Response>((_, reject) => options?.signal?.addEventListener("abort", () => reject(new Error("aborted"))));
  });
  const screen = await draw(<FilePreview root="/switch" path="a.md" />);
  await waitFor(() => reads.mock.calls.length === 1);
  await update(() => render(<FilePreview root="/switch" path="b.md" />, screen));
  await waitFor(() => text(screen).includes("New file"));
  assert.equal(reads.mock.calls[0]?.arguments[1]?.signal?.aborted, true);
  assert.equal(screen.querySelector('[role="alert"]'), null);
});
