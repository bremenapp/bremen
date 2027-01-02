#!/usr/bin/python3 -S
# Keep version and help probes lightweight. Load session dependencies only when needed.
import os, sys, time
base = os.path.dirname(os.path.abspath(__file__))
if os.environ.get('BREMEN_PORT'):
    with open(os.path.join(base, 'ports'), 'a') as log: log.write(os.environ['BREMEN_PORT']+'\n')
if os.path.exists(os.path.join(base, 'trace-metadata')):
    with open(os.path.join(base, 'processes'), 'a') as log: log.write('process\n')
mode_file = os.path.join(base, 'mode')
home = os.environ.get('CODEX_HOME')
if home and os.path.exists(os.path.join(home, 'fixture-mode')):
    mode_file = os.path.join(home, 'fixture-mode')
try:
    with open(mode_file) as source: fixture_mode = source.read()
except FileNotFoundError:
    fixture_mode = ''
# Provider::fixture_script substitutes the newest tested release.
tested_version = '@TESTED_VERSION@'
fixture_version = fixture_mode.removeprefix('version-') if fixture_mode.startswith('version-') else tested_version
if '--version' in sys.argv:
 with open(os.path.join(base, 'version-reads'), 'a') as log: log.write('version\n')
 print('codex-cli '+fixture_version);sys.exit(0)
if '--help' in sys.argv:
 print('login --config');sys.exit(0)

import fcntl
from contextlib import contextmanager
if sys.argv[1:] == ['update']:
 import runpy
 runpy.run_path(os.path.join(base, 'cli_update.py'), run_name='__main__')
 sys.exit(0)

from pathlib import Path
root = Path(base)
profile = Path(home) if home else None

