// A Lead or role turn's blocks: prose, folded thinking and work, tools,
// command output, approval answers, errors, files and checks.
import { useContext, useEffect, useRef, useState } from "preact/hooks";
import { basename, clock, seconds as duration } from "../../app/format";
import { blockID, type ApprovalBlock } from "../../app/thread";
import type { CommandRecord, Phrase, ProseAuthor, ThreadRender, TimelineCheck, TrunkBlock } from "../../native/types";
import { Chevron, Copyable, CopyButton, Icon, LogToggle, ProviderMark, Spinner } from "../../ui/common";
import { Markdown } from "../../ui/Markdown";
import { RowContext } from "./context";

// The core's closing line for a finished task (thread/projection.rs).
export const DONE_LINE = "Task complete";

// The lead-in is the first block when it is thinking or work: its toggle sits
// on the name line ("leadIn") and its opened detail tops the rest ("afterLeadIn").
export type Part = "all" | "leadIn" | "afterLeadIn";

export function leadsIn(blocks: readonly TrunkBlock[]): boolean {
  const first = blocks[0];
  return !!first && ("thinking" in first || "work" in first);
}

// The blocks drawn below the name line; LeadView asks too, to know when nothing is.
export function shownBlocks(
  blocks: readonly TrunkBlock[], part: Part, live: boolean, opened: ReadonlySet<string>, render: ThreadRender, doneShown: boolean,
): TrunkBlock[] {
  // A role call draws nothing here: the relay below carries it.
  let shown = blocks.filter((block) => !("roleCall" in block));
  const first = shown[0];
  if (part === "afterLeadIn" && first && !hasDetail(first, live, opened, render)) shown = shown.slice(1);
  // The closing line moves into the file card's header when the card shows.
  const last = shown[shown.length - 1];
  if (doneShown && last && "prose" in last && last.prose.text === DONE_LINE) shown = shown.slice(0, -1);
  return shown;
}
function hasDetail(block: TrunkBlock, live: boolean, opened: ReadonlySet<string>, render: ThreadRender): boolean {
  if ("thinking" in block) return opened.has(block.thinking.id) || (block.thinking.streaming && live);
  if ("work" in block) return opened.has(block.work.id) || previewCommands(block.work.id, live, render).length > 0;
  return true;
}

// The commands a folded work line keeps in sight, the latest three, while its
// Lead entry runs. Product decision: they show what the Lead is doing now, so
// a finished entry drops them and each step reads as its one line.
export function previewCommands(id: string, live: boolean, render: ThreadRender): readonly CommandRecord[] {
  return live ? render.work[id]?.commands ?? [] : [];
}

export function BlockList({ blocks, live, liveLabel, part = "all" }: {
  blocks: readonly TrunkBlock[]; live: boolean; liveLabel?: string | null; part?: Part;
}) {
  const row = useContext(RowContext);
  const first = blocks[0];
  if (part === "leadIn") return first ? <Toggle block={first} live={live} liveLabel={liveLabel} last={blocks.length === 1} /> : null;
  const shown = shownBlocks(blocks, part, live, row.opened, row.render, row.doneShown);
  // Unfiltered on purpose: after a trailing role call, nothing shown is still working.
  const lastID = blocks.length ? blockID(blocks[blocks.length - 1]!) : null;
  return (
    <div class="blocks">
      {shown.map((block) => {
        const id = blockID(block);
        return (
          <div key={id} class={live ? "block arriving" : "block"}>
            {part === "afterLeadIn" && first && id === blockID(first)
              ? <Detail block={block} live={live} />
              : <BlockView block={block} live={live} liveLabel={liveLabel} last={id === lastID} />}
          </div>
        );
      })}
    </div>
  );
}

