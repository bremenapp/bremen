import { click, draw, text, update, type as enterText } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRef, useState } from "preact/hooks";
import { opened, setup } from "./support/app";
import { waitFor } from "./support/shell";
import { sendsOnReturn } from "../src/ui/sendsOnReturn";
import { useMentions } from "../src/ui/Mentions";

async function openMentions(initial = "") {
  const host = setup();
  const model = await opened(host);
  let replaceDraft!: (text: string) => void;
  function Box() {
    const field = useRef<HTMLTextAreaElement>(null);
    const [draft, setDraft] = useState(initial);
    replaceDraft = setDraft;
    const mentions = useMentions(model, "/demo", field, draft, setDraft);
    return <><textarea ref={field} value={draft} onInput={e => {
      setDraft(e.currentTarget.value);
      mentions.update();
    }} onKeyDown={mentions.keydown} />{mentions.pills}{mentions.list}</>;
  }
  const screen = await draw(<Box />);
  const field = screen.querySelector("textarea");
  return { host, model, screen, field, replaceDraft };
}

test("plain drafts skip file reads until the first @", async () => {
  const { host, field } = await openMentions("Review");
  await enterText(field, "Review this");
  assert.equal(host.sentCount("workspace_files"), 0);
  await enterText(field, "Review this @");
  await host.reply("workspace_files", { entries: [], truncated: false });
  assert.equal(host.sentCount("workspace_files"), 1);
});

test("a restored path gets a pill without opening the picker", async () => {
  const { host, screen } = await openMentions("Review @src/main.ts please");
  await host.reply("workspace_files", { entries: [{ path: "src/main.ts", folder: false }], truncated: false });
  await waitFor(() => !!screen.querySelector(".mention-pill"));
  assert.equal(screen.querySelector(".mention-list"), null);
});

for (const failed of [false, true]) {
  test(`Return never sends while @ shows ${failed ? "an error" : "no matches"}`, async () => {
    const { host, screen, field } = await openMentions();
    assert.ok(field);
    let sent = 0;
    const detach = sendsOnReturn(field, () => { sent++; });
    await enterText(field, "@missing");
    if (failed) await host.fail("workspace_files", "Unavailable");
    else await host.reply("workspace_files", { entries: [], truncated: false });
    await waitFor(() => text(screen).includes(failed ? "Couldn’t search" : "No matching files"));
    const press = (key: string) => update(() => {
      field.dispatchEvent(new KeyboardEvent("keydown", { key, cancelable: true }));
    });
    await press("Enter");
    assert.equal(sent, 0);
    await press("Escape");
    await press("Enter");
    assert.equal(sent, 1);
    detach();
  });
}

test("selecting the draft while @ loads discards the late result", async () => {
  const { host, screen, field } = await openMentions();
  assert.ok(field);
  await enterText(field, "review @ab");
  await update(() => {
    field.select();
    field.dispatchEvent(new window.Event("selectionchange"));
  });
  await host.reply("workspace_files", { entries: [{ path: "abc.ts", folder: false }], truncated: false });
  assert.equal(screen.querySelector(".mention-list"), null);
  assert.equal(field.value, "review @ab");
});

