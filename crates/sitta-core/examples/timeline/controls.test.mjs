import test from 'node:test';
import assert from 'node:assert/strict';
import {startControls} from './controls.mjs';

for (const replacement of ['server', 'controller', 'read-only']) {
test(`controls preserve drafts, reject approval replay and stop after ${replacement} replacement`, async () => {
  const ids = ['controls','publication-link','control-status','control-error','control-prompt','prompt-title','prompt-help','prompt-detail','approve','decline','answer-form','control-question','control-answer','run','recover','cancel','answer'];
  const nodes = Object.fromEntries(ids.map(id => [id, {hidden:false, disabled:false, value:'', textContent:'', removeAttribute(name) {delete this[name];}, listeners:{}, addEventListener(type, f) {this.listeners[type] = f;}}]));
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
    assert.equal(nodes['control-answer'].value, 'Keep this draft');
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

test('follow-up composer stays available and retries a lost receipt with the same identity', async () => {
  const ids = ['controls','publication-link','control-status','control-error','control-prompt','prompt-title','prompt-help','prompt-detail','approve','decline','answer-form','control-question','control-answer','run','recover','cancel','answer'];
  const nodes = Object.fromEntries(ids.map(id => [id, {hidden:false, disabled:false, value:'', textContent:'', removeAttribute(name) {delete this[name];}, listeners:{}, addEventListener(type, fn) {this.listeners[type] = fn;}}]));
  const originals = {document:globalThis.document, setTimeout:globalThis.setTimeout, clearTimeout:globalThis.clearTimeout};
  const posts = [];
  let poll, loseResponse = true, failure;
  let state = {session:'controller-1', revision:1, workflow_revision:2, running:false, cancelling:false, can_run:false, question:null, pending:null, pending_messages:0};
  const flush = () => new Promise(resolve => setImmediate(resolve));
  try {
    globalThis.document = {getElementById:id => nodes[id]};
    globalThis.setTimeout = fn => {poll = fn; return 1;};
    globalThis.clearTimeout = () => {};
    startControls({isReady:() => true, hasChanged:() => false, fetch:async (url, options) => {
      if (options.method === 'POST') {
        posts.push(JSON.parse(options.body));
        state = {...state, revision:state.revision + 1, running:true, pending_messages:1};
        if (loseResponse) throw Error('Failed to fetch');
        if (failure) return {ok:false, json:async () => failure};
        return {ok:true, json:async () => ({ok:true})};
      }
      return {ok:true, json:async () => ({enabled:true, token:'host-1', state})};
    }});
    await flush();
    assert.equal(nodes['publication-link'].hidden, true);
    state = {...state, pull_request:{url:'https://github.com/fixture/project/pull/2', number:2, state:'merged'}};
    await poll();
    assert.equal(nodes['publication-link'].hidden, false);
    assert.equal(nodes['publication-link'].href, 'https://github.com/fixture/project/pull/2');
    assert.match(nodes['publication-link'].textContent, /병합됨/);
    state = {...state, pull_request:{url:'javascript:alert(1)', number:2}};
    await poll();
    assert.equal(nodes['publication-link'].hidden, true);
    assert.equal(nodes['publication-link'].href, undefined);
    assert.equal(nodes['answer-form'].hidden, false);
    assert.equal(nodes.answer.disabled, false);
    nodes['control-answer'].value = '이 작업의 오류 처리도 수정해';
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.equal(posts.length, 1);
    assert.equal(posts[0].action, 'message');
    assert.equal(posts[0].session, 'controller-1');
    assert.equal(posts[0].revision, undefined);
    assert.equal(posts[0].workflow_revision, undefined);
    assert.equal(nodes['control-answer'].value, '이 작업의 오류 처리도 수정해');
    assert.match(nodes['control-status'].textContent, /메시지 1개/);
    await poll();
    assert.equal(posts.length, 1); // Never retry on a timer.
    loseResponse = false;
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.deepEqual(posts[1], posts[0]);
    assert.equal(nodes['control-answer'].value, '');
    nodes['control-answer'].value = '별도 테스트도 추가해';
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.notEqual(posts[2].message_id, posts[0].message_id);
    nodes['control-answer'].value = '저장 후 시작 실패 재시도';
    failure = {error:'worker could not start'};
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    failure = undefined;
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.deepEqual(posts[4], posts[3]); // An HTTP error can follow a committed receipt.
    state = {...state, running:false, question:'Old question', workflow_revision:20};
    await poll();
    nodes['control-answer'].value = 'yes';
    failure = {error:'question changed', stale_question:true};
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.equal(posts[5].reply_to, 20);
    assert.equal(nodes['control-answer'].value, 'yes');
    state = {...state, running:false, question:'New question', workflow_revision:21};
    failure = undefined;
    await poll();
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.equal(posts[6].reply_to, 21);
    assert.notEqual(posts[6].message_id, posts[5].message_id);
    state = {...state, running:false, question:null, limit_question:{reason:'Sitta 상한에 닿았습니다.'}, workflow_revision:22};
    await poll();
    assert.equal(nodes['control-question'].textContent, state.limit_question.reason);
    nodes['control-answer'].value = '기다리기';
    await nodes['answer-form'].listeners.submit({preventDefault(){}});
    assert.equal(posts[7].reply_to, 22);
  } finally {
    for (const [key,value] of Object.entries(originals)) {
      if (value === undefined) delete globalThis[key]; else globalThis[key] = value;
    }
  }
});

test('idle outstanding messages can be cancelled without enabling empty cancellation', async () => {
  const ids = ['controls','publication-link','control-status','control-error','control-prompt','prompt-title','prompt-help','prompt-detail','approve','decline','answer-form','control-question','control-answer','run','recover','cancel','answer'];
  const nodes = Object.fromEntries(ids.map(id => [id, {hidden:false, disabled:false, value:'', textContent:'', removeAttribute(name) {delete this[name];}, listeners:{}, addEventListener(type, fn) {this.listeners[type] = fn;}}]));
  const originals = {document:globalThis.document, setTimeout:globalThis.setTimeout, clearTimeout:globalThis.clearTimeout};
  const posts = [];
  let poll;
  let state = {session:'controller-1', revision:1, workflow_revision:2, running:false, cancelling:false, can_run:false, can_cancel:false, question:null, pending:null, pending_messages:0};
  const flush = () => new Promise(resolve => setImmediate(resolve));
  try {
    globalThis.document = {getElementById:id => nodes[id]};
    globalThis.setTimeout = fn => {poll = fn; return 1;};
    globalThis.clearTimeout = () => {};
    startControls({isReady:() => true, hasChanged:() => false, fetch:async (url, options) => {
      if (options.method === 'POST') {
        posts.push(JSON.parse(options.body));
        state = {...state, revision:3, can_cancel:false, cancelling:true};
        return {ok:true, json:async () => ({ok:true})};
      }
      return {ok:true, json:async () => ({enabled:true, token:'host-1', state})};
    }});
    await flush();
    assert.equal(nodes.cancel.hidden, true);
    assert.equal(nodes.cancel.disabled, true);
    state = {...state, revision:2, can_cancel:true};
    await poll();
    assert.equal(nodes.cancel.hidden, false);
    assert.equal(nodes.cancel.disabled, false);
    nodes.cancel.listeners.click();
    await flush();
    assert.deepEqual(posts, [{action:'cancel', session:'controller-1', revision:2}]);
    assert.equal(nodes.cancel.hidden, true);
    assert.equal(nodes.cancel.disabled, true);
  } finally {
    for (const [key,value] of Object.entries(originals)) {
      if (value === undefined) delete globalThis[key]; else globalThis[key] = value;
    }
  }
});

test('recovery binds the displayed owner, never retries, and leaves resume explicit', async () => {
  const ids = ['controls','publication-link','control-status','control-error','control-prompt','prompt-title','prompt-help','prompt-detail','approve','decline','answer-form','control-question','control-answer','run','recover','cancel','answer'];
  const nodes = Object.fromEntries(ids.map(id => [id, {hidden:false, disabled:false, value:'', textContent:'', removeAttribute(name) {delete this[name];}, listeners:{}, addEventListener(type, fn) {this.listeners[type] = fn;}}]));
  const originals = {document:globalThis.document, setTimeout:globalThis.setTimeout, clearTimeout:globalThis.clearTimeout};
  let poll, offline = false;
  const posts = [], flush = () => new Promise(resolve => setImmediate(resolve));
  let state = {session:'controller-1', revision:7, workflow_revision:9, recovery:{attempt_id:12}, running:false, can_run:false, can_cancel:false, pending_messages:1};
  try {
    globalThis.document = {getElementById:id => nodes[id]};
    globalThis.setTimeout = fn => {poll = fn; return 1;};
    globalThis.clearTimeout = () => {};
    startControls({isReady:() => true, hasChanged:() => false, fetch:async (url, options) => {
      if (options.method === 'POST') { posts.push(JSON.parse(options.body)); throw Error('Failed to fetch'); }
      if (offline) throw Error('offline');
      return {ok:true, json:async () => ({enabled:true, token:'host-1', state})};
    }});
    await flush();
    assert.equal(nodes.recover.hidden, false);
    assert.equal(nodes.run.hidden, true);
    nodes.recover.listeners.click();
    await flush();
    assert.deepEqual(posts, [{action:'recover', session:'controller-1', revision:7, workflow_revision:9, owner:{attempt_id:12}}]);
    await poll();
    assert.equal(posts.length, 1);
    offline = true;
    await poll();
    assert.equal(nodes.recover.disabled, true);
    nodes.recover.listeners.click();
    assert.equal(posts.length, 1);
    offline = false;
    state = {...state, revision:8, recovery:null, running:true, recovering:true, can_cancel:true, pending:{id:3, kind:'recovery_cleanup', detail:{owner:{attempt_id:12}}}};
    await poll();
    assert.equal(nodes.recover.hidden, true);
    assert.match(nodes['prompt-help'].textContent, /제공사 작업·대기열/);
    assert.equal(nodes.cancel.textContent, '확인 중단');
    assert.equal(nodes.approve.textContent, '이 실행의 종료 확인');
    state = {...state, revision:9, running:false, recovering:false, pending:null, can_run:true};
    await poll();
    assert.equal(nodes.run.hidden, false);
    assert.match(nodes['control-status'].textContent, /실행 버튼/);
    assert.equal(posts.length, 1);
  } finally {
    for (const [key, value] of Object.entries(originals)) {
      if (value === undefined) delete globalThis[key]; else globalThis[key] = value;
    }
  }
});
