import { draw, text, update, type as enterText } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRef } from "preact/hooks";
import { opened, setup } from "./support/app";
import { waitFor } from "./support/shell";
import { useMentions } from "../src/ui/Mentions";

async function openMentions() {
  const host = setup();
  const model = await opened(host);
  function Box() {
    const field = useRef<HTMLTextAreaElement>(null);
    const mentions = useMentions(model, "/demo", field, () => {});
    return <><textarea ref={field} onInput={mentions.update} onKeyDown={mentions.keydown} />{mentions.list}</>;
  }
  const screen = await draw(<Box />);
  const field = screen.querySelector("textarea");
  return { host, model, screen, field };
}

test("Return waits for the first @ page and Escape cancels it", async () => {
  const { host, screen, field } = await openMentions();
  await enterText(field, "@zo");
  assert.ok(field);
  for (const key of ["Enter", "Escape"]) {
    const event = new KeyboardEvent("keydown", { key, cancelable: true });
    await update(() => { field.dispatchEvent(event); });
    assert.ok(event.defaultPrevented, key);
  }
  await host.reply("workspace_files", { entries: [{ path: "zoom.rs", folder: false }], truncated: false });
  assert.equal(screen.querySelector(".mention-list"), null);
  assert.equal(field.value, "@zo");
  await enterText(field, "@zoom");
  await waitFor(() => text(screen).includes("zoom.rs"));
});

test("a failed @ lookup reports the error and the next edit retries immediately", async () => {
  const { host, screen, field } = await openMentions();
  await enterText(field, "@");
  await host.fail("workspace_files", "Folder unavailable");
  await waitFor(() => text(screen).includes("Couldn’t search this folder"));
  await enterText(field, "@s");
  await host.reply("workspace_files", { entries: [{ path: "src", folder: true }], truncated: false });
  await waitFor(() => text(screen).includes("src"));
  assert.doesNotMatch(text(screen), /Couldn’t search/);
});

test("a truncated @ list searches beyond the first page and ignores a late result", async () => {
  const { host, model, screen, field } = await openMentions();
  await host.reply("workspace_files", { entries: [{ path: "first", folder: false }], truncated: true });
  await enterText(field, "@");
  await waitFor(() => text(screen).includes("first"));
  await enterText(field, "@z");
  await waitFor(() => host.count("workspace_files") === 1);
  await enterText(field, "@zoom");
  await waitFor(() => host.count("workspace_files") === 2);
  await host.reply("workspace_files", { entries: [{ path: "zoom.rs", folder: false }], truncated: false }, (r) => r.query === "zoom");
  await waitFor(() => text(screen).includes("zoom.rs"));
  await host.reply("workspace_files", { entries: [], truncated: false });
  assert.match(text(screen), /zoom.rs/);
  await update(() => model.visibility(false, false));
  assert.equal(screen.querySelector(".mention-list"), null);
  await enterText(field, "@hidden");
  assert.equal(host.count("workspace_files"), 0);
  await update(() => model.visibility(true, true));
  await waitFor(() => host.count("workspace_files") === 1);
  await host.reply("workspace_files", { entries: [], truncated: false });
});

test("narrowing @ reuses a complete search, including matches below the visible rows", async () => {
  const { host, screen, field } = await openMentions();
  await host.reply("workspace_files", { entries: [], truncated: true });
  const files = Array.from({ length: 20 }, (_, i) => ({ path: `zoom-${i}.rs`, folder: false }));
  host.auto.workspace_files = ({ query }) => ({
    entries: query === "z" ? files.slice(0, 1) : files.filter((f) => f.path.includes(String(query).toLowerCase())),
    truncated: query === "z",
  });
  await enterText(field, "@z");
  await waitFor(() => text(screen).includes("Showing some matches"));
  await enterText(field, "@Zo");
  await waitFor(() => text(screen).includes("zoom-1.rs"));
  assert.doesNotMatch(text(screen), /zoom-19\.rs/);
  await enterText(field, "@zoom-19");
  await waitFor(() => text(screen).includes("zoom-19.rs"));
  await enterText(field, "@zoom-1");
  await waitFor(() => text(screen).includes("zoom-10.rs"));
  assert.equal(host.sentCount("workspace_files"), 3);
  await enterText(field, "@om-5");
  await waitFor(() => text(screen).includes("zoom-5.rs"));
  assert.equal(host.sentCount("workspace_files"), 4);
});

test("closing @ or refreshing the folder drops the previous search", async (t) => {
  const { host, screen, field } = await openMentions();
  await host.reply("workspace_files", { entries: [], truncated: true });
  let path = "old.rs";
  host.auto.workspace_files = ({ query }) => ({ entries: query ? [{ path, folder: false }] : [], truncated: !query });
  await enterText(field, "@o");
  await waitFor(() => text(screen).includes("old.rs"));
  await enterText(field, "");
  path = "one.rs";
  await enterText(field, "@on");
  await waitFor(() => text(screen).includes("one.rs"));
  const now = Date.now;
  t.mock.method(Date, "now", () => now() + 20_000);
  path = "only.rs";
  await enterText(field, "@onl");
  await waitFor(() => text(screen).includes("only.rs"));
  assert.equal(host.sentCount("workspace_files"), 5);
});

test("a pause while the first @ page loads counts toward searching the latest input", async t => {
  const { host, field } = await openMentions();
  let now = 0;
  t.mock.method(performance, "now", () => now);
  await enterText(field, "@z");
  now = 50;
  await enterText(field, "@zo");
  now = 250;
  await host.reply("workspace_files", { entries: [], truncated: true });
  assert.equal(host.sentCount("workspace_files"), 2);
  assert.equal(host.request("workspace_files").query, "zo");
  await host.reply("workspace_files", { entries: [], truncated: false });
});