test("picking before selectionchange arrives rechecks the actual query", async () => {
  const { host, screen, field } = await openMentions();
  assert.ok(field);
  await enterText(field, "review @ab");
  await host.reply("workspace_files", { entries: [{ path: "abc.ts", folder: false }], truncated: false });
  await waitFor(() => text(screen).includes("abc.ts"));
  await update(() => {
    field.setSelectionRange(8, 8);
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", cancelable: true }));
  });
  assert.equal(screen.querySelector(".mention-list"), null);
  assert.equal(field.value, "review @ab");
});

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
  await enterText(field, "@");
  await host.reply("workspace_files", { entries: [{ path: "first", folder: false }], truncated: true });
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
  const files = Array.from({ length: 20 }, (_, i) => ({ path: `zoom-${i}.rs`, folder: false }));
  host.auto.workspace_files = ({ query }) => !query ? { entries: [], truncated: true } : ({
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

test("restoring several paths past the first page takes one extra read and no picker", async () => {
  const draft = "Review @deep/zoom.rs and @내 작업/ and @deep/zoom.rs";
  const { host, screen } = await openMentions(draft);
  await host.reply("workspace_files", { entries: [], truncated: true });
  await waitFor(() => host.count("workspace_files") === 1);
  assert.equal(host.request("workspace_files").draft, draft);
  await host.reply("workspace_files", { entries: [
    { path: "deep", folder: true }, { path: "deep/zoom.rs", folder: false }, { path: "내 작업", folder: true },
  ], truncated: false });
  await waitFor(() => screen.querySelectorAll(".mention-pill").length === 3);
  assert.match(text(screen.querySelector(".mention-pill")!), /zoom.rs/);
  assert.equal(screen.querySelector(".mention-list"), null);
  assert.equal(host.sentCount("workspace_files"), 2);
});

test("replacing one @ draft with another restores the new paths and ignores a late reply", async () => {
  const { host, screen, replaceDraft } = await openMentions("@one.ts");
  await host.reply("workspace_files", { entries: [], truncated: true });
  await waitFor(() => host.count("workspace_files") === 1);
  await update(() => replaceDraft("@two.ts"));
  await waitFor(() => host.count("workspace_files") === 2, "replacement draft", 2000);
  await host.reply("workspace_files", { entries: [{ path: "two.ts", folder: false }], truncated: false },
    r => r.draft === "@two.ts");
  await host.reply("workspace_files", { entries: [{ path: "one.ts", folder: false }], truncated: false });
  await waitFor(() => text(screen).includes("two.ts"));
  assert.equal(screen.querySelector(".mention-list"), null);
});

test("typing an exact path beyond the first page keeps its pill without another read", async () => {
  const { host, screen, field } = await openMentions();
  await enterText(field, "@deep/file.ts");
  await host.reply("workspace_files", { entries: [{ path: "deep", folder: true }], truncated: true });
  await waitFor(() => host.count("workspace_files") === 1);
  await host.reply("workspace_files", { entries: [{ path: "deep/file.ts", folder: false }], truncated: false });
  await waitFor(() => text(screen.querySelector(".mention-pill")).includes("file.ts"));
  await enterText(field, "@deep/file.ts please");
  await new Promise(resolve => setTimeout(resolve, 200));
  assert.equal(host.sentCount("workspace_files"), 2);
  assert.match(text(screen.querySelector(".mention-pill")), /file.ts/);
});

test("pasting several paths restores the earlier ones while searching the last", async () => {
  const { host, screen, field } = await openMentions();
  await enterText(field, "@one.ts and @two.ts");
  host.auto.workspace_files = r => ({ entries: [{ path: r.query ? "two.ts" : "one.ts", folder: false }], truncated: false });
  await host.reply("workspace_files", { entries: [], truncated: true });
  await waitFor(() => screen.querySelectorAll(".mention-pill").length === 2);
});

test("an open search accepts spaces in Korean names and leaves ordinary prose alone", async () => {
  const { host, screen, field } = await openMentions();
  assert.ok(field);
  await enterText(field, "@내");
  await host.reply("workspace_files", { entries: [{ path: "docs/내 작업.md", folder: false }], truncated: false });
  await waitFor(() => !!screen.querySelector(".chooser-row"));
  await enterText(field, "@내 ");
  await enterText(field, "@내 작");
  assert.match(text(screen), /내 작업.md/);
  Object.defineProperty(document, "execCommand", { configurable: true, value: () => false });
  try {
    await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" })); });
  } finally {
    Reflect.deleteProperty(document, "execCommand");
  }
  assert.equal(field.value, "@docs/내 작업.md ");
  await enterText(field, "@내");
  await enterText(field, "@내 생각");
  assert.equal(screen.querySelector(".mention-list"), null);
});

test("Retry keeps the query and arrow keys reveal the active file across wraparound", async (t) => {
  const { host, screen, field } = await openMentions();
  assert.ok(field);
  await enterText(field, "@src");
  await host.fail("workspace_files", "Offline");
  await waitFor(() => text(screen).includes("Retry"));
  await click(screen.querySelector("button"));
  await host.reply("workspace_files", { entries: Array.from({ length: 12 }, (_, i) =>
    ({ path: "src" + i, folder: false })), truncated: false });
  await waitFor(() => screen.querySelectorAll(".chooser-row").length === 12);
  const last = screen.querySelectorAll(".chooser-row")[11]!;
  const reveal = t.mock.method(last, "scrollIntoView", () => {});
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp" })); });
  assert.equal(last.getAttribute("aria-selected"), "true");
  assert.equal(reveal.mock.callCount(), 1);
  assert.equal(field.value, "@src");
});

test("replacing an active search closes it and resolves a path under a known folder", async () => {
  const { host, screen, field, replaceDraft } = await openMentions();
  await enterText(field, "@src");
  await host.reply("workspace_files", { entries: [{ path: "src", folder: true }], truncated: true });
  await waitFor(() => host.count("workspace_files") === 1);
  await update(() => replaceDraft("@src/main.ts"));
  await host.reply("workspace_files", { entries: [], truncated: false });
  await waitFor(() => host.count("workspace_files") === 1, "restore after replacing a search", 2000);
  assert.equal(host.request("workspace_files").draft, "@src/main.ts");
  await host.reply("workspace_files", { entries: [{ path: "src/main.ts", folder: false }], truncated: false });
  await waitFor(() => text(screen.querySelector(".mention-pill")).includes("main.ts"));
  assert.equal(screen.querySelector(".mention-list"), null);
});

test("restoring an email address does not keep searching Git as prose changes", async () => {
  const { host, field } = await openMentions("mail me@host");
  await host.reply("workspace_files", { entries: [], truncated: true });
  await enterText(field, "mail me@host today");
  await new Promise(resolve => setTimeout(resolve, 200));
  assert.equal(host.sentCount("workspace_files"), 1);
});
