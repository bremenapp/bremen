import test from 'node:test';
import assert from 'node:assert/strict';

const state = {session:'controller-A', revision:0, workflow_revision:1, running:false,
  cancelling:false, can_run:true, question:null, pending:null};
const history = {entries:[], cursor:{journal:'journal-A', task_id:1, seq:0}, omitted_through:null,
  prior_history_unavailable:false, capture_unfinished:false, has_more:false,
  task:{id:1, state:'Ready', request:'Task A: inspect repository A', request_truncated:false}};
const flush = () => new Promise(resolve => setImmediate(resolve));

async function harness(scenario, run) {
  const originals = Object.fromEntries(['document','location','fetch','setTimeout','clearTimeout'].map(key => [key, globalThis[key]]));
  let reloads = 0;
  const nodes = new Map(), timers = new Map(), posts = [], requests = [];
  let timerId = 0, server = 'A', controlFails = scenario.startsWith('control-failure') || scenario === 'initial-failure',
    historyFails = scenario === 'history-failure' || scenario === 'initial-failure';
  function node(id) {
    if (!nodes.has(id)) nodes.set(id, {id, content:'page-A', hidden:true, disabled:false, value:'',
      textContent:'', removeAttribute(name) {delete this[name];}, style:{}, children:[], listeners:{}, addEventListener(type, fn) {this.listeners[type] = fn;}});
    return nodes.get(id);
  }
  try {
    globalThis.document = {getElementById:node, querySelectorAll:() => []};
    globalThis.location = {reload() {reloads++;}};
    globalThis.setTimeout = fn => {timers.set(++timerId, fn); return timerId;};
    globalThis.clearTimeout = id => timers.delete(id);
    globalThis.fetch = async (url, options = {}) => {
      requests.push({url, options});
      // Match the HTTP host's page precondition before looking up data/actions.
      if (options.headers['X-Sitta-Page'] !== `page-${server}`) return {ok:false, status:412};
      if (options.method === 'POST') {
        posts.push({token:options.headers['X-Sitta-Token'], body:JSON.parse(options.body)});
        return {ok:true, json:async () => ({ok:true})};
      }
      if (url === '/api/control') {
        if (controlFails) throw Error('control unavailable');
        return {ok:true, json:async () => scenario === 'read-only' ? {enabled:false}
          : {enabled:true, token:'host-A', state}};
      }
      assert.ok(url.startsWith('/api/timeline'));
      if (historyFails) throw Error('history unavailable');
      return {ok:true, json:async () => history};
    };
    await import(`./app.mjs?scenario=${scenario}`);
    await flush();
    await run({reloads:() => reloads, node, posts, requests, replace:() => {server = 'B';},
      recover:() => {controlFails = historyFails = false;},
      tick:async () => {const pending = [...timers.values()]; timers.clear(); await Promise.all(pending.map(fn => fn())); await flush();}});
  } finally {
    for (const [key, value] of Object.entries(originals)) {
      if (value === undefined) delete globalThis[key]; else globalThis[key] = value;
    }
  }
}

test('initial control failure cannot attach a replacement server to the displayed task', async () => {
  await harness('control-failure', async ({node, posts, requests, replace, tick, reloads}) => {
    assert.equal(node('request').textContent, history.task.request);
    assert.equal(node('run').disabled, true);
    replace();
    await tick();
    assert.equal(node('request').textContent, history.task.request);
    assert.equal(node('run').disabled, true);
    assert.match(node('control-status').textContent, /새로고침/);
    node('run').listeners.click();
    node('reconnect').listeners.click();
    await flush();
    assert.equal(reloads(), 1);
    assert.equal(posts.length, 0);
    assert.ok(requests.every(({options}) => options.headers['X-Sitta-Page'] === 'page-A'));
  });
});

test('control stays disabled until history verifies the task, then permits one explicit action', async () => {
  await harness('history-failure', async ({node, posts, recover, tick}) => {
    assert.equal(node('run').disabled, true);
    node('run').listeners.click();
    assert.equal(posts.length, 0);
    recover();
    await tick();
    assert.equal(node('request').textContent, history.task.request);
    assert.equal(node('run').disabled, false);
    node('run').listeners.click();
    await flush();
    assert.deepEqual(posts, [{token:'host-A', body:{action:'run', session:state.session, revision:0, workflow_revision:1}}]);
  });
});

test('a read-only page cannot gain authority when its server is replaced', async () => {
  await harness('read-only', async ({node, posts, replace, tick}) => {
    assert.equal(node('controls').hidden, true);
    assert.equal(node('run').disabled, true);
    replace();
    await tick();
    assert.match(node('control-status').textContent, /새로고침/);
    node('run').listeners.click();
    assert.equal(posts.length, 0);
  });
});

test('reloading history disables controls until the new read completes', async () => {
  await harness('reconnect', async ({node, posts, reloads}) => {
    assert.equal(node('run').disabled, false);
    node('reconnect').listeners.click();
    assert.equal(node('run').disabled, true);
    node('run').listeners.click();
    assert.equal(posts.length, 0);
    await flush();
    assert.equal(node('run').disabled, false);
    assert.equal(reloads(), 0);
  });
});


test('an initial control failure recovers only against the page’s original server', async () => {
  await harness('control-failure-recovery', async ({node, posts, recover, tick}) => {
    assert.equal(node('run').disabled, true);
    recover();
    await tick();
    assert.equal(node('run').disabled, false);
    assert.equal(posts.length, 0);
  });
});

test('replacement before either API succeeds cannot populate the old page or enable execution', async () => {
  await harness('initial-failure', async ({node, posts, replace, tick}) => {
    assert.equal(node('run').disabled, true);
    replace();
    await tick();
    assert.equal(node('request').textContent, '');
    assert.equal(node('run').disabled, true);
    assert.match(node('control-status').textContent, /새로고침/);
    node('run').listeners.click();
    assert.equal(posts.length, 0);
  });
});