function BlockView({ block, live, liveLabel, last }: { block: TrunkBlock; live: boolean; liveLabel?: string | null; last: boolean }) {
  const row = useContext(RowContext);
  if ("prose" in block) {
    const { text, streaming, interrupted, author } = block.prose;
    return (
      <div class="prose">
        {/* The caret follows the last streamed character. */}
        <Markdown text={streaming && live ? `${text} ▍` : text} streaming={streaming && live} />
        {author ? <AuthorLine author={author} /> : null}
        {interrupted ? <span class="cut-tag">Cut off</span> : null}
      </div>
    );
  }
  if ("thinking" in block || "work" in block) {
    return (
      <div class={"work" in block ? "step work-step" : "step"}>
        <Toggle block={block} live={live} liveLabel={liveLabel} last={last} />
        <Detail block={block} live={live} />
      </div>
    );
  }
  if ("tools" in block) return <CommandTools id={block.tools.id} records={block.tools.tally.records} />;
  if ("modelChange" in block) {
    return <div class="model-change"><Icon name="arrowSwap" size={11} />{block.modelChange.text}</div>;
  }
  if ("status" in block) return <div class="status-line">{block.status.text}</div>;
  // The Lead's own request or question, answered between its words.
  if ("approval" in block) return <div class="status-line selectable"><ApprovalText answer={block.approval} /></div>;
  if ("output" in block) {
    const { id, text, streaming } = block.output;
    const open = row.opened.has(id);
    const trimmed = text.replace(/^\n+|\n+$/g, "");
    const lines = trimmed.split("\n").length;
    return (
      <div class="step">
        <button type="button" class="tactile row toggle" onClick={() => row.toggle(id)}>
          <Chevron open={open} />
          <span>Command output</span>
          <span class="mono">{lines} lines</span>
          {streaming && live ? <span>Receiving</span> : null}
        </button>
        {open ? <Copyable text={trimmed}><pre class="output selectable">{trimmed}</pre></Copyable> : null}
      </div>
    );
  }
  if ("error" in block) {
    // One red line; the rest of a long error opens under Log.
    const { id, text } = block.error;
    const lines = text.trim().split("\n").filter((line) => line !== "");
    const first = lines[0] ?? text;
    const open = row.opened.has(id);
    return (
      <div class="step">
        <div class="error-line copy-host">
          <Icon name="triangle" size={12} />
          <span class="error-text selectable">{first}</span>
          {lines.length > 1 || first.length > 160 ? <LogToggle open={open} toggle={() => row.toggle(id)} /> : null}
          <CopyButton text={() => text} tip="Copy error" reveal />
        </div>
        {open ? <pre class="output wrap selectable">{text}</pre> : null}
      </div>
    );
  }
  if ("files" in block) {
    return <div class="files-line">{block.files.files.map((f) => basename(f.path)).join(", ")}</div>;
  }
  if ("check" in block) return <CheckBlock check={block.check._0} />;
  // A role call: the role's chip carries the instructions.
  return null;
}

// The one line that folds a step: how long it thought, or what the work did.
function Toggle({ block, live, liveLabel, last }: { block: TrunkBlock; live: boolean; liveLabel?: string | null; last: boolean }) {
  const row = useContext(RowContext);
  if ("thinking" in block) {
    const { id, seconds, streaming } = block.thinking;
    return (
      <button type="button" class="tactile row toggle" onClick={() => row.toggle(id)}>
        <Chevron open={row.opened.has(id) || (streaming && live)} />
        <span>{streaming && live ? "Thinking" : seconds != null ? `Thought for ${duration(seconds)}` : "Thought"}</span>
      </button>
    );
  }
  if ("work" in block) {
    const { id } = block.work;
    const summary = row.render.work[id];
    const open = row.opened.has(id);
    const working = live && last;
    return (
      <button type="button" class="tactile row toggle work-line" onClick={() => row.toggle(id)}>
        <Chevron open={open} />
        {working ? (
          // What it does now, in still words: the Lead's own mark shows it is at work.
          <span>{liveLabel ?? summary?.now ?? "Working"}</span>
        ) : summary && summary.phrases.length > 0 ? (
          <PhraseRow phrases={summary.phrases} />
        ) : (
          <span>{summary?.thought ?? "Worked"}</span>
        )}
      </button>
    );
  }
  return null;
}

// What a step's toggle opens, and what folded work keeps in sight (previewCommands).
function Detail({ block, live }: { block: TrunkBlock; live: boolean }) {
  const row = useContext(RowContext);
  if ("thinking" in block) {
    const { id, text, streaming } = block.thinking;
    return row.opened.has(id) || (streaming && live) ? <Copyable class="thinking selectable" text={text} /> : null;
  }
  if ("work" in block) {
    const { id } = block.work;
    if (!row.opened.has(id)) {
      const commands = previewCommands(id, live, row.render);
      if (commands.length === 0) return null;
      return (
        <div class="work-commands">
          {commands.map((record) => (
            <div key={record.id} class={record.failed ? "failed" : undefined}>{record.command ?? "a command"}</div>
          ))}
        </div>
      );
    }
    return (
      <div class="work-steps">
        {block.work.steps.map((step) => <BlockView key={blockID(step)} block={step} live={live} last={false} />)}
      </div>
    );
  }
  return null;
}

