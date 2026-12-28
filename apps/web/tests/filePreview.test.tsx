import { click, draw, text, update } from "./support/dom";
import { render } from "preact";
import assert from "node:assert/strict";
import { test } from "node:test";
import { waitFor } from "./support/shell";
import { native } from "../src/native/host";
import { FilePreview } from "../src/ui/FilePreview";
import { FileDiff, FileView } from "../src/screens/panel/Changes";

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

test("Viewed waits for the new preview at the same path and a deletion shows the diff", async t => {
  t.mock.method(native, "allowPreview", async () => "token");
  let finish!: (response: Response) => void;
  const reads = t.mock.method(globalThis, "fetch", async () => new Promise<Response>(resolve => { finish = resolve; }));
  const node = (patch: string, status: "modified" | "deleted" = "modified") => <FileDiff marks root="/changing" back={() => {}}
    file={{ display_path: "note.md", path: [1], patch, status, patch_omitted: false, additions: 1, deletions: 0 }} />;
  const screen = await draw(node("+one"));
  const disabled = () => screen.querySelector("input")!.disabled;
  await waitFor(() => reads.mock.calls.length === 1);
  assert.ok(disabled());
  finish(new Response("first"));
  await waitFor(() => !disabled());
  await update(() => render(node("+one"), screen));
  assert.equal(reads.mock.calls.length, 1);
  await update(() => render(node("+two"), screen));
  await waitFor(() => reads.mock.calls.length === 2);
  assert.ok(disabled());
  assert.doesNotMatch(text(screen), /first/);
  finish(new Response("second"));
  await waitFor(() => !disabled());
  assert.match(text(screen), /second/);
  await update(() => render(node("-two", "deleted"), screen));
  assert.equal(screen.querySelector(".file-preview"), null);
  assert.equal(reads.mock.calls.length, 2);
});

test("a link outside a hunk opens the capped source and can return to the diff", async t => {
  t.mock.method(native, "allowPreview", async () => "token");
  const reads = t.mock.method(globalThis, "fetch", async () => new Response("one\ntwo\nthree\n"));
  const node = (line: number) => <FileDiff key={line} line={line} root="/jump" back={() => {}}
    file={{ display_path: "demo.ts", path: [1], patch: "@@ -1 +1 @@\n-old\n+one\n", status: "modified", patch_omitted: false }} />;
  const screen = await draw(node(1));
  assert.ok(screen.querySelector(".diff"));
  assert.equal(reads.mock.calls.length, 0);
  await update(() => render(node(3), screen));
  await waitFor(() => !!screen.querySelector(".text-line"));
  assert.match(String(reads.mock.calls[0]?.arguments[0]), /demo.ts\?lines$/);
  await click(screen.querySelector(".changes-note button"));
  assert.ok(screen.querySelector(".diff"));
  await update(() => render(node(9), screen));
  await waitFor(() => text(screen).includes("Line 9 isn't in this file"));
});

test("opening a path reports the native reason and keeps the file in place", async t => {
  const { ModalHost, dismiss } = await import("../src/ui/Modal");
  const { openPath } = await import("../src/ui/openPath");
  const screen = await draw(<><div>Current diff</div><ModalHost /></>);
  t.mock.method(native, "openPath", async (_path: string, app: string) => {
    throw new Error(app === "editor" ? "No source code editor" : "Folder not found");
  });
  for (const app of ["finder", "editor", "terminal"] as const) {
    openPath("/project", app);
    await waitFor(() => text(screen).includes("/project"));
    assert.match(text(screen), app === "editor" ? /No source code editor/ : /Folder not found/);
    await update(dismiss);
    assert.equal(text(screen), "Current diff");
  }
});
