import { draw, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { pathMatcher } from "../src/app/paths";
import { Store } from "../src/app/store";
import { Markdown, PathLinksContext, type PathLinks } from "../src/ui/Markdown";

test("file links follow the workspace list without losing inline code or text", async () => {
  const links = (file: string) => ({ match: pathMatcher("/w", path => path === file), open: () => {} });
  const store = new Store<{ links: PathLinks | null }>({ links: links("문서/설계.md") });
  const screen = await draw(<PathLinksContext.Provider value={store}>
    <Markdown text={"문서/설계.md:4 and `문서/설계.md:4`"} />
  </PathLinksContext.Provider>);
  const lines = () => [...screen.querySelectorAll<HTMLElement>(".path-link")].map(node => node.dataset.line);
  assert.deepEqual(lines(), ["4", "4"]);
  await update(() => store.set({ links: links("other.rs") }));
  assert.deepEqual(lines(), []);
  assert.equal(screen.querySelector("code")?.textContent, "문서/설계.md:4");
  assert.equal(screen.textContent?.trim(), "문서/설계.md:4 and 문서/설계.md:4");
  await update(() => store.set({ links: links("문서/설계.md") }));
  assert.deepEqual(lines(), ["4", "4"]);
  await update(() => store.set({ links: null }));
  assert.deepEqual(lines(), []);
});
