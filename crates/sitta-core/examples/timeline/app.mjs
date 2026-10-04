import {startControls} from './controls.mjs';
import {TimelineModel} from './model.mjs';
const $ = id => document.getElementById(id);
// The initial HTML fixes the task and server for this page, even if the first
// control/history request fails. A fresh page is required to adopt a new server.
const pageId = $('page-identity').content;
let historyVerified = false, boundaryChanged = false;
const controls = startControls({fetch:fetchPage, isReady:() => historyVerified, hasChanged:() => boundaryChanged});
async function fetchPage(url, options = {}) {
  const response = await fetch(url, {...options, headers:{...options.headers, 'X-Sitta-Page':pageId}});
  if (response.status === 412) {
    boundaryChanged = true;
    controls.render();
    throw Error('실행기가 바뀌었습니다. 화면을 새로고침해 작업을 다시 확인하세요.');
  }
  return response;
}
const model = new TimelineModel();
const cards = new Map();
let filter = 'all', timer, loading = false;
const states = {Ready:'실행 준비',Running:'실행 중',Stopping:'종료 확인 중',Waiting:'다음 단계 대기',Blocked:'확인 필요',Interrupted:'중단됨',Completed:'완료'};
const kinds = {task:'작업',assignment:'배정',explanation:'진행 설명',thinking:'사고 과정',answer:'응답',output:'명령 출력',response:'판단',tool:'도구',approval:'승인',handoff:'인계',check:'검사',cleanup:'종료 확인',waiting:'입력 대기',error:'확인 필요',result:'결과',gap:'기록 누락'};
function node(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}
function card(entry) {
  const article = node('article', 'card');
  article.dataset.kind = entry.kind;
  const meta = node('div', 'meta'), identity = node('div', 'identity');
  identity.append(node('span', 'badge', kinds[entry.kind] || '진행'), node('span', '', entry.reference?.kind === 'message' ? '사용자' : entry.source?.role ?? 'Sitta'));
  if (entry.source) identity.append(node('span', 'model', `${entry.source.provider} · ${entry.source.model}`));
  const time = node('time', '', new Date(entry.at_ms).toLocaleTimeString('ko-KR', {hour:'2-digit',minute:'2-digit',second:'2-digit'}));
  time.dateTime = new Date(entry.at_ms).toISOString();
  meta.append(identity, time);
  article.append(meta);
  if (entry.kind === 'thinking') {
    const details = node('details', 'thinking');
    const summary = node('summary');
    summary.append(node('span', 'thinking-state'), node('span', 'thinking-preview'));
    summary.addEventListener('click', () => { details.dataset.userChoice = 'yes'; });
    details.append(summary, node('p', 'content'));
    details.open = entry.status === 'streaming';
    article.append(details);
  } else article.append(node('p', 'content'));
  if (entry.detail) article.append(node('p', 'detail', entry.detail));
  article.append(node('div', 'truncated'));
  if (entry.reference) {
    const details = node('details', 'reference');
    details.append(node('summary', '', entry.reference.kind === 'verification' ? '검증 근거 보기' : '상세 기록 보기'));
    details.addEventListener('toggle', async () => {
      if (!details.open || details.dataset.loaded) return;
      details.dataset.loaded = 'yes';
      details.querySelector('pre')?.remove();
      const pre = node('pre', '', '불러오는 중…');
      details.append(pre);
      try {
        const response = await fetchPage(`/api/reference?kind=${entry.reference.kind}&id=${entry.reference.id}`, {cache:'no-store'});
        if (!response.ok) throw Error();
        pre.textContent = await response.json();
      } catch {
        pre.textContent = '상세 기록을 읽지 못했습니다. 접었다가 다시 열어 주세요.';
        delete details.dataset.loaded;
      }
    });
    article.append(details);
  }
  return article;
}
function updateCard(article, entry) {
  article.querySelector('.content').textContent = entry.text;
  const warnings = [];
  if (entry.partial) warnings.push('이 블록의 앞부분은 보관 범위를 넘어 생략되었습니다.');
  if (entry.truncated) warnings.push('긴 내용의 일부가 표시 한도를 넘어 생략되었습니다.');
  if (entry.status === 'interrupted') warnings.push('완료되지 않은 기록입니다. 마지막 내용이 덜 저장되었을 수 있습니다.');
  const warning = article.querySelector('.truncated');
  warning.textContent = warnings.join(' ');
  warning.hidden = !warnings.length;
  if (entry.kind === 'thinking') {
    const details = article.querySelector('.thinking');
    if (!details.dataset.userChoice) details.open = entry.status === 'streaming';
    article.querySelector('.thinking-state').textContent = entry.status === 'streaming' ? '생각하는 중' : entry.status === 'interrupted' ? '사고 기록 · 미완료' : '사고 기록';
    article.querySelector('.thinking-preview').textContent = entry.text.split('\n').find(line => line.trim())?.slice(0, 160) ?? '';
  }
}
function render(all = model.blocks()) {
  const visible = all.filter(e => filter === 'all' || (filter === 'agent') === Boolean(e.source));
  const live = new Set(all.map(e => e.key));
  for (const key of cards.keys()) if (!live.has(key)) cards.delete(key);
  const elements = visible.map(entry => {
    if (!cards.has(entry.key)) cards.set(entry.key, card(entry));
    const element = cards.get(entry.key);
    updateCard(element, entry);
    return element;
  });
  const wanted = new Set(elements), feed = $('feed');
  for (const child of [...feed.children]) if (!wanted.has(child)) child.remove();
  elements.forEach((element, index) => {
    if (feed.children[index] !== element) feed.insertBefore(element, feed.children[index] ?? null);
  });
  $('empty').hidden = visible.length > 0;
  $('count').textContent = `${visible.length}개`;
  const page = model.page;
  const notices = [
    model.omittedThrough !== null ? `오래된 기록 일부가 보관 한도를 넘어 생략되었습니다. (${model.omittedThrough}번까지)` : null,
    page?.prior_history_unavailable ? '기록 기능을 도입하기 전의 진행 내역은 없습니다.' : null,
    page?.capture_unfinished ? '실행 기록을 수집하고 있습니다. 연결이나 실행이 비정상 종료되었다면 마지막 내용이 덜 저장되었을 수 있습니다.' : null,
  ].filter(Boolean);
  $('notice').hidden = !notices.length;
  $('notice').textContent = notices.join(' ');
}
async function poll() {
  if (loading || boundaryChanged) return;
  loading = true;
  clearTimeout(timer);
  try {
    const cursor = model.cursor;
    const query = cursor ? `?after=${cursor.seq}&journal=${encodeURIComponent(cursor.journal)}` : '';
    const response = await fetchPage('/api/timeline' + query, {cache:'no-store'});
    if (!response.ok) throw Error();
    const page = await response.json();
    const previous = model.page;
    const changed = !previous || page.entries.length > 0
      || page.omitted_through !== previous.omitted_through
      || page.capture_unfinished !== previous.capture_unfinished
      || page.has_more !== previous.has_more
      || page.task.state !== previous.task.state;
    model.apply(page);
    $('request').textContent = page.task.request;
    $('request-note').hidden = !page.task.request_truncated;
    $('task-number').textContent = `TASK ${page.task.id}`;
    $('state').textContent = states[page.task.state] || page.task.state;
    if (changed) {
      const blocks = model.blocks();
      const agent = blocks.findLast(e => e.source);
      $('owner').textContent = agent?.source.role ?? '—';
      $('model').textContent = agent ? `${agent.source.provider} · ${agent.source.model}` : '';
      render(blocks);
    }
    historyVerified = true;
    controls.render();
    $('connection').textContent = page.has_more ? '이전 기록 불러오는 중' : '기록 동기화됨';
    $('dot').style.background = 'var(--accent)';
    $('sync').textContent = `마지막 동기화 ${new Date().toLocaleTimeString('ko-KR')}`;
    timer = setTimeout(poll, page.has_more ? 0 : 1000);
  } catch {
    $('connection').textContent = boundaryChanged ? '실행기가 바뀜' : '연결 재시도 중';
    $('dot').style.background = 'var(--warn)';
    $('sync').textContent = boundaryChanged ? '화면을 새로고침해 작업을 다시 확인하세요.' : '화면의 기록을 유지하고 다시 연결합니다. 기록이 바뀌었다면 다시 불러오기를 선택하세요.';
    if (!boundaryChanged) timer = setTimeout(poll, 2000);
  } finally { loading = false; }
}
document.querySelectorAll('[data-filter]').forEach(button => button.addEventListener('click', () => {
  filter = button.dataset.filter;
  document.querySelectorAll('[data-filter]').forEach(b => b.setAttribute('aria-pressed', String(b === button)));
  render();
}));
$('reconnect').addEventListener('click', () => {
  if (boundaryChanged) { location.reload(); return; }
  if (loading) return;
  historyVerified = false;
  controls.render();
  model.reset();
  cards.clear();
  render();
  poll();
});
poll();
