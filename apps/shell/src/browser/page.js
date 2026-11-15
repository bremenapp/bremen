// Role actions in the browser window. The shell runs this in WebKit's client
// content world: it shares the page's DOM but not its scripts, so the page
// cannot see or replace these functions or the element refs they keep.
// `step` is the action from the role tool; the shell appends the call.
// It also marks where a role acts, and takes the element or area the user
// points at for a note.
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

  // A frame over the page: an ink line inside a white one, visible on light
  // and dark pages alike without a new color. Product decision: Bremen marks
  // activity with motion, not color, so a role's frame pulses once.
  const FRAME = `position:fixed;pointer-events:none;z-index:2147483647;border:2px solid #1d1b18;
    border-radius:4px;box-shadow:0 0 0 2px #fff;box-sizing:border-box`;
  const overlay = (css) => {
    const host = document.createElement("bremen-mark");
    const shadow = host.attachShadow({ mode: "closed" });
    shadow.innerHTML = `<style>${css}</style><div></div>`;
    document.documentElement.append(host);
    return { host, shadow, frame: shadow.querySelector("div") };
  };
  const place = (frame, box) => Object.assign(frame.style, {
    left: `${box.left - 2}px`, top: `${box.top - 2}px`,
    width: `${box.width + 4}px`, height: `${box.height + 4}px`,
  });

  // Shows the user where the role acts: the frame and the role's name.
  const mark = (el, actor) => {
    // Product decision: the frame stays 1.2 seconds, long enough to follow.
    const { host, shadow, frame } = overlay(`div{${FRAME};transition:opacity .3s ease-out;
        animation:pulse .45s ease-out}
      @keyframes pulse{from{transform:scale(1.06);opacity:.4}to{transform:scale(1);opacity:1}}
      span{position:absolute;left:-2px;bottom:100%;margin-bottom:5px;font:600 11px -apple-system,system-ui;
        color:#fff;background:#1d1b18;padding:2px 6px;border-radius:4px;white-space:nowrap;box-shadow:0 0 0 1px #fff}
      @media (prefers-reduced-motion: reduce){div{transition:none;animation:none}}`);
    frame.innerHTML = "<span></span>";
    shadow.querySelector("span").textContent = actor;
    place(frame, el.getBoundingClientRect());
    setTimeout(() => (frame.style.opacity = "0"), 900);
    setTimeout(() => host.remove(), 1200);
  };

  // A selector that finds the element again: its id, or a short tag path.
  const selector = (el) => {
    const parts = [];
    for (let node = el; node && node.nodeType === Node.ELEMENT_NODE && parts.length < 5; node = node.parentElement) {
      if (node.id && document.querySelectorAll(`#${CSS.escape(node.id)}`).length === 1) {
        parts.unshift(`#${CSS.escape(node.id)}`);
        break;
      }
      const same = [...(node.parentElement?.children ?? [])].filter((c) => c.tagName === node.tagName);
      const tag = node.tagName.toLowerCase();
      parts.unshift(same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(node) + 1})` : tag);
    }
    return parts.join(" > ");
  };

  // The user points at an element, or drags over an area, to write a note.
  // Only real input counts: the page's own scripts cannot pick for the user.
  // The result goes to the shell through a handler only this world can reach.
  const pick = () => {
    if (state.unpick) return;
    // The shell's note.rs registers this handler name for the client world only.
    const post = (message) => webkit.messageHandlers.bremenNote.postMessage(JSON.stringify(message));
    const hover = overlay(`div{${FRAME}}`);
    const area = overlay(`div{${FRAME};border-style:dashed;display:none}`);
    let under = null;
    let start = null;
    const ours = (e) => e.composedPath().some((n) => n === hover.host || n === area.host);
    const swallow = (e) => {
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    const dragged = (e) => {
      const left = Math.min(start.x, e.clientX), top = Math.min(start.y, e.clientY);
      return { left, top, width: Math.abs(e.clientX - start.x), height: Math.abs(e.clientY - start.y) };
    };
    const listeners = {
      pointermove: (e) => {
        if (!e.isTrusted || ours(e)) return;
        if (start) {
          // Product decision: a drag of more than 6 px selects an area, not an element.
          const box = dragged(e);
          if (box.width > 6 || box.height > 6) {
            area.frame.style.display = "block";
            place(area.frame, box);
          }
          return;
        }
        const next = e.target instanceof Element ? e.target : null;
        if (next === under) return;
        under = next;
        if (under) place(hover.frame, under.getBoundingClientRect());
      },
      pointerdown: (e) => {
        if (!e.isTrusted || e.button !== 0) return;
        swallow(e);
        start = { x: e.clientX, y: e.clientY };
      },
      pointerup: (e) => {
        if (!e.isTrusted || !start) return;
        swallow(e);
        const box = dragged(e);
        const isArea = box.width > 6 || box.height > 6;
        // The element under the release, even if the pointer never moved first.
        const el = isArea ? null : document.elementFromPoint(e.clientX, e.clientY) ?? under;
        start = null;
        if (!isArea && !el) return;
        const rect = isArea ? box : el.getBoundingClientRect();
        stop();
        post({
          url: location.href,
          element: el ? describe(el) : "",
          selector: el ? selector(el) : "",
          text: el ? text(el.innerText ?? el.value ?? "").slice(0, 200) : "",
          rect: [rect.left, rect.top, rect.width, rect.height],
        });
      },
      click: (e) => e.isTrusted && swallow(e),
      mousedown: (e) => e.isTrusted && swallow(e),
      mouseup: (e) => e.isTrusted && swallow(e),
      keydown: (e) => {
        if (e.isTrusted && e.key === "Escape") {
          swallow(e);
          stop();
          post({ cancel: true });
        }
      },
    };
    const stop = () => {
      // The click that ends pointing comes after pointerup; it stays swallowed.
      for (const [type, listener] of Object.entries(listeners)) {
        if (type !== "click") removeEventListener(type, listener, true);
      }
      setTimeout(() => removeEventListener("click", listeners.click, true), 0);
      hover.host.remove();
      area.host.remove();
      state.unpick = null;
    };
    for (const [type, listener] of Object.entries(listeners)) addEventListener(type, listener, true);
    state.unpick = stop;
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
    case "pick":
      pick();
      return "";
    case "unpick":
      state.unpick?.();
      return "";
    default:
      throw new Error(`Unknown step ${step.action}`);
  }
}