@contextmanager
def native_records_lock():
    # Independent fixture processes share the same CLI account ledger.
    with (root/'native-records.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        try: yield
        finally: fcntl.flock(lock, fcntl.LOCK_UN)

def publish_json(path, value):
    # Tests read these files as soon as they exist, so publish them whole.
    temporary = path.with_name(path.name+'.'+str(os.getpid())+'.tmp')
    temporary.write_text(json.dumps(value))
    temporary.replace(path)

import json
if 'generate-json-schema' in sys.argv:
 out = Path(sys.argv[sys.argv.index('--out')+1])
 def schema(methods, definitions={}):
  return {'oneOf':[{'properties':{'method':{'enum':[method]},'params':{'$ref':'#/definitions/'+{'thread/start':'ThreadStartParams','thread/resume':'ThreadResumeParams','turn/start':'TurnStartParams'}.get(method,'MetadataParams')}}} for method in methods], 'definitions':{name:{'properties':{field:({'type':'boolean'} if field in ['allowProviderModelFallback','ephemeral'] else {'type':'array','items':{'type':'string'}} if field=='runtimeWorkspaceRoots' else {'type':'string'}) for field in fields}} for name,fields in definitions.items()}}
 fields=['approvalPolicy','approvalsReviewer','permissions','model','modelProvider','runtimeWorkspaceRoots']
 requests=schema(['account/read','account/rateLimits/read','model/list','config/read','hooks/list','server/diagnostics','thread/start','thread/resume','turn/start','turn/interrupt','thread/read','thread/turns/list','thread/revert','thread/backgroundTerminals/list','thread/backgroundTerminals/clean'], {'ThreadStartParams':fields+['allowProviderModelFallback','threadSource','ephemeral'], 'ThreadResumeParams':fields, 'TurnStartParams':['permissions','approvalsReviewer','serviceTierForTurn']})
 approvals=schema(['item/commandExecution/requestApproval','item/fileChange/requestApproval','item/permissions/requestApproval'])
 if fixture_mode != 'no-crew-tools':
  requests['definitions']['ThreadStartParams']['properties']['dynamicTools']={'type':'array'}
  approvals['oneOf'].append({'properties':{'method':{'enum':['item/tool/call']}}})
 events=schema(['turn/completed','item/started','item/completed','thread/tokenUsage/updated','account/rateLimits/updated'])
 if fixture_mode=='missing-approval-protocol': approvals['oneOf'] = [v for v in approvals['oneOf'] if v['properties']['method']['enum'] != ['item/permissions/requestApproval']]
 if fixture_mode=='missing-stop-protocol': requests['oneOf'].pop()
 if fixture_mode=='missing-hook-protocol': requests['oneOf'] = [v for v in requests['oneOf'] if v['properties']['method']['enum'] != ['hooks/list']]
 if fixture_mode=='missing-turns-list': requests['oneOf'] = [v for v in requests['oneOf'] if v['properties']['method']['enum'] != ['thread/turns/list']]
 if fixture_mode=='missing-thread-revert': requests['oneOf'] = [v for v in requests['oneOf'] if v['properties']['method']['enum'] != ['thread/revert']]
 if fixture_mode=='missing-hidden-protocol': del requests['definitions']['ThreadStartParams']['properties']['threadSource']
 if fixture_mode=='missing-fallback-protocol': del requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']
 if fixture_mode=='missing-resume-model': del requests['definitions']['ThreadResumeParams']['properties']['model']
 if fixture_mode=='missing-resume-provider': del requests['definitions']['ThreadResumeParams']['properties']['modelProvider']
 if fixture_mode=='changed-resume-model-type': requests['definitions']['ThreadResumeParams']['properties']['model']={'type':'boolean'}
 if fixture_mode=='changed-approval-enum': requests['definitions']['ThreadStartParams']['properties']['approvalPolicy']={'enum':['never']}
 if fixture_mode=='changed-request-params':
  next(v for v in requests['oneOf'] if v['properties']['method']['enum']==['thread/resume'])['properties']['params']['$ref']='#/definitions/ThreadStartParams'
 if fixture_mode=='unknown-fallback-constraint': requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']['not']={'const':False}
 if fixture_mode=='changed-fallback-type': requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']={'type':'string'}
 if fixture_mode=='conflicting-fallback-constraints': requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']={'type':'string','enum':[False]}
 if fixture_mode=='ambiguous-fallback-oneof': requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']={'oneOf':[{'type':'boolean'},{'enum':[False]}]}
 if fixture_mode=='unknown-fallback-oneof': requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']={'oneOf':[{'type':'boolean'},{'not':{'const':True}}]}
 if fixture_mode=='unconstrained-fallback-oneof': requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']={'oneOf':[{'type':'boolean'},{}]}
 if fixture_mode=='unknown-referenced-fallback-oneof':
  requests['definitions']['UnknownFallback']={'anyOf':[{'type':'string'},{'not':{'const':True}}]}
  requests['definitions']['ThreadStartParams']['properties']['allowProviderModelFallback']={'oneOf':[{'type':'boolean'},{'$ref':'#/definitions/UnknownFallback'}]}
 if fixture_mode=='missing-usage-protocol': events['oneOf'].pop()
 if fixture_mode=='missing-account-protocol': requests['oneOf'].pop(0)
 for name,value in [('ClientRequest',requests),('ServerRequest',approvals),('ServerNotification',events)]: (out/(name+'.json')).write_text(json.dumps(value))
 sys.exit(0)
if sys.argv[1:2] == ['login'] or sys.argv[1:3] == ['auth','login']:
 assert profile is not None
 (root/'login-profile').write_text(str(profile))
 if (root/'login-child-writer').exists():
  import subprocess
  writer = subprocess.Popen([sys.executable, '-c', "import sys,time;from pathlib import Path;p=Path(sys.argv[1]);\nwhile True:p.write_text(str(time.time_ns()));time.sleep(.002)", str(root/'login-writes')])
 (root/'login-ready').write_text(str(os.getpid()))
 while (root/'login-blocked').exists():time.sleep(.01)
 if (root/'login-fails').exists():sys.exit(1)
 account = (root/'login-account').read_text() if (root/'login-account').exists() else 'account-fixture'
 (profile/'fixture-account').write_text(account)
 sys.exit(0)
def account_identity():
 source = profile/'fixture-account' if profile else root/'fixture-account'
 return source.read_text() if source.exists() else 'account-fixture'

import threading, re
thread_id = 'fixture-thread'
turn = None
count = 0
status = 'idle'
native = False
runtime = None
thread_params = {}
thread_sandbox = 'read-only'
quota_epoch_path = root / 'quota-epoch'
if not quota_epoch_path.exists(): quota_epoch_path.write_text(str(int(time.time())))
# Retained app previews can outlive the first simulated quota window.
# Automated cases keep their fixed reset times, including expired ones.
epoch = quota_epoch_path.read_text()
quota_epoch = int(time.time()) if epoch == 'rolling' else int(epoch)
def mode():
    p = profile/'fixture-mode' if profile and (profile/'fixture-mode').exists() else root/'mode'
    return p.read_text() if p.exists() else ''
output_lock = threading.Lock()
def send(v):
    with output_lock: print(json.dumps(v), flush=True)
def reply(i, v):
    response = {'id':i, 'result':v}
    if 'rateLimitsByLimitId' in v and mode().startswith('approval-refresh-tail-'):
        kind = mode().removeprefix('approval-refresh-tail-')
        event = {'method':'account/updated','params':{}}
        if kind == 'terminal': event = {'method':'turn/completed','params':{'threadId':thread_id,'turn':{'id':turn,'status':'failed','items':[]}}}
        if kind in ['partial', 'cancel']: event = {'method':'turn/plan/updated','params':{'threadId':thread_id,'turnId':turn,'plan':[{'step':'observe metadata tail','status':'inProgress'}]}}
        tail = json.dumps(event)+'\n'
        if kind in ['partial', 'cancel']:
            os.write(sys.stdout.fileno(), (json.dumps(response)+'\n'+tail[:9]).encode())
            (root/'approval-tail-ready').touch()
            while not (root/'approval-tail-release').exists(): time.sleep(.001)
            os.write(sys.stdout.fileno(), tail[9:].encode())
        elif kind == 'eof':
            # Hold the store's write lock so the host saves this quota only
            # after the close; write and close are separate syscalls.
            import sqlite3
            db = sqlite3.connect(os.path.realpath(root/'tasks.sqlite'), isolation_level=None)
            db.execute('BEGIN IMMEDIATE')
            os.write(sys.stdout.fileno(), (json.dumps(response)+'\n').encode())
            os.close(sys.stdout.fileno())
            db.execute('ROLLBACK')
        else:
            os.write(sys.stdout.fileno(), (json.dumps(response)+'\n'+tail).encode())
    else: send(response)
def notify(method, params): send({'method':method, 'params':params})
def usage(n, tid=None):
    notify('thread/tokenUsage/updated', {'threadId':thread_id, 'turnId':tid or turn,
      'tokenUsage':{'total':{'inputTokens':n,'outputTokens':n//10,'cachedInputTokens':n//5,'reasoningOutputTokens':n//20,'totalTokens':n+n//10},'last':{}}})
background_processes = []
detached_workers = []
interrupted = threading.Event()
child_status = {}
child_history = [0]
# This process's turns per thread, in order, as `thread/turns/list` reports them.
history = {}
def complete(state):
    global status
    status = 'idle'
    notify('turn/completed', {'threadId':thread_id,'turn':{'id':turn,'status':state,'items':[]}})
def metadata(method, i):
    if method == 'account/read':
        account_mode = mode()
        if account_mode == 'offline-transport': sys.exit(0)
        # Signed-out and API-key answers are the tested CLI's captures in tests/cli_contracts/output.json.
        if account_mode in ['signed-out', 'apikey']:
            reply(i, {'account':None if account_mode=='signed-out' else {'type':'apiKey'},'requiresOpenaiAuth':True,'workspaceRouting':None})
        else:
            reply(i, {'account':{'type':'chatgpt','planType':account_mode.removeprefix('plan-') if account_mode.startswith('plan-') else 'pro','email':'unused@example.test'},'workspaceRouting':{'chatgptAccountId':account_identity()}})
    elif method == 'account/rateLimits/read':
        with (root/'quota-reads').open('a') as log: log.write('read\n')
        usage_mode = mode()
        retry_probe = usage_mode == 'thread-start-stall' and (root/'stalled-starts').exists()
        if usage_mode == 'cancel-before-submit' or retry_probe:
            (root/'quota-ready').touch()
            while not (root/'quota-release').exists(): time.sleep(.001)
            usage_mode = mode()
        bucket = {'limitId':'codex','primary':{'usedPercent':90 if usage_mode in ['quota-high','ordinary-block-high','ordinary-unknown-high'] else 10,'windowDurationMins':300,'resetsAt':quota_epoch+3600},'secondary':{'usedPercent':20,'windowDurationMins':10080,'resetsAt':quota_epoch+604800}}
        if (root/'native-quota').exists(): bucket['primary']['usedPercent'] = float((root/'native-quota').read_text())
        if bucket['primary']['usedPercent'] == 100: bucket['rateLimitReachedType'] = 'rate_limit_reached'
        if (root/'quota.json').exists(): bucket = json.loads((root/'quota.json').read_text())
        if usage_mode == 'credits-ready':
            bucket['credits'] = {'hasCredits':True, 'unlimited':False, 'balance':'10'}
            bucket['spendControlReached'] = False
        if usage_mode == 'missing-reset': bucket['primary']['resetsAt'] = None
        if usage_mode == 'quota-weekly': bucket['primary'] = None
        if usage_mode == 'quota-empty': bucket['primary'] = bucket['secondary'] = None
        allowed = None if usage_mode=='ordinary-unknown-high' else usage_mode!='ordinary-block-high'
        reply(i, {'accountId':'wrong' if usage_mode=='wrong-account' else account_identity(),'ordinaryUsageAllowed':allowed,'rateLimits':bucket,'rateLimitsByLimitId':{'codex':bucket}})
    else: return False
    return True
def native_permission(plan, item, method):
    approval = plan.get('approval', {}) if method == 'item/commandExecution/requestApproval' else {}
    if not isinstance(approval, dict): approval = {}
    params = {'threadId':thread_id,'turnId':turn,'itemId':item['id'],
              'cwd':os.getcwd(),'reason':'fixture permission request'}
    if 'command' in item: params['command'] = item['command']
    params.update(approval.get('params', {}))
    if plan.get('parallel_commands') and item['id'].endswith('-command-1'):
        Path('next-approval-ready').touch()
    send({'id':'native-approval','method':approval.get('method',method),'params':params})
    during_approval = plan.get('during_approval')
    if during_approval:
        while not (root/'release-approval-event').exists(): time.sleep(.005)
        if plan.get('ignored_before_approval_event'):
            notify('thread/status/changed', {'threadId':thread_id,'status':{'type':'active'}})
        if during_approval == 'quota':
            notify('account/rateLimits/updated', {'rateLimits':{'limitId':'codex','primary':{'usedPercent':90,'windowDurationMins':300,'resetsAt':quota_epoch+3600},'secondary':{'usedPercent':20,'windowDurationMins':10080,'resetsAt':quota_epoch+604800}}})
        elif during_approval == 'partial_quota':
            event = json.dumps({'method':'account/rateLimits/updated','params':{'rateLimits':{'limitId':'codex','primary':{'usedPercent':90,'windowDurationMins':300,'resetsAt':quota_epoch+3600},'secondary':{'usedPercent':20,'windowDurationMins':10080,'resetsAt':quota_epoch+604800}}}})
            split = len(event)//2
            sys.stdout.write(event[:split]); sys.stdout.flush()
            (root/'approval-event-sent').write_text('partial')
            time.sleep(.2)
            sys.stdout.write(event[split:]+'\n'); sys.stdout.flush()
        elif during_approval == 'terminal':
            item['status'] = 'declined'
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item})
            complete('failed'); return None
        elif during_approval == 'disconnect': sys.exit(0)
        (root/'approval-event-sent').write_text('sent')
    while True:
        answer = json.loads(next(sys.stdin))
        if answer.get('method') == 'account/read' and mode() == 'approval-refresh-terminal':
            item['status'] = 'declined'
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item})
            complete('failed')
        if answer.get('method') == 'account/read' and mode() == 'approval-refresh-account-change':
            notify('account/updated', {})
        if not metadata(answer.get('method'), answer.get('id')): break
    if answer.get('method') == 'turn/interrupt':
        import sqlite3
        db = sqlite3.connect('file:'+os.path.realpath(root/'tasks.sqlite')+'?mode=ro', uri=True)
        saved = json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0])
        (root/'cancel-observed').write_text(str(saved['stop_requested']))
        reply(answer['id'], {}); item['status'] = 'declined'
        # Official interruption retires the pending request before turn/completed.
        notify('serverRequest/resolved', {'threadId':thread_id,'requestId':'native-approval'})
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item})
        complete('interrupted'); return None
    assert answer['id'] == 'native-approval'
    publish_json(root/'native-approval-answer', answer)
    if answer['result'].get('decision') not in ['accept', 'acceptForSession'] and answer['result'].get('action') != 'accept' and not answer['result'].get('permissions'):
        item['status'] = 'declined'
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item})
        return False
    return True

