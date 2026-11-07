// Role actions in the browser window. The shell runs this in WebKit's client
// content world: it shares the page's DOM but not its scripts, so the page
// cannot see or replace these functions or the element refs they keep.
// `step` is the action from the role tool; the shell appends the call.
async function bremen(step) {
  const state = (globalThis.__bremen ??= { refs: new Map(), ids: new WeakMap(), next: 1 });
  // Product decision: a read returns at most 24,000 characters; longer pages say so.
  const LIMIT = 24000;
  const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG", "HEAD", "IFRAME"]);

  const refOf = (el) => {
    let ref = state.ids.get(el);
    if (!ref) {
      ref = `e${state.next++}`;
      state.ids.set(el, ref);
    }
    state.refs.set(ref, new WeakRef(el));
    return ref;
  };
  const element = (ref) => {
    const el = state.refs.get(ref)?.deref();
    if (!el || !el.isConnected) throw new Error(`No element ${ref} on this page; read the page again`);
    return el;
  };
  const shown = (el) => {
    if (el.closest("[hidden],[aria-hidden=true],[inert]")) return false;
    const style = getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden") return false;
    const box = el.getBoundingClientRect();
    return box.width > 0 || box.height > 0 || style.display === "contents";
  };
  const text = (s) => (s ?? "").replace(/\s+/g, " ").trim();
  const role = (el) => {
    const explicit = el.getAttribute("role");
    if (explicit) return explicit.split(" ")[0];
    const tag = el.tagName;
    if (tag === "A" && el.hasAttribute("href")) return "link";
    if (tag === "BUTTON" || tag === "SUMMARY") return "button";
    if (tag === "SELECT") return "combobox";
    if (tag === "TEXTAREA") return "textbox";
    if (tag === "INPUT") {
      const type = (el.getAttribute("type") ?? "text").toLowerCase();
      if (type === "hidden") return null;
      if (["button", "submit", "reset", "image"].includes(type)) return "button";
      if (["checkbox", "radio", "range"].includes(type)) return type === "range" ? "slider" : type;
      return type === "search" ? "searchbox" : "textbox";
    }
    if (el.isContentEditable && !el.parentElement?.isContentEditable) return "textbox";
    if (/^H[1-6]$/.test(tag)) return "heading";
    if (tag === "IMG") return "img";
    return null;
  };
  const INTERACTIVE = new Set([
    "link", "button", "combobox", "textbox", "searchbox", "checkbox", "radio", "slider",
    "tab", "menuitem", "option", "switch", "menuitemcheckbox", "menuitemradio", "treeitem",
  ]);
  const name = (el) => {
    const labelled = el.getAttribute("aria-labelledby");
    const byId = labelled && labelled.split(/\s+/).map((id) => document.getElementById(id)?.innerText).join(" ");
    const label = el.labels?.[0]?.innerText;
    return text(
      el.getAttribute("aria-label") || byId || label || el.getAttribute("alt") ||
      el.getAttribute("title") || el.getAttribute("placeholder") ||
      (el.tagName === "INPUT" ? "" : el.innerText),
    ).slice(0, 120);
  };
  // A same-site link shows its path; long addresses are cut, as they cost a
  // role's context without helping it act.
  const href = (a) => {
    const url = new URL(a.href);
    const shown = url.origin === location.origin ? url.pathname + url.search + url.hash : url.href;
    // Product decision: link targets show at most 120 characters.
    return shown.length > 120 ? `${shown.slice(0, 119)}…` : shown;
  };
  const describe = (el) => `${role(el) ?? el.tagName.toLowerCase()} "${name(el)}"`;

  const read = () => {
    const lines = [`Title: ${text(document.title)}`];
    let size = lines[0].length;
    let cut = false;
    const push = (line) => {
      if (cut || !line) return;
      if (size + line.length > LIMIT) {
        cut = true;
        return;
      }
      lines.push(line);
      size += line.length + 1;
    };
    const walk = (node, depth) => {
      if (cut) return;
      if (node.nodeType === Node.TEXT_NODE) {
        push(text(node.data) && "  ".repeat(depth) + text(node.data));
        return;
      }
      if (node.nodeType !== Node.ELEMENT_NODE || SKIP.has(node.tagName.toUpperCase())) return;
      if (!shown(node)) return;
      const r = role(node);
      const indent = "  ".repeat(depth);
      if (r && INTERACTIVE.has(r)) {
        let line = `${indent}[${refOf(node)}] ${r} "${name(node)}"`;
        if ("value" in node && r !== "button" && node.value) line += ` value="${String(node.value).slice(0, 200)}"`;
        if (node.checked) line += " checked";
        if (node.disabled) line += " disabled";
        if (r === "link" && node.href) line += ` -> ${href(node)}`;
        push(line);
        // A button or link's text is its name; a container role still has parts.
        if (!["tab", "option", "menuitem", "treeitem"].includes(r) && !node.querySelector("input,select,textarea,button,a[href]")) return;
      } else if (r === "heading") {
        push(`${indent}${"#".repeat(Number(node.tagName[1]) || 2)} ${text(node.innerText)}`);
        return;
      } else if (r === "img") {
        push(`${indent}[${refOf(node)}] img "${name(node)}"`);
        return;
      }
      for (const child of node.shadowRoot?.childNodes ?? []) walk(child, depth + 1);
      for (const child of node.childNodes) walk(child, depth + (r ? 1 : 0));
    };
    walk(document.body ?? document.documentElement, 0);
    if (cut) lines.push(`… The page is longer than ${LIMIT} characters; scroll or use a screenshot for the rest.`);
    return lines.join("\n");
  };

  // Shows the user where the role acts: an outline and the role's name.
  const mark = (el, actor) => {
    const box = el.getBoundingClientRect();
    const host = document.createElement("bremen-mark");
    const shadow = host.attachShadow({ mode: "closed" });
    // Product decision: the outline stays 1.2 seconds, long enough to follow.
    shadow.innerHTML = `<style>
      div{position:fixed;pointer-events:none;z-index:2147483647;border:2px solid #b08a3e;border-radius:4px;
        box-shadow:0 0 0 4px rgba(176,138,62,.25);transition:opacity .3s ease-out}
      span{position:absolute;left:-2px;bottom:100%;margin-bottom:4px;font:600 11px -apple-system,system-ui;
        color:#fff;background:#1d1b18;padding:2px 6px;border-radius:4px;white-space:nowrap;
        box-shadow:0 0 0 1px rgba(255,255,255,.25)}
      @media (prefers-reduced-motion: reduce){div{transition:none}}</style><div><span></span></div>`;
    const frame = shadow.querySelector("div");
    Object.assign(frame.style, {
      left: `${box.left - 3}px`, top: `${box.top - 3}px`,
      width: `${box.width + 2}px`, height: `${box.height + 2}px`,
    });
    shadow.querySelector("span").textContent = actor;
    document.documentElement.append(host);
    setTimeout(() => (frame.style.opacity = "0"), 900);
    setTimeout(() => host.remove(), 1200);
  };

  const target = () => {
    if (step.ref) return element(step.ref);
    const el = document.elementFromPoint(step.x, step.y);
    if (!el) throw new Error(`Nothing at ${step.x}, ${step.y} in the viewport`);
    return el;
  };
  const settle = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 50)));

  switch (step.action) {
    case "read":
      return read();
    case "click": {
      const el = target();
      el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
      mark(el, step.actor);
      const box = el.getBoundingClientRect();
      const at = { bubbles: true, cancelable: true, composed: true, view: window,
        clientX: box.left + box.width / 2, clientY: box.top + box.height / 2, button: 0 };
      el.dispatchEvent(new PointerEvent("pointerdown", { ...at, pointerType: "mouse", isPrimary: true }));
      el.dispatchEvent(new MouseEvent("mousedown", at));
      if (typeof el.focus === "function") el.focus({ preventScroll: true });
      el.dispatchEvent(new PointerEvent("pointerup", { ...at, pointerType: "mouse", isPrimary: true }));
      el.dispatchEvent(new MouseEvent("mouseup", at));
      // WebKit blocks new windows from script clicks; such a link opens here.
      const link = el.closest("a[target]");
      const opens = link && !["", "_self", "_top", "_parent"].includes(link.target);
      if (opens) link.target = "_self";
      const clicked = `Clicked ${describe(el)}.`;
      el.click();
      if (opens) link.target = "_blank";
      // A click that leaves the page ends this script, so it answers now; the
      // shell waits for any navigation.
      return clicked;
    }
    case "type": {
      const el = element(step.ref);
      el.scrollIntoView({ block: "center", behavior: "instant" });
      mark(el, step.actor);
      el.focus({ preventScroll: true });
      if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
        // The prototype's setter, so a framework's own value tracking sees a change.
        const proto = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
        Object.getOwnPropertyDescriptor(proto, "value").set.call(el, step.text);
        el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: step.text }));
        el.dispatchEvent(new Event("change", { bubbles: true }));
      } else if (el.isContentEditable) {
        document.getSelection()?.selectAllChildren(el);
        document.execCommand("insertText", false, step.text);
      } else {
        throw new Error(`${describe(el)} does not take text`);
      }
      const typed = `Typed into ${describe(el)}${step.submit ? " and pressed Return" : ""}.`;
      if (step.submit) {
        const key = { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true };
        const go = el.dispatchEvent(new KeyboardEvent("keydown", key));
        el.dispatchEvent(new KeyboardEvent("keyup", key));
        if (go && el.form) el.form.requestSubmit();
      }
      return typed;
    }
    case "scroll": {
      if (step.ref) {
        const el = element(step.ref);
        el.scrollIntoView({ block: step.direction === "up" ? "start" : "end", behavior: "instant" });
      } else {
        // Product decision: one scroll moves 80% of the viewport, keeping context.
        window.scrollBy({ top: (step.direction === "up" ? -0.8 : 0.8) * innerHeight, behavior: "instant" });
      }
      await settle();
      const max = document.documentElement.scrollHeight - innerHeight;
      return `Scrolled ${step.direction} to ${Math.round(scrollY)} of ${Math.max(0, Math.round(max))} pixels.`;
    }
    default:
      throw new Error(`Unknown step ${step.action}`);
  }
}
