import test from 'node:test';
import assert from 'node:assert/strict';
import {TimelineModel, BLOCK_BYTES, RETAIN} from './model.mjs';
const source = {attempt_id: 1, role: 'implementer', provider: 'fixture', model: 'fixture'};
const event = (seq, operation, text = '', options = {}) => ({seq, at_ms: seq, kind:'thinking', text, source, truncated:false,
  stream:{turn_id: options.turn ?? 'turn-1', item_id: options.item ?? 'thought', part: options.part ?? 0,
    operation, status: options.status ?? (['replace','end'].includes(operation) ? 'complete' : 'streaming')}});
const page = (entries, options = {}) => ({entries, cursor:{journal:'db',task_id:1,seq:options.seq ?? entries.at(-1)?.seq ?? 0},
  omitted_through:null, prior_history_unavailable:false, capture_unfinished:true, has_more:false,
  task:{id:1,state:'Running'}, ...options});

test('polls append to one thinking block; completed snapshot replaces deltas', () => {
  const model = new TimelineModel();
  model.apply(page([event(1,'start'),event(2,'append','앞부분')]));
  model.apply(page([event(3,'append',' 뒷부분')]));
  assert.equal(model.blocks().length, 1);
  assert.equal(model.blocks()[0].text, '앞부분 뒷부분');
  model.apply(page([event(4,'replace','교정된 완성 사고')]));
  assert.equal(model.blocks().length, 1);
  assert.equal(model.blocks()[0].text, '교정된 완성 사고');
  assert.equal(model.blocks()[0].status, 'complete');
});
test('replaying pages and reopening from saved records yields the same blocks', () => {
  const events = [event(1,'start'),event(2,'append','first'),event(3,'append','second',{part:1}),event(4,'end')];
  const model = new TimelineModel();
  model.apply(page(events)); model.apply(page(events));
  const reopened = new TimelineModel(); reopened.apply(page(events));
  assert.deepEqual(model.blocks(), reopened.blocks());
  assert.equal(model.blocks()[0].text, 'first\n\nsecond');
});
test('identical item IDs in different turns cannot mix text', () => {
  const model = new TimelineModel();
  model.apply(page([event(1,'replace','first'),event(2,'replace','second',{turn:'turn-2'})]));
  assert.deepEqual(model.blocks().map(b=>b.text), ['first','second']);
});
test('retention exposes a partial block and an authoritative replacement repairs it', () => {
  const model = new TimelineModel();
  model.apply(page([event(5,'append','tail'),event(6,'end')], {omitted_through:4}));
  assert.equal(model.blocks()[0].partial, true);
  model.apply(page([event(7,'replace','complete text')]));
  assert.equal(model.blocks()[0].partial, false);
  assert.equal(model.blocks()[0].text, 'complete text');
});
test('unfinished stream is not silently marked complete when execution closes', () => {
  const model = new TimelineModel();
  model.apply(page([event(1,'start'),event(2,'append','partial')], {capture_unfinished:false}));
  assert.equal(model.blocks()[0].status, 'interrupted');
  model.apply(page([event(3,'end','',{status:'interrupted'})], {capture_unfinished:false}));
  assert.equal(model.blocks()[0].status, 'interrupted');
});
test('long UTF-8 blocks are bounded without broken characters', () => {
  const model = new TimelineModel();
  model.apply(page([event(1,'replace','한🙂'.repeat(BLOCK_BYTES))]));
  const block = model.blocks()[0];
  assert.ok(new TextEncoder().encode(block.text).length <= BLOCK_BYTES);
  assert.ok(!block.text.includes('\uFFFD'));
  assert.equal(block.truncated, true);
});
test('new parts cannot exceed the display bound through their separators', () => {
  for (const remaining of [0, 1, 2, 3]) {
    const model = new TimelineModel();
    model.apply(page([event(1,'append','x'.repeat(BLOCK_BYTES - remaining)),
      event(2,'append','한🙂',{part:1}),event(3,'end')], {capture_unfinished:false}));
    const block = model.blocks()[0];
    assert.ok(new TextEncoder().encode(block.text).length <= BLOCK_BYTES, `remaining=${remaining}`);
    assert.ok(!block.text.includes('\uFFFD'));
    assert.equal(block.truncated, true);
    assert.equal(block.status, 'complete');
  }
});
test('record count stays bounded; another database cursor is rejected', () => {
  const model = new TimelineModel();
  model.apply(page(Array.from({length:RETAIN+10}, (_,i)=>event(i+1,'replace',`${i}`,{item:`item-${i}`}))));
  assert.equal(model.entries.size, RETAIN);
  assert.equal(model.omittedThrough, 10);
  assert.throws(()=>model.apply(page([], {cursor:{journal:'other',task_id:1,seq:RETAIN+10}})));
});
test('empty completed thinking and end-only rows are hidden', () => {
  const model = new TimelineModel();
  model.apply(page([event(1,'start'),event(2,'end'),event(3,'end','',{item:'never-seen'})]));
  assert.equal(model.blocks().length, 0);
});
test('a recovered interruption stays interrupted while the next turn streams, including replay', () => {
  const old = [event(1,'start'),event(2,'append','saved before crash')];
  const recovered = [event(3,'end','',{status:'interrupted'}),
    {seq:4,kind:'gap',text:'previous capture interrupted'},
    event(5,'start','',{turn:'new-turn'}),event(6,'append','new work',{turn:'new-turn'})];
  const model = new TimelineModel();
  model.apply(page(old, {task:{id:1,state:'Blocked'}}));
  assert.equal(model.blocks()[0].status, 'interrupted');
  model.apply(page(recovered));
  const reopened = new TimelineModel(); reopened.apply(page([...old,...recovered]));
  assert.deepEqual(model.blocks(), reopened.blocks());
  assert.equal(model.blocks()[0].status, 'interrupted');
  assert.equal(model.blocks().at(-1).status, 'streaming');
});
