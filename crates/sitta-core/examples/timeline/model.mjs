// The journal is append-only. A display block is identified independently of
// chunk/record IDs, so polling, reconnecting and final snapshots cannot duplicate it.
export const RETAIN = 2048;
export const BLOCK_BYTES = 64 * 1024;
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', {fatal: true});
function clip(text, limit) {
  const bytes = encoder.encode(text);
  if (bytes.length <= limit) return [text, bytes.length, false];
  let end = limit;
  while (end > 0 && (bytes[end] & 0xc0) === 0x80) end--;
  return [decoder.decode(bytes.slice(0, end)), end, true];
}

export class TimelineModel {
  constructor() { this.reset(); }
  reset() {
    this.cursor = null;
    this.entries = new Map();
    this.omittedThrough = null;
    this.page = null;
  }
  apply(page) {
    if (this.cursor && (page.cursor.journal !== this.cursor.journal || page.cursor.task_id !== this.cursor.task_id)) {
      throw new Error('다른 작업의 기록입니다. 기록을 다시 불러오세요.');
    }
    if (this.cursor && page.cursor.seq < this.cursor.seq) return;
    if (page.omitted_through !== null) this.omittedThrough = page.omitted_through;
    for (const entry of page.entries) this.entries.set(entry.seq, entry);
    if (this.omittedThrough !== null) {
      for (const seq of this.entries.keys()) if (seq <= this.omittedThrough) this.entries.delete(seq);
    }
    while (this.entries.size > RETAIN) {
      const oldest = this.entries.keys().next().value;
      this.omittedThrough = Math.max(this.omittedThrough ?? 0, oldest);
      this.entries.delete(oldest);
    }
    this.cursor = page.cursor;
    this.page = page;
  }
  blocks() {
    const blocks = new Map();
    for (const entry of this.entries.values()) {
      const stream = entry.stream;
      if (!stream) {
        blocks.set(`record:${entry.seq}`, {...entry, key: `record:${entry.seq}`});
        continue;
      }
      const key = JSON.stringify([entry.source?.attempt_id, stream.turn_id, stream.item_id, entry.kind]);
      let block = blocks.get(key);
      if (!block) {
        block = {...entry, key, text: '', parts: new Map(), bytes: 0,
          partial: !['start', 'replace'].includes(stream.operation)};
        blocks.set(key, block);
      }
      if (stream.operation === 'replace') {
        block.parts.clear();
        block.bytes = 0;
        block.partial = false;
        block.truncated = false;
      }
      if (['append', 'replace'].includes(stream.operation)) {
        // Separators count against the same bound as text. Keep part identities
        // rather than guessing boundaries from arrival order or punctuation.
        const separator = !block.parts.has(stream.part) && block.parts.size ? 2 : 0;
        const remaining = BLOCK_BYTES - block.bytes;
        if (separator > remaining) block.truncated = true;
        else {
          const [part, bytes, cut] = clip(entry.text, remaining - separator);
          block.parts.set(stream.part, (block.parts.get(stream.part) ?? '') + part);
          block.bytes += separator + bytes;
          block.truncated ||= cut;
        }
      }
      block.truncated ||= entry.truncated;
      block.status = stream.status;
      block.last_seq = entry.seq;
    }
    for (const block of blocks.values()) {
      if (!block.parts) continue;
      block.text = [...block.parts.entries()].sort(([a], [b]) => a - b).map(([,text]) => text).join('\n\n');
      if (block.status === 'streaming' && this.page && !this.page.has_more && (!this.page.capture_unfinished || ['Blocked','Interrupted','Completed'].includes(this.page.task.state))) block.status = 'interrupted';
    }
    return [...blocks.values()].filter(block => !block.parts || block.text || block.status === 'streaming');
  }
}
