import test from 'node:test';
import assert from 'node:assert/strict';
import {startControls} from './controls.mjs';

for (const replacement of ['server', 'controller', 'read-only']) {
test(`controls preserve drafts, reject approval replay and stop after ${replacement} replacement`, async () => {
  const ids = ['controls','control-status','control-error','control-prompt','prompt-title','prompt-help','prompt-detail','approve','decline','answer-form','control-question','control-answer','run','cancel','answer'];
  const nodes = Object.fromEntries(ids.map(id => [id, {hidden:false, disabled:false, value:'', textContent:'', listeners:{}, addEventListener(type, f) {this.listeners[type] = f;}}]));
  const originals = {document:globalThis.document, fetch:globalThis.fetch, setTimeout:globalThis.setTimeout, clearTimeout:globalThis.clearTimeout};
  let poll, next, posts = [], pendingPost;
  const question = {session:"controller-1", revision:4, workflow_revision:7, running:false, cancelling:false, can_run:false, question:'Which file?', pending:null};
  const data = state => ({enabled:true, token:'host-1', state});
  const flush = () => new Promise(resolve => setImmediate(resolve));
  try {
    globalThis.document = {getElementById:id => nodes[id]};
    globalThis.setTimeout = f => {poll = f; return 1;};
    globalThis.clearTimeout = () => {};
    globalThis.fetch = async (url, options) => {
      assert.equal(url, '/api/control');
      if (options.method === 'POST') {
        posts.push(JSON.parse(options.body));
        return new Promise((resolve, reject) => { pendingPost = {resolve, reject}; });
      }
      if (next instanceof Error) throw next;
      return {ok:true, json:async () => next};
    };
    next = data(question);
    startControls({fetch:globalThis.fetch, isReady:() => true, hasChanged:() => false});
    await flush();
    nodes['control-answer'].value = 'Keep this draft';
    await poll();
    assert.equal(nodes['control-answer'].value, 'Keep this draft');
    next = new Error('offline');
    await poll();
    assert.equal(nodes.answer.disabled, true);
    assert.equal(nodes['control-answer'].value, 'Keep this draft');
    next = data({...question, revision:5, workflow_revision:8, question:'New question'});
    await poll();
    assert.equal(nodes['control-answer'].value, '');
    next = data({...question, revision:8, running:true, question:null, pending:{id:2, kind:'codex_approval', detail:{command:'<script>unsafe()</script>'}}});
    await poll();
    assert.match(nodes['prompt-detail'].textContent, /<script>/);
    nodes.approve.listeners.click();
    nodes.approve.listeners.click();
    await flush();
    assert.equal(posts.length, 1);
    assert.deepEqual(posts[0], {action:'respond', session:'controller-1', revision:8, request_id:2, accept:true});
    assert.equal(nodes.approve.disabled, true);
    next = data({...question, revision:9, running:true, question:null});
    pendingPost.reject(new Error('Failed to fetch'));
    await flush();
    assert.equal(posts.length, 1);
    assert.equal(nodes['control-prompt'].hidden, true);
    assert.equal(nodes['control-error'].hidden, false);
    assert.match(nodes['control-error'].textContent, /현재 실행 상태/);
    await poll();
    assert.equal(posts.length, 1);
    next = replacement === 'read-only' ? {enabled:false}
      : {enabled:true, token:replacement === 'server' ? 'host-2' : 'host-1',
        state:{...question, session:replacement === 'controller' ? 'controller-2' : question.session, can_run:true, question:null}};
    await poll();
    assert.equal(nodes.run.disabled, true);
    assert.equal(nodes.approve.disabled, true);
    assert.match(nodes['control-status'].textContent, /새로고침/);
    nodes.run.listeners.click();
    await flush();
    assert.equal(posts.length, 1);
  } finally {
    for (const [key, value] of Object.entries(originals)) {
      if (value === undefined) delete globalThis[key]; else globalThis[key] = value;
    }
  }
});
}
