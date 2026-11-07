// Debug builds only: a message box that logs its key and composition events to
// the shell's log (BREMEN_WEB_LOG=1), to check Hangul input against the
// native app's Return rule, and sends raw host requests for shell checks.
import { useEffect, useRef, useState } from "preact/hooks";
import { native } from "../native/host";
import { invoke } from "@tauri-apps/api/core";
import { sendsOnReturn } from "./sendsOnReturn";

export function ImeProbe() {
  const field = useRef<HTMLTextAreaElement>(null);
  const [sent, setSent] = useState<string[]>([]);
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    return sendsOnReturn(element, {
      send: () => {
        const text = element.value;
        void native.log(`send ${JSON.stringify(text)}`);
        if (text.trim() === "") return;
        // "/core {json}" sends a raw host request; "/notify title" posts a notification.
        if (text.startsWith("/core ")) {
          void invoke("core", { input: text.slice(6) }).then((reply) => void native.log(`reply ${JSON.stringify(reply).slice(0, 400)}`));
        } else if (text.startsWith("/invoke ")) {
          // "/invoke name {args}" calls a shell command.
          const [, name, ...rest] = text.split(" ");
          void invoke(name ?? "", rest.length ? JSON.parse(rest.join(" ")) : {}).then(
            (reply) => void native.log(`invoke ${name} ${JSON.stringify(reply)}`),
            (error) => void native.log(`invoke ${name} failed ${String(error)}`),
          );
        } else if (text.startsWith("/notify ")) {
          void native.notificationsSeen(null, true);
          void native.notify(1, text.slice(8), "Probe notification", true);
        }
        setSent((list) => [...list, text]);
        element.value = "";
      },
    }, (line) => void native.log(line));
  }, []);
  return (
    <div class="ime-probe">
      <textarea ref={field} aria-label="Probe message" rows={3} />
      {sent.map((text, i) => <pre key={i} class="selectable">{text}</pre>)}
    </div>
  );
}
