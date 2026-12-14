import { draw, text, update, type as enterText } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRef } from "preact/hooks";
import { opened, setup } from "./support/app";
import { waitFor } from "./support/shell";
import { useMentions } from "../src/ui/Mentions";

test("a truncated @ list searches beyond the first page and ignores a late result", async () => {
  const host = setup();
  const model = await opened(host);
  function Box() {
    const field = useRef<HTMLTextAreaElement>(null);
    const mentions = useMentions(model, "/demo", field, () => {});
    return <><textarea ref={field} onInput={mentions.update} />{mentions.list}</>;
  }
  const screen = await draw(<Box />);
  const field = screen.querySelector("textarea");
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
