// No action is retried automatically. Manual message retries keep their receipt.
export function startControls(context) {
  const $ = id => document.getElementById(id);
  let state, token, busy = false, online = false, timer, messageReceipt, boundaryChanged = false;
  const labels = {
    publication_permission: ['PR 게시 승인', '표시된 파일·저장소·브랜치와 커밋·PR 내용을 확인하세요. 이 게시 작업의 커밋·푸시·PR 생성과 같은 작업의 재개에 적용됩니다.'],
    command_permission: ['명령 실행 승인', '실행 파일·인자·작업 경로를 확인하세요. 이 명령 한 번에만 적용됩니다.'],
    claude_approval: ['Claude 도구 실행 승인', '표시된 도구와 인수로 이번 호출을 실행합니다. 명령은 작업 폴더 밖에도 영향을 줄 수 있습니다.'],
    gemini_approval: ['Antigravity 도구 실행 승인', '표시된 도구와 인수로 이번 호출을 실행합니다. 명령에서 시작한 외부 작업의 종료는 별도로 확인합니다.'],
    codex_approval: ['Codex 요청 승인', '제공사가 요청한 권한과 범위를 확인하세요. 요청에 표시된 범위로 승인됩니다.'],
    command_cleanup: ['명령의 외부 작업 종료 확인', '이 명령에서 시작한 외부·분리 작업의 파일 쓰기가 모두 끝났는지 직접 확인하세요. 확인할 수 없으면 작업 공간을 잠근 상태로 둡니다.'],
    recovery_cleanup: ['중단된 실행의 종료 확인', '표시된 실행의 제공사 작업·대기열과 외부·분리 작업의 파일 쓰기가 모두 종료됐는지 직접 확인하세요. 진행 기록에서 이 실행의 명령을 확인할 수 있습니다. 확인할 수 없으면 작업 공간 잠금을 유지합니다.'],
    agent_cleanup: ['에이전트의 외부 작업 종료 확인', '진행 기록의 명령과 상세 기록을 확인하고, 이 실행에서 아직 확인하지 않은 턴들이 시작한 외부·분리 작업의 파일 쓰기가 모두 끝났는지 직접 확인하세요. 확인할 수 없으면 작업 공간을 잠근 상태로 둡니다.'],
  };
  function render() {
    const disabled = busy || !online || boundaryChanged || !context.isReady() || context.hasChanged();
    for (const id of ['run', 'recover', 'cancel', 'answer', 'control-answer', 'approve', 'decline']) $(id).disabled = disabled;
    if (context.hasChanged()) boundaryChanged = true;
    if (!state) {
      if (boundaryChanged) {
        $('controls').hidden = false;
        $('control-status').textContent = '실행기가 바뀌었습니다. 화면을 새로고침해 작업을 다시 확인하세요.';
      }
      return;
    }
    const publicationLink = $('publication-link');
    if (publicationLink) {
      const raw = state.publication?.pull_request?.url;
      const safe = typeof raw === 'string' && /^https:\/\/github\.com\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+\/pull\/[1-9][0-9]*$/.test(raw);
      publicationLink.hidden = !safe;
      if (safe) {
        const pr = state.publication.pull_request;
        const status = {open:'열림', closed:'닫힘', merged:'병합됨'}[pr.state];
        publicationLink.href = raw;
        publicationLink.textContent = `PR #${pr.number}${status ? ` · ${status}` : ''} 열기`;
      }
      else publicationLink.removeAttribute('href');
    }
    const prompt = state.pending, cleanup = prompt?.kind.endsWith('_cleanup');
    $('controls').hidden = false;
    $('control-status').textContent = boundaryChanged ? '실행기가 바뀌었습니다. 화면을 새로고침해 작업을 다시 확인하세요.'
      : !context.isReady() && online ? '작업 기록을 확인하고 있습니다.'
      : !online ? '실행기 연결이 끊겼습니다. 연결을 복구하고 있습니다.'
      : state.recovering ? (state.cancelling ? '종료 확인을 중단하고 있습니다.' : prompt ? '중단된 실행의 종료 확인을 기다리고 있습니다.' : '소유한 프로세스의 종료를 확인하고 있습니다.')
      : state.cancelling && state.running ? '취소를 저장했습니다. 실행과 파일 쓰기의 종료를 확인하고 있습니다.'
      : state.running ? (prompt ? '사용자의 확인을 기다리고 있습니다.' : '작업을 실행하고 있습니다.')
      : state.status || (state.question ? '답변을 기다리고 있습니다.' : state.can_run ? '저장된 팀과 실행 정책으로 작업을 시작합니다.' : '지금 실행할 단계가 없습니다. 중단된 작업은 종료 확인과 재개가 필요합니다.');
    $('control-prompt').hidden = !prompt;
    if (prompt) {
      const [title, help] = labels[prompt.kind] || ['요청 확인', '요청 내용을 확인하세요.'];
      $('prompt-title').textContent = title;
      $('prompt-help').textContent = help;
      $('prompt-detail').textContent = JSON.stringify(prompt.detail, null, 2);
      $('approve').textContent = prompt.kind === 'recovery_cleanup' ? '이 실행의 종료 확인' : cleanup ? '외부 작업 종료 확인' : '승인';
      $('decline').textContent = cleanup ? '확인할 수 없음' : '거절';
    }
    if (state.pending_messages) $('control-status').textContent += ` 후속 메시지 ${state.pending_messages}개를 저장했습니다. ${state.recovering || state.recovery ? '종료 확인을 마친 뒤 실행 버튼으로 반영하세요.' : !state.running ? '실행 버튼으로 반영하세요.' : '현재 단계의 종료 확인 뒤 반영합니다.'}`;
    $('answer-form').hidden = false;
    $('control-question').textContent = state.question || '이 작업에 보낼 메시지';
    $('recover').hidden = !state.recovery;
    $('recover').disabled = disabled || !state.recovery;
    $('cancel').textContent = state.recovering ? '확인 중단' : '실행 취소';
    $('run').hidden = !state.can_run;
    $('cancel').hidden = !state.can_cancel;
    $('run').disabled = disabled || !state.can_run;
    $('cancel').disabled = disabled || !state.can_cancel || (state.cancelling && state.running);
    $('answer').disabled = disabled;
    $('control-answer').disabled = disabled;
    $('approve').disabled = $('decline').disabled = disabled || !prompt;
  }
  async function poll() {
    clearTimeout(timer);
    if (busy || boundaryChanged || context.hasChanged()) return;
    let enabled = true;
    try {
      const response = await context.fetch('/api/control', {cache:'no-store'});
      if (!response.ok) throw Error();
      const data = await response.json();
      enabled = data.enabled;
      if (!enabled) {
        if (state) { boundaryChanged = true; online = false; }
        return;
      }
      // Keep the displayed task and its authority together. Never adopt another
      // host/controller behind a page that still contains the previous journal.
      if (boundaryChanged || (token && token !== data.token)
          || (state && state.session !== data.state.session)) {
        boundaryChanged = true;
        online = false;
        return;
      }
      token = data.token;
      state = data.state;
      online = true;
    } catch { online = false; }
    finally {
      render();
      if (enabled && !boundaryChanged) timer = setTimeout(poll, 1000);
    }
  }
  async function send(action, fields = {}) {
    if (busy || !online || !state || boundaryChanged || !context.isReady() || context.hasChanged()) return;
    busy = true;
    clearTimeout(timer);
    $('control-error').hidden = true;
    const payload = {action, session:state.session, ...(action === 'message' ? {} : {revision:state.revision}), ...fields};
    render();
    try {
      const response = await context.fetch('/api/control', {method:'POST', headers:{'Content-Type':'application/json', 'X-Sitta-Token':token}, body:JSON.stringify(payload)});
      const data = await response.json();
      if (!response.ok) {
        const error = Error(data.error || '요청을 처리하지 못했습니다.');
        error.staleQuestion = data.stale_question === true;
        throw error;
      }
      return true;
    } catch (error) {
      $('control-error').textContent = error.message === 'Failed to fetch'
        ? '응답을 받지 못했습니다. 현재 실행 상태를 다시 확인합니다.' : error.message;
      $('control-error').hidden = false;
      return error.staleQuestion ? null : false;
    } finally { busy = false; await poll(); }
  }
  $('run').addEventListener('click', () => send('run', {workflow_revision:state?.workflow_revision}));
  $('recover').addEventListener('click', () => { if (state?.recovery) send('recover', {workflow_revision:state.workflow_revision, owner:state.recovery}); });
  $('cancel').addEventListener('click', () => send('cancel'));
  for (const [id, accept] of [['approve', true], ['decline', false]]) {
    $(id).addEventListener('click', () => { if (state?.pending) send('respond', {request_id:state.pending.id, accept}); });
  }
  $('answer-form').addEventListener('submit', async event => {
    event.preventDefault();
    const text = $('control-answer').value;
    if (!text.trim()) return;
    if (!messageReceipt || messageReceipt.text !== text) messageReceipt = {message_id:crypto.randomUUID(), text,
      ...(state?.question ? {reply_to:state.workflow_revision} : {})};
    const result = await send('message', messageReceipt);
    if (result) {
      if ($('control-answer').value === text) $('control-answer').value = '';
      messageReceipt = undefined;
    } else if (result === null) {
      messageReceipt = undefined; // A stale question was rejected before receipt; the next submit binds the current question.
    }
  });
  render();
  poll();
  return {render};
}