crew_pending=[]
crew_call=None
# plan 'chatter': notifications a real lead keeps sending while a role call waits for its result.
chatter=0
def next_crew_call():
    global crew_call
    if not crew_pending:
        usage(count*100)
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':final_answer,'phase':'final_answer'}})
        complete('completed');return
    crew_call=crew_pending.pop(0)
    name=crew_call['name'];args=crew_call.get('arguments',{})
    notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'crew-request','tool':name}})
    send({'id':'crew-request','method':'item/tool/call','params':{'threadId':thread_id,'turnId':turn,'callId':'crew-request','tool':name,'arguments':args}})
    if chatter:
        # Sent while the host is busy with the role, as a real lead keeps reporting.
        def report(n=chatter, total=count*100):
            time.sleep(.5)
            for _ in range(n): usage(total)
        threading.Thread(target=report, daemon=True).start()

def native_work(plan):
    global crew_pending, chatter
    chatter = plan.get('chatter', 0)
    time.sleep(plan.get('delay', 0))
    for item in plan.get('platform_items', []):
        if item.get('tool') == 'spawnAgent':
            for child in item.get('receiverThreadIds', []): child_status[child] = plan.get('child_status', 'active')
            child_history[0] = plan.get('child_history_bytes', 0)
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':item})
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item | {'status':'completed'}})
    if plan.get("native_plan"):
        notify("turn/plan/updated", {"threadId":thread_id,"turnId":turn,"plan":plan["native_plan"]})
    if plan.get('progress'):
        for method in ['item/reasoning/summaryTextDelta', 'item/commandExecution/outputDelta']:
            for source_thread, source_turn in [('foreign-thread', turn), (thread_id, 'stale-turn')]:
                notify(method, {'threadId':source_thread,'turnId':source_turn,'itemId':'foreign','summaryIndex':0,'delta':'must not reach host'})
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'reasoning','id':'summary-'+turn,'summary':[]}})
        notify('item/reasoning/summaryTextDelta', {'threadId':thread_id,'turnId':turn,'itemId':'summary-'+turn,'summaryIndex':0,'delta':'fixture public summary'})
        notify('item/reasoning/summaryPartAdded', {'threadId':thread_id,'turnId':turn,'itemId':'summary-'+turn,'summaryIndex':1})
        notify('item/reasoning/summaryTextDelta', {'threadId':thread_id,'turnId':turn,'itemId':'summary-'+turn,'summaryIndex':1,'delta':'Reading the output of the failed command, then fixing it and checking again.'})
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'reasoning','id':'summary-'+turn,'summary':['fixture public summary','Reading the output of the failed command, then fixing it and checking again.']}})
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'comment-'+turn,'phase':'commentary','text':''}})
        notify('item/agentMessage/delta', {'threadId':thread_id,'turnId':turn,'itemId':'comment-'+turn,'delta':'Checking the current files '})
        notify('item/agentMessage/delta', {'threadId':thread_id,'turnId':turn,'itemId':'comment-'+turn,'delta':'and the check results.'})
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'comment-'+turn,'phase':'commentary','text':'Checking the current files and the check results.'}})
    write = plan.get('write')
    if write:
        path = Path(write['path'])
        item = {'type':'fileChange','id':'native-file-'+turn,'status':'inProgress',
                'changes':[{'path':str(path.absolute()),'kind':{'type':'update'},'diff':''}]}
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':item})
        allowed = True
        if not plan.get('preapproved') and (plan.get('approval') or thread_params.get('approvalPolicy') == 'untrusted'):
            allowed = native_permission(plan, item, 'item/fileChange/requestApproval')
            if allowed is None: return
        if allowed:
            if thread_sandbox == 'workspace-write':
                path.write_text(write['content']); item['status'] = 'completed'
            else: item['status'] = 'declined'
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item})
    pending_commands = []
    def finish_command(process, item):
        output, _ = process.communicate()
        if plan.get('delay_background_result') and item['id'].endswith('-command-0'):
            Path('background-process-exited').touch()
            deadline = time.monotonic()+10
            while not Path('publish-background-result').exists():
                assert time.monotonic() < deadline, 'host did not wait for final command event'
                time.sleep(.005)
        if output:
            notify('item/commandExecution/outputDelta', {'threadId':thread_id,'turnId':turn,'itemId':item['id'],'delta':output[:1024]})
        item.update(status='completed' if process.returncode == 0 else 'failed',
                    exitCode=process.returncode, aggregatedOutput=output)
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':item})
    for index, command in enumerate(plan.get('native_commands', [])):
        import shlex, subprocess
        item = {'type':'commandExecution','id':turn+'-command-'+str(index),'status':'inProgress',
                'command':shlex.join(command),'cwd':os.getcwd(),'aggregatedOutput':None,'exitCode':None}
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':item})
        if not plan.get('preapproved') and (plan.get('approval') or thread_params.get('approvalPolicy') == 'untrusted'):
            allowed = native_permission(plan, item, 'item/commandExecution/requestApproval')
            if allowed is None: return
            if not allowed: continue
        executed = command
        if thread_sandbox == 'read-only':
            # Production read-only profiles retain network access.
            executed = ['/usr/bin/sandbox-exec', '-p', '(version 1)(allow default)(deny file-write*)'] + command
        process = subprocess.Popen(executed, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if plan.get('detach'):
            # The turn ends when the command does; turn/interrupt terminates it first.
            background_processes.append((process, item['id']))
            def finish_detached(process=process, item=item):
                finish_command(process, item)
                if mode() != 'no-usage': usage(count*100)
                if interrupted.is_set(): return
                if plan.get('text') is not None:
                    notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':plan['text'],'phase':'final_answer'}})
                complete('completed')
            worker = threading.Thread(target=finish_detached); worker.start(); detached_workers.append(worker)
            return
        if plan.get('parallel_commands') and index == 0:
            background_processes.append((process, item['id']))
            worker = threading.Thread(target=finish_command, args=(process, item))
            worker.start(); pending_commands.append(worker)
            deadline = time.monotonic()+10
            while not Path('finish-current').exists():
                assert time.monotonic() < deadline, 'host did not enqueue follow-up'
                time.sleep(.005)
        else:
            finish_command(process, item)
    if not plan.get('finish_after_turn'):
        for worker in pending_commands: worker.join()
    if plan.get('next_quota') is not None: (root/'native-quota').write_text(str(plan['next_quota']))
    if plan.get('wait_before_complete'):
        (root/'turn-ready').touch()
        while not (root/'turn-release').exists(): time.sleep(.002)
    if plan.get('sleep'):
        # The model waits in clock.sleep, as after request_user_input_async.
        # Codex 0.169.0 ends the turn on turn/interrupt and never completes
        # this item; the turn stays active until then.
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'sleep','id':'sleep-'+turn,'durationMs':60000}})
        (root/'sleeping').touch()
        return
    if 'calls' in plan:
        crew_pending=list(plan['calls']);next_crew_call();return
    if plan.get('finish'):
        crew_pending=[{'name':'team_finish'}];next_crew_call();return
    if mode() != 'no-usage': usage(count*100)
    if plan.get('text') is not None:
        notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':plan['text'],'phase':'final_answer'}})
    complete('completed')
    if mode() == 'early-events': reply(start_request_id, {'turn':{'id':turn,'status':'completed','items':[]}})