// "Explored 2 files, 1 search · Ran 1 command": words in grey, counts in ink.
// Only a failure carries a symbol, the warning, so it is seen before it is read.
export function PhraseRow({ phrases }: { phrases: readonly Phrase[] }) {
  return (
    <span class="phrases" aria-label={phrases.map((p) => `${p.verb ? `${p.verb} ` : ""}${p.count} ${p.noun}`).join(", ")}>
      {phrases.map((phrase, index) => {
        // A search after files explored joins them with a comma; other kinds with a dot.
        const joint = index === 0 ? "" : phrase.verb === "" && phrase.tone === "plain" ? ", " : " · ";
        return (
          <span key={index}>
            {joint ? <span class="phrase-joint">{joint}</span> : null}
            <span class={`phrase ${phrase.tone}`}>
              {phrase.tone === "failed" ? <><Icon name="triangle" size={9.5} />{" "}</> : null}
              {phrase.verb ? `${phrase.verb} ` : ""}
              <span class="phrase-count">{phrase.count}</span>
              {` ${phrase.noun}`}
            </span>
          </span>
        );
      })}
    </span>
  );
}

function CommandTools({ id, records }: { id: string; records: ThreadRender["work"][string]["commands"] }) {
  const row = useContext(RowContext);
  const expanded = row.opened.has(id);
  const phrases = row.render.work[id]?.phrases ?? [];
  return (
    <div class="step">
      <button type="button" class="tactile row toggle" disabled={records.length === 0} onClick={() => row.toggle(id)}
        aria-label={expanded ? "Hide commands" : "Show commands"}>
        {records.length > 0 ? <Chevron open={expanded} /> : null}
        {phrases.length > 0 ? <PhraseRow phrases={phrases} /> : <span>Commands</span>}
      </button>
      {/* The commands as they ran; where they ran and their raw records stay for
          the stop check, where they decide something. */}
      {expanded ? records.map((record) => (
        <Copyable key={record.id} text={record.command ?? ""}><div class="tool-command selectable">{record.command ?? "Unknown command"}</div></Copyable>
      )) : null}
    </div>
  );
}

// A check that fails on screen flushes red once; its edge stays, and its
// output opens under Log.
function CheckBlock({ check }: { check: TimelineCheck }) {
  const row = useContext(RowContext);
  const key = `check-log-${check.command_id}`;
  const log = row.opened.has(key);
  const [flush, setFlush] = useState(false);
  const previous = useRef(check.state);
  useEffect(() => {
    // A failed check usually arrives by unfolding its branch, so a failure
    // from the last few seconds flushes on appear as well as on change.
    const fresh = previous.current !== check.state || (check.ended_ms != null && Date.now() - check.ended_ms < 3000);
    previous.current = check.state;
    if (check.state === "failed" && fresh) {
      setFlush(true);
      const timer = setTimeout(() => setFlush(false), 700);
      return () => clearTimeout(timer);
    }
  }, [check.state]);
  const text = check.stderr.text === "" ? check.stdout.text : check.stderr.text;
  const tail = text.split("\n").filter((line) => line !== "").slice(-6).join("\n");
  const label = check.state === "failed" ? "Failed" : check.state === "cancelled" ? "Cancelled" : null;
  return (
    <div class={`check ${check.state}${flush ? " flush" : ""}`}>
      <div class="check-head">
        <span class="check-icon">
          {check.state === "running" ? <Spinner size={9} color="var(--check-text)" />
            : check.state === "passed" ? <Icon name="checkmark" size={11} />
            : check.state === "failed" ? <Icon name="xmark" size={10} />
            : <Icon name="minusCircle" size={11} />}
        </span>
        <span class="check-command">{[check.command.program, ...check.command.args].join(" ")}</span>
        <span class="spacer" />
        <span class="check-state">
          {/* Test counts are never parsed from output; show the result and the time only. */}
          {label ? <span>{label}</span> : null}
          {check.duration_ms != null ? <span class="mono">{clock(check.duration_ms)}</span> : null}
        </span>
        {check.state === "failed" && tail ? <LogToggle open={log} tint="var(--check-text)" toggle={() => row.toggle(key)} /> : null}
      </div>
      {check.state === "failed" && tail && log ? <Copyable text={tail}><pre class="check-log selectable">{tail}</pre></Copyable> : null}
    </div>
  );
}

// The model that wrote a user-facing message, shown when a conversation model was in use.
function AuthorLine({ author }: { author: ProseAuthor }) {
  return (
    <div class="author-line">
      <ProviderMark provider={author.provider} size={6} />
      <span><span class="tabular">{author.model}</span> wrote this</span>
    </div>
  );
}

// "Allowed once git push" or "Answered Which branch? — main": a command or
// file is code, a question is prose, and its reply follows a dash.
export function ApprovalText({ answer }: { answer: ApprovalBlock }) {
  return (
    <>
      {answer.verb} {answer.question ? answer.asked : <span class="mono">{answer.asked}</span>}
      {answer.reply !== null ? ` — ${answer.reply}` : null}
    </>
  );
}