final_answer = "done"
features = {}
permissions = {}
for argument in sys.argv:
    match = re.fullmatch(r'permissions\.([^.=]+)\.([^=]+)=(.+)', argument)
    if not match: continue
    name, key, value = match.groups()
    permission_profile = permissions.setdefault(name, {})
    if key == 'extends': permission_profile[key] = json.loads(value)
    elif key == 'network.domains':
        permission_profile.setdefault('network', {})['domains'] = {json.loads(k): json.loads(v) for k,v in re.findall(r'("[^"]+")=("[^"]+")', value)}
    elif key.startswith('network.'): permission_profile.setdefault('network', {})[key.split('.')[1]] = json.loads(value)
    elif key == 'filesystem':
        permission_profile['filesystem'] = {json.loads(k): json.loads(v) for k, v in re.findall(r'("(?:[^"\\]|\\.)*")=("[^"]*")', value)}
    elif key.startswith('filesystem'):
        # Codex splits a dotted -c key at every dot, so a path can't be a key.
        print('Error: filesystem path must be absolute', file=sys.stderr); sys.exit(1)
for i, arg in enumerate(sys.argv[:-1]):
    if arg == '--disable': features[sys.argv[i+1]] = False
    if arg == '--enable': features[sys.argv[i+1]] = True
mcp_disabled = 'mcp_servers={"fixture"={enabled=false}}' in sys.argv and mode() != 'external-mcp'
# The session-flag hooks that block resume_agent and request_user_input_async,
# and their trust state, as Codex reads them.
hook_groups = next((a for a in sys.argv if a.startswith('hooks.PreToolUse=')), None)
hook_state = next((a for a in sys.argv if a.startswith('hooks.state=')), '')
hooks_declared = []
if hook_groups:
    group = r'\{matcher="([^"]*)",hooks=\[\{type="command",command="([^"]*)",timeout=(\d+)\}\]\}'
    assert re.fullmatch(r'hooks\.PreToolUse=\[' + group + '(,' + group + r')*\]', hook_groups), hook_groups
    hooks_declared = [{'matcher':matcher, 'hooks':[{'type':'command','command':command,'timeout':int(timeout)}]}
        for matcher, command, timeout in re.findall(group, hook_groups)]
HOOK_HASHES = ['sha256:4bf26cbe96c4232d230ed934119ed2ba1db0ef7da5bc78762c8d1ae74504a5fc',
    'sha256:f9091862c597c51d699d82af797582e7367b45e558b27dc9da4bc34cf6df701c']
for line in sys.stdin:
    message = json.loads(line)
    if 'method' not in message:
        if message.get('id') == 'crew-request':
            import crew_fixture
            crew_fixture.record(root, message['result'])
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'crew-request','tool':crew_call['name']}})
            next_crew_call();continue
        if message.get('id') == 'child-approval':
            publish_json(root/'child-approval-answer', message['result']); continue
        if message.get('id') == 'file-request':
            publish_json(root/'file-result', message['result'])
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'file-request','tool':'app_write_file'}})
            if mode() != 'no-usage':
                usage(count*100)
                usage(count*100)
            usage(900000, 'stale-turn')
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':final_answer,'phase':'final_answer'}})
            complete('completed')
            if mode() == 'early-events': reply(start_request_id, {'turn':{'id':turn,'status':'completed','items':[]}})
        continue
    method = message['method']; p = message.get('params',{}); i = message.get('id')
    if (root/'trace-metadata').exists():
        with (root/'requests').open('a') as log: log.write(method+'\n')
    if method == 'initialized': continue
    if mode() == 'stderr': sys.stderr.write('x'*200000); sys.stderr.flush()
    if method == 'initialize':
        version = mode()[8:] if mode().startswith('version-') else tested_version
        reply(i, {'userAgent':'Codex Desktop/'+version+' (fixture)', 'codexHome':str(profile or root)})
    elif method == 'server/diagnostics':
        if mode() == 'pause-runtime-check':
            (root/'runtime-ready').touch()
            while not (root/'runtime-release').exists(): time.sleep(.001)
            sys.exit(1)
        # Report a real native process path, as app-server does behind a wrapper.
        database_home = Path(os.environ.get('CODEX_SQLITE_HOME') or profile or root)
        for arg in sys.argv:
            if arg.startswith('sqlite_home='): database_home = Path(json.loads(arg.split('=',1)[1]))
        if (root/'cleanup-storage-changed').exists(): database_home = root/'redirected'
        database_home.mkdir(parents=True, exist_ok=True)
        database_path = database_home/'state_5.sqlite'
        database_path.touch()
        if runtime is None:
            import subprocess
            runtime = subprocess.Popen([str(root/'native-runtime'), str(database_path)], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            assert runtime.stdout.readline() == b'ready\n'
        reply(i, {'process':{'id':runtime.pid}, 'gauges':[]})
    elif metadata(method, i): pass
    elif method == 'model/list':
        if mode() == 'pause-model-list':
            (root/'models-ready').touch()
            while not (root/'models-release').exists(): time.sleep(.001)
        # Stalls the first model list only, as a CLI that hangs once does.
        if mode() == 'pause-model-list-once' and not (root/'paused-once').exists():
            (root/'paused-once').touch()
            while not (root/'models-release').exists(): time.sleep(.001)
        row = {'model':'fixture-model','defaultReasoningEffort':'low','supportedReasoningEfforts':[{'reasoningEffort':level} for level in ['low','high','ultra']]}

        model_mode = mode()
        if model_mode=='recommendation-models':
            reply(i, {'data':[dict(row,model=model,defaultReasoningEffort='low' if model != 'gpt-6-astra' else 'medium',supportedReasoningEfforts=[{'reasoningEffort':v} for v in ['low','medium','high','max']]) for model in ['gpt-6.1-sol','gpt-6-astra','gpt-6.1-terra']], 'nextCursor':None})
            continue
        if model_mode=='duplicate-models':row['serviceTiers']=[{'id':v} for v in (['priority','ultrafast'] if not p.get('cursor') else ['ultrafast','priority'])]
        if model_mode.startswith('speed-'):row['serviceTiers']=[{'id':v,'name':v,'description':'fixture'} for v in ['priority','ultrafast']]
        if model_mode.startswith('catalog-cursor-') and not p.get('cursor'):
            reply(i, {'data':[row, {'model':'bad-model'}], 'nextCursor':'second-page'})
        elif model_mode.startswith('catalog-cursor-'):
            page = {'data':[row]}
            cursors = {'number':42, 'object':{}, 'empty':'', 'null':None}
            suffix = model_mode.removeprefix('catalog-cursor-')
            if suffix != 'missing':page['nextCursor'] = cursors[suffix]
            reply(i, page)
        elif model_mode in ['duplicate-models','conflicting-models','mixed-models'] and not p.get('cursor'):
            rows = [row]
            if model_mode=='mixed-models':rows.insert(0, {'model':'bad-model','supportedReasoningEfforts':False})
            reply(i, {'data':rows, 'nextCursor':'second-page'})
        elif model_mode in ['duplicate-models','conflicting-models','mixed-models']:
            row['supportedReasoningEfforts'] = [{'reasoningEffort':level} for level in (['low'] if model_mode=='conflicting-models' else ['ultra','high','low'])]
            rows = [row]
            if model_mode=='conflicting-models':rows.append({**row,'model':'healthy-model'})
            if model_mode=='mixed-models':rows.append({'model':'hidden-model','hidden':True})
            reply(i, {'data':rows, 'nextCursor':None})
        elif model_mode=='new-models':reply(i, {'data':[row, {**row,'model':'new-model'}], 'nextCursor':None})
        elif model_mode=='new-only-models':reply(i, {'data':[{**row,'model':'new-model'}], 'nextCursor':None})
        elif model_mode=='all-invalid-models':reply(i, {'data':[{'model':'bad-model'}], 'nextCursor':None})
        else: reply(i, {'data':[row], 'nextCursor':None})
    elif method == 'config/read':
        config = {'permissions':permissions,'features':features,'mcp_servers':{'fixture':{'enabled':not mcp_disabled}},'notify':[] if 'notify=[]' in sys.argv else ['unexpected-command']}
        for arg in sys.argv:
            if arg.startswith('sqlite_home='): config['sqlite_home'] = json.loads(arg.split('=',1)[1])
        if (root/'cleanup-storage-changed').exists(): config['sqlite_home'] = str(root/'redirected')
        config['forced_login_method'] = 'chatgpt'
        config['model_provider'] = 'openai'
        config['agents'] = {'enabled':'agents.enabled=false' not in sys.argv}
        configured = root/'configured-developer-instructions'
        config['developer_instructions'] = configured.read_text() if configured.exists() else None
        config['hooks'] = {'PreToolUse':list(hooks_declared)}
        if mode() == 'hooks-off': config['features'] = dict(features, hooks=False)
        if mode() == 'hook-missing': config['hooks']['PreToolUse'] = []
        if mode() == 'question-hook-missing': config['hooks']['PreToolUse'] = hooks_declared[:1]
        if mode() == 'question-feature-off': config['features'] = dict(features, default_mode_request_user_input=False)
        if mode() == 'agents-enabled': config['agents']['enabled'] = True
        elif mode() == 'agents-missing': del config['agents']
        elif mode() == 'agents-null': config['agents']['enabled'] = None
        elif mode() == 'agents-invalid': config['agents']['enabled'] = 'false'
        reply(i, {'config':config})
    elif method == 'hooks/list':
        assert p == {'cwds':[p['cwds'][0]]}, p
        hooks = []
        for index, hook in enumerate(hooks_declared if mode() != 'hooks-off' else []):
            key = f'/<session-flags>/config.toml:pre_tool_use:{index}:0'
            trusted = f'"{key}"={{enabled=true,trusted_hash="{HOOK_HASHES[index]}"}}' in hook_state
            untrusted = mode() == 'hook-untrusted' or (mode() == 'question-hook-untrusted' and index == 1)
            hooks.append({'key':key,'eventName':'preToolUse','handlerType':'command',
                'command':hook['hooks'][0]['command'],'matcher':hook['matcher'],'source':'sessionFlags',
                'enabled':True,'isManaged':False,'currentHash':HOOK_HASHES[index],
                'trustStatus':'trusted' if trusted and not untrusted else 'untrusted'})
        reply(i, {'data':[{'cwd':p['cwds'][0],'hooks':hooks,'warnings':[],'errors':[]}]})
    elif method == 'thread/resume' and (mode() == 'archived' or (mode() == 'crew-tools' and (root/'archive-resume').exists())):
        assert 'allowProviderModelFallback' not in p
        assert 'environments' not in p
        send({'id':i,'error':{'code':-32600,'message':'session '+p['threadId']+' is archived. Run `codex unarchive '+p['threadId']+'` to unarchive it first.'}})
    elif method == 'thread/start' and mode() == 'thread-start-stall' and not (root/'stalled-starts').exists():
        # Stall only the first process. The retry may start before the host reads its snapshot.
        with (root/'stalled-starts').open('a') as log: log.write(str(os.getpid())+'\n')
    elif method in ['thread/start', 'thread/resume']:
        if method == 'thread/resume':
            assert 'allowProviderModelFallback' not in p
            assert 'environments' not in p
        else:
            assert p['allowProviderModelFallback'] is False
        thread_params = dict(p, approvalPolicy=p.get("approvalPolicy", "untrusted"))
        # Codex ConfigOverrides replaces configured developer instructions when supplied.
        instructions_file = root/'configured-developer-instructions'
        instructions = p.get('developerInstructions')
        if instructions is None and instructions_file.exists(): instructions = instructions_file.read_text()
        publish_json(root/'effective-developer-instructions', instructions)
        # Which boundary this execution launched with: the Lead runs without
        # subagents or a shell, and every other session with the tool hooks.
        lead = any(tool.get('name') == 'team_call' for tool in p.get('dynamicTools') or [])
        with (root/'delegation').open('a') as log:
            log.write(json.dumps({'lead':lead,'agents_off':'agents.enabled=false' in sys.argv and features.get('multi_agent') is False and features.get('multi_agent_v2') is False,'shell_off':features.get('shell_tool') is False and features.get('unified_exec') is False,'hook':bool(hooks_declared)}) + '\n')
        selected_profile = permissions.get(p.get('permissions'), {})
        thread_sandbox = ('workspace-write' if selected_profile.get('extends') == ':workspace' else 'read-only') if selected_profile else p.get('sandbox', 'workspace-write')
        native = True
        if native:
            with native_records_lock():
                ledger = root/'native-threads.json'
                threads = json.loads(ledger.read_text()) if ledger.exists() else {}
                sources_file = root/'native-thread-sources.json'
                sources = json.loads(sources_file.read_text()) if sources_file.exists() else {}
                if method == 'thread/resume':
                    thread_id = p['threadId']; count = threads[thread_id]
                else:
                    thread_id = 'fixture-native-'+str(len(threads)+1); threads[thread_id] = 0
                    publish_json(ledger, threads)
                    sources[thread_id] = p.get('threadSource')
                    publish_json(sources_file, sources)
                with (root/'thread-requests').open('a') as log:
                    log.write(json.dumps({'method':method, 'thread':thread_id, 'pid':os.getpid(), 'threadSource':sources.get(thread_id), 'ephemeral':p.get('ephemeral'), 'developerInstructions':p.get('developerInstructions')})+'\n')
                metadata_file = root/'native-thread-metadata.json'
                thread_records = json.loads(metadata_file.read_text()) if metadata_file.exists() else {}
                thread_records[thread_id] = {'id':thread_id, 'cwd':p['cwd'], 'originator':'app', 'status':{'type':'notLoaded'}}
                publish_json(metadata_file, thread_records)
        publish_json(root/'thread-params', p)
        version = mode().removeprefix('version-') if mode().startswith('version-') else ('0.158.0' if mode()=='old-version' else tested_version)
        t = {'id':thread_id,'cliVersion':version,'ephemeral':p.get('ephemeral',False) or mode()=='ephemeral-native'}
        if native and mode() != 'missing-thread-source': t['threadSource'] = sources.get(thread_id)
        notify('thread/started', {'thread':t})
        reply(i, {'thread':t,'model':'different-model' if mode()=='changed-thread-model' else p['model'],'modelProvider':'different-provider' if mode()=='changed-thread-provider' else 'openai','cwd':p['cwd'],
          'approvalPolicy':thread_params['approvalPolicy'], 'approvalsReviewer':'auto_review' if mode()=='changed-reviewer' else p.get('approvalsReviewer','user'), 'activePermissionProfile':{'id':p.get('permissions'), 'extends':selected_profile.get('extends')},
          'sandbox':{'type':'workspaceWrite' if thread_sandbox=='workspace-write' else 'readOnly','networkAccess':False,'writableRoots':[]}})
    elif method == 'turn/start':
        publish_json(root/'turn-params', p)
        count += 1; turn = 'turn-'+str(count); status = 'active'; start_request_id = i; interrupted.clear()
        if native:
            with native_records_lock():
                ledger = root/'native-threads.json'; threads = json.loads(ledger.read_text())
                threads[thread_id] = count; publish_json(ledger, threads)
                with (root/'native-turns').open('a') as log:
                    log.write(json.dumps({'thread':thread_id,'turn':turn,'pid':os.getpid(),'params':p})+'\n')
        with open(root/'turn-requests','a') as f: f.write(turn+'\n')
        history.setdefault(thread_id, []).append({'id':turn,'items':[{'type':'userMessage','id':'input-'+turn,'content':p['input']}]})
        with open(root/'account-turns','a') as f: f.write(account_identity()+'\n')
        if mode() == 'start-reply-first': reply(i, {'turn':{'id':turn,'status':'inProgress','items':[]}})
        notify('turn/started', {'threadId':thread_id,'turn':{'id':turn,'status':'inProgress','items':[]}})
        if mode() not in ['early-events','start-reply-first']: reply(i, {'turn':{'id':turn,'status':'inProgress','items':[]}})
        overload = root/'overload'
        if overload.exists() and int(overload.read_text() or 0) > 0:
            # Reject the turn as overloaded the given number of times. With
            # overload-after-work the turn answers before the rejection.
            overload.write_text(str(int(overload.read_text()) - 1))
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'userMessage','id':'input-'+turn,'content':[]}})
            if (root/'overload-after-work').exists():
                notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'partial-'+turn,'text':'Looking','phase':'commentary'}})
            notify('error', {'threadId':thread_id,'turnId':turn,'willRetry':False,'error':{'message':'Server overloaded','codexErrorInfo':'serverOverloaded'}})
            status = 'idle'
            notify('turn/completed', {'threadId':thread_id,'turn':{'id':turn,'status':'failed','items':[],'error':{'message':'Server overloaded','codexErrorInfo':'serverOverloaded'}}})
            continue
        if mode() == 'stream-retry':
            # Codex reconnects a dropped response stream itself, without a
            # time; a retry report for another turn is not this turn's.
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'userMessage','id':'input-'+turn,'content':[]}})
            for retried in ['turn-0', turn]:
                notify('error', {'threadId':thread_id,'turnId':retried,'willRetry':True,'error':{'message':'Reconnecting... 1/5','codexErrorInfo':{'responseStreamDisconnected':{'httpStatusCode':502}}}})
            usage(count*100)
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':'Answered','phase':'final_answer'}})
            complete('completed'); continue
        if mode() in ['early-eof','truncated-eof']:
            if mode() == 'truncated-eof': print('{"method":', end='', flush=True)
            sys.exit(0)
        if mode() == 'start-reply-first': continue
        if mode() == 'long-answer':
            usage(count*100)
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':'a'*(100*1024),'phase':'final_answer'}})
            complete('completed'); continue
        if mode() == 'terminal-interrupt-race': complete('completed'); continue
        if mode() == 'crew-tools':
            import crew_fixture
            plan=crew_fixture.plan(root);final_answer=plan['text'];crew_fixture.record_input(root,plan,p['input'])
            crew_fixture.leave_process(root,plan)
            crew_fixture.outside_edit(plan)
            crew_fixture.hold(root,plan)
            if plan.get('rate_event'):
                notify('account/rateLimits/updated', {'rateLimits':plan['rate_event']})
            elif plan.get('command'):
                native_work({'native_commands':[['/bin/sh','-c',plan['command']]],'calls':plan.get('calls',[]), 'approval':plan.get('approval',False)})
            elif 'calls' in plan:
                chatter=plan.get('chatter',0)
                crew_pending=list(plan['calls']);next_crew_call()
            else:native_work(plan)
            continue
        if mode() == 'workflow':
            plan = json.loads((root/'workflow.json').read_text())
            if isinstance(plan, list):
                remaining = plan; plan = remaining.pop(0)
                (root/'workflow.json').write_text(json.dumps(remaining))
            final_answer = plan['text']
            # The process dies mid-turn as the kernel kills it when memory runs out.
            if plan.get('kill'): os.kill(os.getpid(), 9)
            if plan.get('interim'):
                if plan.get('interim_kind') == 'commentary':
                    notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'commentary-'+turn,'text':plan['interim'],'phase':'commentary'}})
                else:
                    notify('item/agentMessage/delta', {'threadId':thread_id,'turnId':turn,'itemId':'delta-'+turn,'delta':plan['interim']})
            if native:
                native_work(plan); continue
            if not plan.get('write'):
                usage(count*100)
                if final_answer is not None:
                    notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':final_answer,'phase':'final_answer'}})
                complete('completed'); continue
            args = plan['write']
            notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'file-request','tool':'app_write_file'}})
            send({'id':'file-request','method':'item/tool/call','params':{'threadId':thread_id,'turnId':turn,'callId':'file-request','tool':'app_write_file','arguments':args}})
            continue
        if count == 2 and mode() in ['stale-start','stale-completed','foreign-start']:
            notify('item/completed' if mode()=='stale-completed' else 'item/started', {
              'threadId':'unexpected-thread' if mode()=='foreign-start' else thread_id,
              'turnId':'turn-1','item':{'type':'mcpToolCall' if mode()=='stale-completed' else 'commandExecution','id':'unsafe-old-item'}})
            complete('completed')
            continue
        if mode() == 'malformed': print('{not json', flush=True); continue
        if mode() == 'oversized': print('x'*(4*1024*1024+1), flush=True); continue
        if mode() in ['command','native-file']:
            notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'commandExecution' if mode()=='command' else 'fileChange','id':'unsafe-command'}})
            continue
        if mode() in ['quota-event', 'quota-completed']:
            notify('account/rateLimits/updated', {'rateLimits':{'limitId':'codex','primary':{'usedPercent':90,'windowDurationMins':300,'resetsAt':quota_epoch+3600},'secondary':{'usedPercent':20,'windowDurationMins':10080,'resetsAt':quota_epoch+604800}}})
            if mode() == 'quota-completed':
                usage(100)
                notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'late-answer','text':'Work completed','phase':'final_answer'}})
                complete('completed')
            continue
        if mode() == 'empty-quota-event':
            notify('account/rateLimits/updated', {'rateLimits':{'limitId':'unmapped-product','primary':None,'secondary':None}})
            continue
        if mode() == 'hold': usage(100); continue
        if mode() == 'request': send({'id':'server-request','method':'item/permissions/requestApproval','params':{'threadId':thread_id,'turnId':turn}})
        notify('turn/plan/updated', {'threadId':thread_id,'turnId':turn,'plan':[{'step':'Change fixture file','status':'completed'}]})
        path = Path('owned.txt' if mode()=='file-tool' else 'result.txt')
        import hashlib
        expected = hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None
        if native:
            # A reply deferred until completion cannot wait for a host approval.
            native_work({'write': {'path':str(path), 'content':(path.read_text() if path.exists() else '')+'|codex' if mode()=='handoff' else str(count)}, 'preapproved': mode()=='early-events'})
            continue
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'file-request','tool':'app_write_file'}})
        send({'id':'file-request','method':'item/tool/call','params':{'threadId':thread_id,'turnId':turn,'callId':'file-request','tool':'app_write_file','arguments':{'path':str(path),'content':(path.read_text() if path.exists() else '')+'|codex' if mode()=='handoff' else ('product tool' if mode()=='file-tool' else str(count)),'expected_sha256':expected}}})
    elif method == 'turn/interrupt':
        if p['threadId'] in child_status:
            child_status[p['threadId']] = 'idle'
            if (root/'child-ends-before-interrupt').exists():
                send({'id':i,'error':{'code':-32600,'message':'no active turn to interrupt'}}); continue
            (root/'child-interrupted').touch(); reply(i,{}); continue
        import sqlite3
        db = sqlite3.connect('file:'+os.path.realpath(root/'tasks.sqlite')+'?mode=ro', uri=True)
        saved = json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0])
        (root/'cancel-observed').write_text(str(saved['stop_requested']))
        if mode() == 'quota-completed' or (root/'ignore-interrupt').exists(): reply(i,{}); continue
        if mode() == 'terminal-interrupt-race':
            send({'id':i,'error':{'code':-32600,'message':'no active turn to interrupt'}}); continue
        if detached_workers:
            interrupted.set()
            for process, _ in background_processes:
                if process.poll() is None: process.terminate()
            for worker in detached_workers: worker.join()
            detached_workers.clear()
        reply(i,{})
        complete('interrupted')
    elif method == 'thread/backgroundTerminals/clean':
        if native and count > 0 and (root/'pause-settlement').exists():
            (root/'settlement-ready').touch()
            while not (root/'settlement-release').exists(): time.sleep(.002)
        for process, _ in background_processes:
            if process.poll() is None: process.terminate(); Path('background-killed').touch()
        reply(i,{})
    elif method == 'thread/backgroundTerminals/list':
        active_backgrounds = [{'processId':str(p.pid),'itemId':item_id} for p,item_id in background_processes if p.poll() is None]
        if active_backgrounds: Path('background-observed').touch()
        elif Path('background-process-exited').exists(): Path('background-empty-before-result').touch()
        reply(i, {'data':[{'processId':'unknown'}] if mode()=='unclean' else active_backgrounds,'nextCursor':None})
    elif method == 'thread/read':
        if p.get('includeTurns') is False and not native:
            metadata_file = root/'native-thread-metadata.json'
            thread_records = json.loads(metadata_file.read_text()) if metadata_file.exists() else {}
            if (root/'cleanup-read-error').exists(): send({'id':i,'error':{'code':-32600,'message':'permission denied'}})
            elif p['threadId'] in thread_records: reply(i, {'thread':thread_records[p['threadId']]})
            else: send({'id':i,'error':{'code':-32600,'message':'thread not loaded: '+p['threadId']}})
        elif p['threadId'] in child_status:
            with (root/'child-reads').open('a') as log: log.write(json.dumps(p)+'\n')
            # A running child can still ask for approval after the parent's turn ended.
            late = root/'child-approval-after-turn'
            if late.exists():
                late.unlink()
                send({'id':'child-approval','method':'item/commandExecution/requestApproval','params':{'threadId':p['threadId'],'turnId':'child-turn','itemId':'child-command','command':'touch late.txt'}})
            thread = {'id':p['threadId'],'status':{'type':child_status[p['threadId']]}}
            if (root/'wrong-child-id').exists(): thread['id'] = 'different-child'
            # `child_history_bytes` of earlier turn text can exceed the frame limit.
            if p.get('includeTurns'): thread['turns'] = [{'id':'old-turn','items':[{'type':'agentMessage','text':'x'*child_history[0]}]}, {'id':'child-turn'}]
            reply(i, {'thread':thread})
        else: reply(i, {'thread':{'id':thread_id,'status':{'type':status}}})
    elif method == 'thread/revert':
        with (root/'thread-reverts').open('a') as log: log.write(json.dumps(p)+'\n')
        turns = history.get(p['threadId'], [])
        kept = next((n for n, t in enumerate(turns) if t['id'] == p['beforeTurnId']), None)
        if (root/'revert-error').exists() or kept is None:
            send({'id':i,'error':{'code':-32600,'message':'thread/revert only supports paginated threads'}});continue
        del turns[kept:]
        notify('thread/reverted', {'threadId':p['threadId']})
        reply(i, {'thread':{'id':p['threadId'],'ephemeral':False,'turns':[]},'turnsBackwardsCursor':None,'itemsBackwardsCursor':None})
    elif method == 'thread/turns/list' and p['threadId'] == thread_id:
        reply(i, {'data':history.get(thread_id, []),'nextCursor':None})
    elif method == 'thread/turns/list':
        # Only a child's latest turn is listed.
        assert p == {'threadId':p['threadId'],'limit':1,'sortDirection':'desc','itemsView':'notLoaded'}
        with (root/'child-reads').open('a') as log: log.write(json.dumps({'turnsList':p['threadId']})+'\n')
        reply(i, {'data':[{'id':'child-turn','items':[],'itemsView':'notLoaded'}],'nextCursor':None})
    elif method == 'thread/delete':
        with (root/'delete-requests').open('a') as log: log.write(json.dumps({'id':p['threadId'],'home':str(profile or root)})+'\n')
        if (root/'cleanup-delete-error').exists():
            send({'id':i,'error':{'code':-32601,'message':'unsupported method'}});continue
        metadata_file = root/'native-thread-metadata.json'
        thread_records = json.loads(metadata_file.read_text()) if metadata_file.exists() else {}
        if p['threadId'] not in thread_records:
            send({'id':i,'error':{'code':-32600,'message':'no rollout found for thread id '+p['threadId']}});continue
        del thread_records[p['threadId']]
        thread_records = {k:v for k,v in thread_records.items() if v.get('parentThreadId') != p['threadId']}
        publish_json(metadata_file, thread_records)
        if (root/'cleanup-lost-reply').exists():
            (root/'cleanup-lost-reply').unlink();sys.exit(0)
        reply(i,{})
    else: send({'id':i,'error':{'code':-32601,'message':'unsupported fixture RPC'}})
if runtime is not None:
    runtime.terminate(); runtime.wait()
if mode() == 'late-usage': usage(350)
if mode() == 'late-command': notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'commandExecution','id':'late-command'}})
